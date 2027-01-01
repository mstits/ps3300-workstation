//! The pen that draws the PS-3300's metal, print and lamps, and the colours they are made of.
//! `front_panel` draws the instrument with it.

use std::f32::consts::PI;

use eframe::egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

use crate::widgets::{KORG_ORANGE, VFD_CYAN};

pub(super) const PANEL: Color32 = Color32::from_rgb(37, 37, 39);
pub(super) const SILK: Color32 = Color32::from_rgb(226, 226, 220);
pub(super) const SILK_SOFT: Color32 = Color32::from_rgb(170, 170, 164);
/// The skirt of a knob or rotary switch, and the slot of a slide switch.
pub(super) const KNOB: Color32 = Color32::from_rgb(14, 14, 15);
pub(super) const SLOT: Color32 = Color32::from_rgb(10, 10, 11);
const WOOD: Color32 = Color32::from_rgb(96, 60, 40);
const WOOD_DARK: Color32 = Color32::from_rgb(70, 42, 27);
const WOOD_LIGHT: Color32 = Color32::from_rgb(122, 80, 54);

/// The size silkscreen text is raised to where its printed size comes out
/// smaller, once the panel is drawn at `READABLE_SCALE` or more (the default
/// window), and in smaller windows.
const MIN_TEXT_PX: f32 = 6.0;
const MIN_TEXT_PX_SMALL: f32 = 4.5;
/// The most that raises it, as a share of the printed size. The gaps round a
/// label shrink with the panel, so letters raised without a limit run into
/// the lines, rims and labels beside them. Only `Pen::text_open_w` goes past it.
const MOST_GROWTH: f32 = 1.35;
const MOST_GROWTH_SMALL: f32 = 1.25;
/// From one line of a label to the next, as a share of the letter size.
const LINE_STEP: f32 = 1.08;
/// Room for a voltage range printed under one of two adjacent jacks.
const RANGE_W: f32 = 46.0;
const READABLE_SCALE: f32 = 0.45;
/// Below this scale a dial prints only its ends and centre.
const ALL_NUMERALS_SCALE: f32 = 0.7;
/// Smallest dial numeral, in points.
const MIN_NUMERAL_PX: f32 = 6.0;
/// Width a label may take when no column width is given, in design units.
/// The panel prints in a condensed face; egui's is wider, so labels are
/// fitted to their column instead of growing into the next one.
const DEFAULT_TEXT_W: f32 = 120.0;
/// The bar at a kept control, wide and high, and its least in points: at the smallest window it
/// still reads as a bar and not as a tick.
const KEPT_BAR: Vec2 = Vec2::new(26.0, 6.0);
const KEPT_BAR_MIN_PX: Vec2 = Vec2::new(9.6, 2.2);

/// The middle of the maker's line at the head of a unit.
pub(super) const HEADER_Y: f32 = 44.0;

/// Numerals printed round a knob.
#[derive(Clone, Copy)]
pub(super) enum Dial {
    /// 0 to 10.
    Unit,
    /// -5 to +5.
    Bipolar,
    /// Ticks only (temperament trimmers).
    Ticks,
}

/// Painter in one unit's frame: design coordinates in, screen points out.
///
/// It has two scales, one for where things stand and one for how large they are. The front panel
/// has them equal. A page laid out in points has `ps` 1 and gives `s` the size its knobs, jacks and
/// lines should have.
#[derive(Clone)]
pub(super) struct Pen {
    /// Too small for lettering: the parts are drawn without it.
    pub(super) overview: bool,
    pub(super) painter: Painter,
    pub(super) origin: Pos2,
    /// Points for one unit of position.
    pub(super) ps: f32,
    /// Points for one unit of size: a radius, a line's width, a letter's height.
    pub(super) s: f32,
    pub(super) dx: f32,
    pub(super) dy: f32,
}

impl Pen {
    pub(super) fn at(&self, dx: f32, dy: f32) -> Pen {
        Pen { dx, dy, ..self.clone() }
    }

    pub(super) fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x + self.dx, y + self.dy) * self.ps
    }

    /// The point `w` right of and `h` below the place (x, y), in units of size. Where the two scales
    /// are equal this is `p(x + w, y + h)` to the last bit.
    fn by(&self, x: f32, y: f32, w: f32, h: f32) -> Pos2 {
        let size = self.s / self.ps;
        self.p(x + w * size, y + h * size)
    }

    pub(super) fn l(&self, v: f32) -> f32 {
        v * self.s
    }

    pub(super) fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_two_pos(self.p(x0, y0), self.p(x1, y1))
    }

    /// The least size in points lettering is raised to, and the most that raises it beside other parts.
    fn least(&self) -> (f32, f32) {
        if self.s >= READABLE_SCALE { (MIN_TEXT_PX, MOST_GROWTH) } else { (MIN_TEXT_PX_SMALL, MOST_GROWTH_SMALL) }
    }

    /// Size in points for lettering of design `size` that stands beside other parts.
    fn letter_px(&self, size: f32) -> f32 {
        let printed = size * self.s;
        let (least, growth) = self.least();
        printed.max(least.min(printed * growth))
    }

    /// Width in points of the widest line of `text` in letters of `px`.
    fn width(&self, text: &str, px: f32) -> f32 {
        text.lines().map(|l| self.painter.layout_no_wrap(l.to_string(), FontId::proportional(px), SILK).size().x).fold(0.0, f32::max)
    }

    /// `px`, or less where the widest line of `text` would not fit `max_w` design
    /// units. Nothing overrules the width: what stands beside a label is as near
    /// in a small window as in a large one.
    fn fitted_px(&self, px: f32, max_w: f32, text: &str) -> f32 {
        let (widest, room) = (self.width(text, px), max_w * self.s);
        if widest > room { px * room / widest } else { px }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn lines(&self, x: f32, y: f32, size: f32, max_w: f32, text: &str, color: Color32, align: Align2) {
        self.print([x, y], size, self.letter_px(size), max_w, text, color, align);
    }

    /// Lettering with open ground round it. It is raised to the least readable size however small
    /// the panel is, as far as `max_w` lets it: a long name with a narrow `max_w` stays smaller.
    /// Text set in several lines is not for this: its lines stand over each other.
    pub(super) fn text_open_w(&self, x: f32, y: f32, size: f32, max_w: f32, text: &str, align: Align2) {
        self.print([x, y], size, (size * self.s).max(self.least().0), max_w, text, SILK, align);
    }

    /// Centred text with open ground round it.
    pub(super) fn text_open(&self, x: f32, y: f32, size: f32, text: &str) {
        self.text_open_w(x, y, size, DEFAULT_TEXT_W, text, Align2::CENTER_CENTER);
    }

    /// `text` of design `size` in letters of `px` points, or less to fit `max_w`.
    #[allow(clippy::too_many_arguments)]
    fn print(&self, [x, y]: [f32; 2], size: f32, px: f32, max_w: f32, text: &str, color: Color32, align: Align2) {
        // The overview has room for the controls and panel badges. A control's name is in its hover.
        // Headings, and sockets that only stand for the instrument's own, go without.
        if self.overview {
            return;
        }
        let px = self.fitted_px(px, max_w, text);
        // Lines larger than printed spread from the middle of the label, not down onto what is under it.
        let spread = (px - size * self.s).max(0.0) * LINE_STEP * text.lines().count().saturating_sub(1) as f32 / 2.0;
        for (i, line) in text.lines().enumerate() {
            let pos = self.p(x, y) + Vec2::new(0.0, i as f32 * px * LINE_STEP - spread);
            self.painter.text(pos, align, line, FontId::proportional(px), color);
        }
    }

    /// Centred text; `\n` starts a new centred line.
    pub(super) fn text(&self, x: f32, y: f32, size: f32, text: &str) {
        self.lines(x, y, size, DEFAULT_TEXT_W, text, SILK, Align2::CENTER_CENTER);
    }

    /// Centred text fitted to `max_w` design units.
    pub(super) fn text_w(&self, x: f32, y: f32, size: f32, max_w: f32, text: &str) {
        self.lines(x, y, size, max_w, text, SILK, Align2::CENTER_CENTER);
    }

    /// Small print under a jack (voltage ranges, GND), fitted to the jack pitch.
    pub(super) fn text_color(&self, x: f32, y: f32, size: f32, text: &str, color: Color32) {
        self.lines(x, y, size, RANGE_W, text, color, Align2::CENTER_CENTER);
    }

    /// Text that begins at x, fitted to `max_w` design units.
    pub(super) fn text_left(&self, x: f32, y: f32, size: f32, max_w: f32, text: &str) {
        self.lines(x, y, size, max_w, text, SILK, Align2::LEFT_CENTER);
    }

    /// One line of `px` points whose ink, and not its box, begins at x. A letter stands a little in
    /// from the left of its own box, the more the larger it is, so lines of several sizes set by
    /// their boxes do not line up. The middle of the line is at y.
    pub(super) fn ink_left(&self, x: f32, y: f32, px: f32, text: &str, color: Color32) -> Rect {
        let galley = self.painter.layout_no_wrap(text.to_owned(), FontId::proportional(px), color);
        let bearing = galley.rows.first().and_then(|row| row.glyphs.first()).map_or(0.0, |first| first.pos.x + first.uv_rect.offset.x);
        let at = self.p(x, y) - Vec2::new(bearing, galley.size().y / 2.0);
        let rect = Rect::from_min_size(at, galley.size());
        self.painter.galley(at, galley, color);
        rect
    }

    pub(super) fn rule(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        self.painter.line_segment([self.p(x0, y0), self.p(x1, y1)], Stroke::new(self.l(1.8).max(0.8), SILK_SOFT));
    }

    pub(super) fn polyline(&self, pts: &[(f32, f32)]) {
        let pts = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.painter.add(Shape::line(pts, Stroke::new(self.l(1.6).max(0.7), SILK_SOFT)));
    }

    pub(super) fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
        let n = 40;
        let pts = (0..=n)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
                self.by(cx, cy, r * a.cos(), r * a.sin())
            })
            .collect();
        self.painter.add(Shape::line(pts, Stroke::new(self.l(1.6).max(0.7), SILK_SOFT)));
    }

    pub(super) fn dashed(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let stroke = Stroke::new(self.l(1.4).max(0.6), SILK_SOFT);
        for shape in Shape::dashed_line(&[self.p(x0, y0), self.p(x1, y1)], stroke, self.l(7.0), self.l(6.0)) {
            self.painter.add(shape);
        }
    }

    pub(super) fn screw(&self, x: f32, y: f32) {
        let c = self.p(x, y);
        let r = self.l(7.0);
        self.painter.circle_filled(c, r, Color32::from_rgb(18, 18, 19));
        self.painter.circle_stroke(c, r, Stroke::new(self.l(1.2), Color32::from_rgb(70, 70, 72)));
        let d = r * 0.55;
        let st = Stroke::new(self.l(1.4), Color32::from_rgb(60, 60, 62));
        self.painter.line_segment([c - Vec2::new(d, 0.0), c + Vec2::new(d, 0.0)], st);
        self.painter.line_segment([c - Vec2::new(0.0, d), c + Vec2::new(0.0, d)], st);
    }

    pub(super) fn led(&self, x: f32, y: f32, color: Color32, level: f32) {
        let c = self.p(x, y);
        // Raised in a small window like the lettering it stands over, and no further.
        let r = self.l(6.0).max(2.5f32.min(self.l(6.0) * MOST_GROWTH_SMALL));
        if level > 0.05 {
            self.painter.circle_filled(c, r * 2.4, color.gamma_multiply(0.18 * level));
        }
        let off = Color32::from_rgb(70, 18, 16);
        self.painter.circle_filled(c, r, lerp_color(off, color, level));
        self.painter.circle_stroke(c, r, Stroke::new(self.l(1.0), Color32::from_rgb(20, 20, 20)));
    }

    /// VCA triangle pointing right.
    pub(super) fn vca(&self, x: f32, y: f32) {
        let pts = vec![self.by(x, y, -22.0, -18.0), self.by(x, y, 22.0, 0.0), self.by(x, y, -22.0, 18.0)];
        self.painter.add(Shape::convex_polygon(pts, PANEL, Stroke::new(self.l(1.6).max(0.7), SILK_SOFT)));
        self.text_w(x - 7.0 * (self.s / self.ps), y, 10.0, 17.0, "VCA");
    }

    /// Black knob with a knurled skirt, a white pointer line and a printed dial.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn knob_face(&self, x: f32, y: f32, r: f32, frac: f32, dial: Dial, ghost: Option<f32>, hot: bool) {
        let c = self.p(x, y);
        let rp = self.l(r);
        let a0 = -1.25 * PI;
        let sweep = 1.5 * PI;
        let ticks = 11;
        for i in 0..ticks {
            let a = a0 + i as f32 / (ticks - 1) as f32 * sweep;
            let dir = Vec2::new(a.cos(), a.sin());
            self.painter.line_segment([c + dir * (rp + self.l(4.0)), c + dir * (rp + self.l(9.0))], Stroke::new(self.l(1.6).max(0.7), SILK));
            let numeral = match dial {
                Dial::Unit => Some(i.to_string()),
                Dial::Bipolar => Some(match i - 5 {
                    0 => "0".to_string(),
                    v if v > 0 => format!("+{v}"),
                    v => v.to_string(),
                }),
                Dial::Ticks => None,
            };
            // Every numeral when there is room, else only the two ends: the
            // centre one would sit on the label above the knob.
            let shown = self.s >= ALL_NUMERALS_SCALE || (self.s >= READABLE_SCALE && (i == 0 || i == ticks - 1));
            if let Some(n) = numeral
                && shown
            {
                let px = self.l(10.0).max(MIN_NUMERAL_PX);
                let at = c + dir * (rp + self.l(9.0) + px * 0.75);
                self.painter.text(at, Align2::CENTER_CENTER, n, FontId::proportional(px), SILK_SOFT);
            }
        }
        if let Some(g) = ghost {
            let a = a0 + g * sweep;
            self.painter.circle_filled(c + Vec2::new(a.cos(), a.sin()) * (rp + self.l(6.5)), self.l(4.0).max(1.8), KORG_ORANGE);
        }
        self.knob_cap(x, y, r, frac, hot);
    }

    fn pointer(frac: f32) -> Vec2 {
        let a = -1.25 * PI + frac.clamp(0., 1.) * (1.5 * PI);
        Vec2::new(a.cos(), a.sin())
    }

    /// Stay on the skirt so the ticks, stored-value dot and pointer remain readable.
    pub(super) fn teaching_ring(&self, x: f32, y: f32, r: f32, home: Option<u8>, visit: Option<u8>) {
        let c = self.p(x, y);
        let radius = self.l(r);
        self.painter.circle_stroke(c, radius, Stroke::new(self.l(3.).max(1.3), VFD_CYAN));
        for (position, color) in [(home, VFD_CYAN), (visit, KORG_ORANGE)] {
            if let Some(v) = position {
                let at = c + Self::pointer(f32::from(v) / 127.) * radius;
                let size = self.l(5.).max(2.);
                self.painter.circle_filled(at, size + 0.8, PANEL);
                self.painter.circle_filled(at, size, color);
            }
        }
    }

    /// The cap and pointer of `knob_face`, for a dial that prints a scale of its own.
    pub(super) fn knob_cap(&self, x: f32, y: f32, r: f32, frac: f32, hot: bool) {
        self.knob_reading(x, y, r, Some(frac), hot);
    }

    /// A monitor still has a cap before its first reading, but no invented position.
    pub(super) fn knob_reading(&self, x: f32, y: f32, r: f32, frac: Option<f32>, hot: bool) {
        let c = self.p(x, y);
        let rp = self.l(r);
        self.painter.circle_filled(c + Vec2::new(self.l(2.0), self.l(3.0)), rp, Color32::from_black_alpha(150));
        self.painter.circle_filled(c, rp, KNOB);
        let flutes = 28;
        for i in 0..flutes {
            let a = i as f32 / flutes as f32 * 2.0 * PI;
            let dir = Vec2::new(a.cos(), a.sin());
            self.painter.line_segment([c + dir * rp * 0.78, c + dir * rp * 0.98], Stroke::new(self.l(1.5).max(0.6), Color32::from_rgb(44, 44, 46)));
        }
        let ring = if hot { KORG_ORANGE } else { Color32::from_rgb(58, 58, 60) };
        self.painter.circle_stroke(c, rp, Stroke::new(self.l(1.4).max(0.7), ring));
        self.painter.circle_filled(c, rp * 0.72, Color32::from_rgb(22, 22, 24));
        self.painter.circle_stroke(c, rp * 0.72, Stroke::new(self.l(1.0), Color32::from_rgb(52, 52, 55)));
        let Some(frac) = frac else { return };
        let dir = Self::pointer(frac);
        self.painter.line_segment([c + dir * rp * 0.12, c + dir * rp * 0.95], Stroke::new((rp * 0.13).max(1.2), Color32::from_rgb(240, 240, 236)));
    }

    /// Where the names round a rotary switch stand, from its centre in design units, and the size in
    /// points they share. Each begins beyond its own tick, clears the names beside it and keeps
    /// inside `ring`, the radius of a line printed round them.
    fn names_round(&self, r: f32, steps: &[&str], ang: impl Fn(usize) -> f32, ring: Option<f32>) -> (f32, Vec<Vec2>) {
        /// Clear space round a name in design units, and the least of it in points.
        const GAP: f32 = 2.0;
        const LEAST_GAP_PX: f32 = 0.7;
        /// The same between a name and its tick, which beside a name reads as a dash.
        const TICK_GAP: f32 = 4.0;
        /// The height of a name's capitals as a share of their size.
        const CAPITALS: f32 = 0.72;
        let gap = GAP.max(LEAST_GAP_PX / self.s);
        let (full, begins) = (self.letter_px(11.0), r + 10.0 + TICK_GAP.max(gap));
        let widths: Vec<f32> = steps.iter().map(|name| self.width(name, full) / self.s).collect();
        let mut share = 1.0;
        loop {
            let half: Vec<Vec2> = widths.iter().map(|&w| Vec2::new(w, full / self.s * CAPITALS) * share / 2.0).collect();
            let at: Vec<Vec2> = (0..steps.len())
                .map(|i| {
                    let dir = Vec2::angled(ang(i));
                    let inward = (half[i].x / dir.x.abs().max(1e-3)).min(half[i].y / dir.y.abs().max(1e-3));
                    dir * (r + 26.0).max(begins + inward)
                })
                .collect();
            let apart = (1..at.len()).all(|i| {
                let (away, both) = ((at[i] - at[i - 1]).abs(), half[i] + half[i - 1] + Vec2::splat(gap));
                away.x >= both.x || away.y >= both.y
            });
            let inside = ring.is_none_or(|ring| at.iter().zip(&half).all(|(at, half)| (at.abs() + *half).length() <= ring - gap));
            if (apart && inside) || share < 0.5 {
                return (full * share, at);
            }
            share *= 0.97;
        }
    }

    /// Rotary switch with its position names printed round the top, inside `ring` where a line is
    /// printed round them.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn selector_face(&self, x: f32, y: f32, r: f32, steps: &[&str], idx: usize, ghost: Option<usize>, a0: f32, a1: f32, ring: Option<f32>, hot: bool) {
        let n = steps.len().max(2);
        let ang = |i: usize| (a0 + (a1 - a0) * i as f32 / (n - 1) as f32).to_radians();
        let c = self.p(x, y);
        let rp = self.l(r);
        let (px, places) = self.names_round(r, steps, ang, ring);
        for (i, label) in steps.iter().enumerate() {
            let a = ang(i);
            let dir = Vec2::new(a.cos(), a.sin());
            self.painter.line_segment([c + dir * (rp + self.l(4.0)), c + dir * (rp + self.l(10.0))], Stroke::new(self.l(1.8).max(0.8), SILK));
            if self.overview {
                continue;
            }
            let color = if i == idx { KORG_ORANGE } else if ghost == Some(i) { Color32::from_rgb(200, 130, 90) } else { SILK };
            self.painter.text(c + places[i] * self.s, Align2::CENTER_CENTER, *label, FontId::proportional(px), color);
        }
        self.selector_cap(x, y, r, ang(idx), hot);
    }

    /// The cap and bar of `selector_face`, turned to `a` radians from three o'clock, for a switch
    /// that prints its names itself.
    pub(super) fn selector_cap(&self, x: f32, y: f32, r: f32, a: f32, hot: bool) {
        let c = self.p(x, y);
        let rp = self.l(r);
        self.painter.circle_filled(c + Vec2::new(self.l(2.0), self.l(3.0)), rp, Color32::from_black_alpha(150));
        self.painter.circle_filled(c, rp, KNOB);
        for i in 0..32 {
            let a = i as f32 / 32.0 * 2.0 * PI;
            let dir = Vec2::new(a.cos(), a.sin());
            self.painter.line_segment([c + dir * rp * 0.8, c + dir * rp * 0.98], Stroke::new(self.l(1.5).max(0.6), Color32::from_rgb(44, 44, 46)));
        }
        let ring = if hot { KORG_ORANGE } else { Color32::from_rgb(58, 58, 60) };
        self.painter.circle_stroke(c, rp, Stroke::new(self.l(1.4).max(0.7), ring));
        let dir = Vec2::new(a.cos(), a.sin());
        // Bar-shaped pointer knob, as on the WAVE FORM and SCALE switches.
        let perp = Vec2::new(-dir.y, dir.x) * rp * 0.2;
        let tip = c + dir * rp * 0.92;
        let tail = c - dir * rp * 0.55;
        self.painter.add(Shape::convex_polygon(
            vec![tail + perp, tip + perp * 0.7, tip - perp * 0.7, tail - perp],
            Color32::from_rgb(26, 26, 28),
            Stroke::new(self.l(1.0), Color32::from_rgb(70, 70, 72)),
        ));
        self.painter.line_segment([c + dir * rp * 0.1, tip], Stroke::new((rp * 0.1).max(1.2), Color32::from_rgb(240, 240, 236)));
    }

    /// Chrome jack socket with a hex nut.
    pub(super) fn jack_face(&self, x: f32, y: f32, hot: bool) {
        let c = self.p(x, y);
        let r = self.l(15.0);
        if hot {
            self.painter.circle_stroke(c, r * 1.35, Stroke::new(self.l(3.0).max(1.5), KORG_ORANGE));
        }
        let hex: Vec<Pos2> = (0..6)
            .map(|i| {
                let a = (i as f32 * 60.0 + 30.0).to_radians();
                c + Vec2::new(a.cos(), a.sin()) * r
            })
            .collect();
        self.painter.add(Shape::convex_polygon(hex, Color32::from_rgb(168, 170, 174), Stroke::new(self.l(1.0), Color32::from_rgb(90, 92, 96))));
        self.painter.circle_filled(c, r * 0.74, Color32::from_rgb(214, 216, 220));
        self.painter.circle_stroke(c, r * 0.74, Stroke::new(self.l(1.0), Color32::from_rgb(120, 122, 126)));
        self.painter.circle_filled(c, r * 0.46, Color32::from_rgb(8, 8, 9));
    }

    /// Small slide switch; down is ON.
    pub(super) fn switch_face(&self, x: f32, y: f32, on: bool, orange: bool, ghost: bool, hot: bool) {
        let track = Rect::from_two_pos(self.by(x, y, -7.0, -15.0), self.by(x, y, 7.0, 15.0));
        self.painter.rect_filled(track, self.l(2.0), SLOT);
        let edge = if ghost { KORG_ORANGE } else if hot { SILK } else { Color32::from_rgb(80, 80, 82) };
        self.painter.rect_stroke(track, self.l(2.0), Stroke::new(self.l(1.2).max(0.6), edge), StrokeKind::Middle);
        let cy = if on { 7.0 } else { -7.0 };
        let cap = Rect::from_two_pos(self.by(x, y, -6.0, cy - 7.0), self.by(x, y, 6.0, cy + 7.0));
        let color = if orange { Color32::from_rgb(214, 88, 40) } else { Color32::from_rgb(150, 152, 156) };
        self.painter.rect_filled(cap, self.l(1.5), color);
        for k in [-3.0, 0.0, 3.0] {
            self.painter.line_segment([self.by(x, y, -4.5, cy + k), self.by(x, y, 4.5, cy + k)], Stroke::new(self.l(0.9), Color32::from_black_alpha(110)));
        }
    }

    /// The bar at a control that is kept as it is, `r` from its centre: under it, where a dial has
    /// no ticks, or over it with `r` below zero.
    pub(super) fn kept_bar(&self, x: f32, y: f32, r: f32) {
        let size = (KEPT_BAR * self.s).max(KEPT_BAR_MIN_PX);
        let away = self.l(r.abs()) + self.l(4.0).max(1.4) + size.y / 2.0;
        let bar = Rect::from_center_size(self.p(x, y) + Vec2::new(0.0, away * r.signum()), size);
        self.painter.rect_filled(bar, size.y * 0.2, SILK);
    }

    pub(super) fn button_face(&self, x: f32, y: f32, w: f32, h: f32, color: Color32, hot: bool) {
        let r = Rect::from_two_pos(self.by(x, y, -w / 2.0, -h / 2.0), self.by(x, y, w / 2.0, h / 2.0));
        self.painter.rect_filled(r.translate(Vec2::new(self.l(1.5), self.l(2.5))), self.l(2.5), Color32::from_black_alpha(150));
        self.painter.rect_filled(r, self.l(2.5), if hot { lerp_color(color, Color32::WHITE, 0.25) } else { color });
        self.painter.rect_stroke(r, self.l(2.5), Stroke::new(self.l(1.0), Color32::from_black_alpha(120)), StrokeKind::Inside);
    }

    pub(super) fn din(&self, x: f32, y: f32) {
        let c = self.p(x, y);
        let r = self.l(22.0);
        self.painter.circle_filled(c, r, Color32::from_rgb(120, 122, 126));
        self.painter.circle_filled(c, r * 0.82, Color32::from_rgb(12, 12, 13));
        for i in 0..5 {
            let a = (180.0 + 45.0 * i as f32).to_radians();
            self.painter.circle_filled(c + Vec2::new(a.cos(), a.sin()) * r * 0.5, r * 0.08, Color32::from_rgb(150, 150, 150));
        }
    }

    /// Walnut with grain running along the board.
    pub(super) fn wood(&self, x0: f32, y0: f32, x1: f32, y1: f32, along_x: bool) {
        let r = self.rect(x0, y0, x1, y1);
        let painter = self.painter.with_clip_rect(r.intersect(self.painter.clip_rect()));
        painter.rect_filled(r, self.l(4.0), WOOD);
        let (len, across) = if along_x { (r.width(), r.height()) } else { (r.height(), r.width()) };
        let lines = (across / self.l(7.0)).max(3.0) as usize;
        for k in 0..lines {
            let t = (k as f32 + 0.5) / lines as f32;
            let color = if k % 3 == 0 { WOOD_DARK } else if k % 5 == 1 { WOOD_LIGHT } else { Color32::from_rgb(84, 52, 34) };
            let phase = k as f32 * 1.7;
            let pts: Vec<Pos2> = (0..=48)
                .map(|i| {
                    let u = i as f32 / 48.0;
                    let wobble = (u * 7.0 + phase).sin() * across * 0.012 + (u * 19.0 + phase * 2.0).sin() * across * 0.005;
                    if along_x {
                        Pos2::new(r.left() + u * len, r.top() + t * across + wobble)
                    } else {
                        Pos2::new(r.left() + t * across + wobble, r.top() + u * len)
                    }
                })
                .collect();
            painter.add(Shape::line(pts, Stroke::new(self.l(1.2).max(0.6), color)));
        }
        painter.rect_stroke(r, self.l(4.0), Stroke::new(self.l(1.5), Color32::from_rgb(48, 28, 18)), StrokeKind::Inside);
    }

    pub(super) fn panel(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let r = self.rect(x0, y0, x1, y1);
        self.painter.rect_filled(r, 0.0, PANEL);
        self.painter.rect_stroke(r, 0.0, Stroke::new(self.l(1.5), Color32::from_rgb(70, 70, 72)), StrokeKind::Inside);
    }

    /// Walnut, the gap and one charcoal panel, `w` by `h` with its boards `side`, `top` and `foot` wide.
    pub(super) fn case(&self, w: f32, h: f32, side: f32, top: f32, foot: f32) {
        self.wood(0.0, 0.0, w, h, false);
        self.wood(0.0, 0.0, w, top, true);
        self.wood(0.0, h - foot, w, h, true);
        self.painter.rect_filled(self.rect(side - 3.0, top - 3.0, w - side + 3.0, h - foot + 3.0), 0.0, Color32::from_rgb(12, 12, 13));
        self.panel(side, top, w - side, h - foot);
    }

    /// The maker's line at the head of a unit, `lower` than its printed place where something
    /// stands over it. The model's name is printed a little under the line, and is lowered only
    /// as far as the line itself comes down past it.
    pub(super) fn header(&self, model: &str, lower: f32) {
        self.lines(138.0, HEADER_Y + lower, 30.0, 70.0, "KORG", SILK, Align2::LEFT_CENTER);
        self.lines(214.0, HEADER_Y + lower, 23.0, 270.0, "POLYPHONIC SYNTHESIZER", SILK, Align2::LEFT_CENTER);
        self.text(540.0, HEADER_Y + lower.max(6.0), 13.0, model);
    }
}

pub(super) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

#[cfg(test)]
pub(super) mod tests {
    use eframe::egui::{Context, RawInput};

    use super::*;

    /// What `draw` paints on a page of its own, in order, with a pen of the two scales `ps` and `s`.
    /// Nothing is rendered.
    pub(in crate::app) fn drawn(size: Vec2, ps: f32, s: f32, draw: impl Fn(&Pen)) -> Vec<Shape> {
        let input = || RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
        let mut output = Context::default().run_ui(input(), |ui| {
            draw(&Pen { painter: ui.painter().clone(), origin: Pos2::ZERO, ps, s, dx: 0.0, dy: 0.0, overview: false });
        });
        let shapes = std::mem::take(&mut output.shapes);
        output.drop_without_applying_deltas();
        shapes.into_iter().map(|clipped| clipped.shape).collect()
    }

    fn bounds(shapes: &[Shape]) -> Rect {
        shapes.iter().map(Shape::visual_bounding_rect).fold(Rect::NOTHING, Rect::union)
    }

    /// The scale of positions moves a part and leaves its size alone.
    #[test]
    fn a_part_keeps_its_size_when_only_positions_are_scaled() {
        type Part = (&'static str, fn(&Pen));
        let parts: [Part; 10] = [
            ("knob", |pen| pen.knob_face(60.0, 50.0, 30.0, 0.3, Dial::Unit, Some(0.5), false)),
            ("selector", |pen| pen.selector_face(60.0, 50.0, 30.0, &["A", "B", "C"], 1, None, -172.0, -8.0, None, false)),
            ("switch", |pen| pen.switch_face(60.0, 50.0, true, true, false, false)),
            ("bar of a kept control", |pen| pen.kept_bar(60.0, 50.0, 24.0)),
            ("button", |pen| pen.button_face(60.0, 50.0, 28.0, 24.0, SILK, false)),
            ("jack", |pen| pen.jack_face(60.0, 50.0, true)),
            ("lamp", |pen| pen.led(60.0, 50.0, KORG_ORANGE, 1.0)),
            ("screw", |pen| pen.screw(60.0, 50.0)),
            ("arc", |pen| pen.arc(60.0, 50.0, 30.0, -90.0, 90.0)),
            ("amplifier", |pen| pen.vca(60.0, 50.0)),
        ];
        for (name, part) in parts {
            let same = bounds(&drawn(Vec2::splat(400.0), 0.8, 0.8, part));
            let apart = bounds(&drawn(Vec2::splat(400.0), 2.0, 0.8, part));
            let expected = same.translate(Vec2::new(60.0, 50.0) * (2.0 - 0.8));
            assert!((expected.min - apart.min).length() < 0.01 && (expected.max - apart.max).length() < 0.01, "{name}: {apart:?}, not {expected:?}");
        }
    }

    /// Lines of several sizes begin at one x, by their ink.
    #[test]
    fn lines_of_every_size_start_their_ink_at_one_place() {
        for (px, text) in [(66.0, "CHIRP"), (66.0, "VOCODER"), (40.0, "MATCH"), (22.0, "FOLLOWS YOU"), (14.0, "in C major")] {
            let shapes = drawn(Vec2::splat(600.0), 1.0, 0.86, |pen| {
                pen.ink_left(44.0, 80.0, px, text, SILK);
            });
            let [.., Shape::Text(line)] = &shapes[..] else { panic!("no text: {shapes:?}") };
            let first = &line.galley.rows[0].glyphs[0];
            let ink = line.pos.x + first.pos.x + first.uv_rect.offset.x;
            assert!((ink - 44.0).abs() < 0.01, "{text} at {px} begins at {ink}");
        }
    }
}
