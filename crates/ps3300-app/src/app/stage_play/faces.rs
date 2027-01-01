//! The eight modes' faces. WEIRD monitors the nine moving positions on LEFT.
//! PATCH's three volumes are interactive (`stage_play::patch_out`).
//!
//! White is the synth as it was sent, orange what is chosen, and the open mark
//! under a scale is where the voice is.

use eframe::egui::{Color32, Rect, Shape, Stroke, Vec2, vec2};
use ps3300_core::cc::PITCH_CLASS_NAMES;
use ps3300_core::voice_match::{BAND_MIDDLES_DB, BAND_TRAVEL_DB};

use super::words::key_name;
use super::{Cell, LEAST, Plan, Player, WHITE, dashes, goes_on, hair, slot, stroke};
use crate::app::activity::PANEL_NAMES;
use crate::app::figures::{Look, Notes, VOWELS, WEIRD_KNOBS};
use crate::app::panel_pen::{PANEL, SILK, SILK_SOFT, lerp_color};
use crate::app::stage_live::SUNG_S;
use crate::app::stage_parts::{FAINT, Lay, Page};
use crate::app::stage_switch::StageMode;
use crate::widgets::KORG_ORANGE;

/// The small ticks of a scale.
const DIM: Color32 = Color32::from_rgb(88, 88, 86);
/// The ways the voice's mark points: at a scale over it, and at a slot on its left.
const UP: Vec2 = vec2(0.0, -1.0);
const ASIDE: Vec2 = vec2(-1.0, 0.0);
/// The scale CHIRP sings on, C3 to C9.
const CHIRP_NOTES: (f32, f32) = (48.0, 120.0);
/// The ends of TALKBOX's three scales, Hz.
const RESONATORS_HZ: [(f32, f32); 3] = [(200.0, 1000.0), (600.0, 3000.0), (1700.0, 3600.0)];
/// WEIRD's rows. Each is a speed: its name, what is said while there is none, what sets it, and the
/// three knobs it moves, by their places in [`WEIRD_KNOBS`], as the policy has them.
const SPEEDS: [(&str, &str, &str, [usize; 3]); 3] = [
    ("JAW", "no voice", "How far your mouth is open. It sets the speed of PWM, RESONATOR 2 and MG1 FREQ", [0, 5, 7]),
    ("MOUTH", "no voice", "From OO to EE. It sets the speed of PITCH, CUT OFF and AMP MOD", [3, 1, 4]),
    ("KEYS", "no key", "The highest key held. It sets the speed of RESONATOR 1, RESONATOR 3 and MG1 INT", [2, 8, 6]),
];

pub(super) fn direction(deg: f32) -> Vec2 {
    let (sin, cos) = deg.to_radians().sin_cos();
    vec2(sin, -cos)
}

/// The face of `at.mode` in `cell`.
pub(super) fn face(p: &Page<'_>, plan: &Plan, cell: Cell, at: &Player) {
    // A face as high as the grown page would have letters too wide for its columns.
    let f = Face { p, cell, u: (cell.h() / 313.0).min(if p.big { 1.0 } else { 0.62 }), columns: [6, 7, 8].map(|i| plan.centre(i)), after: plan.edge(9) };
    let look = at.look.as_ref().filter(|_| goes_on(at));
    match at.mode {
        StageMode::Off | StageMode::Sentence | StageMode::Movement => {}
        StageMode::Witness => f.witness(at),
        StageMode::Vocoder => f.vocoder(look),
        StageMode::Chirp => f.chirp(at, look),
        StageMode::Weird => f.weird(at, look),
        StageMode::Talkbox => f.talkbox(look),
        StageMode::Voice => f.voice(look),
        StageMode::Match => f.matched(look),
        StageMode::Robot => f.robot(look),
        StageMode::Sing => f.sing(look),
    }
}

/// MATCH's nine resonators as they were sent, a panel round each of `xs`: three slots `2 r` high about
/// `y` with their numbers under them.
pub(super) fn resonators(p: &Page<'_>, xs: [f32; 3], (y, r): (f32, f32), small: f32, at: &Player) {
    let sent = match &at.look {
        Some(Look::Match(l)) if l.sounds && goes_on(at) => l.resonators,
        _ => None,
    };
    for (panel, x) in xs.into_iter().enumerate() {
        p.ink(x, y - r - small * 0.9, small, PANEL_NAMES[panel]);
        for i in 0..3 {
            let x = x + (i as f32 - 1.0) * 26.0;
            upright(p, x, 13.0, (y - r, y + r), sent.map(|s| s[3 * panel + i]));
            p.ink_as(x, y + r + small * 0.8, small, &(i + 1).to_string(), SILK_SOFT, Lay::Middle);
        }
        let name = PANEL_NAMES[panel];
        let says = sent.map_or(format!("{name} RESONATORS: nothing is sent yet"), |s| {
            let [a, b, c] = [0, 1, 2].map(|i| 10.0 * s[3 * panel + i]);
            format!("{name} RESONATORS {a:.1}, {b:.1}, {c:.1} of 10")
        });
        p.named(p.pen.rect(x - 34.0, y - r, x + 34.0, y + r), &says, "As they were last sent to this panel");
    }
}

/// An upright slot, its middle at `x`, from `y0` down to `y1`, with a bar up to `share`.
fn upright(p: &Page<'_>, x: f32, wide: f32, (y0, y1): (f32, f32), share: Option<f32>) {
    let cell = Cell::new(x - wide / 2.0, y0, x + wide / 2.0, y1);
    slot(p, cell, None, WHITE);
    if let Some(share) = share.filter(|s| *s > 0.0) {
        let inner = p.pen.rect(cell.x0, cell.y0, cell.x1, cell.y1).shrink(1.5 * p.k);
        let top = inner.bottom() - inner.height() * share.min(1.0);
        p.pen.painter.rect_filled(Rect::from_min_max(eframe::egui::pos2(inner.left(), top), inner.max), 0.0, WHITE);
    }
}

struct Face<'a> {
    p: &'a Page<'a>,
    cell: Cell,
    /// How large the parts are, 1 on the large page.
    u: f32,
    /// Three columns, over the last three modes' middles, and where the room after them begins.
    columns: [f32; 3],
    after: f32,
}

impl Face<'_> {
    fn witness(&self, at: &Player) {
        let (xs, (top, foot), wide) = self.three(["FIFTH", "MINOR", "MAJOR"]);
        let root = match at.held.as_slice() {
            [a, b] if a.abs_diff(*b) == 7 && at.sent.iter().all(|s| s.on)
                && at.sent[1..].iter().any(|s| s.volume > 0.0) => Some(*a.min(b)),
            _ => None,
        };
        for (i, x) in xs.into_iter().enumerate() {
            let sent = &at.sent[i];
            let open = sent.on && sent.volume > 0.0;
            upright(self.p, x, wide, (top, foot), open.then_some(sent.volume));
            let text = match (root, i) {
                (Some(k), 1) => key_name(k + 3),
                (Some(k), 2) => key_name(k + 4),
                _ => PANEL_NAMES[i].to_uppercase(),
            };
            self.ink(x, self.second(), self.px(19.0), &text, if open { KORG_ORANGE } else { SILK_SOFT });
        }
    }

    /// Lettering of `v` on the large page.
    fn px(&self, v: f32) -> f32 {
        (v * self.u).max(LEAST)
    }

    fn ink(&self, x: f32, y: f32, px: f32, text: &str, color: Color32) {
        self.p.ink_as(x, y, px, text, color, Lay::Middle);
    }

    /// Where the voice is: an open mark that points at the scale from (x, y), up or to the left.
    fn mark(&self, x: f32, y: f32, towards: Vec2) {
        let (a, side) = (self.px(15.0) * 0.72, vec2(-towards.y, towards.x));
        let at = |v: Vec2| self.p.pen.p(x + v.x, y + v.y);
        let points = vec![at(Vec2::ZERO), at(-towards * a + side * a * 0.62), at(-towards * a - side * a * 0.62)];
        self.p.pen.painter.add(Shape::convex_polygon(points, PANEL, Stroke::new(hair(self.p), SILK)));
    }

    /// What the open mark is, at the face's foot, while there is one to read: at the right, or in the
    /// corner at the left, with the mark as this face has it.
    fn says_mark(&self, there: bool, y: f32, towards: Vec2, from: Lay) {
        if there {
            let px = self.px(17.0);
            let (x, wide) = (if from == Lay::Left { self.cell.x0 + px * 1.3 } else { self.cell.x1 }, px * 0.8);
            let text = self.p.ink_as(x, y, px, "your voice", SILK_SOFT, from);
            // Its middle on the line's, whichever way it points.
            let a = self.px(15.0) * 0.36;
            self.mark(self.p.across(text.left()) - wide + towards.x * a, y + towards.y * a, towards);
        }
    }

    fn vocoder(&self, look: Option<&Look>) {
        let words = match look {
            Some(Look::Vocoder(l)) if l.sounds => l.words,
            _ => None,
        };
        let c = self.cell;
        let px = self.px(24.0);
        let foot = c.y1 - px * 1.6;
        let wide = c.w() / 12.0 * 0.66;
        // The outer slots stand on the cell's own edges.
        for i in 0..12 {
            let x = c.x0 + wide / 2.0 + (c.w() - wide) * i as f32 / 11.0;
            upright(self.p, x, wide, (c.y0, foot), words.map(|w| w[i]));
        }
        let y = c.y1 - px * 0.5;
        self.p.ink_as(c.x0, y, px, "LOW", SILK_SOFT, Lay::Left);
        self.ink(c.mid().0, y, px, "YOUR WORDS", SILK);
        self.p.ink_as(c.x1, y, px, "HIGH", SILK_SOFT, Lay::Right);
    }

    /// Pitch upward on one scale: the key held across it in orange, and what it has sung in the last two
    /// seconds up to now at the right. Beside it how wild the hands have it.
    fn chirp(&self, at: &Player, look: Option<&Look>) {
        let (p, c, u) = (self.p, self.cell, self.u);
        let look = if let Some(Look::Chirp(l)) = look { Some(l) } else { None };
        let px = self.px(22.0);
        let foot = c.y1 - px * 1.5;
        let (top, foot) = (c.y0 + px * 0.5, foot - px * 0.2);
        let y = |note: f32| foot + (top - foot) * ((note - CHIRP_NOTES.0) / (CHIRP_NOTES.1 - CHIRP_NOTES.0)).clamp(0.0, 1.0);
        let wild = c.x1 - self.px(20.0) * 1.35;
        let (x0, x1) = (c.x0 + px * 2.1, wild - self.px(20.0) * 2.6);
        for n in (48..=120u8).step_by(2) {
            let (at, octave) = (y(f32::from(n)), n % 12 == 0);
            if octave {
                p.ink_as(c.x0, at, px, &key_name(n), SILK, Lay::Left);
                stroke(p, (x0 - 10.0 * u, at), (x0, at), SILK);
                stroke(p, (x0 + 4.0 * u, at), (x1, at), lerp_color(PANEL, DIM, 0.55));
            } else {
                stroke(p, (x0 - 5.0 * u, at), (x0, at), DIM);
            }
        }
        stroke(p, (x0, top), (x0, foot), SILK_SOFT);
        let low = c.y1 - px * 0.45;
        let small = self.px(19.0);
        if let Some((phrase, syllable)) = at.phrase {
            let label = format!("Phrase {phrase} · syllable {syllable}");
            let margin = p.wide("now", small).max(p.wide("−2 s", small)) + small * 0.55;
            if p.wide(&label, small) + 2.0 * margin <= x1 - x0 {
                p.ink_as(x0, low, small, "−2 s", SILK_SOFT, Lay::Left);
                p.ink_as(x1, low, small, "now", SILK_SOFT, Lay::Right);
            }
            p.say((x0 + x1) * 0.5, low, small, x1 - x0, &label, WHITE, Lay::Middle,
                "A new phrase starts the syllable count over. The line shows the last two seconds.");
        } else {
            p.ink_as(x0, low, small, "2 seconds ago", SILK_SOFT, Lay::Left);
            p.ink_as(x1, low, small, "now", SILK_SOFT, Lay::Right);
        }
        if let Some(key) = look.and_then(|l| l.key) {
            let at = y(f32::from(key));
            dashes(p, (x0, at), (x1, at), KORG_ORANGE);
            let a = 7.0 * u.max(0.8);
            let points = [(0.0, 0.0), (-a * 1.5, -a), (-a * 1.5, a)].map(|(dx, dy)| p.pen.p(x0 + dx, at + dy));
            p.pen.painter.add(Shape::convex_polygon(points.to_vec(), KORG_ORANGE, Stroke::NONE));
        }
        // A rest is a gap in the line.
        let when = |ago: f32| x1 - (x1 - x0) * ago / SUNG_S;
        let mut run = Vec::new();
        for (ago, note) in at.sung.iter().filter(|_| look.is_some()).take_while(|(ago, _)| *ago <= SUNG_S) {
            match note {
                Some(note) => run.push(p.pen.p(when(*ago), y(*note))),
                None => self.sings(&mut run),
            }
        }
        self.sings(&mut run);

        upright(p, wild, self.px(20.0) * 1.1, (top + px, foot - px), at.energy.filter(|_| goes_on(at)));
        let says = at.energy.map_or("ENERGY: no key performs".to_owned(), |e| format!("ENERGY {:.0}%", 100.0 * e));
        p.named(p.pen.rect(wild - self.px(20.0), top, wild + self.px(20.0), foot), &says, "How worked up the character is, which steers it while a key performs");
        self.ink(wild, top, self.px(20.0), "WILD", SILK_SOFT);
        self.ink(wild, foot, self.px(20.0), "CALM", SILK_SOFT);
    }

    fn sings(&self, run: &mut Vec<eframe::egui::Pos2>) {
        if run.len() > 1 {
            self.p.pen.painter.add(Shape::line(std::mem::take(run), Stroke::new(hair(self.p), WHITE)));
        }
        run.clear();
    }

    /// A closed mixer silences the output, but LEFT's controllers keep moving.
    /// Only the orange lead indication depends on recent sound.
    fn weird(&self, at: &Player, look: Option<&Look>) {
        let (p, c, u) = (self.p, self.cell, self.u);
        let look = if let Some(Look::Weird(l)) = look { Some(l) } else { None };
        let px = self.px(19.0);
        let row = c.h() / 3.0;
        // Reserve room for the largest reading before drawing any dials. A
        // change from 9 to 100 must never shift a cap, label or hover box.
        let digits = p.wide("127", px);
        let gutter = digits + px * 0.4;
        let column = self.columns[1] - self.columns[0];
        let middle = (row - px * 1.35) * 0.5;
        let outer = middle.min((column - gutter - px) * 0.5);
        let radius = outer / p.part(1.0) - 9.0;
        // Center the range between the face divider and the first scale.
        let group = self.columns[0] - (column + outer + gutter * 0.5) * 0.5;
        let center = c.y0 + row + middle;
        self.ink(group, center - px * 0.6, px, "LEFT", SILK);
        self.ink(group, center + px * 0.6, px, "0-127", SILK);
        for (line, (speed, none, tip, knobs)) in SPEEDS.into_iter().enumerate() {
            let y = c.y0 + row * line as f32 + middle;
            for (x, i) in self.columns.into_iter().zip(knobs) {
                let share = look.and_then(|l| l.knobs[i].first()).copied();
                let leads = share.is_some() && look.is_some_and(|l| l.sounds && l.grown[i] > 0.5);
                let dial = x - gutter * 0.5;
                p.scale(dial, y, radius, &[""; 11], if share.is_some() { SILK } else { FAINT });
                p.pen.knob_reading(dial, y, radius, share, false);
                let (name, label) = WEIRD_KNOBS[i];
                let number = dial + outer + gutter - digits * 0.5;
                let half = gutter * 0.5;
                p.pen.painter.rect_filled(p.pen.rect(number - half, y - px * 0.62, number + half, y + px * 0.62), 2.0, super::SLOT);
                let says = if let Some(cc) = share.map(ps3300_core::codec::unit_to_cc) {
                    p.ink_as(number + digits * 0.5, y, px, &cc.to_string(), WHITE, Lay::Right);
                    format!("LEFT {name} · {cc} / 127")
                } else {
                    self.ink(number, y, px, "-", SILK);
                    format!("LEFT {name} · no reading")
                };
                self.ink(x, y + outer + px * 0.55, px, label, if leads { KORG_ORANGE } else { SILK });
                let area = p.pen.rect(x - column * 0.48, y - outer, x + column * 0.48, y + outer + px * 1.15);
                p.named(area, &says, &format!("{says}\nWEIRD moves this dial automatically. {speed} sets its speed."));
            }
            let share = at.speeds[line].filter(|_| goes_on(at));
            // Keep a gap between a three-digit reading and the speed bar.
            let (x0, x1, half) = (self.after + px * 0.3, c.x1, 7.0 * u.max(0.7));
            self.ink((x0 + x1) / 2.0, y - px * 0.85, px, speed, SILK);
            slot(p, Cell::new(x0, y + px * 0.35 - half, x1, y + px * 0.35 + half), share, WHITE);
            let says = share.map_or(format!("{speed}: {none}"), |s| format!("{speed} {:.1} of 10", 10.0 * s));
            p.named(p.pen.rect(x0, y - px * 1.4, x1, y + px * 0.35 + half), &says, tip);
        }
    }

    /// A needle from (x, y): a sliver that ends in a point.
    fn needle(&self, (x, y): (f32, f32), d: Vec2, long: f32, half: f32) {
        let side = vec2(-d.y, d.x) * half;
        let at = |v: Vec2| self.p.pen.p(x + v.x, y + v.y);
        self.p.pen.painter.add(Shape::convex_polygon(vec![at(side), at(d * long), at(-side)], WHITE, Stroke::NONE));
    }

    /// The vowels from OO to EE on one line with S off it, and the three resonators under them.
    fn talkbox(&self, look: Option<&Look>) {
        let (p, c, u) = (self.p, self.cell, self.u);
        let look = if let Some(Look::Talkbox(l)) = look { Some(l) } else { None };
        let px = self.px(30.0);
        let y = c.y0 + px * 0.6;
        // As much room between any two words, and more before the S.
        let wide = VOWELS.map(|v| p.wide(v, px));
        let gap = (c.w() - wide.iter().sum::<f32>()) / 7.8;
        let x = |i: usize| c.x0 + wide[..i].iter().sum::<f32>() + wide[i] / 2.0 + gap * (i as f32 + if i == 7 { 0.8 } else { 0.0 });
        let line = y + px * 0.85;
        for (i, word) in VOWELS.into_iter().enumerate() {
            let on = look.is_some_and(|l| l.sounds && l.word == Some(i));
            let ink = if on { KORG_ORANGE } else { SILK };
            self.ink(x(i), y, px, word, ink);
            stroke(p, (x(i), line), (x(i), line + 9.0 * u), ink);
        }
        stroke(p, (x(0), line), (x(6), line), SILK_SOFT);
        let small = self.px(19.0);
        let from = line + 40.0 * u;
        let row = (c.y1 - from) / 3.0;
        let (x0, x1) = (c.x0 + p.wide("SHUT", small).max(p.wide("DARK", small)) + small, c.x1 - p.wide("BRIGHT", small) - small);
        for (i, (low, high)) in [("SHUT", "OPEN"), ("BACK", "FRONT"), ("DARK", "BRIGHT")].into_iter().enumerate() {
            let y = from + row * (i as f32 + 0.32);
            let share = |hz: f32| ((hz / RESONATORS_HZ[i].0).ln() / (RESONATORS_HZ[i].1 / RESONATORS_HZ[i].0).ln()).clamp(0.0, 1.0);
            p.ink_as(c.x0, y, small, low, SILK_SOFT, Lay::Left);
            p.ink_as(x1 + small, y, small, high, SILK_SOFT, Lay::Left);
            let high = 9.0 * u.max(0.75);
            slot(p, Cell::new(x0, y - high, x1, y + high), look.filter(|l| l.sounds).and_then(|l| l.sent).map(|s| share(s[i])), WHITE);
            if let Some(hz) = look.and_then(|l| l.heard[i]) {
                self.mark(x0 + (x1 - x0) * share(hz), y + high + 3.0, UP);
            }
        }
        self.says_mark(look.is_some_and(|l| l.heard.iter().any(Option::is_some)), c.y1 - small * 0.4, UP, Lay::Right);
    }

    /// Three upright slots with their names under them and room for a second row of print. Gives their
    /// places, the slots' top and foot, and their width.
    fn three(&self, names: [&str; 3]) -> ([f32; 3], (f32, f32), f32) {
        let px = self.px(24.0);
        let xs = self.columns;
        let name = self.second() - (px + self.px(19.0)) * 0.6;
        let foot = name - px * 0.85;
        for (x, text) in xs.into_iter().zip(names) {
            self.ink(x, name, px, text, SILK);
        }
        (xs, (self.cell.y0, foot), 46.0 * self.u)
    }

    /// The middle of the second row of print under the slots, over the line that names the mark.
    fn second(&self) -> f32 {
        self.cell.y1 - 6.0 * self.u - self.px(19.0) * 1.3
    }

    /// The voice's mark beside the slot at `x`.
    fn beside(&self, x: f32, wide: f32, (top, foot): (f32, f32), share: Option<f32>) {
        if let Some(share) = share {
            self.mark(x + wide / 2.0 + 4.0, foot + (top - foot) * share.clamp(0.0, 1.0), ASIDE);
        }
    }

    /// Three parts of the voice, a panel each.
    fn voice(&self, look: Option<&Look>) {
        let look = if let Some(Look::Voice(l)) = look { Some(l) } else { None };
        let (xs, span, wide) = self.three(["LOW", "MIDDLE", "HISS"]);
        for (i, x) in xs.into_iter().enumerate() {
            upright(self.p, x, wide, span, look.filter(|l| l.sounds[i]).and_then(|l| l.sent).map(|s| s[i]));
            self.beside(x, wide, span, look.and_then(|l| l.heard[i]));
            self.ink(x, self.second(), self.px(19.0), PANEL_NAMES[i], SILK_SOFT);
        }
        self.says_mark(look.is_some_and(|l| l.heard.iter().any(Option::is_some)), self.cell.y1 - 6.0 * self.u, ASIDE, Lay::Right);
    }

    /// The synth's tone about a sound with no more of one part than of another.
    fn matched(&self, look: Option<&Look>) {
        let p = self.p;
        let look = if let Some(Look::Match(l)) = look { Some(l) } else { None };
        let (xs, (top, foot), wide) = self.three(["LOW", "MIDDLE", "HIGH"]);
        let share = |db: [f32; 3], i: usize| (0.5 + (db[i] - BAND_MIDDLES_DB[i]) / BAND_TRAVEL_DB).clamp(0.0, 1.0);
        let middle = (top + foot) / 2.0;
        for (i, x) in xs.into_iter().enumerate() {
            upright(p, x, wide, (top, foot), None);
            if let Some(db) = look.filter(|l| l.sounds).and_then(|l| l.synth) {
                let y = foot + (top - foot) * share(db, i);
                let rect = p.pen.rect(x - wide / 2.0, y, x + wide / 2.0, middle).shrink2(vec2(1.5 * p.k, 0.0));
                p.pen.painter.rect_filled(rect, 0.0, WHITE);
            }
            stroke(p, (x - wide * 0.8, middle), (x + wide * 0.8, middle), SILK);
            self.beside(x, wide, (top, foot), look.and_then(|l| l.voice).map(|v| share(v, i)));
        }
        let px = self.px(19.0);
        for (word, y) in [("MORE", top + px * 0.5), ("LESS", foot - px * 0.5)] {
            p.ink_as(self.cell.x0, y, px, word, SILK_SOFT, Lay::Left);
        }
        self.says_mark(look.is_some_and(|l| l.voice.is_some()), self.cell.y1 - 6.0 * self.u, ASIDE, Lay::Right);
    }

    /// Twelve steps and nothing between them.
    fn robot(&self, look: Option<&Look>) {
        let (p, c) = (self.p, self.cell);
        let look = if let Some(Look::Robot(l)) = look { Some(l) } else { None };
        let px = self.px(24.0);
        let (wide, rise) = (c.w() / 12.0, (c.h() - px * 4.6) / 11.0);
        let foot = c.y1 - px * 2.4;
        let y = |i: usize| foot - rise * i as f32;
        for (i, name) in PITCH_CLASS_NAMES.into_iter().enumerate() {
            let on = look.is_some_and(|l| l.sounds && l.chosen[i]);
            let ink = if on { KORG_ORANGE } else { SILK };
            let (a, b) = (c.x0 + wide * i as f32, c.x0 + wide * (i + 1) as f32);
            stroke(p, (a, y(i)), (b, y(i)), if on { KORG_ORANGE } else { SILK_SOFT });
            if i < 11 {
                stroke(p, (b, y(i)), (b, y(i + 1)), SILK_SOFT);
            }
            self.ink((a + b) / 2.0, y(i) - px * 0.8, px, name, ink);
        }
        // The voice under the stair, which it may stand between two steps of.
        if let Some(voice) = look.and_then(|l| l.voice.as_ref()) {
            let note = (voice.at / 30.0).rem_euclid(12.0);
            let x = c.x0 + wide * (note + 0.5).min(12.0);
            let step = ((note + 0.5) as usize).min(11);
            self.mark(x, y(step) + 5.0, UP);
        }
        self.says_mark(look.is_some_and(|l| l.voice.is_some()), c.y1 - px * 0.5, UP, Lay::Right);
    }

    /// The twelve notes round a wheel, the chord in orange.
    fn sing(&self, look: Option<&Look>) {
        let (p, c, u) = (self.p, self.cell, self.u);
        let look = if let Some(Look::Sing(l)) = look { Some(l) } else { None };
        let px = self.px(24.0);
        let (x, y) = (self.columns[1], c.mid().1);
        let r = c.h() / 2.0 - px * 1.15;
        let (chosen, out): (Notes, Notes) = look.map_or(([false; 12], [false; 12]), |l| (if l.sounds { l.chosen } else { [false; 12] }, l.out));
        let spoke = |deg: f32, a: f32, b: f32, ink: Color32| {
            let d = direction(deg);
            stroke(p, (x + d.x * a, y + d.y * a), (x + d.x * b, y + d.y * b), ink);
        };
        for (i, name) in PITCH_CLASS_NAMES.into_iter().enumerate() {
            let deg = i as f32 * 30.0;
            let ink = if chosen[i] { KORG_ORANGE } else if out[i] { FAINT } else { SILK };
            spoke(deg, r * 0.86, r, ink);
            for part in 1..4 {
                spoke(deg + part as f32 * 7.5, r * 0.94, r, DIM);
            }
            let d = direction(deg) * (r + px * 0.74);
            // A sharp is wider, and stands off to the side it is on.
            let off = if name.len() > 1 { direction(deg).x * px * 0.25 } else { 0.0 };
            self.ink(x + d.x + off, y + d.y, px, name, ink);
        }
        if let Some(l) = look {
            if let (Some(turn), true) = (l.turn, l.sounds) {
                self.needle((x, y), direction(turn), r * 0.68, 4.0 * u.max(0.8));
            }
            if let Some(voice) = &l.voice {
                let d = direction(voice.at);
                self.mark(x + d.x * r * 0.84, y + d.y * r * 0.84, d);
            }
        }
        // The corner is clear of the wheel.
        self.says_mark(look.is_some_and(|l| l.voice.is_some()), c.y1 - self.px(17.0) * 0.4, UP, Lay::Left);
    }
}
