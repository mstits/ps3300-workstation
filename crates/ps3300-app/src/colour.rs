//! The window's colour: which gamut it shows, how far above white it can go now, and drawing in both.
//!
//! On macOS the window is a float Metal surface read as Display P3. OpenGL gave the display its
//! numbers with no conversion, so on a P3 display every `Color32` was already seen with P3
//! primaries. The surface now says so, and on the Mac's own panel each colour keeps its look. On a
//! display without P3 the same numbers are read as sRGB.
//!
//! On a monitor whose profile is neither, the app's colours move: macOS now converts them to that
//! profile, where OpenGL left them as the monitor happened to show them. That is on purpose. A
//! colour outside sRGB can only be shown right on such a monitor by converting it, and the surface
//! has one space for every colour in the window.
//!
//! Elsewhere, and where Metal cannot start ([`open`]), the window is on OpenGL and taken as sRGB.
//!
//! A colour named with [`P3`] is right on both: its own numbers in a P3 window, and the same
//! colour cut off at the edge of sRGB otherwise.
//!
//! [`Glass::disc`], [`Glass::halo`] and [`Glass::ribbon`] can shine above white. `Color32` stops at
//! white, so their meshes take their colour from one float texel above it. Each is laid over what
//! is below and never added to it, so overlapping lamps cannot pass [`CEILING`]. The display's
//! extended range is on only while a lamp uses it ([`Extended`]).

use std::time::Duration;

use eframe::egui::{self, Color32, Id, Mesh, Painter, Pos2, TextureId, Vec2, epaint};

/// The most light a lamp gives, as a multiple of white.
pub const CEILING: f32 = 2.0;

/// The width of a lamp's soft edge, in points.
const FEATHER: f32 = 1.0;

/// The gamut a `Color32` is read in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gamut {
    Srgb,
    DisplayP3,
}

/// A colour in Display P3, encoded as sRGB is: `P3::new(255, 0, 0)` is the reddest red the
/// display has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct P3 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl P3 {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Its light in `gamut`, each channel 0 to 1.
    fn light(self, gamut: Gamut) -> [f32; 3] {
        let p3 = [self.r, self.g, self.b].map(|v| decode(f32::from(v) / 255.0));
        match gamut {
            Gamut::DisplayP3 => p3,
            // Cut off at the edge of sRGB. Moving toward grey instead kept the hue better (0.8
            // degrees off against 2.2) but landed further away (0.030 against 0.023 in OKLab, both
            // means over a grid of P3 colours).
            Gamut::Srgb => P3_TO_SRGB.map(|[r, g, b]| (r * p3[0] + g * p3[1] + b * p3[2]).clamp(0.0, 1.0)),
        }
    }
}

/// Display P3 light to sRGB light. Both have the white D65; the test derives it from the published
/// primaries.
const P3_TO_SRGB: [[f32; 3]; 3] = [[1.224_940_2, -0.224_940_2, 0.0], [-0.042_056_955, 1.042_056_9, 0.0], [-0.019_637_555, -0.078_636_04, 1.098_273_6]];

/// Light from an encoded value. Display P3 uses the sRGB curve.
fn decode(v: f32) -> f32 {
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// The encoded value of light, which goes on above white as the display's extended spaces read it.
fn encode(l: f32) -> f32 {
    if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 }
}

/// What the window's glass can show now. A page takes it once a pass with [`Glass::of`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glass {
    /// The gamut the window's colours are read in.
    pub gamut: Gamut,
    /// The most light the display gives now, as a multiple of white. It moves with the screen's
    /// brightness, and rises over the first moments after a lamp asks for more than white. 1 where
    /// the window has no extended range.
    pub headroom: f32,
    /// The lamps' texel and its encoded value.
    lamp: (TextureId, f32),
}

impl Default for Glass {
    /// A plain sRGB window: a test's, or one on another system.
    fn default() -> Self {
        Self { gamut: Gamut::Srgb, headroom: 1.0, lamp: (TextureId::default(), 1.0) }
    }
}

/// What a pass drew, taken at its end: a lamp above white, and anything that moves.
#[derive(Clone, Copy, Debug, Default)]
struct Drawn {
    lit: bool,
    moving: bool,
}

impl Drawn {
    fn note(ctx: &egui::Context, note: impl FnOnce(&mut Self)) {
        ctx.data_mut(|d| note(d.get_temp_mut_or_default(Id::NULL)));
    }
}

impl Glass {
    pub fn of(ctx: &egui::Context) -> Self {
        ctx.data(|d| d.get_temp(Id::NULL)).unwrap_or_default()
    }

    /// `c` as a colour for any egui shape, text or stroke in this window.
    pub fn p3(&self, c: P3) -> Color32 {
        let [r, g, b] = c.light(self.gamut).map(|l| (encode(l) * 255.0).round() as u8);
        Color32::from_rgb(r, g, b)
    }

    /// The light a lamp asked for `level` gives: no more than [`CEILING`] or the display's
    /// headroom.
    fn level(&self, level: f32) -> f32 {
        level.clamp(0.0, CEILING.min(self.headroom.max(1.0)))
    }

    /// The vertex colour that brings the lamps' texel to `c` at `level` times its light.
    fn tint(&self, c: P3, level: f32) -> Color32 {
        let level = self.level(level);
        let [r, g, b] = c.light(self.gamut).map(|l| (encode(level * l) / self.lamp.1 * 255.0).round().min(255.0) as u8);
        Color32::from_rgb(r, g, b)
    }

    /// Whether lamps drawn from this glass can pass white at all.
    fn has_lamps(&self) -> bool {
        self.lamp.1 > 1.0
    }

    /// A filled disc. `level` is its light as a multiple of the plain colour's: 1 is the colour
    /// [`Glass::p3`] gives, 2 is [`CEILING`].
    pub fn disc(&self, painter: &Painter, center: Pos2, radius: f32, c: P3, level: f32) {
        let half = (0.5 * FEATHER).min(radius);
        self.rings(painter, center, &[(0.0, 1.0), (radius - half, 1.0), (radius + half, 0.0)], c, level);
    }

    /// Light falling off from `inner` to nothing at `outer`. `strength`, 0 to 1, is how much of
    /// what lies below it hides at `inner`. Draw it before the lamp it belongs to.
    pub fn halo(&self, painter: &Painter, center: Pos2, (inner, outer): (f32, f32), c: P3, level: f32, strength: f32) {
        const STEPS: u8 = 12;
        let mut rings = vec![(0.0, strength)];
        rings.extend((0..=STEPS).map(|i| {
            let t = f32::from(i) / f32::from(STEPS);
            (inner + (outer - inner) * t, strength * (1.0 - t).powi(3))
        }));
        self.rings(painter, center, &rings, c, level);
    }

    /// Rings round `center`, each a radius and how much it covers, and the disc within the first.
    fn rings(&self, painter: &Painter, center: Pos2, rings: &[(f32, f32)], c: P3, level: f32) {
        let outer = rings.last().map_or(0.0, |r| r.0);
        // Close enough that the outline's flats stay under a tenth of a point.
        let around = ((outer.max(1.0) * 5.0).sqrt() * 3.2).ceil().clamp(16.0, 256.0) as u32;
        let tint = self.tint(c, level);
        let mut mesh = self.mesh();
        for &(radius, cover) in rings {
            for i in 0..around {
                let at = center + radius * Vec2::angled(std::f32::consts::TAU * i as f32 / around as f32);
                self.vertex(&mut mesh, at, tint, cover);
            }
        }
        for ring in 1..rings.len() as u32 {
            for i in 0..around {
                let (a, b) = ((ring - 1) * around + i, (ring - 1) * around + (i + 1) % around);
                mesh.add_triangle(a, b, a + around);
                mesh.add_triangle(b, b + around, a + around);
            }
        }
        self.show(painter, mesh, level);
    }

    /// A line `width` wide through `points`, for an arc, a needle or a trace.
    pub fn ribbon(&self, painter: &Painter, points: &[Pos2], width: f32, c: P3, level: f32) {
        if points.len() < 2 {
            return;
        }
        let (tint, half) = (self.tint(c, level), 0.5 * FEATHER.min(width));
        let edges = [(0.5 * width + half, 0.0), (0.5 * width - half, 1.0), (half - 0.5 * width, 1.0), (-0.5 * width - half, 0.0)];
        let mut mesh = self.mesh();
        for (i, &at) in points.iter().enumerate() {
            let along = |a: Pos2, b: Pos2| (b - a).normalized();
            let before = if i > 0 { along(points[i - 1], at) } else { Vec2::ZERO };
            let after = points.get(i + 1).map_or(Vec2::ZERO, |&next| along(at, next));
            let across = (before + after).normalized().rot90();
            for (off, cover) in edges {
                self.vertex(&mut mesh, at + off * across, tint, cover);
            }
        }
        for i in 0..points.len() as u32 - 1 {
            for e in 0..3 {
                let a = 4 * i + e;
                mesh.add_triangle(a, a + 1, a + 4);
                mesh.add_triangle(a + 1, a + 5, a + 4);
            }
        }
        self.show(painter, mesh, level);
    }

    fn mesh(&self) -> Mesh {
        Mesh::with_texture(self.lamp.0)
    }

    /// The corner of egui's own texture is white, and the lamps' texture is one texel.
    fn vertex(&self, mesh: &mut Mesh, pos: Pos2, tint: Color32, cover: f32) {
        mesh.vertices.push(epaint::Vertex { pos, uv: epaint::WHITE_UV, color: tint.gamma_multiply(cover.clamp(0.0, 1.0)) });
    }

    fn show(&self, painter: &Painter, mesh: Mesh, level: f32) {
        if level > 1.0 && self.has_lamps() {
            Drawn::note(painter.ctx(), |d| d.lit = true);
        }
        painter.add(mesh);
    }
}

/// Ask for the next frame while something moves: the display's own rate, up to 120 Hz. A page at
/// rest does not call it. A window that is covered is not held back by the display, so when passes
/// come faster than any display it is held back here. Lamps shine above white for as long as a page
/// calls this, and [`Extended::REST`] seconds more.
pub fn animate(ctx: &egui::Context) {
    Drawn::note(ctx, |d| d.moving = true);
    let (visible, since) = ctx.input(|i| (i.viewport().visible(), i.unstable_dt));
    match next_frame(visible, since) {
        Duration::ZERO => ctx.request_repaint(),
        wait => ctx.request_repaint_after(wait),
    }
}

fn next_frame(visible: Option<bool>, since_last: f32) -> Duration {
    if visible == Some(false) {
        Duration::from_millis(250)
    } else if since_last < 0.004 {
        Duration::from_millis(16)
    } else {
        Duration::ZERO
    }
}

/// Whether the display's extended range is on. It costs power, so it goes off [`Extended::HOLD`]
/// seconds after the last lamp above white. A lamp left lit on a page where nothing moves sinks to
/// white and lets it go off too, until something moves again.
#[derive(Debug, Default)]
struct Extended {
    /// When it came on and when a lamp last used it, in seconds.
    on: Option<(f64, f64)>,
    /// When something last moved, or the lamps were last lit from dark.
    moved: f64,
    /// Whether the last pass drew a lamp above white.
    lit: bool,
}

impl Extended {
    const HOLD: f64 = 2.0;
    /// The display raises its headroom over the first moments, and a lamp follows it.
    const RISE: f64 = 2.0;
    /// How long lamps on a page at rest shine above white, and how long they then take to sink.
    const REST: f64 = 10.0;
    const SINK: f64 = 1.0;

    /// The most light a lamp may give at `now`, as a multiple of white.
    fn most(&self, now: f64) -> f32 {
        let sunk = if self.lit { ((now - self.moved - Self::REST) / Self::SINK).clamp(0.0, 1.0) as f32 } else { 0.0 };
        CEILING + (1.0 - CEILING) * sunk
    }

    /// The end of a pass at `now`. Returns when to draw again, and nothing once there is nothing to
    /// change.
    fn pass(&mut self, drawn: Drawn, now: f64) -> Option<Duration> {
        if drawn.moving || !self.lit {
            self.moved = now;
        }
        self.lit = drawn.lit;
        let (since, last) = self.on.unwrap_or((now, now));
        if drawn.lit {
            let rest = self.moved + Self::REST - now;
            if rest + Self::SINK <= 0.0 {
                self.on = None;
                return None;
            }
            self.on = Some((since, now));
            let step = if rest <= 0.0 {
                0.016
            } else if now - since < Self::RISE {
                0.05
            } else {
                rest
            };
            return Some(Duration::from_secs_f64(step));
        }
        self.on?;
        let left = last + Self::HOLD - now;
        if left <= 0.0 {
            self.on = None;
            return None;
        }
        Some(Duration::from_secs_f64(left))
    }
}

/// The app with the window's colour kept: what the glass can show is read before its pass, and the
/// surface set after it, before that pass is painted. Every other call goes to the app as it is.
pub struct InColour<A> {
    app: A,
    extended: Extended,
    lamp: Option<TextureId>,
    told: Option<Gamut>,
}

impl<A> InColour<A> {
    pub fn new(cc: &eframe::CreationContext<'_>, app: A) -> Self {
        Self { app, extended: Extended::default(), lamp: surface::lamp(cc), told: None }
    }

    fn look(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let (gamut, headroom) = surface::display(frame);
        if self.told.replace(gamut) != Some(gamut) {
            tracing::info!("window colour: {gamut:?}, lamps above white: {}, headroom now {headroom:.2}", if self.lamp.is_some() { "yes" } else { "no" });
        }
        let glass = match self.lamp {
            Some(id) => Glass { gamut, headroom: headroom.min(self.extended.most(ctx.input(|i| i.time))), lamp: (id, surface::TEXEL_VALUE) },
            None => Glass { gamut, ..Default::default() },
        };
        ctx.data_mut(|d| d.insert_temp(Id::NULL, glass));
    }

    fn set(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let drawn = ctx.data_mut(|d| d.remove_temp::<Drawn>(Id::NULL)).unwrap_or_default();
        if let Some(wait) = self.extended.pass(drawn, ctx.input(|i| i.time)) {
            ctx.request_repaint_after(wait);
        }
        surface::set(frame, Glass::of(ctx).gamut, self.extended.on.is_some());
    }
}

impl<A: eframe::App> eframe::App for InColour<A> {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.look(&ctx, frame);
        self.app.ui(ui, frame);
        self.set(&ctx, frame);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }

    fn auto_save_interval(&self) -> Duration {
        self.app.auto_save_interval()
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.app.clear_color(visuals)
    }

    fn persist_egui_memory(&self) -> bool {
        self.app.persist_egui_memory()
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw_input);
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        self.app.output_hook(ctx, output);
    }
}

/// Open the window `name` on `start` and run it until it closes. `options` gives its title and
/// sizes, and `app` makes what it shows. On macOS it opens on Metal, or on OpenGL where Metal cannot
/// start: with the app's old colours and no lamps above white, but open.
pub fn open<T, A: eframe::App + 'static>(
    name: &str,
    start: T,
    options: impl Fn(&T) -> eframe::NativeOptions,
    app: impl FnOnce(T, &eframe::CreationContext<'_>) -> A,
) -> eframe::Result {
    first_that_opens(surface::ROUTES, (start, app), |route, waiting| {
        let options = waiting.as_ref().map_or_else(Default::default, |(start, _)| options(start));
        let create: eframe::AppCreator<'_> = Box::new(|cc| match waiting.take() {
            Some((start, app)) => Ok(Box::new(app(start, cc))),
            None => Err("the window's app was made before".into()),
        });
        eframe::run_native(name, surface::options(options, route), create)
    })
}

/// Run `start` on the first of `routes` that opens. eframe makes the app only once the window's
/// graphics are up, so a route that fails with `start` still there never showed anything, and the
/// next can have it. A failure after that ends the run.
fn first_that_opens<T>(routes: &[eframe::Renderer], start: T, mut run: impl FnMut(eframe::Renderer, &mut Option<T>) -> eframe::Result) -> eframe::Result {
    let mut waiting = Some(start);
    let mut result = Ok(());
    for &route in routes {
        result = run(route, &mut waiting);
        match &result {
            Err(e) if waiting.is_some() => tracing::warn!("the window did not open on {route}: {e}"),
            _ => break,
        }
    }
    result
}

#[cfg(target_os = "macos")]
mod surface {
    use eframe::egui::TextureId;
    use eframe::Renderer;
    use eframe::egui_wgpu::{RenderState, WgpuSetup, wgpu};
    use objc2_app_kit::{NSApplication, NSDisplayGamut};
    use wgpu::{SurfaceColorSpace as Space, TextureFormat};

    use super::Gamut;

    /// The texel lamps are drawn from: over [`super::CEILING`] as an encoded value, and exact in a
    /// half float.
    pub const TEXEL_VALUE: f32 = 1.375;
    /// [`TEXEL_VALUE`] three times and 1, as half floats.
    const TEXEL_BITS: [u16; 4] = [0x3D80, 0x3D80, 0x3D80, 0x3C00];

    /// What to draw the window with, best first.
    pub const ROUTES: &[Renderer] = &[Renderer::Wgpu, Renderer::Glow];

    pub fn options(mut options: eframe::NativeOptions, route: Renderer) -> eframe::NativeOptions {
        options.renderer = route;
        if route == Renderer::Wgpu {
            options.wgpu_options.target_format = Some(TextureFormat::Rgba16Float);
            options.wgpu_options.surface.color_space = Space::DisplayP3;
            // It hides the steps of an 8-bit surface. A half float has none to hide, and the noise
            // is the same for every layer, so stacked glows add it up.
            options.dithering = false;
            // Metal whatever WGPU_BACKEND says, so a stray variable cannot keep it from starting.
            if let WgpuSetup::CreateNew(new) = &mut options.wgpu_options.wgpu_setup {
                new.instance_descriptor.backends = wgpu::Backends::METAL;
            }
        }
        options
    }

    /// The space a surface is read in. With the extended range off the display keeps its normal
    /// backlight.
    pub fn space(gamut: Gamut, extended: bool) -> Space {
        match (gamut, extended) {
            (Gamut::DisplayP3, false) => Space::DisplayP3,
            (Gamut::DisplayP3, true) => Space::ExtendedDisplayP3,
            (Gamut::Srgb, false) => Space::Srgb,
            (Gamut::Srgb, true) => Space::ExtendedSrgb,
        }
    }

    /// Cheap to call each pass: the surface is set up again only when this changes.
    pub fn set(frame: &mut eframe::Frame, gamut: Gamut, extended: bool) {
        if let Some(mut config) = frame.wgpu_surface_config() {
            config.color_space = space(gamut, extended);
            frame.set_wgpu_surface_config(config);
        }
    }

    /// The lamps' texel, where the surface can hold what is drawn from it.
    pub fn lamp(cc: &eframe::CreationContext<'_>) -> Option<TextureId> {
        let state = cc.wgpu_render_state.as_ref()?;
        if state.target_format != TextureFormat::Rgba16Float {
            tracing::warn!("no lamps above white: the window's surface is {:?}", state.target_format);
            return None;
        }
        Some(register(state))
    }

    pub fn register(state: &RenderState) -> TextureId {
        let size = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
        let texture = state.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("lamp"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let bytes: Vec<u8> = TEXEL_BITS.iter().flat_map(|v| v.to_le_bytes()).collect();
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(8), rows_per_image: None };
        state.queue.write_texture(texture.as_image_copy(), &bytes, layout, size);
        state.renderer.write().register_native_texture(&state.device, &texture.create_view(&Default::default()), wgpu::FilterMode::Nearest)
    }

    /// The gamut and the headroom of the display the window is on. A window on OpenGL has neither.
    pub fn display(frame: &eframe::Frame) -> (Gamut, f32) {
        let plain = (Gamut::Srgb, 1.0);
        let (Some(_), Some(main)) = (frame.wgpu_surface_config(), objc2::MainThreadMarker::new()) else { return plain };
        // A file dialog is a window too, and it cannot be the main one.
        let screen = NSApplication::sharedApplication(main).windows().iter().find(|w| w.canBecomeMainWindow()).and_then(|w| w.screen());
        // On no screen, as before it is first shown, it keeps the space `options` opened it in.
        let Some(screen) = screen else { return (Gamut::DisplayP3, 1.0) };
        let gamut = if screen.canRepresentDisplayGamut(NSDisplayGamut::P3) { Gamut::DisplayP3 } else { Gamut::Srgb };
        (gamut, screen.maximumExtendedDynamicRangeColorComponentValue() as f32)
    }
}

#[cfg(not(target_os = "macos"))]
mod surface {
    use super::Gamut;

    pub const TEXEL_VALUE: f32 = 1.0;
    pub const ROUTES: &[eframe::Renderer] = &[eframe::Renderer::Glow];

    pub fn options(mut options: eframe::NativeOptions, route: eframe::Renderer) -> eframe::NativeOptions {
        options.renderer = route;
        options
    }

    pub fn set(_frame: &mut eframe::Frame, _gamut: Gamut, _extended: bool) {}

    pub fn lamp(_cc: &eframe::CreationContext<'_>) -> Option<eframe::egui::TextureId> {
        None
    }

    pub fn display(_frame: &eframe::Frame) -> (Gamut, f32) {
        (Gamut::Srgb, 1.0)
    }
}

#[cfg(test)]
mod tests;
