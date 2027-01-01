//! Small painted widgets for the toolbar and shared knob handling: the
//! program display, status LEDs, the program's own mark, the info mark on a view, and
//! how every knob on the front panel moves and shows its value.

use eframe::egui::{self, Align2, Color32, FontId, Id, Key, LayerId, Order, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo};

pub const SILKSCREEN: Color32 = Color32::from_rgb(224, 219, 205);
pub const SILK_DIM: Color32 = Color32::from_rgb(165, 160, 148);
/// Field labels in the toolbar: brighter than egui's weak text, so they do
/// not read as disabled.
pub const SILK_SOFT: Color32 = Color32::from_rgb(190, 190, 184);
pub const KORG_ORANGE: Color32 = Color32::from_rgb(218, 96, 38);
pub const LED_RED: Color32 = Color32::from_rgb(255, 48, 36);
pub const LED_GREEN: Color32 = Color32::from_rgb(60, 220, 90);
pub const LED_AMBER: Color32 = Color32::from_rgb(240, 170, 40);
pub const VFD_CYAN: Color32 = Color32::from_rgb(110, 236, 214);
pub const VFD_BG: Color32 = Color32::from_rgb(8, 14, 14);
/// Window background round the instrument.
pub const APP_BG: Color32 = Color32::from_rgb(14, 14, 16);
/// Speaker saver notices and steps the user still has to do by hand.
pub const WARN_ORANGE: Color32 = Color32::from_rgb(255, 150, 60);
/// Anything an agent is doing to the synth. Yellower than KORG_ORANGE, which
/// marks the control under the pointer.
pub const AGENT_AMBER: Color32 = Color32::from_rgb(255, 190, 40);
/// The elapsed part of a progress bar drawn on `AGENT_AMBER`.
pub const AGENT_AMBER_DEEP: Color32 = Color32::from_rgb(214, 140, 10);

/// A value change reported by a control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetEdit {
    pub value: u8,
    /// True for clicks, steps and resets (one undo step each); false while dragging.
    pub discrete: bool,
}

/// Scroll points per CC step under the pointer, and with Shift. egui counts one mouse-wheel notch
/// as 40 points on the desktop (`InputOptions::line_scroll_speed`), so a notch moves a knob 10
/// steps, or 2 with Shift; a trackpad's small steps add up the same way.
const WHEEL_POINTS_PER_STEP: f32 = 4.0;
const WHEEL_POINTS_PER_STEP_FINE: f32 = 20.0;
/// CC steps one arrow key press moves the knob under the pointer, and with Shift.
const ARROW_STEP: i16 = 8;
const ARROW_STEP_FINE: i16 = 1;
/// How long a knob keeps showing its value after a wheel turn or an arrow key, seconds.
const READOUT_HOLD_S: f64 = 0.8;
/// The value tag's text size, points: readable at the minimum window, where a knob is about
/// 10 points across.
const READOUT_PX: f32 = 13.0;

/// How a knob moves: a vertical drag with float accumulation (Shift drags fine), the scroll
/// wheel and the arrow keys while the pointer is over it (Shift for fine steps), and a
/// double-click to reset. A drag and the wheel are one gesture; an arrow key press and a reset
/// are one undo step each.
pub fn handle_drag(ui: &Ui, response: &egui::Response, value: u8, default_val: u8) -> Option<WidgetEdit> {
    let drag_id = response.id.with("acc");
    if response.double_clicked() {
        ui.data_mut(|d| d.insert_temp(drag_id, f32::from(default_val)));
        return (value != default_val).then_some(WidgetEdit { value: default_val, discrete: true });
    }
    if response.drag_started() {
        ui.data_mut(|d| d.insert_temp(drag_id, f32::from(value)));
    }
    if response.dragged() {
        let speed = if ui.input(|i| i.modifiers.shift) { 0.12 } else { 0.55 };
        let mut acc = ui.data_mut(|d| d.get_temp::<f32>(drag_id)).unwrap_or(f32::from(value));
        acc = (acc - response.drag_delta().y * speed).clamp(0.0, 127.0);
        ui.data_mut(|d| d.insert_temp(drag_id, acc));
        let next = acc.round() as u8;
        if next != value {
            return Some(WidgetEdit { value: next, discrete: false });
        }
        return None;
    }
    if response.hovered() {
        return wheel_or_arrows(ui, response, value);
    }
    None
}

/// The wheel and the arrow keys on the knob under the pointer. The arrows are left to a text
/// field that has the keyboard.
fn wheel_or_arrows(ui: &Ui, response: &egui::Response, value: u8) -> Option<WidgetEdit> {
    let (scroll, shift, up, down) = ui.input(|i| {
        // Shift turns the wheel sideways on some systems; either way counts.
        let d = i.smooth_scroll_delta;
        (d.x + d.y, i.modifiers.shift, i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown))
    });
    let typing = ui.ctx().egui_wants_keyboard_input();
    let (steps, discrete) = if scroll != 0.0 {
        let wheel_id = response.id.with("wheel");
        let per = if shift { WHEEL_POINTS_PER_STEP_FINE } else { WHEEL_POINTS_PER_STEP };
        let acc = ui.data_mut(|d| d.get_temp::<f32>(wheel_id)).unwrap_or(0.0) + scroll / per;
        let whole = acc.trunc();
        ui.data_mut(|d| d.insert_temp(wheel_id, acc - whole));
        (whole as i16, false)
    } else if !typing && (up || down) {
        let step = if shift { ARROW_STEP_FINE } else { ARROW_STEP };
        (if up { step } else { -step }, true)
    } else {
        return None;
    };
    if steps == 0 {
        return None;
    }
    let now = ui.input(|i| i.time);
    ui.data_mut(|d| d.insert_temp(response.id.with("readout"), now));
    let next = (i16::from(value) + steps).clamp(0, 127) as u8;
    (next != value).then_some(WidgetEdit { value: next, discrete })
}

/// Whether a knob shows its value now: while it is dragged, and for a moment after the wheel or
/// an arrow key moved it.
pub fn showing_value(ui: &Ui, response: &egui::Response) -> bool {
    if response.dragged() {
        return true;
    }
    let now = ui.input(|i| i.time);
    ui.data(|d| d.get_temp::<f64>(response.id.with("readout"))).is_some_and(|at| now - at < READOUT_HOLD_S)
}

/// A knob's value in a tag just above `anchor` (the top of the knob), on the tooltip layer so
/// the cords and the other units do not cover it, and kept inside the window.
pub fn value_tag(ui: &Ui, anchor: Pos2, text: &str) {
    let painter = ui.ctx().layer_painter(LayerId::new(Order::Tooltip, Id::unique("knob-value-tag")));
    let galley = painter.layout_no_wrap(text.to_string(), FontId::monospace(READOUT_PX), SILKSCREEN);
    let size = galley.size() + Vec2::new(12.0, 6.0);
    let screen = ui.ctx().content_rect();
    let mut rect = Rect::from_center_size(Pos2::new(anchor.x, anchor.y - 4.0 - size.y / 2.0), size);
    rect = rect.translate(Vec2::new((screen.left() + 2.0 - rect.left()).max(0.0) + (screen.right() - 2.0 - rect.right()).min(0.0), (screen.top() + 2.0 - rect.top()).max(0.0)));
    painter.rect_filled(rect, 3.0, VFD_BG);
    painter.rect_stroke(rect, 3.0, Stroke::new(1.0, KORG_ORANGE), StrokeKind::Inside);
    painter.galley(rect.min + Vec2::new(6.0, 3.0), galley, SILKSCREEN);
}

/// The info mark's size, and the room `titled` keeps for it in a window's title.
const INFO_MARK: f32 = 14.0;

/// A window title with room for an info mark after the text, which the window's content draws
/// with `window_title_info`.
pub fn titled(title: &str) -> egui::Atoms<'_> {
    egui::IntoAtoms::into_atoms((title, egui::Atom::custom(egui::IdSalt::new("__title_info"), Vec2::splat(INFO_MARK))))
}

/// The info mark in the room `titled` kept beside the title of the window this `ui` is in.
///
/// The title bar is laid out before the content in the same frame, so its rect is known here.
/// egui centres the title between the collapse and close buttons, so the mark sits half the
/// title's width right of the bar's middle. Nothing is drawn outside a window (a Stage view
/// draws its own mark beside its title).
pub fn window_title_info(ui: &mut Ui, title: &str, about: &str) -> Option<egui::Response> {
    let bar = ui.ctx().read_response(ui.layer_id().id.with("__title_click"))?.rect;
    let font = egui::TextStyle::Heading.resolve(ui.style());
    let text_w = ui.painter().layout_no_wrap(title.to_string(), font, SILKSCREEN).size().x;
    let right = bar.center().x + (text_w + ui.spacing().item_spacing.x + INFO_MARK) / 2.0;
    let rect = Rect::from_center_size(Pos2::new(right - INFO_MARK / 2.0, bar.center().y), Vec2::splat(INFO_MARK));
    // The content is clipped below the title bar, so the mark gets a clip of its own.
    let mut mark = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
    mark.set_clip_rect(rect);
    Some(info_mark(&mut mark, about))
}

/// A small circled i on a view's title: hovering it gives `about`, what the view shows and how it
/// is worked out, so the notes take no room from the picture.
pub fn info_mark(ui: &mut Ui, about: &str) -> egui::Response {
    info_mark_by(ui, about, 1.0, VFD_CYAN)
}

/// The same `by` times as large, in the colour `hot` under the pointer.
pub fn info_mark_by(ui: &mut Ui, about: &str, by: f32, hot: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(INFO_MARK * by), Sense::hover());
    let color = if resp.hovered() { hot } else { SILK_DIM };
    let p = ui.painter();
    p.circle_stroke(rect.center(), 6.0 * by, Stroke::new(1.2 * by, color));
    p.text(rect.center() + Vec2::new(0.0, 0.5 * by), Align2::CENTER_CENTER, "i", FontId::proportional(10.0 * by), color);
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, "About this view"));
    resp.on_hover_text(about)
}

const SEGMENTS: &[(char, u8)] = &[
    ('0', 0b0111111), ('1', 0b0000110), ('2', 0b1011011), ('3', 0b1001111), ('4', 0b1100110),
    ('5', 0b1101101), ('6', 0b1111101), ('7', 0b0000111), ('8', 0b1111111), ('9', 0b1101111),
    ('A', 0b1110111), ('B', 0b1111100), ('C', 0b0111001), ('D', 0b1011110), ('E', 0b1111001),
    ('F', 0b1110001), ('G', 0b0111101), ('H', 0b1110110), ('I', 0b0000110), ('J', 0b0011110),
    ('K', 0b1110101), ('L', 0b0111000), ('M', 0b0110111), ('N', 0b1010100), ('O', 0b0111111),
    ('P', 0b1110011), ('-', 0b1000000),
];

/// Red 7-segment LED readout, e.g. "A-01".
pub fn seven_segment(ui: &mut Ui, text: &str, digit_h: f32) -> egui::Response {
    let digit_w = digit_h * 0.58;
    let gap = digit_h * 0.3;
    let n = text.chars().count() as f32;
    let size = Vec2::new(n * digit_w + (n - 1.0) * gap + 14.0, digit_h + 8.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("Program {text}")));
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, Color32::from_rgb(20, 4, 4));
    painter.rect_stroke(rect, 3.0, Stroke::new(1.0, Color32::from_rgb(70, 20, 20)), StrokeKind::Inside);
    let t = digit_h * 0.14;
    for (i, ch) in text.chars().enumerate() {
        let x0 = rect.left() + 7.0 + i as f32 * (digit_w + gap);
        let y0 = rect.top() + 4.0;
        let bits = SEGMENTS.iter().find(|(c, _)| *c == ch.to_ascii_uppercase()).map_or(0, |(_, b)| *b);
        let h2 = digit_h / 2.0;
        // Segment ends stop just short of the corners: a long segment with a
        // hairline gap, so a lit "1" reads as one bar rather than two dots.
        let e = t * 0.6;
        let segs = [
            (Pos2::new(x0 + e, y0), Pos2::new(x0 + digit_w - e, y0)),
            (Pos2::new(x0 + digit_w, y0 + e), Pos2::new(x0 + digit_w, y0 + h2 - e)),
            (Pos2::new(x0 + digit_w, y0 + h2 + e), Pos2::new(x0 + digit_w, y0 + digit_h - e)),
            (Pos2::new(x0 + e, y0 + digit_h), Pos2::new(x0 + digit_w - e, y0 + digit_h)),
            (Pos2::new(x0, y0 + h2 + e), Pos2::new(x0, y0 + digit_h - e)),
            (Pos2::new(x0, y0 + e), Pos2::new(x0, y0 + h2 - e)),
            (Pos2::new(x0 + e, y0 + h2), Pos2::new(x0 + digit_w - e, y0 + h2)),
        ];
        for (k, (a, b)) in segs.iter().enumerate() {
            let lit = bits & (1 << k) != 0;
            // Unlit segments only just show, so they do not join lit ones into other glyphs.
            let color = if lit { LED_RED } else { Color32::from_rgb(30, 6, 6) };
            if lit {
                painter.line_segment([*a, *b], Stroke::new(t * 2.0, LED_RED.gamma_multiply(0.12)));
            }
            painter.line_segment([*a, *b], Stroke::new(t, color));
        }
    }
    response
}

/// Round status LED.
pub fn led(painter: &egui::Painter, center: Pos2, color: Color32, lit: bool) {
    if lit {
        painter.circle_filled(center, 7.0, color.gamma_multiply(0.25));
    }
    painter.circle_filled(center, 4.5, if lit { color } else { color.gamma_multiply(0.25) });
    painter.circle_stroke(center, 4.5, Stroke::new(1.0, Color32::from_black_alpha(160)));
}

/// The part of `docs/brand/mark.svg` its three keys fill, in the file's own units.
const MARK: Rect = Rect { min: Pos2::new(16.0, 24.0), max: Pos2::new(496.0, 496.0) };
/// The mark's height at the left of the toolbar, points.
const MARK_H: f32 = 26.0;

/// A box whose corners are rounded by `[left top, right top, right bottom, left bottom]`, clockwise.
fn rounded(x: [f32; 2], y: [f32; 2], r: [f32; 4]) -> Vec<Pos2> {
    /// Steps in a corner. At the toolbar's size a corner is under two points across.
    const STEPS: usize = 6;
    let corners = [(x[0], y[0], 1.0, 1.0), (x[1], y[0], -1.0, 1.0), (x[1], y[1], -1.0, -1.0), (x[0], y[1], 1.0, -1.0)];
    let mut points = Vec::new();
    for (i, ((cx, cy, sx, sy), r)) in corners.into_iter().zip(r).enumerate() {
        let steps = if r > 0.0 { STEPS } else { 0 };
        for k in 0..=steps {
            let a = (180.0 + 90.0 * (i as f32 + k as f32 / STEPS as f32)).to_radians();
            points.push(Pos2::new(cx + r * (sx + a.cos()), cy + r * (sy + a.sin())));
        }
    }
    points
}

/// The program's mark, three keys that hum, sing and talk, filling `at`. The shapes are those of
/// `docs/brand/mark.svg`, a key as its neck and its body since epaint fills only convex shapes.
/// The neck reaches into the body, so no seam shows between them.
pub fn mark(painter: &egui::Painter, at: Rect) {
    let k = at.height() / MARK.height();
    let p = |q: Pos2| at.min + (q - MARK.min) * k;
    let fill = |points: Vec<Pos2>, color: Color32| {
        painter.add(egui::Shape::convex_polygon(points.into_iter().map(p).collect(), color, Stroke::NONE));
    };
    for (color, neck, corners, body, foot) in [
        (KORG_ORANGE, [16.0, 134.0], [26.0, 0.0, 0.0, 0.0], [16.0, 168.0], 462.0),
        (LED_AMBER, [214.0, 298.0], [0.0; 4], [180.0, 332.0], 496.0),
        (VFD_CYAN, [378.0, 496.0], [0.0, 26.0, 0.0, 0.0], [344.0, 496.0], 462.0),
    ] {
        fill(rounded(neck, [24.0, 244.0], corners), color);
        fill(rounded(body, [240.0, foot], [0.0, 0.0, 30.0, 30.0]), color);
    }
    for x in [62.0, 122.0, 226.0, 286.0, 390.0, 450.0] {
        painter.circle_filled(p(Pos2::new(x, 292.0)), 14.0 * k, APP_BG);
    }
    // The humming mouth is closed: a curve with round ends.
    let (from, over, to) = (Vec2::new(56.0, 366.0), Vec2::new(92.0, 404.0), Vec2::new(128.0, 366.0));
    let hum: Vec<Pos2> = (0..=12)
        .map(|i| i as f32 / 12.0)
        .map(|t| p((from * (1.0 - t) * (1.0 - t) + over * 2.0 * t * (1.0 - t) + to * t * t).to_pos2()))
        .collect();
    for end in [hum[0], hum[12]] {
        painter.circle_filled(end, 10.0 * k, APP_BG);
    }
    painter.add(egui::Shape::line(hum, Stroke::new(20.0 * k, APP_BG)));
    painter.add(egui::Shape::ellipse_filled(p(Pos2::new(256.0, 396.0)), Vec2::new(42.0, 62.0) * k, APP_BG));
    // The laughing mouth: flat on top with small corners, and half a circle under it.
    let mut laugh = rounded([366.0, 474.0], [346.0, 360.0], [14.0, 14.0, 0.0, 0.0]);
    laugh.truncate(laugh.len() - 2);
    laugh.extend((0..=18).map(|i| (i as f32 * 10.0).to_radians()).map(|a| Pos2::new(420.0 + 54.0 * a.cos(), 360.0 + 54.0 * a.sin())));
    fill(laugh, APP_BG);
}

/// The program's mark at the left of the toolbar, with the instrument's number beside it.
pub fn badge(ui: &mut Ui) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(118.0, MARK_H), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, ps3300_mcp::APP_NAME));
    let painter = ui.painter();
    let keys = Rect::from_min_size(rect.min, Vec2::new(MARK_H * MARK.width() / MARK.height(), MARK_H));
    mark(painter, keys);
    painter.text(
        Pos2::new(keys.right() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        "PS-3300",
        FontId::monospace(17.0),
        SILKSCREEN,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mark alone, eight times its size in the toolbar, to hold against `docs/brand/mark.svg`.
    #[test]
    fn snapshot_toolbar_mark() {
        let size = Vec2::new(MARK.width() / MARK.height(), 1.0) * MARK_H * 8.0;
        let mut h = egui_kittest::Harness::builder().with_size(size + Vec2::splat(16.0)).with_pixels_per_point(1.0).wgpu().build_ui(move |ui| {
            ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, APP_BG);
            mark(ui.painter(), Rect::from_min_size(Pos2::new(8.0, 8.0), size));
        });
        h.run();
        h.snapshot("toolbar_mark");
    }

    #[test]
    fn segment_table_covers_program_labels() {
        for c in "ABCDEFGHIJKLMNOP0123456789-".chars() {
            assert!(SEGMENTS.iter().any(|(k, _)| *k == c), "{c}");
        }
    }
}
