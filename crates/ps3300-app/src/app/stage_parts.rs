//! The parts Stage's page is made of: a square button under its lamp, a slide switch between two
//! names, a rotary switch, a knob, and lines of print.
//!
//! Each part is placed by coordinates on a page of a fixed size ([`Page`]) and drawn with the
//! instrument's own pen. A part a hand can use answers with what was asked of it and changes nothing
//! itself. Its name for a screen reader is what the print says, or the whole of it where the print is
//! cut short, and every line that carries news has a name too.
//!
//! The marks: a small red lamp is on or off, orange is the position chosen, and quieter ink is a
//! reading. Faint ink is what cannot be used now, with why on hover.

use std::sync::Arc;

use eframe::egui::accesskit::{Action, ActionData};
use eframe::egui::{self, Align2, Color32, FontId, Galley, Id, Rect, Response, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo};

use super::panel_pen::{PANEL, Pen, SILK, SILK_SOFT, lerp_color};
use crate::widgets::{self, LED_RED};

/// Active switch legends against the dark Stage panel.
pub(super) const SELECTED: Color32 = Color32::from_rgb(255, 171, 97);

/// Ink for what cannot be used now.
pub(super) const FAINT: Color32 = Color32::from_rgb(155, 155, 149);
/// A lamp that is out: just there.
const UNLIT: Color32 = Color32::from_rgb(54, 24, 22);
const IVORY: Color32 = Color32::from_rgb(214, 214, 208);
const PANIC_RED: Color32 = Color32::from_rgb(182, 30, 28);
/// The travel of a knob, a share of a turn either side of the top, degrees.
const TRAVEL: f32 = 135.0;
/// Points of the wheel that move a rotary switch by one: a mouse wheel's notch.
const WHEEL_A_STEP: f32 = 40.0;

/// Where a line of print stands from the x it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lay {
    Middle,
    /// The ink begins at x, not its box, so lines of several sizes line up.
    Left,
    Right,
}

/// A square button: what is printed over it, its full name, and its lamp when it has one.
pub(super) struct Press<'a> {
    pub name: &'a str,
    pub says: &'a str,
    /// What the button is, where its name changes with what it does next.
    pub key: Option<&'a str>,
    pub lamp: Option<bool>,
    pub ready: bool,
    pub tip: &'a str,
    pub ink: Color32,
}

impl<'a> Press<'a> {
    pub fn new(name: &'a str, tip: &'a str) -> Self {
        Self { name, says: name, key: None, lamp: None, ready: true, tip, ink: SILK }
    }

    pub fn says(self, says: &'a str) -> Self {
        Self { says, ..self }
    }

    /// Keep the keyboard on this button while its name changes: it is `key` whatever it says.
    pub fn key(self, key: &'a str) -> Self {
        Self { key: Some(key), ..self }
    }

    pub fn lamp(self, on: bool) -> Self {
        Self { lamp: Some(on), ..self }
    }

    pub fn ready(self, ready: bool) -> Self {
        Self { ready, ..self }
    }

    pub fn ink(self, ink: Color32) -> Self {
        Self { ink, ..self }
    }
}

/// A size of square button, and of the legend over it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cap {
    pub w: f32,
    pub h: f32,
    pub px: f32,
}

/// One position of a rotary switch: what is printed at it, and its hint.
pub(super) struct Step<'a> {
    pub name: &'a str,
    pub hint: &'a str,
}

/// A rotary switch or a knob: its middle and radius, and its name for a screen reader.
#[derive(Clone, Copy)]
pub(super) struct Turn<'a> {
    pub x: f32,
    pub y: f32,
    pub r: f32,
    pub says: &'a str,
    pub ready: bool,
    pub tip: &'a str,
}

/// What a knob turns through.
#[derive(Clone, Copy)]
pub(super) struct Range {
    pub low: f32,
    pub high: f32,
    pub start: f32,
}

/// The page: a place to draw in units of a page of a fixed size, on the ui it stands in.
pub(super) struct Page<'a> {
    pub ui: &'a mut Ui,
    pub pen: Pen,
    /// Points for one unit of the page.
    pub k: f32,
    /// The large page, and not the small one.
    pub big: bool,
    /// The parts' own lettering is no smaller than this.
    pub least: f32,
}

/// Two rows for a name that is too wide for one, broken between words. None where no break has both
/// rows fit. `fits` is whether a row has room for a text.
fn two_rows(name: &str, fits: impl Fn(&str) -> bool) -> Option<[String; 2]> {
    name.match_indices(' ').rev().map(|(i, _)| [name[..i].trim(), name[i..].trim()]).find(|[a, b]| fits(a) && fits(b)).map(|rows| rows.map(String::from))
}

/// A name no two rows hold whole: its first words and its last, as many as fit, since names that begin
/// alike differ at the end. Dots stand for the words between, and for the middle of a word wider than a
/// row.
fn cut_rows(name: &str, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let squeeze = |word: &str, dots: &str| {
        let whole = format!("{word}{dots}");
        if fits(&whole) {
            return whole;
        }
        let letters: Vec<char> = word.chars().collect();
        let n = letters.len();
        let part = |from: usize, to: usize| letters[from..to].iter().collect::<String>();
        (2..n).rev().map(|keep| format!("{}...{}", part(0, keep.div_ceil(2)), part(n - keep / 2, n))).find(|row| fits(row)).unwrap_or_else(|| part(0, 1))
    };
    let words: Vec<&str> = name.split_whitespace().collect();
    match words.as_slice() {
        [] => Vec::new(),
        [one] => vec![squeeze(one, "")],
        [first, last] => vec![squeeze(first, ""), squeeze(last, "")],
        [first, .., last] => {
            let n = words.len();
            let end = (1..n).map(|i| (i, words[i..].join(" "))).find(|(_, row)| fits(row));
            let (from, end) = end.unwrap_or_else(|| (n - 1, squeeze(last, "")));
            let start = (1..=from).rev().map(|to| format!("{} ...", words[..to].join(" "))).find(|row| fits(row));
            vec![start.unwrap_or_else(|| squeeze(first, " ...")), end]
        }
    }
}

/// The degrees from the top of position `i` of `n` between `ends`.
fn step_deg(i: usize, n: usize, (a, b): (f32, f32)) -> f32 {
    a + (b - a) * i as f32 / (n.max(2) - 1) as f32
}

fn direction(deg: f32) -> Vec2 {
    let (sin, cos) = deg.to_radians().sin_cos();
    Vec2::new(sin, -cos)
}

impl<'a> Page<'a> {
    /// A page of `size` units scaled to `room`, with parts `part` points a unit of the instrument's
    /// size at a scale of 1. In a window of another shape the page keeps to the top right corner,
    /// where PANIC is, and what is left over stands left of it or under it.
    pub fn new(ui: &'a mut Ui, room: Rect, size: Vec2, part: f32, big: bool) -> Self {
        let k = (room.width() / size.x).min(room.height() / size.y);
        let origin = egui::pos2(room.right() - size.x * k, room.top());
        let painter = ui.painter().clone();
        Self { ui, pen: Pen { painter, origin, ps: k, s: part * k, dx: 0.0, dy: 0.0, overview: false }, k, big, least: 0.0 }
    }

    /// The lettering of the legends, of the titles and of a dial's numerals.
    pub fn legend(&self) -> f32 {
        (if self.big { 14.5_f32 } else { 13.0 }).max(self.least)
    }

    pub fn title(&self) -> f32 {
        (if self.big { 16.0_f32 } else { 14.0 }).max(self.least)
    }

    fn numeral(&self) -> f32 {
        if self.big { 13.0 } else { 12.0 }
    }

    /// A length of the instrument's parts, in units of the page.
    pub fn part(&self, v: f32) -> f32 {
        self.pen.l(v) / self.k
    }

    fn id(&self, name: &str) -> Id {
        self.ui.scope_id().with(("stage", name))
    }

    /// A box of `w` by `h` units round (x, y).
    fn around(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_center_size(self.pen.p(x, y), Vec2::new(w, h) * self.k)
    }

    fn laid(&self, text: &str, px: f32, color: Color32) -> Arc<Galley> {
        self.pen.painter.layout_no_wrap(text.to_owned(), FontId::proportional(px * self.k), color)
    }

    /// Where the window's `x` is on the page.
    pub fn across(&self, x: f32) -> f32 {
        (x - self.pen.p(0.0, 0.0).x) / self.k
    }

    /// The width of `text` in units.
    pub fn wide(&self, text: &str, px: f32) -> f32 {
        self.laid(text, px, SILK).size().x / self.k
    }

    /// `text`, cut short with three dots when it is wider than `room`.
    pub fn cut(&self, text: &str, px: f32, room: f32) -> String {
        if self.wide(text, px) <= room {
            return text.to_owned();
        }
        let letters: Vec<char> = text.chars().collect();
        let fits = |n: usize| {
            let cut = format!("{}...", letters[..n].iter().collect::<String>().trim_end());
            (self.wide(&cut, px) <= room).then_some(cut)
        };
        (1..letters.len()).rev().find_map(fits).unwrap_or_else(|| letters.iter().take(1).collect())
    }

    /// `name` as a legend for `cap`, no wider than `room`: on one row, or on two broken between words, in
    /// the largest letters from `cap`'s down to `least` that hold it whole. No word is broken.
    pub fn legend_rows(&self, name: &str, cap: Cap, least: f32, room: f32) -> (String, Cap) {
        let fits = |row: &str, px: f32| self.wide(row, px) <= room;
        if fits(name, cap.px) {
            return (name.to_owned(), cap);
        }
        for px in [1.0, 0.92, 0.84, 0.0].map(|s| (cap.px * s).max(least)) {
            if let Some(rows) = two_rows(name, |row| fits(row, px)) {
                return (rows.join("\n"), Cap { px, ..cap });
            }
        }
        let rows = if fits(name, least) { vec![name.to_owned()] } else { cut_rows(name, |row| fits(row, least)) };
        (rows.join("\n"), Cap { px: least, ..cap })
    }

    // ----- print ---------------------------------------------------------------

    pub fn ink_as(&self, x: f32, y: f32, px: f32, text: &str, color: Color32, from: Lay) -> Rect {
        let align = match from {
            Lay::Left => return self.pen.ink_left(x, y, px * self.k, text, color),
            Lay::Middle => Align2::CENTER_CENTER,
            Lay::Right => Align2::RIGHT_CENTER,
        };
        self.pen.painter.text(self.pen.p(x, y), align, text, FontId::proportional(px * self.k), color)
    }

    /// A legend, its middle at (x, y).
    pub fn ink(&self, x: f32, y: f32, px: f32, text: &str) -> Rect {
        self.ink_as(x, y, px, text, SILK, Lay::Middle)
    }

    /// Name what is drawn in `rect` as `says`, with `tip` on hover.
    pub fn named(&self, rect: Rect, says: &str, tip: &str) -> Response {
        let resp = self.ui.interact(rect, self.id(&format!("{:?}{:?}", rect.min.x.to_bits(), rect.min.y.to_bits())), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, says));
        if tip.is_empty() { resp } else { resp.on_hover_text(tip) }
    }

    /// A line that carries news: at most `room` wide, the whole of it as its name, and on hover
    /// with `tip`.
    #[allow(clippy::too_many_arguments)]
    pub fn say(&self, x: f32, y: f32, px: f32, room: f32, text: &str, color: Color32, from: Lay, tip: &str) -> Response {
        self.say_as(x, y, px, room, text, text, color, from, tip)
    }

    /// The same, called `says` in place of what is printed.
    #[allow(clippy::too_many_arguments)]
    pub fn say_as(&self, x: f32, y: f32, px: f32, room: f32, text: &str, says: &str, color: Color32, from: Lay, tip: &str) -> Response {
        let shown = self.cut(text, px, room);
        let rect = self.ink_as(x, y, px, &shown, color, from);
        let hover = match (shown == says, tip) {
            (true, tip) => tip.to_owned(),
            (false, "") => says.to_owned(),
            (false, tip) => format!("{says}\n{tip}"),
        };
        self.named(rect, says, &hover)
    }

    // ----- marks ---------------------------------------------------------------

    /// A state. Small, so the voice stays the largest lamp on the page.
    pub fn lamp(&self, x: f32, y: f32, on: bool, r: f32) {
        let (c, r, edge) = (self.pen.p(x, y), r * self.k, 0.8 * self.k);
        if on {
            self.pen.painter.circle_filled(c, r * 2.1, LED_RED.gamma_multiply(0.18));
        }
        self.pen.painter.circle(c, r - edge / 2.0, if on { LED_RED } else { UNLIT }, Stroke::new(edge, Color32::from_rgb(20, 20, 20)));
    }

    /// The open triangle that says which way a signal goes, its middle on the line.
    pub fn flow(&self, x: f32, y: f32) {
        let (c, a) = (self.pen.p(x, y), self.pen.l(11.0));
        let pts = vec![c + Vec2::new(-a, -a), c + Vec2::new(a, 0.0), c + Vec2::new(-a, a)];
        self.pen.painter.add(Shape::convex_polygon(pts, PANEL, Stroke::new(self.pen.l(1.6).max(0.7), SILK_SOFT)));
    }

    /// The ticks round a dial, evenly over its travel, and the names that are not empty.
    pub(super) fn scale(&self, x: f32, y: f32, r: f32, names: &[&str], ink: Color32) {
        let (c, rp, px) = (self.pen.p(x, y), self.pen.l(r), self.numeral().max(self.part(10.0)));
        for (i, name) in names.iter().enumerate() {
            let d = direction(step_deg(i, names.len(), (-TRAVEL, TRAVEL)));
            let width = self.pen.l(1.6).max(0.7);
            self.pen.painter.line_segment([c + d * (rp + self.pen.l(4.0)), c + d * (rp + self.pen.l(9.0))], Stroke::new(width, if ink == FAINT { FAINT } else { SILK }));
            if !name.is_empty() {
                let beside = (self.wide(name, px) / 2.0 - px * 0.55).max(0.0) * d.x.abs();
                let at = c + d * (rp + self.pen.l(9.0) + (px * 0.75 + beside) * self.k);
                self.pen.painter.text(at, Align2::CENTER_CENTER, *name, FontId::proportional(px * self.k), ink);
            }
        }
    }

    // ----- what a hand uses ------------------------------------------------------

    /// Stage's ivory keys sit in a dark socket. Only the painted travel
    /// changes when held or latched. Keep the hit box and legend stationary.
    pub fn ivory_cap(&self, rect: Rect, resp: &Response, ready: bool, latched: bool, grip: bool) {
        let pen = &self.pen.painter;
        let down = latched || resp.is_pointer_button_down_on();
        let hot = ready && (resp.hovered() || resp.has_focus());
        let tone = if ready { IVORY } else { lerp_color(IVORY, PANEL, 0.62) };
        let face = if hot { lerp_color(tone, Color32::WHITE, 0.32) } else { tone };
        let edge = lerp_color(face, PANEL, 0.48);
        let highlight = lerp_color(face, Color32::WHITE, 0.68);
        // Printed caps sit directly below two-line character names.
        let socket = rect.expand(if grip { 1.5 * self.k } else { 0.0 });
        pen.rect_filled(socket, 3.0, Color32::from_gray(10));
        pen.rect_stroke(socket, 3.0, Stroke::new(1.0, Color32::from_gray(94)), egui::StrokeKind::Outside);
        let mut top = rect.shrink(0.6 * self.k);
        pen.rect_filled(top, 2.0, edge);
        top.min.y += if down { 2.5 * self.k } else { 0.0 };
        top.max.y -= if down { 0.5 * self.k } else { 2.8 * self.k };
        pen.rect_filled(top, 2.0, if down { lerp_color(face, PANEL, 0.12) } else { face });
        let rim = top.shrink(0.9 * self.k);
        pen.rect_stroke(rim, 1.5, Stroke::new(self.k, if down { edge } else { highlight }), egui::StrokeKind::Inside);
        if grip {
            let groove = Rect::from_center_size(top.center(), Vec2::new(top.width() * 0.44, 1.9 * self.k));
            pen.rect_filled(groove.translate(Vec2::new(0.0, self.k)), 1.0, highlight);
            pen.rect_filled(groove, 1.0, if latched { Color32::from_rgb(171, 73, 27) } else { edge });
        }
    }

    /// A scene can stand in two places at once. Keep the same focus when
    /// the cap at one place changes its size or moves its lettering.
    pub fn press_id(&self, x: f32, y: f32, key: &str) -> Id {
        self.id(key).with((x.to_bits(), y.to_bits()))
    }

    /// Lamp, legend, button, in the order of the instrument's PROGRAMMER. (x, y) is the button's
    /// middle. The lamp says which is on; the legend stays ivory.
    pub fn press(&self, x: f32, y: f32, cap: Cap, press: &Press<'_>) -> Response {
        let Cap { w, h, px } = cap;
        let low = y - h / 2.0 - px * 0.88;
        let ink = if press.ready { press.ink } else { FAINT };
        let mut hit = self.around(x, y, w, h);
        for (i, row) in press.name.split('\n').rev().enumerate() {
            hit = hit.union(self.ink_as(x, low - i as f32 * px * 1.1, px, row, ink, Lay::Middle));
        }
        let id = self.press_id(x, y, press.key.unwrap_or(press.says));
        let resp = self.ui.interact(hit, id, if press.ready { Sense::click() } else { Sense::hover() });
        if let Some(on) = press.lamp {
            let rows = press.name.split('\n').count() as f32;
            self.lamp(x, low - (rows - 1.0) * px * 1.1 - px * 1.28 + (rows - 1.0) * px * 0.02, on, 4.6);
        }
        self.ivory_cap(self.around(x, y, w, h), &resp, press.ready, press.lamp == Some(true), true);
        self.focus(&resp);
        resp.widget_info(|| match press.lamp {
            Some(on) => WidgetInfo::selected(Role::Button, press.ready, on, press.says),
            None => WidgetInfo::labeled(Role::Button, press.ready, press.says),
        });
        if press.tip.is_empty() { resp } else { resp.on_hover_text(press.tip) }
    }

    /// The list the button `from` opens, in letters of the page's own size.
    pub fn menu(&self, from: &Response, add: impl FnOnce(&mut Ui)) {
        let font = FontId::proportional(self.legend() * self.k);
        egui::Popup::menu(from).show(|ui| {
            ui.style_mut().override_font_id = Some(font);
            add(ui);
        });
    }

    /// The red one.
    pub fn panic(&self, x: f32, y: f32, w: f32, h: f32, px: f32) -> Response {
        let resp = self.ui.interact(self.around(x, y, w, h), self.id("PANIC"), Sense::click());
        let size = self.k / self.pen.s;
        self.pen.button_face(x, y, w * size, h * size, PANIC_RED, resp.hovered() || resp.has_focus());
        self.focus(&resp);
        self.ink_as(x, y, px, "PANIC", Color32::WHITE, Lay::Middle);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "PANIC"));
        resp.on_hover_text("All notes off on every channel; stops a trajectory, a MIDI file and the running mode (Esc)")
    }

    /// Separate keyboard focus from hover and the selected position.
    pub fn focus(&self, response: &Response) {
        if response.has_focus() {
            self.pen.painter.rect_stroke(response.rect.expand(2.0), 3.0, Stroke::new(1.8, Color32::from_rgb(255, 220, 137)), egui::StrokeKind::Outside);
        }
    }

    /// A slide switch between two names, its title over it. The name chosen is orange. Gives the new
    /// position when it is moved: true is the lower name.
    pub fn two(&self, x: f32, y: f32, title: &str, names: (&str, &str), low: bool, hints: (&str, &str)) -> Option<bool> {
        let (h, px) = (self.part(15.0), self.legend());
        let ink = |on: bool| if on { SELECTED } else { SILK };
        let mut hit = self.around(x, y, 26.0, 2.0 * h);
        hit = hit.union(self.ink(x, y - h - px * 2.65, self.title(), title));
        hit = hit.union(self.ink_as(x, y - h - px * 0.92, px, names.0, ink(!low), Lay::Middle));
        hit = hit.union(self.ink_as(x, y + h + px * 0.92, px, names.1, ink(low), Lay::Middle));
        let resp = self.ui.interact(hit, self.id(title), Sense::click());
        self.pen.switch_face(x, y, low, true, false, resp.hovered() || resp.has_focus());
        let side = if low { 7.0 } else { -7.0 };
        let pos = self.pen.p(x, y) + Vec2::new(self.pen.l(12.0), self.pen.l(side));
        self.pen.painter.circle_filled(pos, self.pen.l(2.6).max(2.0), SILK);
        self.focus(&resp);
        let (now, hint) = if low { (names.1, hints.1) } else { (names.0, hints.0) };
        resp.widget_info(|| WidgetInfo { current_text_value: Some(now.to_owned()), ..WidgetInfo::selected(Role::Switch, true, low, title) });
        resp.on_hover_text(format!("{now}: {hint}")).clicked().then_some(!low)
    }

    /// A rotary switch with its positions printed round it from `ends.0` to `ends.1` degrees, the one
    /// that is on in orange. A click on a name picks it; the cap and the wheel step to the next.
    /// With no position on, the bar points away from all of them.
    pub fn selector(&self, turn: Turn<'_>, steps: &[Step<'_>], at: Option<usize>, ends: (f32, f32), extra: f32) -> Option<usize> {
        let Turn { x, y, r, says, ready, tip } = turn;
        let (c, rp, px) = (self.pen.p(x, y), self.pen.l(r), self.legend());
        let body = self.ui.interact(Rect::from_center_size(c, Vec2::splat(2.0 * rp)), self.id(says), if ready { Sense::click() } else { Sense::hover() });
        let reach = extra * self.k;
        let mut picked = None;
        for (i, step) in steps.iter().enumerate() {
            let d = direction(step_deg(i, steps.len(), ends));
            let on = at == Some(i);
            let ink = if !ready { FAINT } else if on { SELECTED } else { SILK };
            self.pen.painter.line_segment([c + d * (rp + self.pen.l(4.0)), c + d * (rp + self.pen.l(10.0) + reach * 0.72)], Stroke::new(self.pen.l(1.8).max(0.8), if ready { SILK } else { FAINT }));
            // The name begins clear of its tick, on the side it stands.
            let side = if d.x.abs() < 0.3 { 0.0 } else { d.x.signum() };
            let lift = if side != 0.0 && d.y.abs() < 0.55 { 0.0 } else { px * 0.42 * -d.y.signum() };
            let place = c + d * (rp + self.pen.l(13.0) + reach) + Vec2::new(side * 1.5, -lift) * self.k;
            let align = [Align2::RIGHT_CENTER, Align2::CENTER_CENTER, Align2::LEFT_CENTER][(side + 1.0) as usize];
            let rect = self.pen.painter.text(place, align, step.name, FontId::proportional(px * self.k), ink);
            // A name left out is reached at its tick.
            let rect = if step.name.is_empty() { Rect::from_center_size(place, Vec2::splat(12.0 * self.k)) } else { rect.shrink2(Vec2::new(-2.0, 2.0) * self.k) };
            let full = format!("{says} {}", if step.name.is_empty() { step.hint } else { step.name });
            let resp = self.ui.interact(rect, self.id(&full), if ready { Sense::click() } else { Sense::hover() });
            self.focus(&resp);
            resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, ready, on, &full));
            if resp.on_hover_text(if ready { step.hint } else { tip }).clicked() && !on {
                picked = Some(i);
            }
        }
        let now = at.and_then(|i| steps.get(i));
        self.pen.selector_cap(x, y, r, (at.map_or(180.0, |i| step_deg(i, steps.len(), ends)) - 90.0).to_radians(), ready && (body.hovered() || body.has_focus()));
        self.focus(&body);
        body.widget_info(|| WidgetInfo { current_text_value: Some(now.map_or("", |s| s.name).to_owned()), ..WidgetInfo::labeled(Role::ComboBox, ready, says) });
        if ready && body.clicked() {
            picked = Some(at.map_or(0, |i| (i + 1) % steps.len()));
        } else if ready
            && body.hovered()
            && let Some(by) = self.wheel(&body)
        {
            let next = at.map_or(0, |i| (i as i32 + by).clamp(0, steps.len() as i32 - 1) as usize);
            picked = (at != Some(next)).then_some(next);
        }
        body.on_hover_text(now.filter(|s| tip.is_empty() && !s.name.is_empty()).map_or_else(|| tip.to_owned(), |s| format!("{}: {}", s.name, s.hint)));
        picked
    }

    /// Whole notches of the wheel over `resp` since the last one taken.
    fn wheel(&self, resp: &Response) -> Option<i32> {
        let d = self.ui.input(|i| i.smooth_scroll_delta.x + i.smooth_scroll_delta.y);
        if d == 0.0 {
            return None;
        }
        let id = resp.id.with("wheel");
        let so_far = self.ui.data(|data| data.get_temp::<f32>(id)).unwrap_or(0.0) + d / WHEEL_A_STEP;
        self.ui.data_mut(|data| data.insert_temp(id, so_far.fract()));
        (so_far.trunc() != 0.0).then_some(so_far.trunc() as i32)
    }

    /// A knob over `range` in whole steps, with `names` at its ticks. Gives the new value when a hand
    /// turns it. `reads` is a value as print.
    pub fn knob(&self, turn: Turn<'_>, value: f32, range: Range, names: &[&str], reads: impl Fn(f32) -> String) -> Option<f32> {
        let Turn { x, y, r, says, ready, tip } = turn;
        self.scale(x, y, r, names, if ready { SILK } else { FAINT });
        let hit = self.around(x, y, self.part(2.0 * r + 14.0), self.part(2.0 * r + 14.0));
        let resp = self.ui.interact(hit, self.id(says), if ready { Sense::click_and_drag() } else { Sense::hover() });
        let new = if ready { turned(self.ui, &resp, value, range) } else { None };
        let shown = new.unwrap_or(value);
        self.pen.knob_cap(x, y, r, (shown - range.low) / (range.high - range.low), ready && (resp.hovered() || resp.dragged() || resp.has_focus()));
        self.focus(&resp);
        resp.widget_info(|| WidgetInfo { current_text_value: Some(reads(shown)), ..WidgetInfo::slider(ready, f64::from(shown), says) });
        if ready {
            self.ui.ctx().accesskit_node_builder(resp.id, |node| {
                node.set_min_numeric_value(f64::from(range.low));
                node.set_max_numeric_value(f64::from(range.high));
                node.set_numeric_value_step(f64::from(key_step(range)));
                for action in [Action::SetValue, Action::Increment, Action::Decrement] {
                    node.add_action(action);
                }
            });
        }
        if ready && widgets::showing_value(self.ui, &resp) {
            widgets::value_tag(self.ui, self.pen.p(x, y - self.part(r) - 6.0), &format!("{says} {}", reads(shown)));
        }
        resp.on_hover_ui(|ui| {
            ui.label(format!("{says} {}. {tip}\nDrag, scroll or use the arrow keys to turn it; Shift for fine steps. Double-click resets it.", reads(shown)));
        });
        new
    }

    /// A line to type in, `rect` its box in units. Gives the field's response.
    pub fn field(&mut self, rect: (f32, f32, f32, f32), text: &mut String, hint: &'static str, limit: usize) -> Response {
        let (x0, y0, x1, y1) = rect;
        let rect = self.pen.rect(x0, y0, x1, y1);
        self.pen.painter.rect_filled(rect, 2.0 * self.k, Color32::from_rgb(10, 10, 11));
        let font = FontId::proportional(self.legend() * self.k);
        let edit = egui::TextEdit::singleline(text)
            .frame(egui::Frame::NONE)
            .margin(egui::Margin::ZERO)
            .font(font.clone())
            .text_color(SILK)
            .hint_text(egui::RichText::new(hint).font(font))
            .char_limit(limit);
        // The field centres the line's box, whose letters stand high in it.
        let inner = rect.shrink2(Vec2::new(10.0, 3.0) * self.k).translate(Vec2::new(0.0, 1.3 * self.k));
        let edit = edit.min_size(inner.size());
        let put = self.ui.scope(|ui| {
            ui.visuals_mut().weak_text_color = Some(SILK_SOFT);
            ui.put(inner, edit)
        });
        let resp = put.inner;
        let edge = if resp.has_focus() { SELECTED } else { Color32::from_rgb(80, 80, 82) };
        self.pen.painter.rect_stroke(rect, 2.0 * self.k, Stroke::new(self.k, edge), egui::StrokeKind::Middle);
        resp
    }
}

/// How far an arrow key turns a knob.
fn key_step(range: Range) -> f32 {
    ((range.high - range.low) / 16.0).round().max(1.0)
}

/// How a hand turned the knob `resp` from `value`: a vertical drag, the wheel over it, an arrow key
/// while it has the keyboard, or while the pointer is over it and nothing has (Shift is fine for each),
/// or a double click back to its start. A screen reader steps it or sets it. The travel is a front
/// panel knob's. What a turn leaves over from whole steps is kept, so a slow wheel moves a coarse knob
/// too.
fn turned(ui: &Ui, resp: &Response, value: f32, range: Range) -> Option<f32> {
    let Range { low, high, start } = range;
    const POINTS: f32 = 230.0;
    const POINTS_FINE: f32 = 1060.0;
    const WHEEL: f32 = 508.0;
    const WHEEL_FINE: f32 = 2540.0;
    let held = resp.id.with("turn");
    if resp.double_clicked() {
        ui.data_mut(|d| d.remove::<f32>(held));
        return (value != start).then_some(start);
    }
    let asked = ui.input(|i| {
        let numbers = i.accesskit_action_requests(resp.id, Action::SetValue).filter_map(|r| match r.data {
            Some(ActionData::NumericValue(v)) => Some(v as f32),
            _ => None,
        });
        numbers.last()
    });
    if let Some(v) = asked.filter(|v| v.is_finite()) {
        ui.data_mut(|d| d.remove::<f32>(held));
        let v = v.clamp(low, high).round();
        return (v != value).then_some(v);
    }
    // The arrows turn it and do not walk to the next control.
    if resp.has_focus() {
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
    }
    let keyed = resp.has_focus() || (resp.hovered() && !ui.ctx().egui_wants_keyboard_input());
    let (scroll, shift, presses, steps, now) = ui.input(|i| {
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
        let count = |keys: [egui::Key; 2]| keys.map(|k| i.num_presses(k) as f32).iter().sum::<f32>();
        let asks = |a: Action| i.num_accesskit_action_requests(resp.id, a) as f32;
        let d = i.smooth_scroll_delta;
        (d.x + d.y, i.modifiers.shift, count([ArrowUp, ArrowRight]) - count([ArrowDown, ArrowLeft]), asks(Action::Increment) - asks(Action::Decrement), i.time)
    });
    let presses = if keyed { presses } else { 0.0 };
    let span = high - low;
    let by = if resp.dragged() {
        -resp.drag_delta().y / if shift { POINTS_FINE } else { POINTS } * span
    } else if steps != 0.0 || presses != 0.0 {
        ui.data_mut(|d| d.insert_temp(resp.id.with("readout"), now));
        steps * key_step(range) + presses * if shift { 1.0 } else { key_step(range) }
    } else if resp.hovered() && scroll != 0.0 {
        ui.data_mut(|d| d.insert_temp(resp.id.with("readout"), now));
        scroll / if shift { WHEEL_FINE } else { WHEEL } * span
    } else {
        return None;
    };
    // Where the hand has it between two steps, while the value is still the one it set.
    let from = ui.data(|d| d.get_temp::<f32>(held)).filter(|h| h.round() == value.round()).unwrap_or(value);
    let to = (from + by).clamp(low, high);
    ui.data_mut(|d| d.insert_temp(held, to));
    (to.round() != value).then_some(to.round())
}
