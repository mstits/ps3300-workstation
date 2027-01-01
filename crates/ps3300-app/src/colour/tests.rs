//! The numbers of the colour module, and on macOS the pixels its lamps leave in a float target.

use super::*;

/// The published chromaticities of a space's red, green and blue: SMPTE EG 432-1 for Display P3,
/// IEC 61966-2-1 for sRGB. Both use the white D65.
const P3_PRIMARIES: [[f64; 2]; 3] = [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060]];
const SRGB_PRIMARIES: [[f64; 2]; 3] = [[0.640, 0.330], [0.300, 0.600], [0.150, 0.060]];
const D65: [f64; 2] = [0.3127, 0.3290];

type Matrix = [[f64; 3]; 3];

fn times(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2])
}

fn inverse(m: Matrix) -> Matrix {
    let minor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det: f64 = (0..3).map(|c| m[0][c] * minor(0, c)).sum();
    std::array::from_fn(|r| std::array::from_fn(|c| minor(c, r) / det))
}

/// Light in a space with these primaries to CIE XYZ.
fn to_xyz(primaries: [[f64; 2]; 3]) -> Matrix {
    let xyz = |[x, y]: [f64; 2]| [x / y, 1.0, (1.0 - x - y) / y];
    let columns = primaries.map(xyz);
    let m: Matrix = std::array::from_fn(|r| std::array::from_fn(|c| columns[c][r]));
    let gain = times(inverse(m), xyz(D65));
    std::array::from_fn(|r| std::array::from_fn(|c| m[r][c] * gain[c]))
}

#[test]
fn the_conversion_is_the_one_the_published_primaries_give() {
    let (from, to) = (to_xyz(P3_PRIMARIES), inverse(to_xyz(SRGB_PRIMARIES)));
    for c in 0..3 {
        let column = times(to, [from[0][c], from[1][c], from[2][c]]);
        for r in 0..3 {
            let ours = f64::from(P3_TO_SRGB[r][c]);
            assert!((column[r] - ours).abs() < 1e-5, "row {r} column {c}: {ours} for {}", column[r]);
        }
    }
    for v in 0..=255_u8 {
        let there = encode(decode(f32::from(v) / 255.0)) * 255.0;
        assert!((there - f32::from(v)).abs() < 0.01, "{v} came back as {there}");
    }
}

#[test]
fn a_named_colour_keeps_its_numbers_in_p3_and_falls_back_inside_srgb() {
    let wide = Glass { gamut: Gamut::DisplayP3, ..Default::default() };
    let plain = Glass::default();
    for c in [P3::new(255, 0, 0), P3::new(0, 255, 140), P3::new(255, 60, 20), P3::new(7, 90, 201)] {
        assert_eq!(wide.p3(c), Color32::from_rgb(c.r, c.g, c.b));
    }
    // Red and green outside sRGB land on its edge, not on another colour.
    assert_eq!(plain.p3(P3::new(255, 0, 0)), Color32::from_rgb(255, 0, 0));
    assert_eq!(plain.p3(P3::new(0, 255, 0)), Color32::from_rgb(0, 255, 0));
    // Greys are the same in both.
    for v in [0, 14, 128, 255] {
        assert_eq!(plain.p3(P3::new(v, v, v)), Color32::from_gray(v));
    }
    // A colour inside sRGB is converted: sRGB (200, 100, 50) is (188, 105, 61) in Display P3.
    let inside = plain.p3(P3::new(188, 105, 61));
    for (got, want) in inside.to_array().into_iter().zip([200_u8, 100, 50, 255]) {
        assert!(got.abs_diff(want) <= 1, "{inside:?}");
    }
}

const DARK: Drawn = Drawn { lit: false, moving: false };
const LIT: Drawn = Drawn { lit: true, moving: false };

#[test]
fn the_extended_range_goes_off_after_the_last_lamp_and_rests() {
    let mut e = Extended::default();
    assert_eq!(e.pass(DARK, 0.0), None);
    assert!(e.on.is_none());

    assert!(e.pass(LIT, 10.0).is_some(), "the lamp follows the headroom up");
    let wait = e.pass(LIT, 10.0 + Extended::RISE).expect("a pass to sink in");
    assert!(wait >= Duration::from_secs(5), "a lamp at rest asks for no frames before it sinks: {wait:?}");
    assert!(e.on.is_some());

    let wait = e.pass(DARK, 13.0).expect("a pass to go off in");
    assert!(e.on.is_some(), "a lamp that blinks does not switch the display");
    assert_eq!(e.pass(DARK, 13.0 + wait.as_secs_f64()), None);
    assert!(e.on.is_none());
}

/// The app draws itself again every 250 ms whether anything moved or not, so those passes alone
/// must not keep the display bright.
#[test]
fn a_lamp_left_lit_on_a_page_at_rest_sinks_to_white_and_lets_the_display_rest() {
    let mut e = Extended::default();
    let mut most = vec![];
    for quarter in 0..60 {
        let now = f64::from(quarter) * 0.25;
        most.push(e.most(now));
        e.pass(LIT, now);
        assert_eq!(e.on.is_some(), now < Extended::REST + Extended::SINK, "at {now} s");
    }
    assert_eq!((most[0], most[40]), (CEILING, CEILING), "bright until it has rested");
    assert!(most[42] < most[41] && most[43] < most[42], "it sinks and does not drop: {most:?}");
    assert_eq!(most[44], 1.0);
    assert_eq!(e.pass(LIT, 15.0), None, "and asks for no more frames");

    // It comes back when something moves, and stays while it does.
    for quarter in 64..160 {
        e.pass(Drawn { lit: true, moving: true }, f64::from(quarter) * 0.25);
        assert!(e.on.is_some());
    }
    assert_eq!(e.most(40.0), CEILING);
}

#[test]
fn a_page_that_moves_is_drawn_at_the_displays_rate_and_no_faster() {
    assert_eq!(next_frame(Some(true), 1.0 / 120.0), Duration::ZERO);
    assert_eq!(next_frame(None, 1.0 / 60.0), Duration::ZERO);
    assert!(next_frame(Some(true), 0.0003) >= Duration::from_millis(8), "nothing held the last pass back");
    assert!(next_frame(Some(false), 1.0 / 120.0) >= Duration::from_millis(100));
}

/// An app that draws one lamp or none, for passes without a window.
struct Page(f32);

impl eframe::App for Page {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let glass = Glass::of(ui.ctx());
        glass.disc(ui.painter(), Pos2::new(20.0, 20.0), 8.0, P3::new(255, 60, 20), self.0);
    }
}

#[test]
fn only_a_lamp_above_white_turns_the_extended_range_on() {
    for (lamp, level, on) in [(Some(TextureId::User(7)), 1.0, false), (Some(TextureId::User(7)), 1.5, true), (None, 1.5, false)] {
        let mut app = InColour { app: Page(level), extended: Extended::default(), lamp, told: None };
        // Where there is no lamp texel its value is 1, and on other systems it always is.
        let on = on && surface::TEXEL_VALUE > 1.0;
        let mut frame = eframe::Frame::_new_kittest();
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| eframe::App::ui(&mut app, ui, &mut frame));
        out.textures_delta.clear();
        assert_eq!(app.extended.on.is_some(), on, "lamp {lamp:?} level {level}");
    }
}

#[test]
fn animate_tells_the_extended_range_that_the_page_moves() {
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| animate(ui.ctx()));
    out.textures_delta.clear();
    assert!(ctx.data(|d| d.get_temp::<Drawn>(Id::NULL)).is_some_and(|d| d.moving && !d.lit));
}

/// An app that counts the calls it is sent.
#[derive(Default)]
struct Counted(Vec<&'static str>);

impl eframe::App for Counted {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.0.push("logic");
    }
    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.0.push("ui");
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.0.push("on_exit");
    }
    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(7)
    }
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.25; 4]
    }
    fn persist_egui_memory(&self) -> bool {
        false
    }
    fn raw_input_hook(&mut self, _ctx: &egui::Context, _raw_input: &mut egui::RawInput) {
        self.0.push("raw_input_hook");
    }
    fn output_hook(&mut self, _ctx: &egui::Context, _output: &mut egui::FullOutput) {
        self.0.push("output_hook");
    }
}

#[test]
fn every_call_eframe_makes_reaches_the_app() {
    use eframe::App as _;
    let mut app = InColour { app: Counted::default(), extended: Extended::default(), lamp: None, told: None };
    let (ctx, mut frame) = (egui::Context::default(), eframe::Frame::_new_kittest());
    let mut input = egui::RawInput::default();
    app.raw_input_hook(&ctx, &mut input);
    app.logic(&ctx, &mut frame);
    let mut out = ctx.run_ui(input, |ui| app.ui(ui, &mut frame));
    app.output_hook(&ctx, &mut out);
    out.textures_delta.clear();
    app.on_exit(None);
    app.app.0.dedup();
    assert_eq!(app.app.0, ["raw_input_hook", "logic", "ui", "output_hook", "on_exit"]);
    assert_eq!((app.auto_save_interval(), app.persist_egui_memory()), (Duration::from_secs(7), false));
    assert_eq!(app.clear_color(&egui::Visuals::dark()), [0.25; 4]);
}

#[test]
fn a_renderer_that_cannot_start_leaves_the_window_to_the_next() {
    let refused = || eframe::Error::AppCreation("no graphics".into());
    let routes = [eframe::Renderer::Glow; 2];

    let mut opened = vec![];
    let result = first_that_opens(&routes, "the app", |_, waiting| {
        if opened.is_empty() {
            opened.push(None);
            return Err(refused());
        }
        opened.push(waiting.take());
        Ok(())
    });
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(opened, [None, Some("the app")], "the second renderer gets the app the first did not use");

    // Once the app was made, its failure ends the run, and no second window opens.
    let mut tries = 0;
    let result = first_that_opens(&routes, "the app", |_, waiting| {
        tries += 1;
        waiting.take();
        Err(refused())
    });
    assert!(result.is_err());
    assert_eq!(tries, 1);

    // With no renderer left the failure is the caller's to report.
    assert!(first_that_opens(&routes, "the app", |_, _| Err(refused())).is_err());
    assert_eq!(surface::ROUTES.last(), Some(&eframe::Renderer::Glow));
}

#[cfg(target_os = "macos")]
mod pixels {
    use eframe::egui_wgpu::{self, RenderState, wgpu};
    use wgpu::{SurfaceColorSpace as Space, TextureFormat};

    use super::*;
    use crate::widgets;

    const SIDE: u32 = 64;

    #[test]
    fn todays_colours_are_read_with_the_displays_own_primaries() {
        // On a P3 display the numbers were seen with P3 primaries before. Reading them as sRGB
        // would dull every saturated colour in the app.
        assert_eq!(surface::space(Gamut::DisplayP3, false), Space::DisplayP3);
        assert_eq!(surface::space(Gamut::DisplayP3, true), Space::ExtendedDisplayP3);
        assert_eq!(surface::space(Gamut::Srgb, false), Space::Srgb);
        assert_eq!(surface::space(Gamut::Srgb, true), Space::ExtendedSrgb);
        // The display is held at normal white until a lamp asks.
        assert!(!surface::space(Gamut::DisplayP3, false).is_hdr() && surface::space(Gamut::DisplayP3, true).is_hdr());
    }

    /// The options the window opens with on Metal.
    fn window() -> eframe::NativeOptions {
        surface::options(eframe::NativeOptions::default(), eframe::Renderer::Wgpu)
    }

    /// The options to the painter eframe draws the window with, to the layer the system shows: what
    /// `vendor/egui-wgpu` adds is used here, so an upgrade that loses it fails.
    #[test]
    fn the_windows_layer_is_float_display_p3_and_extended_only_for_a_lamp() {
        let options = window();
        let renderer = egui_wgpu::RendererOptions { dithering: options.dithering, ..Default::default() };
        let id = egui::ViewportId::ROOT;
        let wait = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
        let (mut painter, layer) = wait.block_on(async {
            let mut painter = egui_wgpu::winit::Painter::new(egui::Context::default(), options.wgpu_options, false, renderer).await;
            let layer = painter.set_offscreen(id, [SIDE; 2]).await.expect("a layer");
            (painter, layer)
        });
        assert_eq!(painter.render_state().expect("started").target_format, TextureFormat::Rgba16Float);
        assert_eq!((layer.space().as_deref(), layer.extended()), (Some("kCGColorSpaceDisplayP3"), false), "as it opens");

        for (gamut, extended, name) in [
            (Gamut::DisplayP3, true, "kCGColorSpaceExtendedDisplayP3"),
            (Gamut::DisplayP3, false, "kCGColorSpaceDisplayP3"),
            (Gamut::Srgb, true, "kCGColorSpaceExtendedSRGB"),
            (Gamut::Srgb, false, "kCGColorSpaceSRGB"),
        ] {
            // As eframe does: the app's frame carries the setting, and the painter takes it.
            let mut frame = eframe::Frame::_new_kittest();
            frame.wgpu_surface_config = Some(painter.surface_config());
            surface::set(&mut frame, gamut, extended);
            painter.set_surface_config(frame.wgpu_surface_config().expect("set"));
            let side = std::num::NonZeroU32::new(SIDE).expect("not zero");
            painter.on_window_resized(id, side, side);
            assert_eq!((layer.space().as_deref(), layer.extended()), (Some(name), extended), "{gamut:?}");
        }
    }

    #[test]
    fn metal_starts_whatever_the_environment_names_and_opengl_keeps_its_own_settings() {
        let egui_wgpu::WgpuSetup::CreateNew(setup) = window().wgpu_options.wgpu_setup else { panic!("a setup of our own") };
        assert_eq!(setup.instance_descriptor.backends, wgpu::Backends::METAL);
        assert_eq!(surface::ROUTES, [eframe::Renderer::Wgpu, eframe::Renderer::Glow]);
        let plain = surface::options(eframe::NativeOptions::default(), eframe::Renderer::Glow);
        assert_eq!((plain.renderer, plain.dithering), (eframe::Renderer::Glow, true), "8 bits a channel need it");
    }

    fn state(format: TextureFormat) -> RenderState {
        // The window's own on the float surface. The 8-bit one is compared without its noise.
        let dithering = format == TextureFormat::Rgba16Float && window().dithering;
        let options = egui_wgpu::RendererOptions { dithering, ..Default::default() };
        let mut state = egui_kittest::wgpu::create_render_state(egui_kittest::wgpu::default_wgpu_setup(), options);
        *state.renderer.write() = egui_wgpu::Renderer::new(&state.device, format, options);
        state.target_format = format;
        state
    }

    fn half(bits: u16) -> f32 {
        let (sign, exponent, fraction) = (if bits >> 15 == 1 { -1.0 } else { 1.0 }, i32::from((bits >> 10) & 31), f32::from(bits & 1023) / 1024.0);
        sign * if exponent == 0 { fraction * 2_f32.powi(-14) } else { (1.0 + fraction) * 2_f32.powi(exponent - 15) }
    }

    /// The red, green and blue `draw` leaves in a texture of `state`'s format, row by row.
    fn paint(state: &RenderState, draw: impl Fn(&Painter)) -> Vec<[f32; 3]> {
        let ctx = egui::Context::default();
        let screen_rect = Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::splat(SIDE as f32)));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect, ..Default::default() }, |ui| draw(ui.painter()));
        let jobs = ctx.tessellate(std::mem::take(&mut out.shapes), 1.0);
        let (device, queue) = (&state.device, &state.queue);
        let mut renderer = state.renderer.write();
        for (id, deltas) in out.textures_delta.set.drain() {
            for delta in deltas {
                renderer.update_texture(device, queue, id, &delta);
            }
        }
        out.textures_delta.clear();
        let size = wgpu::Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: 1 };
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: state.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&Default::default());
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: [SIDE; 2], pixels_per_point: 1.0 };
        let mut encoder = device.create_command_encoder(&Default::default());
        renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        let color = wgpu::RenderPassColorAttachment {
            view: &view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color)], ..Default::default() }).forget_lifetime();
        renderer.render(&mut pass, &jobs, &screen);
        drop(pass);
        let each = if state.target_format == TextureFormat::Rgba16Float { 8 } else { 4 };
        let row = SIDE * each;
        let usage = wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: u64::from(row * SIDE), usage, mapped_at_creation: false });
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        encoder.copy_texture_to_buffer(target.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout }, size);
        queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("mapped"));
        device.poll(wgpu::PollType::wait_indefinitely()).expect("drawn");
        let bytes = buffer.slice(..).get_mapped_range().expect("mapped").to_vec();
        bytes
            .chunks(each as usize)
            .map(|p| std::array::from_fn(|i| if each == 8 { half(u16::from_le_bytes([p[2 * i], p[2 * i + 1]])) } else { f32::from(p[i]) / 255.0 }))
            .collect()
    }

    fn at(pixels: &[[f32; 3]], x: u32, y: u32) -> [f32; 3] {
        pixels[(y * SIDE + x) as usize]
    }

    #[test]
    fn the_apps_colours_and_their_blending_are_the_same_on_the_float_surface() {
        let draw = |p: &Painter| {
            let colours = [widgets::KORG_ORANGE, widgets::LED_RED, widgets::LED_GREEN, widgets::LED_AMBER, widgets::VFD_CYAN, widgets::SILKSCREEN, widgets::APP_BG, widgets::WARN_ORANGE];
            for (i, c) in colours.into_iter().enumerate() {
                p.rect_filled(egui::Rect::from_min_size(Pos2::new(8.0 * i as f32, 0.0), Vec2::new(8.0, 64.0)), 0.0, c);
            }
            p.circle_filled(Pos2::new(20.0, 40.0), 12.3, Color32::from_rgba_unmultiplied(240, 60, 30, 90));
            p.text(Pos2::new(4.0, 6.0), egui::Align2::LEFT_TOP, "PS-3300", egui::FontId::proportional(14.0), widgets::SILK_DIM);
        };
        let (before, now) = (paint(&state(TextureFormat::Rgba8Unorm), draw), paint(&state(TextureFormat::Rgba16Float), draw));
        assert_eq!(at(&before, 4, 60).map(|v| (v * 255.0).round() as u8), [218, 96, 38], "KORG_ORANGE is drawn");
        for (a, b) in before.iter().zip(&now) {
            for c in 0..3 {
                assert!((a[c] - b[c]).abs() * 255.0 <= 1.0, "{a:?} became {b:?}");
            }
        }
    }

    #[test]
    fn stacked_glows_are_smooth_on_the_float_surface() {
        let pixels = paint(&state(TextureFormat::Rgba16Float), |p| {
            for _ in 0..20 {
                p.circle_filled(Pos2::new(32.0, 32.0), 28.0, Color32::from_rgba_unmultiplied(255, 60, 20, 4));
            }
        });
        let middle: Vec<f32> = (24..40).flat_map(|y| (24..40).map(move |x| (x, y))).map(|(x, y)| at(&pixels, x, y)[0]).collect();
        let (least, most) = middle.iter().fold((f32::MAX, f32::MIN), |(l, m), &v| (l.min(v), m.max(v)));
        assert!(least > 0.1, "the glow is there: {least}");
        assert!((most - least) * 255.0 < 0.1, "grain of {} of 255", (most - least) * 255.0);
    }

    fn lit(state: &RenderState, headroom: f32) -> Glass {
        Glass { gamut: Gamut::DisplayP3, headroom, lamp: (surface::register(state), surface::TEXEL_VALUE) }
    }

    #[test]
    fn a_lamp_leaves_its_light_in_the_float_surface_and_stops_at_the_ceiling() {
        let state = state(TextureFormat::Rgba16Float);
        let orange = P3::new(255, 60, 20);
        // The level asked for, the display's headroom, and the light that may leave.
        for (level, headroom, light) in [(1.0, 4.0, 1.0), (1.5, 4.0, 1.5), (2.0, 4.0, CEILING), (9.0, 16.0, CEILING), (2.0, 1.2, 1.2), (2.0, 0.0, 1.0)] {
            let glass = lit(&state, headroom);
            let pixels = paint(&state, |p| {
                glass.disc(p, Pos2::new(32.0, 32.0), 12.0, orange, level);
                glass.ribbon(p, &[Pos2::new(4.0, 8.0), Pos2::new(60.0, 8.0)], 6.0, orange, level);
            });
            for (x, y) in [(32, 32), (30, 8)] {
                let got = at(&pixels, x, y);
                for (got, v) in got.into_iter().zip([orange.r, orange.g, orange.b]) {
                    let want = encode(light * decode(f32::from(v) / 255.0));
                    assert!((got - want).abs() < 0.004, "level {level} headroom {headroom} at {x},{y}: {got} for {want}");
                }
            }
            assert_eq!(at(&pixels, 60, 60), [0.0; 3], "nothing outside the lamp");
        }
    }

    #[test]
    fn lamps_laid_over_each_other_and_over_white_stay_under_the_ceiling() {
        let state = state(TextureFormat::Rgba16Float);
        let (glass, white) = (lit(&state, 16.0), P3::new(255, 255, 255));
        let pixels = paint(&state, |p| {
            p.rect_filled(egui::Rect::from_min_size(Pos2::ZERO, Vec2::splat(64.0)), 0.0, Color32::WHITE);
            for i in 0..6 {
                let center = Pos2::new(26.0 + 2.0 * i as f32, 32.0);
                glass.halo(p, center, (6.0, 28.0), white, 5.0, 0.9);
                glass.disc(p, center, 8.0, white, 5.0);
            }
        });
        let most = pixels.iter().flatten().fold(0.0_f32, |m, &v| m.max(v));
        assert!(most > encode(1.9), "the lamps are lit: {most}");
        assert!(most <= encode(CEILING) + 0.004, "{most} is over {}", encode(CEILING));
        assert!(encode(CEILING) <= surface::TEXEL_VALUE);
    }

    #[test]
    fn a_lamp_without_a_texel_is_the_plain_colour() {
        let state = state(TextureFormat::Rgba8Unorm);
        let pixels = paint(&state, |p| Glass::default().disc(p, Pos2::new(32.0, 32.0), 12.0, P3::new(255, 60, 20), 2.0));
        let [r, g, b] = at(&pixels, 32, 32).map(|v| (v * 255.0).round() as u8);
        assert_eq!(Color32::from_rgb(r, g, b), Glass::default().p3(P3::new(255, 60, 20)));
    }
}
