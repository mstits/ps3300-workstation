//! What each Stage mode has to show, as plain values ([`Look`]), and two figures that are drawn round:
//! the loop as a tape and the 36 generators as rings. The modes' own faces are drawn from their looks
//! by `stage_play::faces`.
//!
//! A figure is a function of a pen, a half side in points and a plain look. It draws and decides
//! nothing: what sounds and what was heard are in the look, worked out before. The pen stands on the
//! figure's middle ([`Pen::at`]), and a figure keeps inside the square of that half side.
//!
//! A value that is not there is `None`, never 0, and nothing is drawn for it. A look's `Default` is one
//! with nothing published.
//!
//! Angles are degrees clockwise from the top. A knob's travel is the maker's 270 degrees, from -135
//! to 135.

use std::sync::Arc;

use eframe::egui::{Align2, Color32, FontId, Galley, Painter, Pos2, Shape, Stroke, Vec2};
use ps3300_audio::{looper, vocoder};
use ps3300_core::cc::PITCH_CLASS_NAMES;

use super::panel_pen::{PANEL, Pen, SILK, SILK_SOFT, lerp_color};
use super::rings::NoteOrder;
use crate::widgets::{KORG_ORANGE, LED_RED};

#[cfg(test)]
mod round;
#[cfg(test)]
pub(super) mod states;

/// Ink for what is not in use now.
const FAINT: Color32 = Color32::from_rgb(112, 112, 108);
/// The bar while the synth sounds, and while it does not.
const POINTER: Color32 = Color32::from_rgb(240, 240, 236);
const REST: Color32 = Color32::from_rgb(150, 150, 147);
const LAMP_EDGE: Color32 = Color32::from_rgb(20, 20, 20);
/// The body of a cap, its edge, its flat and the flat's edge.
const BODY: Color32 = Color32::from_rgb(14, 14, 15);
const BODY_EDGE: Color32 = Color32::from_rgb(72, 72, 75);
const FLAT: Color32 = Color32::from_rgb(25, 25, 27);
const FLAT_EDGE: Color32 = Color32::from_rgb(58, 58, 61);

/// Parts of a wheel, from the middle out, as shares of its half side: the cap, where the ticks
/// begin, where the unit is named, and the middle of the legends.
const CAP: f32 = 0.585;
const TICK: f32 = 0.618;
const TRACK: f32 = 0.748;
const LEGEND: f32 = 0.905;
/// Lettering on a wheel, as a share of its half side, and how much larger a chosen legend is.
const LEGEND_PX: f32 = 0.118;
const CHOSEN: f32 = 1.3;
/// Two small figures of one height read as one: the half side at which lines have their full width.
const FULL: f32 = 378.0;
/// Lines keep at least this share of their full width.
const LEAST_WIDTH: f32 = 0.72;
/// The least lettering on the smallest figure, points.
const FLOOR: f32 = 11.7;

/// One mark for each of the twelve notes, C first.
pub(super) type Notes = [bool; 12];

/// What is heard now, in the unit of its figure's scale, and where it was just before.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Heard {
    pub at: f32,
    /// 0 to 1. A soft voice is a dimmer lamp, never a smaller one.
    pub level: f32,
    /// How far the lamp has faded, 0 while the voice is there: it goes out a moment after the voice.
    pub gone: f32,
    /// Places it came through and the light left on each, 0 to 1.
    pub trail: Vec<(f32, f32)>,
}

/// What the record of a mode that runs has to show.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Look {
    Sing(SingLook),
    Robot(RobotLook),
    Chirp(ChirpLook),
    Vocoder(VocoderLook),
    Talkbox(TalkboxLook),
    Voice(VoiceLook),
    Match(MatchLook),
    Weird(WeirdLook),
}

// ----- the parts -----------------------------------------------------------

fn direction(deg: f32) -> Vec2 {
    let (sin, cos) = deg.to_radians().sin_cos();
    Vec2::new(sin, -cos)
}

/// A knob's turn at `share` of its travel, held to its ends.
fn turn(share: f32) -> f32 {
    -135.0 + 270.0 * share.clamp(0.0, 1.0)
}

/// Where `v` stands from `a` to `b` by ratio, 0 to 1 inside them.
fn by_ratio(v: f32, a: f32, b: f32) -> f32 {
    (v / a).ln() / (b / a).ln()
}

fn is_near_side(deg: f32) -> bool {
    direction(deg).x.abs() > 0.9
}

/// A place on the page and a half side: the figure itself, or a part of it.
struct Face<'a> {
    painter: &'a Painter,
    c: Pos2,
    r: f32,
}

impl<'a> Face<'a> {
    fn new(pen: &'a Pen, r: f32) -> Self {
        Self { painter: &pen.painter, c: pen.p(0.0, 0.0), r }
    }

    /// A face of half side `r` at `offset` points from this one.
    fn part(&self, offset: Vec2, r: f32) -> Self {
        Self { painter: self.painter, c: self.c + offset, r }
    }

    /// The width of a line of 1 at the full size.
    fn width(&self) -> f32 {
        (self.r / FULL).max(LEAST_WIDTH)
    }

    /// The point `q` points out from the middle.
    fn on(&self, deg: f32, q: f32) -> Pos2 {
        self.c + direction(deg) * q
    }

    /// A line out from the middle, from `q0` to `q1` points.
    fn spoke(&self, deg: f32, q0: f32, q1: f32, width: f32, color: Color32) {
        self.painter.line_segment([self.on(deg, q0), self.on(deg, q1)], Stroke::new(width, color));
    }

    fn arc(&self, q: f32, a0: f32, a1: f32, width: f32, color: Color32) {
        let n = ((a1 - a0).abs() / 2.0).max(12.0) as usize;
        let pts = (0..=n).map(|i| self.on(a0 + (a1 - a0) * i as f32 / n as f32, q)).collect();
        self.painter.add(Shape::line(pts, Stroke::new(width, color)));
    }

    /// A disc with its edge drawn on the radius. egui draws a circle's edge outside it, which would
    /// make a small lamp visibly larger than its size says.
    fn disc(&self, at: Pos2, r: f32, fill: Color32, edge: Stroke) {
        self.painter.circle(at, r - edge.width / 2.0, fill, edge);
    }

    fn laid(&self,px: f32, text: &str, color: Color32) -> Arc<Galley> {
        self.painter.layout_no_wrap(text.to_owned(), FontId::proportional(px), color)
    }

    fn ink_as(&self, at: Pos2, align: Align2, px: f32, text: &str, color: Color32) {
        self.painter.text(at, align, text, FontId::proportional(px), color);
    }

    fn ink(&self, at: Pos2, px: f32, text: &str, color: Color32) {
        self.ink_as(at, Align2::CENTER_CENTER, px, text, color);
    }

    /// A name on the scale. A lit one is larger, since orange alone is darker than ivory; at three
    /// and nine o'clock only as much as leaves the plate and the figure's edge clear.
    fn legend(&self, deg: f32, text: &str, px: f32, lit: bool) {
        let color = if lit { KORG_ORANGE } else { SILK };
        let grow = if !lit {
            1.0
        } else if is_near_side(deg) {
            let wide = self.laid(px, text, color).size().x.max(1.0);
            (2.0 * 0.094 * self.r / wide).clamp(1.0, CHOSEN)
        } else {
            CHOSEN
        };
        self.ink(self.on(deg, self.r * LEGEND), px * grow, text, color);
    }

    /// The body: the maker's shade, edge and flat. No flutes, since no hand turns it.
    fn cap(&self) {
        let (rp, u) = (self.r * CAP, self.r / FULL);
        self.painter.circle_filled(self.c + Vec2::new(3.5, 5.5) * u, rp, Color32::from_black_alpha(150));
        self.disc(self.c, rp, BODY, Stroke::new(2.0 * u, BODY_EDGE));
        self.disc(self.c, rp * 0.90,FLAT, Stroke::new(1.4 * u, FLAT_EDGE));
    }

    /// The maker's bar with its white line: where the synth stands. `share` is how much of the line
    /// is drawn, from the edge inward.
    fn bar(&self, deg: f32, sounds: bool, share: f32) {
        let rp = self.r * CAP;
        let along = direction(deg);
        let across = Vec2::new(-along.y, along.x);
        let corner = |out: f32, side: f32| self.c + (along * out + across * side) * rp;
        self.painter.add(Shape::convex_polygon(
            vec![corner(-0.62, 0.165), corner(0.945, 0.112), corner(0.945, -0.112), corner(-0.62, -0.165)],
            Color32::from_rgb(36, 36, 39),
            Stroke::new(1.8 * self.r / FULL, Color32::from_rgb(84, 84, 87)),
        ));
        let least = if rp > 30.0 { 3.4 } else { 2.4 };
        self.spoke(deg, rp * (0.945 - 0.885 * share), rp * 0.945, (rp * 0.066).max(least), if sounds { POINTER } else { REST });
    }
}

// ----- the modes ---------------------------------------------------------------

/// SING. Angles are degrees from C, 30 a semitone.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct SingLook {
    /// Where the synth's note stands: the last one while nothing sounds. `None` before the first, and
    /// while no mode follows the synth: a grey bar would say that nothing sounds, and keys may.
    pub turn: Option<f32>,
    pub sounds: bool,
    /// The chord's notes.
    pub chosen: Notes,
    /// Notes outside the key. None while no key is set and while MODE is at OFF.
    pub out: Notes,
    /// Where the voice may go before the chord moves.
    pub bracket: Option<(f32, f32)>,
    pub voice: Option<Heard>,
}

/// ROBOT. Angles are degrees from C, 30 a semitone.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct RobotLook {
    /// The note it holds, C 0, or held last; none before the first. The bar stands on one of the
    /// twelve and never between two.
    pub note: Option<usize>,
    pub sounds: bool,
    pub chosen: Notes,
    pub bracket: Option<(f32, f32)>,
    /// Nothing while the voice is inside the bracket.
    pub line: Option<Line>,
    pub voice: Option<Heard>,
}

/// The line from the bracket's end toward the voice past it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Line {
    /// The end it leaves from, and how far past it the voice is, up or down: a whole turn and more
    /// for an octave and more.
    pub end: f32,
    pub way: f32,
    /// How much of the time to the step has run, 0 to 1: how much of the way is drawn.
    pub far: f32,
    /// How far it has faded, 0 while the voice is past the end.
    pub gone: f32,
}

/// CHIRP. Notes are MIDI keys, 60 is C4, and may stand between two.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ChirpLook {
    /// The last one while nothing sounds, and none before the first.
    pub note: Option<f32>,
    pub sounds: bool,
    /// How loud the note is, 0 to 1: how much of the bar's line is drawn.
    pub level: f32,
    /// How far the note is shaken each way, semitones.
    pub swing: f32,
    /// The note's way: (age in seconds, note), newest first.
    pub path: Vec<(f32, f32)>,
    /// The notes it keeps to.
    pub bracket: Option<(f32, f32)>,
    /// The key held.
    pub key: Option<u8>,
    pub voice: Option<Heard>,
}

impl Default for ChirpLook {
    fn default() -> Self {
        Self { note: None, sounds: false, level: 1.0, swing: 0.0, path: Vec::new(), bracket: None, key: None, voice: None }
    }
}

/// VOCODER. Levels are dB under your own loud voice, 0 down to -60.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct VocoderLook {
    /// What comes out, on the voice's own scale. The bar stands on its stop under -60.
    pub out: Option<f32>,
    pub sounds: bool,
    /// The level the words come out from.
    pub gate: f32,
    pub voice: Option<Heard>,
    /// How far each band is open, lowest first, 0 to 1.
    pub words: Option<[f32; 12]>,
}

impl Default for VocoderLook {
    /// The gate is the vocoder's own: the middle of the levels it opens between.
    fn default() -> Self {
        Self { out: None, sounds: false, gate: vocoder::GATE_DB.iter().sum::<f32>() / 2.0, voice: None, words: None }
    }
}

/// The foot of VOCODER's scale.
pub(super) const VOCODER_FLOOR_DB: f32 = -60.0;

/// The words of TALKBOX, back to front, and the hiss.
pub(super) const VOWELS: [&str; 8] = ["OO", "AW", "AH", "UH", "AE", "EH", "EE", "S"];

/// TALKBOX. Resonators are peak frequencies in Hz.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct TalkboxLook {
    pub sent: Option<[f32; 3]>,
    /// Each part of the voice, or none while it is not read.
    pub heard: [Option<f32>; 3],
    /// How far each lamp has faded, 0 while its part is read.
    pub gone: [f32; 3],
    pub sounds: bool,
    /// Which of [`VOWELS`] the resonators are nearest.
    pub word: Option<usize>,
}

/// VOICE. One scale for each part of the voice, and each part on its own panel: LOW on LEFT, MIDDLE
/// on CENTER, HISS on RIGHT.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct VoiceLook {
    /// Shares of each scale: where the part spoke last, while it is silent.
    pub sent: Option<[f32; 3]>,
    pub heard: [Option<f32>; 3],
    /// How far each lamp has faded, 0 while its part is read.
    pub gone: [f32; 3],
    /// The parts that speak now.
    pub sounds: [bool; 3],
}

/// MATCH. A band's level is dB about the sound's own mean, so loudness is out of it. In the middle of a
/// scale stands `voice_match::BAND_MIDDLES_DB`, and the whole of it is `BAND_TRAVEL_DB`.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct MatchLook {
    /// None while no panel is up.
    pub synth: Option<[f32; 3]>,
    pub voice: Option<[f32; 3]>,
    /// How far the lamps have faded, 0 while a voice is there.
    pub gone: f32,
    pub sounds: bool,
    /// The three resonator knobs of LEFT, then CENTER, then RIGHT, 0 to 1. None while they are not
    /// known.
    pub resonators: Option<[f32; 9]>,
}

/// WEIRD's knobs, in rows from the top left, with the shorter name a small face prints.
pub(super) const WEIRD_KNOBS: [(&str, &str); 9] = [
    ("PWM", "PWM"),
    ("CUT OFF", "CUT OFF"),
    ("RESONATOR 1", "RESO 1"),
    ("PITCH", "PITCH"),
    ("AMP MOD", "AMP MOD"),
    ("RESONATOR 2", "RESO 2"),
    ("MG1 INT", "MG1 INT"),
    ("MG1 FREQ", "MG1 FREQ"),
    ("RESONATOR 3", "RESO 3"),
];

/// WEIRD. The knobs stand in rows from the top left: PWM, CUT OFF, RESONATOR 1, PITCH, AMP MOD,
/// RESONATOR 2, MG1 INT, MG1 FREQ, RESONATOR 3.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct WeirdLook {
    pub sounds: bool,
    /// Each knob's turn, 0 to 1: now, then where it was every 10 ms before. Empty while it is not
    /// known.
    pub knobs: [Vec<f32>; 9],
    /// How far each knob has swelled, 0 to 1. 1 for the one that leads; between them while the lead
    /// changes hands.
    pub grown: [f32; 9],
    /// The turns the leader keeps to.
    pub bracket: Option<(f32, f32)>,
    /// How wild it is, 0 to 1.
    pub wild: f32,
}

// ----- the tape ----------------------------------------------------------------

/// LOOP. Times are seconds.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LoopLook {
    pub length: f32,
    pub at: f32,
    pub on: bool,
    /// Where each layer has sound, as shares of the loop, oldest layer first.
    pub layers: Vec<Vec<(f32, f32)>>,
    /// Layers undone that a redo would bring back.
    pub undone: usize,
    /// The layer being recorded: where it began and how long it has run.
    pub take: Option<(f32, f32)>,
}

impl Default for LoopLook {
    /// No loop: the scale of the longest one there can be.
    fn default() -> Self {
        Self { length: looper::MAX_S, at: 0.0, on: false, layers: Vec::new(), undone: 0, take: None }
    }
}

/// Where am I in the loop, and is it recording. One turn is one loop, a ring is a layer, the newest
/// innermost.
pub(super) fn tape(pen: &Pen, r: f32, look: &LoopLook) {
    let face = Face::new(pen, r);
    let (u, rp) = (face.width(), r * CAP);
    let length = look.length.max(looper::MIN_S);
    let place = |t: f32| 360.0 * t / length;
    // A name at most every 30 degrees.
    let step = [0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0].into_iter().find(|step| length / step <= 12.01).unwrap_or(length / 12.0);
    let parts = if step == 5.0 { 5 } else { 4 };
    let part = step / parts as f32;
    for i in (0..).take_while(|&i| i as f32 * part < length - 1e-4) {
        let (long, width, color) = if i % parts == 0 { (0.054, 3.0, SILK) } else { (0.024, 1.4, SILK_SOFT) };
        face.spoke(place(i as f32 * part), r * TICK, r * (TICK + long), width * u, color);
    }
    for t in (0..).map(|i| i as f32 * step).take_while(|t| length - t >= step * 0.55) {
        let name = format!("{}", (f64::from(t) * 100.0).round() / 100.0);
        face.ink(face.on(place(t), r * LEGEND), (r * LEGEND_PX).max(FLOOR), &name, SILK);
    }
    face.ink(face.c + Vec2::new(0.0, r * TRACK), (r * 0.080).max(FLOOR), "SECONDS", SILK_SOFT);
    face.cap();
    if !look.on && look.layers.is_empty() && look.undone == 0 && look.take.is_none() {
        face.ink(face.c + Vec2::new(0.0, rp * 0.36), (r * 0.080).max(FLOOR), "NO LOOP YET", SILK);
    }
    let ring = |i: usize| rp * (0.815 - i as f32 * 0.083);
    let ink = if look.on { Color32::from_rgb(160, 160, 155) } else { FAINT };
    for i in 0..look.layers.len() + look.undone {
        let color = if i < look.layers.len() { ink } else { Color32::from_rgb(74, 74, 73) };
        face.disc(face.c, ring(i), Color32::TRANSPARENT, Stroke::new((1.1 * u).max(0.8), color));
    }
    for (i, sounds) in look.layers.iter().enumerate() {
        for &(from, to) in sounds {
            face.arc(ring(i), 360.0 * from, 360.0 * to, rp * 0.044, ink);
        }
    }
    if let Some((from, ran)) = look.take {
        face.arc(ring(look.layers.len()), place(from), place(from) + place(ran).min(360.0), rp * 0.052, LED_RED);
    }
    // The line alone, and last: a bar's body would hide the layers under it.
    face.spoke(place(look.at), rp * 0.06, rp * 0.985, (rp * 0.066).max(3.4), if look.on { POINTER } else { REST });
}

// ----- the 36 generators -----------------------------------------------------------

/// Each panel's bars, foot and tip as shares of the half side: LEFT outermost, then CENTER, RIGHT.
/// The pointer is held against these and against [`ring_bar`], so it finds a bar where it is drawn.
pub(super) const RING_BARS: [(f32, f32); 3] = [(0.578, 0.678), (0.462, 0.562), (0.350, 0.446)];
/// The plate the bars stand on, the opening in it and the knob in the opening.
const PLATE: f32 = 0.715;
pub(super) const HOLE: f32 = 0.338;
const RATE_KNOB: f32 = 0.190;
/// The track of the beat's lamp, round that knob.
const RATE_TRACK: f32 = 0.262;

/// RINGS. Rates are beats a second.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RingsLook {
    /// The order the notes stand in.
    pub order: NoteOrder,
    /// Each generator's cents from equal temperament, by panel, then note.
    pub cents: [[f32; 12]; 3],
    /// The generators that sound, by panel, then note.
    pub sounds: [Notes; 3],
    /// How light a note's bars are now, 0 to 1: they pulse at their beat.
    pub light: [f32; 12],
    /// The rate asked, 0 for notes that stand together and nothing where no one rate holds, and the
    /// range drift can move it in.
    pub rate: Option<f32>,
    pub bracket: Option<(f32, f32)>,
    /// The rate heard.
    pub heard: Option<f32>,
}

impl Default for RingsLook {
    fn default() -> Self {
        Self { order: NoteOrder::Semitones, cents: [[0.0; 12]; 3], sounds: [[false; 12]; 3], light: [1.0; 12], rate: None, bracket: None, heard: None }
    }
}

/// How far a bar leans for `cents`, degrees. The root lets a small detune show: 2 cents is 9, 50 is
/// 45, and so is everything past it.
fn lean(cents: f32) -> f32 {
    (45.0 * (cents.abs().min(50.0) / 50.0).sqrt()).copysign(cents)
}

/// The two ends of a bar of `panel` on the note at `place` (0 at the top, 12 to a turn), points from
/// the middle of a figure of half side `r`.
pub(super) fn ring_bar(r: f32, panel: usize, place: usize, cents: f32) -> [Vec2; 2] {
    let (foot, tip) = RING_BARS[panel];
    let deg = place as f32 * 30.0;
    let c = direction(deg) * (r * (foot + tip) / 2.0);
    let half = direction(deg + lean(cents)) * (r * (tip - foot) / 2.0 * 0.92);
    [c - half, c + half]
}

/// How wide a bar is, points.
pub(super) fn ring_bar_width(r: f32, sounds: bool) -> f32 {
    if sounds { (r * 0.030).max(3.4) } else { (r * 0.0105).max(1.5) }
}

/// Where a rate stands, 0.05 to 20 a second by ratio, so 1 is at the top.
fn rate_turn(hz: f32) -> f32 {
    turn(by_ratio(hz.max(0.05), 0.05, 20.0))
}

/// Which notes sound on which panel, and how fast they beat.
pub(super) fn rings(pen: &Pen, r: f32, look: &RingsLook) {
    let face = Face::new(pen, r);
    let u = face.width();
    let sounds = |note: usize| look.sounds.iter().any(|panel| panel[note]);
    face.painter.circle_filled(face.c + Vec2::new(3.5, 5.5) * u, r * PLATE, Color32::from_black_alpha(150));
    face.disc(face.c, r * PLATE, BODY, Stroke::new(2.0 * u, BODY_EDGE));
    face.disc(face.c,r * (PLATE - 0.022), FLAT, Stroke::new(1.4 * u, FLAT_EDGE));
    for seam in [0.570, 0.454] {
        face.disc(face.c, r * seam, Color32::TRANSPARENT, Stroke::new(1.2 * u, Color32::from_rgb(44, 44, 47)));
    }
    face.disc(face.c, r * HOLE, PANEL, Stroke::new(1.6 * u, BODY_EDGE));
    for (note, name) in PITCH_CLASS_NAMES.iter().enumerate() {
        let deg = look.order.place(note) as f32 * 30.0;
        face.legend(deg, name, r * LEGEND_PX, sounds(note));
        for panel in 0..RING_BARS.len() {
            let sounds = look.sounds[panel][note];
            let ends = ring_bar(r, panel, look.order.place(note), look.cents[panel][note]).map(|end| face.c + end);
            let color = if sounds { lerp_color(Color32::from_rgb(128, 128, 125), POINTER, look.light[note]) } else { Color32::from_rgb(80, 80, 78) };
            face.painter.line_segment(ends, Stroke::new(ring_bar_width(r, sounds), color));
        }
    }
    for (hz, name) in [(0.05, ""), (0.1, "0.1"), (0.2, ""), (0.5, ""), (1.0, "1"), (2.0, ""), (5.0, ""), (10.0, "10"), (20.0, "")] {
        let deg = rate_turn(hz);
        let (long, width, color) = if name.is_empty() { (0.036, 1.6, SILK_SOFT) } else { (0.050, 2.4, SILK) };
        face.spoke(deg, r * (RATE_KNOB + 0.018), r * (RATE_KNOB + long), (width * u).max(1.0), color);
        if !name.is_empty() && r > 280.0 {
            face.ink(face.on(deg, r * if hz == 1.0 { 0.306 } else { 0.300 }), (r * 0.035).max(FLOOR), name, SILK_SOFT);
        }
    }
    let any = (0..12).any(sounds);
    let knob = face.part(Vec2::ZERO, r * RATE_KNOB / CAP);
    knob.cap();
    // With no one rate the bar rests on its stop, grey: white there would read as no beat at all.
    knob.bar(rate_turn(look.rate.unwrap_or(0.0)), any && look.rate.is_some(), 1.0);
    if let Some((lo, hi)) = look.bracket
        && any
    {
        let (lo, hi) = (rate_turn(lo), rate_turn(hi));
        face.arc(r * RATE_TRACK, lo, hi, (2.0 * u).max(1.2), SILK_SOFT);
        for deg in [lo, hi] {
            face.spoke(deg, r * (RATE_TRACK - 0.016), r * (RATE_TRACK + 0.016), (2.2 * u).max(1.4), SILK);
        }
    }
    if let Some(hz) = look.heard {
        face.disc(face.on(rate_turn(hz), r * RATE_TRACK), (r * 0.0165).max(3.4), LED_RED, Stroke::new(0.8, LAMP_EDGE));
    }
}
