//! RINGS: the PS-3300's 36 tone generators as three rings of twelve, in Stage Mode.
//!
//! Angle is pitch class and ring is panel: LEFT outside, CENTER in the middle, RIGHT inside, round
//! a small knob. Each generator has a bar that leans by its cents from equal temperament, on a
//! square-root scale so that two cents show. Two generators on different panels within 50 cents of
//! each other beat as one note, and that note's bars pulse once per beat. `figures::rings` draws
//! them; what they show and what the words beside them say is worked out here ([`Reading`]).
//!
//! Everything on the rings is what the synth is asked for: the pitch is SCALE, COARSE, FINE and
//! the pot through its law and its calibration, never the key alone. One thing is heard: the beat
//! rate a running `hold_beating_drone` measures, a red lamp round the knob whose bar is the rate
//! asked. The synth's own level is one mix of all panels, so no bar claims it; hovering says it.
//!
//! The keys come from the send log ([`KeysOnWire`]), not from the engine status: the status gives a
//! drone on two panels as one on all panels, and says nothing of the notes a mode plays by itself.
//!
//! The view changes nothing.

use std::cmp::Ordering;
use std::collections::HashMap;

use eframe::egui::{Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo};
use ps3300_core::beat_clocks::{COINCIDENCE_MAX_CENTS, KEY_DRIFT_CENTS_PER_MINUTE, MAX_PULSE_HZ};
use ps3300_core::cc::{CC_ALL_NOTES_OFF, CC_ALL_SOUND_OFF, panel as pn};
use ps3300_core::codec::{OctaveFootage, SelectorEnum, ten_bit_to_bipolar};
use ps3300_core::hardware::CcTarget;
use ps3300_core::pot_law::PotLaw;
use ps3300_core::profile::{PanelCorrection, SessionTuning};
use ps3300_core::scala::{PITCH_CLASS_NAMES, pot_sounds};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::{beats, curves};
use ps3300_mcp::beat_clock_tools::UNCALIBRATED_SPREAD_CENTS;
use ps3300_mcp::measure::{DRIFT_CENTS, footage_semitones};
use ps3300_midi::send_log::{Outcome, SendLog};
use ps3300_midi::{Capabilities, Engine, EngineStatus, ProgramImage, ServoStatus, WireLayout};

use super::activity::PANEL_NAMES;
use super::figures::{self, HOLE, RING_BARS, RingsLook, ring_bar, ring_bar_width};
use super::panel_pen::Pen;

/// Two pitch classes closer than this, cents, get a bridge.
const BRIDGE_CENTS: f64 = 50.0;
/// Partials looked at for a beat.
const MAX_PARTIAL: u32 = 8;
/// A beat slower than this, Hz, is no beat as set: only drift moves it. Every rate that would print
/// as 0.00 Hz is under it.
const STILL_HZ: f64 = 5e-3;
/// The most MG1 may bend two panels against each other, cents, for their rate still to be given, as
/// "about". Past it the beat has no one rate.
const BEND_MAX_CENTS: f64 = 10.0;
/// The fastest beat the bars pulse at, Hz: five frames a beat at 50 ms. Over it they stay white.
const PULSE_SHOWN_HZ: f64 = 4.0;
/// The lowest key of the octave the rates at rest are worked out for.
const REST_KEY: u8 = 60;

/// What the figure shows and how, on hover where nothing in it answers for itself.
pub const ABOUT: &str = "The 36 tone generators. Angle is the note, ring is the panel: LEFT outside, CENTER, RIGHT inside. A bar leans by \
    its cents from equal, on a square-root scale: 2 cents leans 9 degrees, 50 cents 45. A wide bar sounds.\n\nTwo panels a few cents apart \
    swell and fade together: that is a beat. The note's bars go from white to grey and back once a beat. They show the rate, not the moment \
    of the beat. Over 4 a second they stay white.\n\nThe knob in the middle reads beats a second. Its bar is the rate worked out from SCALE, \
    COARSE, FINE and the pots, grey while nothing sounds; the bracket is what drift can do to it. The red lamp is the rate heard, only \
    while a beating drone is held. While MG1 bends two panels by up to 10 cents the rate stands as about; past that there is no one \
    rate.\n\nHover a bar, the knob or the words for the rest.\n\nReads only.";

// ----- what sounds ---------------------------------------------------------

/// The keys held on each MIDI channel, followed from the messages the port took.
#[derive(Debug, Default)]
pub struct KeysOnWire {
    /// The number of the next message to read.
    next: u64,
    /// One bit a key, per channel.
    on: [u128; 16],
    layout: Option<WireLayout>,
    /// Messages were overwritten before they were read, and nothing has cleared the keys since.
    pub missed: bool,
}

impl KeysOnWire {
    /// Take in what was sent since the last call. `connected` is whether the port is open.
    ///
    /// Only a message the port accepted counts. A new connection opens with All Notes Off on every
    /// channel, so a port that closed and opened again between two calls clears here as well.
    pub fn observe(&mut self, log: &SendLog, connected: bool, layout: WireLayout) {
        let (messages, lost) = log.messages_from(self.next);
        self.next += messages.len() as u64 + lost;
        self.take(messages.iter().filter_map(|m| Some((m.outcome, m.bytes()?))), lost, connected, layout);
    }

    /// `sent` is what went to the port since the last call and what became of it, oldest first, after
    /// `lost` messages nobody read.
    fn take<'a>(&mut self, sent: impl Iterator<Item = (Outcome, &'a [u8])>, lost: u64, connected: bool, layout: WireLayout) {
        if lost > 0 {
            self.on = [0; 16];
            self.missed = true;
        }
        for (_, m) in sent.filter(|&(outcome, _)| outcome == Outcome::Accepted) {
            let &[status, a, b] = m else { continue };
            let (channel, bit) = (usize::from(status & 0x0F), 1u128 << (a & 0x7F));
            match (status & 0xF0, a) {
                (0x90, _) if b > 0 => self.on[channel] |= bit,
                (0x80 | 0x90, _) => self.on[channel] &= !bit,
                (0xB0, CC_ALL_NOTES_OFF | CC_ALL_SOUND_OFF) => {
                    self.on[channel] = 0;
                    self.missed = false;
                }
                _ => {}
            }
        }
        if !connected || self.layout.is_some_and(|was| was != layout) {
            self.on = [0; 16];
            self.missed = false;
        }
        self.layout = Some(layout);
    }

    /// The keys sent to each panel, one bit a key: channels 1 to 3 are LEFT, CENTER and RIGHT on a
    /// multi-channel synth, and any other plays all three.
    pub fn panels(&self, layout: WireLayout) -> [u128; 3] {
        if layout.multi_channel { [self.on[0], self.on[1], self.on[2]] } else { [self.on.iter().fold(0, |all, k| all | k); 3] }
    }
}

/// `keys` as one bit each.
pub fn key_bits(keys: &[u8]) -> u128 {
    keys.iter().fold(0, |bits, k| bits | 1u128 << (k & 0x7F))
}

/// The keys in `bits`, lowest first.
pub(super) fn keys_in(bits: u128) -> impl Iterator<Item = u8> {
    (0..128u8).filter(move |k| bits >> k & 1 == 1)
}

/// The keys held on the synth's own keyboard, per panel: it plays LEFT on a multi-channel synth.
pub fn own_keys(held: &[u8], layout: WireLayout) -> [u128; 3] {
    let held = key_bits(held);
    if layout.multi_channel { [held, 0, 0] } else { [held; 3] }
}

/// COARSE as the synth holds it, in semitones and unrounded: the 10-bit value of `image`, the copy
/// of its edit buffer, or the live patch's while there is no copy.
pub fn coarse_semitones(image: Option<&ProgramImage>, patch: &SemanticPatch) -> [f64; 3] {
    std::array::from_fn(|p| {
        let held = image.and_then(|i| i.ten_bit(CcTarget::Panel(p as u8), pn::SG_COARSE));
        f64::from(held.map_or(patch.panels[p].coarse_semitones, |x| ten_bit_to_bipolar(x, 7.0)))
    })
}

/// One panel as the rings read it.
#[derive(Debug, Clone, Copy)]
pub struct PanelIn {
    /// Its mixer channel is switched on.
    pub on: bool,
    /// The mixer volume and SUSTAIN, 0 to 1.
    pub volume: f64,
    pub sustain: f64,
    pub scale: OctaveFootage,
    /// COARSE in semitones, unrounded.
    pub coarse: f64,
    /// FINE and the 12 pots as the synth holds them, cents sent.
    pub fine: f64,
    pub pots: [f32; 12],
    pub law: PotLaw,
    pub correction: Option<PanelCorrection>,
    /// How far MG1 bends the pitch, cents either way, and whether EXT may.
    pub mg1_cents: f64,
    pub ext: bool,
    /// Keys sent to the panel and keys held on the synth's own keyboard, one bit each.
    pub sent: u128,
    pub own: u128,
}

impl PanelIn {
    /// Each panel as `engine`'s synth holds it, with the keys left for the caller.
    fn read(engine: &Engine, patch: &SemanticPatch, corrections: [Option<PanelCorrection>; 3]) -> [Self; 3] {
        let coarse = coarse_semitones(engine.image_on_synth().as_ref(), patch);
        let (fine, pots, laws) = (engine.sounding_fine_cents(), engine.sounding_pot_cents(), engine.pot_law().laws());
        std::array::from_fn(|p| {
            let k = &patch.panels[p];
            let mg1 = if k.sg_mod_on && k.sg_mod_mg1 > 0.0 { curves::SG_MG1_DEPTH[p].forward(f64::from(k.sg_mod_mg1)).value } else { 0.0 };
            Self {
                on: patch.mixer.channel_on(p),
                volume: f64::from(patch.mixer.channel_volume(p)),
                sustain: f64::from(k.em_sustain),
                scale: k.scale,
                coarse: coarse[p],
                fine: f64::from(fine[p]),
                pots: pots[p],
                law: laws[p],
                correction: corrections[p],
                mg1_cents: mg1,
                ext: k.sg_mod_on && k.sg_mod_ext > 0.0,
                sent: 0,
                own: 0,
            }
        })
    }

    /// The level a held note settles at, dB, before the filter: `None` when the channel is off or
    /// its volume is shut.
    pub fn level_db(&self) -> Option<f64> {
        let volume = curves::CH_VOLUME.forward(self.volume).value;
        (self.on && volume > curves::SILENCE_DB).then(|| volume + curves::EM_SUSTAIN.forward(self.sustain).value)
    }

    /// Cents the whole panel sounds off the keys, less its footage.
    fn common_cents(&self) -> f64 {
        100.0 * self.coarse + self.fine - self.correction.map_or(0.0, |c| f64::from(c.correction.fine_cents))
    }

    /// Wedges the whole ring is turned by. One turn for the panel, so no two of its generators ever
    /// share a wedge.
    fn turn(&self) -> i64 {
        (self.common_cents() / 100.0).round() as i64
    }

    /// Cents generator `k` (0 is C) sounds from its key in equal temperament, less the footage.
    pub fn cents(&self, k: usize) -> f64 {
        self.common_cents() + pot_sounds(self.law, self.pots[k], k, self.correction.as_ref().map(|c| &c.correction))
    }
}

/// What bends a panel's pitch so that no one rate holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mover {
    Mg1,
    Ext,
}

impl Mover {
    fn name(self) -> &'static str {
        match self {
            Self::Mg1 => "MG1",
            Self::Ext => "EXT",
        }
    }
}

/// One generator, by panel (0 LEFT) and pitch class of its key (0 is C).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Generator {
    pub panel: usize,
    pub k: usize,
}

/// One note one panel sounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub from: Generator,
    pub key: u8,
    /// The pitch that sounds, as a MIDI key with its fraction.
    pub pitch: f64,
    pub hz: f64,
    /// The note of the wedge it lights, as a MIDI key: 60 is C4. A pot can pull the pitch more than 50
    /// cents from it, and it keeps the wedge's name, so the words and the figure never name two notes.
    pub note: i64,
    /// Level asked, dB.
    pub level: f64,
}

impl Tone {
    /// `key` on `panel`, set as `x`.
    fn new(panel: usize, key: u8, x: &PanelIn, level: f64) -> Self {
        let (k, footage) = (usize::from(key % 12), f64::from(footage_semitones(x.scale)));
        let pitch = f64::from(key) + footage + x.cents(k) / 100.0;
        let hz = 440.0 * ((pitch - 69.0) / 12.0).exp2();
        Self { from: Generator { panel, k }, key, pitch, hz, note: i64::from(key) + footage as i64 + x.turn(), level }
    }

    /// The note, "C3".
    fn name(&self) -> String {
        format!("{}{}", PITCH_CLASS_NAMES[self.class()], self.note.div_euclid(12) - 1)
    }

    /// The note's pitch class, 0 is C: the tile it lights.
    fn class(&self) -> usize {
        self.note.rem_euclid(12) as usize
    }

    /// Cents the pitch stands off the note.
    fn off(&self) -> f64 {
        (self.pitch - self.note as f64) * 100.0
    }
}

/// Two notes on two panels and how they beat.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    pub a: Tone,
    pub b: Tone,
    /// The rate asked, Hz, and the detune at the partials that beat, cents.
    pub hz: f64,
    pub cents: f64,
    /// The level of the weaker partial, dB: the most the beat can swing.
    pub strength: f64,
    /// The rates drift, and MG1 with it, can turn it into, Hz.
    pub band: (f64, f64),
    /// How far MG1 bends the two against each other at most, cents.
    pub bend: f64,
    /// What leaves it no one rate: MG1 past [`BEND_MAX_CENTS`], or EXT, whose depth nobody knows.
    pub mover: Option<Mover>,
}

impl Beat {
    /// Whether the two stand together as set, so there is no beat to give.
    pub fn still(&self) -> bool {
        self.hz < STILL_HZ
    }

    /// The two sound one pitch, not an octave or a fifth apart.
    fn one_pitch(&self) -> bool {
        (self.a.pitch - self.b.pitch).abs() < 0.5
    }

    /// The rate, "0.71 Hz", or "about 0.71 Hz" while MG1 bends it.
    fn rate(&self) -> String {
        format!("{}{:.2} Hz", if self.bend > 0.0 { "about " } else { "" }, self.hz)
    }

    /// What moves a beat that stands still as set.
    fn alone(&self) -> &'static str {
        if self.bend > 0.0 { "drift and MG1" } else { "drift alone" }
    }
}

/// How `a` and `b` beat, whatever the rate: `None` when no two of their first 8 partials meet.
fn beat_of(a: Tone, b: Tone, panels: &[PanelIn; 3]) -> Option<Beat> {
    let c = beats::coincidence(a.hz, b.hz, MAX_PARTIAL, COINCIDENCE_MAX_CENTS)?;
    let under = |level: f64, partial: u32| level - 20.0 * f64::from(partial).log10();
    let (pa, pb) = (&panels[a.from.panel], &panels[b.from.panel]);
    let drift = drift_cents(pa.correction.map(|c| c.age_s), pb.correction.map(|c| c.age_s));
    // Each panel has an MG1 of its own, so at worst they bend apart.
    let bend = pa.mg1_cents + pb.mg1_cents;
    Some(Beat {
        a,
        b,
        hz: c.beat_hz,
        cents: c.cents_apart,
        strength: under(a.level, c.reference_partial).min(under(b.level, c.trim_partial)),
        band: drift_band(c.reference_partial_hz, c.cents_apart, drift + bend),
        bend,
        mover: if bend > BEND_MAX_CENTS { Some(Mover::Mg1) } else { (pa.ext || pb.ext).then_some(Mover::Ext) },
    })
}

/// How far two panels may have drifted against each other, cents, from the seconds since each was
/// calibrated: the whole uncalibrated spread when either never was.
pub fn drift_cents(a: Option<u64>, b: Option<u64>) -> f64 {
    match (a, b) {
        (Some(a), Some(b)) => DRIFT_CENTS + (a.max(b) as f64 / 60.0 * KEY_DRIFT_CENTS_PER_MINUTE).min(UNCALIBRATED_SPREAD_CENTS),
        _ => UNCALIBRATED_SPREAD_CENTS,
    }
}

/// The slowest and the fastest beat of a partial `cents` from one at `partial_hz` once drift has
/// moved it up to `drift` cents either way.
pub fn drift_band(partial_hz: f64, cents: f64, drift: f64) -> (f64, f64) {
    let ends = [cents - drift, cents + drift].map(|c| beats::beat_hz(partial_hz, c));
    (if cents.abs() <= drift { 0.0 } else { ends[0].min(ends[1]) }, ends[0].max(ends[1]))
}

/// The panels taken two by two.
const PAIRS: [(usize, usize); 3] = [(0, 1), (1, 2), (0, 2)];

/// How each key would beat if it were played: one key on two panels at a time, the fastest first, at
/// most 20 Hz. `tones` are one octave of keys on every panel that can be heard.
fn rest_beats(tones: &[Tone], panels: &[PanelIn; 3]) -> Vec<Beat> {
    let on = |p: usize| tones.iter().filter(move |t| t.from.panel == p);
    let mut out: Vec<Beat> = PAIRS
        .into_iter()
        .flat_map(|(p, q)| on(p).flat_map(move |a| on(q).filter(|b| b.key == a.key).map(|b| (*a, *b))))
        .filter_map(|(a, b)| beat_of(a, b, panels).filter(|x| x.hz <= MAX_PULSE_HZ))
        .collect();
    // To a millionth of a hertz, so rounding does not settle a tie.
    let steps = |b: &Beat| (b.hz * 1e6).round();
    out.sort_by(|x, y| steps(y).total_cmp(&steps(x)).then(x.a.key.cmp(&y.a.key)));
    out
}

/// The order of "which beat is loudest", the loudest first: the louder weaker partial to a millionth
/// of a dB, then a beat that moves over a unison, which has no beat to hear, then the slower.
fn by_strength(x: &Beat, y: &Beat) -> Ordering {
    let steps = |b: &Beat| (b.strength * 1e6).round();
    steps(y).total_cmp(&steps(x)).then(x.still().cmp(&y.still())).then(x.hz.total_cmp(&y.hz))
}

fn stronger(x: &Beat, best: &Beat) -> bool {
    by_strength(x, best).is_lt()
}

/// The strongest beat between two panels' notes, at most 20 Hz: past that it is heard as
/// roughness. `only` keeps it to two panels.
fn strongest(tones: &[Tone], panels: &[PanelIn; 3], only: Option<(usize, usize)>) -> Option<Beat> {
    let mut best: Option<Beat> = None;
    for (i, a) in tones.iter().enumerate() {
        for b in &tones[i + 1..] {
            let (p, q) = (a.from.panel, b.from.panel);
            if p == q || only.is_some_and(|(x, y)| (x, y) != (p, q) && (y, x) != (p, q)) {
                continue;
            }
            // Partials other than 1 and 1 give one side its second at best, 6.02 dB down. A pair
            // that cannot reach the best so far is not worked out: three panels of 49 keys make
            // 7,203 pairs.
            let near = (a.pitch - b.pitch).abs() * 100.0 <= COINCIDENCE_MAX_CENTS;
            let most = if near { a.level.min(b.level) } else { a.level.min(b.level - 6.02).max((a.level - 6.02).min(b.level)) };
            if best.is_some_and(|x| most < x.strength - 1e-5) {
                continue;
            }
            if let Some(x) = beat_of(*a, *b, panels).filter(|x| x.hz <= MAX_PULSE_HZ)
                && best.is_none_or(|y| stronger(&x, &y))
            {
                best = Some(x);
            }
        }
    }
    best
}

/// `a - b` in cents round the octave, -600 to 600.
fn class_gap(a: f64, b: f64) -> f64 {
    (a - b + 600.0).rem_euclid(1200.0) - 600.0
}

/// One generator's wedge.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wedge {
    /// The pitch class it stands on, 0 is C, and its cents from the middle of it.
    pub cell: usize,
    pub cents: f64,
    /// Where it stands round the octave, cents from C.
    class_cents: f64,
    /// The keys that hold it, lowest first, each with whether the synth's own keyboard does.
    pub keys: Vec<(u8, bool)>,
}

/// Two generators near enough to beat as one note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bridge {
    pub a: Generator,
    pub b: Generator,
    pub beat: Option<Beat>,
    /// A LEFT to RIGHT bridge is not drawn when CENTER joins the same two.
    pub drawn: bool,
}

/// Everything the figure shows.
#[derive(Debug, Clone)]
pub struct RingsModel {
    pub panels: [PanelIn; 3],
    pub levels: [Option<f64>; 3],
    pub wedges: [[Wedge; 12]; 3],
    pub bridges: Vec<Bridge>,
    /// The notes that sound, lowest first.
    pub tones: Vec<Tone>,
    /// A key is held, sounding or not.
    pub held: bool,
    /// While nothing is held, how each key would beat, the fastest first.
    pub rest: Vec<Beat>,
    /// While a key is held, the strongest beat; else the fastest one key would give.
    pub beat: Option<Beat>,
    /// The chord held, or the note, or the notes of a chord with no name.
    pub chord: String,
}

impl RingsModel {
    /// `servo` is the two panels a running beat servo holds: the beat shown is then theirs.
    pub fn build(panels: [PanelIn; 3], servo: Option<(usize, usize)>) -> Self {
        let levels = panels.map(|p| p.level_db());
        let cents: [[f64; 12]; 3] = std::array::from_fn(|p| std::array::from_fn(|k| panels[p].cents(k)));
        let wedges: [[Wedge; 12]; 3] = std::array::from_fn(|p| {
            let turn = panels[p].turn();
            std::array::from_fn(|k| Wedge {
                cell: (k as i64 + turn).rem_euclid(12) as usize,
                cents: cents[p][k] - 100.0 * turn as f64,
                class_cents: (100.0 * k as f64 + cents[p][k]).rem_euclid(1200.0),
                keys: keys_in((panels[p].sent | panels[p].own) & every(k)).map(|n| (n, panels[p].own >> n & 1 == 1)).collect(),
            })
        });
        let held = panels.iter().any(|p| p.sent | p.own != 0);
        // The keys of each panel that can be heard, at its level: those held, else an octave.
        let keys = |p: usize| if held { panels[p].sent | panels[p].own } else { 0xFFF << REST_KEY };
        let all = |p: usize, level: f64| keys_in(keys(p)).map(|n| Tone::new(p, n, &panels[p], level)).collect::<Vec<_>>();
        let mut tones: Vec<Tone> = (0..3).filter_map(|p| levels[p].map(|l| all(p, l))).flatten().collect();
        let bridges = bridges(&tones, &wedges, &panels, held);
        let rest = if held { Vec::new() } else { rest_beats(&tones, &panels) };
        let beat = if held { strongest(&tones, &panels, servo) } else { rest.first().copied() };
        tones.sort_by(|a, b| a.pitch.total_cmp(&b.pitch));
        let chord = if !held {
            String::new()
        } else if tones.is_empty() {
            let mut shut: Vec<Tone> = (0..3).flat_map(|p| all(p, 0.0)).collect();
            shut.sort_by(|a, b| a.pitch.total_cmp(&b.pitch));
            chord_name(&shut)
        } else {
            chord_name(&tones)
        };
        Self { panels, levels, wedges, bridges, tones, held, rest, beat, chord }
    }

    fn wedge(&self, g: Generator) -> &Wedge {
        &self.wedges[g.panel][g.k]
    }

    /// Whether generator `g` is held and its panel can be heard.
    fn sounds(&self, g: Generator) -> bool {
        self.levels[g.panel].is_some() && !self.wedge(g).keys.is_empty()
    }

    /// How many panels can be heard: switched on, with their volume open.
    fn open(&self) -> usize {
        self.levels.iter().flatten().count()
    }

    /// Panels are switched on and every one of them has its volume shut.
    fn shut(&self) -> bool {
        self.open() == 0 && self.panels.iter().any(|p| p.on)
    }

    /// At rest, when no key would beat between any two panels as set: "unison" when each key is one
    /// pitch on all of them, "tune" when it is octaves or pure intervals.
    fn settled(&self) -> Option<&'static str> {
        let pairs = PAIRS.iter().filter(|&&(p, q)| self.levels[p].is_some() && self.levels[q].is_some()).count();
        let still = !self.rest.is_empty() && self.rest.len() == 12 * pairs && self.rest.iter().all(|b| b.still() && b.mover.is_none());
        still.then(|| if self.rest.iter().all(Beat::one_pitch) { "unison" } else { "tune" })
    }

    /// Every beat the figure knows of, in the order the hub picks its own by: the loudest first while
    /// a key is held, else the fastest.
    fn listed(&self) -> Vec<Beat> {
        if !self.held {
            return self.rest.clone();
        }
        let apart = self.beat.filter(|b| self.bridge_of(b).is_none());
        let mut beats: Vec<Beat> = self.bridges.iter().filter_map(|b| b.beat).chain(apart).filter(|b| b.hz <= MAX_PULSE_HZ).collect();
        beats.sort_by(by_strength);
        beats
    }

    /// The bridge that joins `beat`'s two notes, if they stand together.
    fn bridge_of(&self, beat: &Beat) -> Option<&Bridge> {
        self.bridges.iter().find(|b| (b.a, b.b) == (beat.a.from, beat.b.from))
    }

    /// The beat the bars of `note` (0 is C) pulse at while it sounds: the one the words name when it is
    /// on this note, else the strongest on it.
    fn note_beat(&self, note: usize) -> Option<Beat> {
        let on = |b: &Beat| self.held && (b.a.class() == note || b.b.class() == note);
        self.beat.filter(on).or_else(|| self.bridges.iter().filter_map(|b| b.beat).filter(on).min_by(by_strength))
    }

    /// The fastest rate drift can turn `beat` into, Hz: at rest, any key's.
    fn drift_most(&self, beat: &Beat) -> f64 {
        self.rest.iter().map(|b| b.band.1).fold(beat.band.1, f64::max)
    }
}

/// Every key of pitch class `k`, as bits.
fn every(k: usize) -> u128 {
    (k..128).step_by(12).fold(0, |bits, n| bits | 1u128 << n)
}

/// The bridges among `tones`' generators. They pair by pitch and not by cell, so +49 cents on one
/// note and -49 on the next still meet. Each carries the strongest of its keys' beats.
///
/// With nothing `held` only the generators of one key pair: a COARSE of a fifth puts two different
/// keys side by side, which no one key plays together.
fn bridges(tones: &[Tone], wedges: &[[Wedge; 12]; 3], panels: &[PanelIn; 3], held: bool) -> Vec<Bridge> {
    let of = |g: Generator| tones.iter().filter(move |t| t.from == g).copied();
    let live = |panel: usize| (0..12).map(move |k| Generator { panel, k }).filter(|&g| of(g).next().is_some()).collect::<Vec<_>>();
    let near = |a: Generator, b: Generator| {
        (held || a.k == b.k) && class_gap(wedges[a.panel][a.k].class_cents, wedges[b.panel][b.k].class_cents).abs() <= BRIDGE_CENTS
    };
    let rings = [live(0), live(1), live(2)];
    let mut out = Vec::new();
    for (p, q) in PAIRS {
        for &a in &rings[p] {
            for &b in rings[q].iter().filter(|&&b| near(a, b)) {
                let mut beat: Option<Beat> = None;
                for x in of(a).flat_map(|x| of(b).filter_map(move |y| beat_of(x, y, panels))) {
                    if beat.is_none_or(|y| stronger(&x, &y)) {
                        beat = Some(x);
                    }
                }
                let through = (p, q) == (0, 2) && rings[1].iter().any(|&c| near(a, c) && near(c, b));
                out.push(Bridge { a, b, beat, drawn: !through });
            }
        }
    }
    out
}

/// Chord shapes, semitones over the root, and what follows the root's name.
const CHORDS: [(&[u8], &str); 18] = [
    (&[0, 7], "5"),
    (&[0, 4, 7], ""),
    (&[0, 3, 7], "m"),
    (&[0, 3, 6], "dim"),
    (&[0, 4, 8], "aug"),
    (&[0, 2, 7], "sus2"),
    (&[0, 5, 7], "sus4"),
    (&[0, 4, 7, 10], "7"),
    (&[0, 4, 7, 11], "maj7"),
    (&[0, 3, 7, 10], "m7"),
    (&[0, 3, 7, 11], "mMaj7"),
    (&[0, 3, 6, 10], "m7b5"),
    (&[0, 3, 6, 9], "dim7"),
    (&[0, 4, 7, 9], "6"),
    (&[0, 2, 4, 7], "add9"),
    (&[0, 2, 4, 7, 10], "9"),
    (&[0, 2, 4, 7, 11], "maj9"),
    (&[0, 2, 3, 7, 10], "m9"),
];

/// What `tones` (lowest first) are called by the notes they light: one pitch class as its lowest
/// note, "C3", with its cents when every tone agrees on them; a chord by name, over its bass when
/// that is not the root; else the notes, lowest first.
pub fn chord_name(tones: &[Tone]) -> String {
    let Some(low) = tones.first() else { return String::new() };
    let mut classes: Vec<u8> = Vec::new();
    for class in tones.iter().map(|t| t.class() as u8) {
        if !classes.contains(&class) {
            classes.push(class);
        }
    }
    let name = |c: u8| PITCH_CLASS_NAMES[usize::from(c)];
    if classes.len() == 1 {
        let cents = low.off();
        let agree = tones.iter().all(|t| (t.off() - cents).abs() <= 1.0);
        return if agree && cents.abs() > 1.0 { format!("{} {cents:+.0}", low.name()) } else { low.name() };
    }
    let bass = classes[0];
    let mut roots = classes.clone();
    roots[1..].sort_by_key(|c| (c + 12 - bass) % 12);
    for root in roots {
        let mut shape: Vec<u8> = classes.iter().map(|c| (c + 12 - root) % 12).collect();
        shape.sort_unstable();
        if let Some((_, kind)) = CHORDS.iter().find(|(s, _)| *s == shape.as_slice()) {
            return if root == bass { format!("{}{kind}", name(root)) } else { format!("{}{kind}/{}", name(root), name(bass)) };
        }
    }
    classes.iter().map(|&c| name(c)).collect::<Vec<_>>().join(" ")
}

// ----- the figure's geometry ------------------------------------------------

/// The order the twelve notes stand in, clockwise from C.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoteOrder {
    #[default]
    Semitones,
    Fifths,
}

impl NoteOrder {
    /// Where pitch class `cell` stands, 0 at the top. It is its own inverse.
    pub fn place(self, cell: usize) -> usize {
        match self {
            Self::Semitones => cell % 12,
            Self::Fifths => cell * 7 % 12,
        }
    }
}

/// What the pointer is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingHit {
    /// A generator: its bar, or the part of the ring its bar stands in.
    Wedge(Generator),
    /// The way between two bars that beat as one note. No line is drawn there.
    Bridge(Generator, Generator),
    Ring { panel: usize },
    /// The knob in the middle and its scale.
    Hub,
}

/// How far a pointer may be from a bar or from the way between two, points.
const REACH: f32 = 3.0;
/// Half the part of a ring that answers for one note, degrees; the other 2 of its 15 are the ring's.
const NOTE_HALF_DEG: f32 = 13.0;

/// Where the figure stands. Every radius is the figure's own.
#[derive(Debug, Clone, Copy)]
struct Geometry {
    center: Pos2,
    r: f32,
}

impl Geometry {
    /// The two ends of the bar of generator `g`.
    fn bar(&self, model: &RingsModel, order: NoteOrder, g: Generator) -> [Pos2; 2] {
        let w = model.wedge(g);
        ring_bar(self.r, g.panel, order.place(w.cell), w.cents as f32).map(|end| self.center + end)
    }

    /// What stands at `pos`: a bar over all else, then the way between two bars, a note's part of its
    /// ring, the ring between two notes, and the middle knob.
    fn hit_test(&self, model: &RingsModel, order: NoteOrder, pos: Pos2) -> Option<RingHit> {
        let d = pos - self.center;
        let radius = d.length() / self.r;
        if radius <= HOLE {
            return Some(RingHit::Hub);
        }
        let all = (0..3).flat_map(|panel| (0..12).map(move |k| Generator { panel, k }));
        // Points from the pointer to the bar's edge, under 0 on the bar.
        let off = |g: Generator| {
            let [a, b] = self.bar(model, order, g);
            distance_to(pos, a, b) - ring_bar_width(self.r, model.sounds(g)) / 2.0
        };
        if let Some((g, _)) = all.clone().map(|g| (g, off(g))).filter(|(_, off)| *off <= REACH).min_by(|a, b| a.1.total_cmp(&b.1)) {
            return Some(RingHit::Wedge(g));
        }
        let middle = |g: Generator| {
            let [a, b] = self.bar(model, order, g);
            a.lerp(b, 0.5)
        };
        if let Some(b) = model.bridges.iter().find(|b| b.drawn && distance_to(pos, middle(b.a), middle(b.b)) <= REACH) {
            return Some(RingHit::Bridge(b.a, b.b));
        }
        let panel = RING_BARS.iter().position(|&(inner, outer)| (inner..=outer).contains(&radius))?;
        let deg = d.x.atan2(-d.y).to_degrees().rem_euclid(360.0);
        let place = (deg / 30.0).round() as usize % 12;
        let off = (deg - 30.0 * place as f32 + 180.0).rem_euclid(360.0) - 180.0;
        if off.abs() > NOTE_HALF_DEG {
            return Some(RingHit::Ring { panel });
        }
        all.into_iter().find(|&g| g.panel == panel && order.place(model.wedge(g).cell) == place).map(RingHit::Wedge)
    }
}

fn distance_to(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let (ab, ap) = (b - a, p - a);
    let t = (ap.dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (ap - ab * t).length()
}

// ----- state kept between frames ---------------------------------------------

/// The tuning corrections as last read, and what they were read for.
struct Corrections {
    unit: Option<Capabilities>,
    session: [Option<SessionTuning>; 3],
    read_ms: u64,
    values: [Option<PanelCorrection>; 3],
}

/// What RINGS keeps from one frame to the next.
#[derive(Default)]
pub struct RingsState {
    pub open: bool,
    pub order: NoteOrder,
    pub keys: KeysOnWire,
    corrections: Option<Corrections>,
    /// How far each two generators are through their beat, 0 to 1: loudest at a half.
    phases: HashMap<(Generator, Generator), f64>,
    last_ms: Option<u64>,
    /// A sounding note's bars pulsed in the last frame drawn.
    pub moving: bool,
    /// How often the corrections, and with them a file, were read.
    #[cfg(test)]
    pub correction_reads: u32,
    /// The keys a snapshot holds: its engine sends nothing to a port.
    #[cfg(test)]
    pub test_sent: Option<[Vec<u8>; 3]>,
}

/// Move `phase` on by `dt_s` at `hz`: a new rate goes on from where the pulse is.
pub fn advance(phase: f64, hz: f64, dt_s: f64) -> f64 {
    (phase + hz * dt_s).rem_euclid(1.0)
}

impl RingsState {
    /// The corrections in use. They come from a file, so `read` runs when the rings open and when
    /// the unit or this session's calibration changes; between two reads only their age moves on.
    pub(super) fn corrections(&mut self, unit: Option<&Capabilities>, session: [Option<SessionTuning>; 3], now: u64, read: impl FnOnce() -> [Option<PanelCorrection>; 3]) -> [Option<PanelCorrection>; 3] {
        if !self.corrections.as_ref().is_some_and(|c| c.unit.as_ref() == unit && c.session == session) {
            #[cfg(test)]
            {
                self.correction_reads += 1;
            }
            self.corrections = Some(Corrections { unit: unit.cloned(), session, read_ms: now, values: read() });
        }
        let Some(c) = &self.corrections else { return [None; 3] };
        let since = now.saturating_sub(c.read_ms) / 1000;
        c.values.map(|v| v.map(|v| PanelCorrection { age_s: v.age_s + since, ..v }))
    }

    /// Open or close the rings. The corrections are read again at the next opening.
    pub fn toggle(&mut self) {
        self.open = !self.open;
        self.corrections = None;
        self.last_ms = None;
    }

    /// Move the pulses on to `now`.
    fn pulse(&mut self, model: &RingsModel, now: u64) {
        // A window that drew nothing for a while goes on, it does not catch up. A pulse is a rate and
        // not a moment, so nothing is lost by it.
        let dt = self.last_ms.map_or(0, |was| now.saturating_sub(was)).min(250) as f64 / 1000.0;
        self.last_ms = Some(now);
        let mut kept = HashMap::new();
        let apart = model.beat.filter(|b| model.bridge_of(b).is_none());
        for ((a, b), beat) in model.bridges.iter().map(|b| ((b.a, b.b), b.beat)).chain(apart.map(|b| ((b.a.from, b.b.from), Some(b)))) {
            let hz = beat.filter(pulses).map_or(0.0, |x| x.hz);
            let was = self.phases.get(&(a, b)).copied().unwrap_or(0.5);
            kept.insert((a, b), advance(was, hz, dt));
        }
        self.phases = kept;
        self.moving = (0..12).any(|note| model.note_beat(note).is_some_and(|b| pulses(&b)));
    }

    /// How light each note's bars are, 0 to 1: they swell and fade at the note's beat, and stay at 1
    /// where there is none to follow. It is the rate that shows, not the moment of the beat.
    fn light(&self, model: &RingsModel) -> [f32; 12] {
        std::array::from_fn(|note| {
            let Some(beat) = model.note_beat(note).filter(pulses) else { return 1.0 };
            let phase = self.phases.get(&(beat.a.from, beat.b.from)).copied().unwrap_or(0.5);
            (0.5 - 0.5 * (std::f64::consts::TAU * phase).cos()).powf(1.5) as f32
        })
    }
}

/// Whether a note's bars pulse at `beat`: one rate, slow enough to follow, and not a unison.
fn pulses(beat: &Beat) -> bool {
    beat.mover.is_none() && !beat.still() && beat.hz <= PULSE_SHOWN_HZ
}

// ----- words -----------------------------------------------------------------

/// The time from one beat to the next at `hz`: "every 1.4 s".
fn period(hz: f64) -> String {
    let s = 1.0 / hz;
    let places = if s < 1.0 { 2 } else { usize::from(s < 10.0) };
    format!("every {s:.places$} s")
}

/// `x` with its sign, to `places`, and no minus on a zero.
fn signed(x: f64, places: usize) -> String {
    let unit = 10f64.powi(places as i32);
    format!("{:+.places$}", (x * unit).round() / unit + 0.0)
}

/// `cents` of a bend: tenths under 10.
fn bent(cents: f64) -> String {
    format!("{cents:.0$} cents", usize::from(cents < 10.0))
}

/// The hub's lines under its heading: the heading, then what is asked, then what is heard.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HubWords {
    pub head: String,
    pub asked: Vec<String>,
    pub heard: Option<String>,
}

/// What the hub says.
pub fn hub_words(m: &RingsModel, servo: Option<&ServoStatus>) -> HubWords {
    let heard = servo.and_then(|s| s.beat_hz).map(|hz| format!("HEARD {hz:.2} Hz"));
    let asked = |lines: &[&str]| lines.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    if !m.held {
        let head = match m.settled() {
            Some("unison") => "UNISON",
            Some(_) => "IN TUNE",
            None => "AT REST",
        };
        let asked = match &m.beat {
            _ if m.shut() => asked(&["volumes shut"]),
            _ if m.open() < 2 => asked(&["nothing to beat"]),
            None => asked(&["no beat"]),
            Some(b) if b.mover.is_some() => moved_words(b),
            Some(b) if m.settled().is_some() => vec![b.alone().into(), format!("to {:.2} Hz", m.drift_most(b))],
            Some(b) if b.still() => asked(&[together(b), "if played"]),
            Some(b) => vec![format!("BEATS {}", b.rate()), "if played".into()],
        };
        return HubWords { head: head.into(), asked, heard };
    }
    let asked = match &m.beat {
        Some(b) if b.mover.is_some() => moved_words(b),
        Some(b) if b.still() => asked(&[together(b)]),
        // A rate that MG1 bends is only about what is asked.
        Some(b) if b.bend > 0.0 => vec!["BEATS".into(), b.rate()],
        Some(b) => vec!["BEATS".into(), format!("ASKED {}", b.rate())],
        None if m.tones.is_empty() => asked(&["volumes shut"]),
        None => asked(&["no beat"]),
    };
    HubWords { head: m.chord.clone(), asked, heard }
}

fn moved_words(b: &Beat) -> Vec<String> {
    vec![format!("{} moves", b.mover.map_or("", Mover::name)), "the pitch".into()]
}

/// How two notes stand that do not beat as set.
fn together(b: &Beat) -> &'static str {
    if b.one_pitch() { "in unison" } else { "in tune" }
}

/// The words column's lines on the beat: the pair, the rate asked, what drift can do to it, and
/// what is heard.
pub fn beat_words(m: &RingsModel, servo: Option<&ServoStatus>) -> [String; 4] {
    let heard = match servo {
        None => "HEARD: nothing is measuring".to_string(),
        Some(s) => match s.beat_hz {
            None => format!("HEARD: no beat read yet, for {:.2} Hz", s.target_hz),
            Some(hz) => {
                let sure = s.confidence.map_or(String::new(), |c| format!(", {:.0}% sure", c * 100.0));
                format!("HEARD {hz:.2} Hz for {:.2}{sure}{}", s.target_hz, if s.locked { ", locked" } else { "" })
            }
        },
    };
    let Some(b) = &m.beat else {
        let why = match (m.held, m.open()) {
            (true, 0) => ["Keys held, every volume shut", "Nothing sounds"],
            (true, _) => ["No two panels beat", "under 20 Hz on these keys"],
            (false, _) if m.shut() => ["Every volume is shut", "Nothing would sound"],
            (false, 0 | 1) => ["Fewer than two panels are open", "Nothing to beat"],
            (false, _) => ["No two panels beat", "under 20 Hz on one key"],
        };
        return [why[0].into(), why[1].into(), String::new(), heard];
    };
    let settled = m.settled();
    let fastest = if m.held || settled.is_some() || b.still() { "" } else { "Fastest: " };
    let with = if m.held && !b.still() && b.mover.is_none() { "beats with" } else { "with" };
    let pair = format!("{fastest}{} {} {with} {} {}", PANEL_NAMES[b.a.from.panel], b.a.name(), PANEL_NAMES[b.b.from.panel], b.b.name());
    let (rate, band) = match b.mover {
        Some(Mover::Mg1) => ("MG1 moves the pitch".to_string(), format!("{} either way: no one rate", bent(b.bend))),
        Some(Mover::Ext) => ("EXT moves the pitch".to_string(), "so no one rate holds".to_string()),
        None if b.still() => {
            let how = settled.map_or(format!("{} as set", if b.one_pitch() { "In unison" } else { "In tune" }), |s| format!("All in {s} as set"));
            (how, format!("{}: up to {:.2} Hz", b.alone(), m.drift_most(b)))
        }
        None => {
            let (what, played) = if m.held { ("ASKED ", "") } else { ("", ", if played") };
            let by = if b.bend > 0.0 { format!(", MG1 bends it {}", bent(b.bend)) } else { " with drift".to_string() };
            (format!("{what}{}, {}{played}", b.rate(), period(b.hz)), format!("{:.2} to {:.2} Hz{by}", b.band.0, b.band.1))
        }
    };
    [pair, rate, band, heard]
}

/// A panel's two lines: its name and how old its calibration is, then what tunes it.
pub fn panel_words(m: &RingsModel, p: usize) -> [String; 2] {
    let x = &m.panels[p];
    let state = match m.levels[p] {
        _ if !x.on => " OFF",
        None => " SHUT",
        Some(_) => "",
    };
    // A hundredth of a semitone is a cent.
    let tuned = format!("{} COARSE {} st FINE {} c", x.scale.label(), signed(x.coarse, 2), signed(x.fine, 1));
    let age = match x.correction.map(|c| c.age_s / 60) {
        None => "not calibrated".to_string(),
        Some(0) => "calibrated just now".to_string(),
        Some(min) if min < 120 => format!("calibrated {min} min ago"),
        Some(min) => format!("calibrated {} h ago", min / 60),
    };
    [format!("{}{state}, {age}", PANEL_NAMES[p]), tuned]
}

/// The one thing to warn of, the worst first: in two or three words where there is no more room, and
/// whole.
pub(super) fn notice(status: &EngineStatus, missed: bool) -> Option<(&'static str, &'static str)> {
    if !status.connection.is_connected() {
        Some(("NO SYNTH", "No synth on the port: no key sent sounds"))
    } else if missed {
        Some(("KEYS MISSED", "Some messages were missed: keys held before now may not show"))
    } else if !status.mode_detected {
        Some(("KEYS A GUESS", "MIDI mode not read yet: the panels a key plays are a guess"))
    } else {
        None
    }
}

/// What a screen reader, and a test, reads for the figure.
pub fn summary(m: &RingsModel, servo: Option<&ServoStatus>) -> String {
    let hub = hub_words(m, servo);
    let heard = hub.heard.unwrap_or_else(|| "HEARD nothing".into());
    format!("Rings: {}. Keys held: {}. {}. {heard}", hub.head, held_rows(m).join("; "), hub.asked.join(" "))
}

/// The keys each panel is held on, "LEFT A3 E4".
fn held_rows(m: &RingsModel) -> [String; 3] {
    [0, 1, 2].map(|p| {
        let keys: Vec<String> = keys_in(m.panels[p].sent | m.panels[p].own).map(super::activity::note_name).collect();
        format!("{} {}", PANEL_NAMES[p], if keys.is_empty() { "none".into() } else { keys.join(" ") })
    })
}

/// The state under the title and the fact under that. Lines are short enough for the page's column
/// at both its sizes.
fn beat_place(m: &RingsModel) -> (String, String) {
    let pair = |b: &Beat| {
        let (p, q) = (PANEL_NAMES[b.a.from.panel], PANEL_NAMES[b.b.from.panel]);
        let (a, b) = (PITCH_CLASS_NAMES[b.a.class()], PITCH_CLASS_NAMES[b.b.class()]);
        if a == b { format!("on {a}, {p} with {q}") } else { format!("{a} on {p}, {b} on {q}") }
    };
    let moves = |b: &Beat| b.mover.map_or("", Mover::name);
    let (text, note) = match &m.beat {
        _ if m.shut() => ("VOLUMES SHUT", if m.held { "keys held, nothing sounds" } else { "nothing would sound" }.to_string()),
        _ if m.open() == 0 => ("PANELS OFF", if m.held { "keys held, nothing sounds" } else { "nothing would sound" }.to_string()),
        Some(b) if m.held && b.mover.is_some() => return (format!("{} MOVES THE PITCH", moves(b)), "so no one rate holds".into()),
        Some(b) if m.held && b.still() => (if b.one_pitch() { "IN UNISON" } else { "IN TUNE" }, pair(b)),
        Some(b) if m.held && b.bend > 0.0 => return (format!("ABOUT {:.2} A SECOND", b.hz), pair(b)),
        Some(b) if m.held => return (format!("{:.2} BEATS A SECOND", b.hz), pair(b)),
        None if m.held => ("NO BEAT", "no two panels beat under 20 Hz".into()),
        _ if m.open() == 1 => ("AT REST", "one panel is open, nothing to beat".into()),
        None => ("AT REST", "no beat if played".into()),
        Some(b) => match m.settled() {
            Some(how) => (if how == "unison" { "ALL IN UNISON" } else { "ALL IN TUNE" }, format!("{} can move them", b.alone())),
            None if b.mover.is_some() => ("AT REST", format!("{} moves the pitch", moves(b))),
            None if b.still() => ("AT REST", format!("{} if played", together(b))),
            None => ("AT REST", format!("up to {:.2} beats a second if played", b.hz)),
        },
    };
    (text.into(), note)
}

/// The most keys that are named one by one.
const KEYS_NAMED: u32 = 4;

/// The keys held, who holds them and on which panels.
fn keys_place(m: &RingsModel) -> Place {
    let held = m.panels.map(|p| p.sent | p.own);
    let all = held.iter().fold(0, |all, k| all | k);
    let who = match (m.panels.iter().any(|p| p.own != 0), m.panels.iter().any(|p| p.sent != 0)) {
        (false, false) => return Place { text: String::new(), note: "none held".into(), hover: "No key is held".into() },
        (true, false) => "on the synth",
        (false, true) => "sent",
        (true, true) => "on the synth and sent",
    };
    let on: Vec<&str> = (0..3).filter(|&p| held[p] != 0).map(|p| PANEL_NAMES[p]).collect();
    let place = if held.iter().any(|&k| k != 0 && k != all) {
        "panels differ".to_string()
    } else if on.len() == 3 {
        "all three panels".to_string()
    } else {
        on.join(" and ")
    };
    let text = if all.count_ones() <= KEYS_NAMED {
        keys_in(all).map(super::activity::note_name).collect::<Vec<_>>().join(" ")
    } else {
        format!("{} keys", all.count_ones())
    };
    let sounds = if m.tones.is_empty() { "Nothing sounds".to_string() } else { format!("Sounds as {}", m.chord) };
    Place { text, note: format!("{who}, {place}"), hover: format!("{}\n{sounds}", held_rows(m).join("\n")) }
}

/// A panel's cents off its notes, with its calibration taken in, and its ring. COARSE turns a whole
/// ring by semitones, so those stand with the ring.
fn panel_place(m: &RingsModel, p: usize) -> (String, String) {
    let x = &m.panels[p];
    let cents = (x.common_cents() - 100.0 * x.turn() as f64).round();
    let text = match m.levels[p] {
        _ if !x.on => "OFF".into(),
        None => "SHUT".into(),
        Some(_) if cents == 0.0 => "0 c".into(),
        Some(_) => format!("{cents:+.0} c"),
    };
    let ring = ["outer ring", "middle ring", "inner ring"][p];
    (text, if x.turn() == 0 { ring.into() } else { format!("{ring}, {:+} st", x.turn()) })
}

/// How two panels beat on a note they share.
fn beat_line(a: Generator, b: Generator, beat: Option<Beat>) -> String {
    let names = format!("{} with {}", PANEL_NAMES[a.panel], PANEL_NAMES[b.panel]);
    match beat {
        Some(v) if v.mover.is_some() => format!("{names}: {} moves the pitch", v.mover.map_or("", Mover::name)),
        Some(v) if v.still() => format!("{names}: {}, {} up to {:.2} Hz", together(&v), v.alone(), v.band.1),
        Some(v) => {
            let a_minute = beats::beat_hz_to_bpm(v.hz, 1.0);
            format!("{names}: beats {}, {}, {a_minute:.0} a minute, {:.2} to {:.2} Hz with drift", v.rate(), period(v.hz), v.band.0, v.band.1)
        }
        None => format!("{names}: no partials meet"),
    }
}

/// The beats the middle knob's hover names, at most.
const BEATS_LISTED: usize = 8;

/// What hovering `hit` says.
fn hover_words(reading: &Reading, hit: RingHit) -> String {
    let m = &reading.model;
    let tuned = |g: Generator| {
        let w = m.wedge(g);
        format!("{} {}, key {}: {:+.1} cents", PANEL_NAMES[g.panel], PITCH_CLASS_NAMES[w.cell], PITCH_CLASS_NAMES[g.k], w.cents + 0.0)
    };
    match hit {
        RingHit::Wedge(g) => {
            let keys = m.wedge(g).keys.iter().map(|&(n, own)| format!("{}{}", super::activity::note_name(n), if own { " on the synth" } else { "" })).collect::<Vec<_>>();
            let level = m.levels[g.panel].map_or("the panel is shut".to_string(), |db| format!("{db:.1} dB asked, before the filter"));
            let held = if keys.is_empty() { "No key held".to_string() } else { format!("Held: {}", keys.join(", ")) };
            let mut lines = vec![tuned(g), format!("Pot at {:+.1} cents sent", m.panels[g.panel].pots[g.k]), held, level];
            lines.extend(m.bridges.iter().filter(|x| x.a == g || x.b == g).map(|x| beat_line(x.a, x.b, x.beat)));
            lines.join("\n")
        }
        RingHit::Bridge(a, b) => m.bridges.iter().filter(|x| touches(x, a, b, m)).map(|x| beat_line(x.a, x.b, x.beat)).collect::<Vec<_>>().join("\n"),
        RingHit::Ring { panel } => panel_words(m, panel).join("\n"),
        RingHit::Hub => {
            let mut lines = vec![hub_words(m, None).head];
            lines.extend(beat_words(m, reading.servo.as_ref()));
            lines.extend(reading.level_dbfs.map(|db| format!("The synth is at {db:.0} dBFS, all panels in one")));
            lines.retain(|line| !line.is_empty());
            let rows = beat_rows(m);
            if rows.len() > 1 {
                lines.push(format!("\n{}", if m.held { "Beats asked, loudest first" } else { "Beats if played, fastest first" }));
                lines.extend(rows.into_iter().take(BEATS_LISTED));
            }
            lines.join("\n")
        }
    }
}

/// Whether `x` joins two generators of the group that `a` and `b` belong to: each of its ends is one of
/// them or stands within reach of both.
fn touches(x: &Bridge, a: Generator, b: Generator, m: &RingsModel) -> bool {
    let near = |g: Generator, h: Generator| g == h || class_gap(m.wedge(g).class_cents, m.wedge(h).class_cents).abs() <= BRIDGE_CENTS;
    [x.a, x.b].iter().all(|&g| near(g, a) && near(g, b))
}

// ----- drawing -----------------------------------------------------------------

/// Everything a frame of the view reads.
pub struct Frame<'a> {
    pub engine: &'a Engine,
    pub status: &'a EngineStatus,
    pub patch: SemanticPatch,
    pub now: u64,
    /// The synth input's level over the last 50 ms, dBFS, while it is live: said on hover, since it is
    /// one mix and no generator's own.
    pub level_dbfs: Option<f32>,
}

/// What one frame shows: the figure and the words beside it are drawn from the same one.
pub struct Reading {
    pub model: RingsModel,
    pub servo: Option<ServoStatus>,
    /// The one thing to warn of, in short and whole.
    pub notice: Option<(&'static str, &'static str)>,
    pub level_dbfs: Option<f32>,
}

/// One place beside the figure: what it reads, the smaller line under that, and what hovering it says.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub text: String,
    pub note: String,
    pub hover: String,
}

/// The words of the page, by place.
#[derive(Debug, Clone, PartialEq)]
pub struct PageWords {
    /// The state under the title, "1.06 BEATS A SECOND", and the fact under it.
    pub beat: Place,
    /// The keys held, or how many where they would not fit, and who holds them. No text with none.
    pub keys: Place,
    /// The rate heard. No text while nothing measures one.
    pub heard: Place,
    /// Each panel's cents, or OFF or SHUT, and its ring.
    pub panels: [Place; 3],
}

impl Reading {
    /// The figure's own numbers. The bars stand by the note they sound, not by the key that plays it.
    fn look(&self, state: &RingsState) -> RingsLook {
        let m = &self.model;
        let mut look = RingsLook { order: state.order, light: state.light(m), ..Default::default() };
        for (panel, k) in (0..3).flat_map(|p| (0..12).map(move |k| (p, k))) {
            let g = Generator { panel, k };
            let w = m.wedge(g);
            look.cents[panel][w.cell] = w.cents as f32;
            look.sounds[panel][w.cell] = m.sounds(g);
        }
        // Two notes that stand together have no beat, and one that MG1 bends far has no one rate.
        if let Some(b) = m.beat.filter(|b| b.mover.is_none()) {
            look.rate = Some(if b.still() { 0.0 } else { b.hz as f32 });
            look.bracket = m.held.then_some((b.band.0 as f32, b.band.1 as f32));
        }
        look.heard = self.servo.as_ref().and_then(|s| s.beat_hz).map(|hz| hz as f32);
        look
    }

    /// What stands beside the figure.
    pub fn words(&self) -> PageWords {
        let m = &self.model;
        let (text, note) = beat_place(m);
        let beat = Place { text, note, hover: hover_words(self, RingHit::Hub) };
        let (text, note) = match &self.servo {
            None => (String::new(), "nothing is measuring"),
            Some(s) => match s.beat_hz {
                None => (String::new(), "no beat read yet"),
                Some(hz) => (format!("{hz:.2}"), if s.locked { "locked" } else { "not locked yet" }),
            },
        };
        let [.., hover] = beat_words(m, self.servo.as_ref());
        let heard = Place { text, note: note.into(), hover };
        let panels = [0, 1, 2].map(|p| {
            let (text, note) = panel_place(m, p);
            Place { text, note, hover: panel_words(m, p).join("\n") }
        });
        PageWords { beat, keys: keys_place(m), heard, panels }
    }
}

/// Take in a frame. `read` gets the corrections in use from their file.
pub fn read(state: &mut RingsState, f: &Frame<'_>, read: impl FnOnce() -> [Option<PanelCorrection>; 3]) -> Reading {
    let corrections = state.corrections(f.status.capabilities.as_ref(), f.engine.session_tuning(), f.now, read);
    let mut panels = PanelIn::read(f.engine, &f.patch, corrections);
    let (sent, own) = (state.keys.panels(f.status.layout), own_keys(&f.status.keyboard_notes_seen.held, f.status.layout));
    #[cfg(test)]
    let sent = state.test_sent.as_ref().map_or(sent, |s| [0, 1, 2].map(|p| key_bits(&s[p])));
    for (p, x) in panels.iter_mut().enumerate() {
        (x.sent, x.own) = (sent[p], own[p]);
    }
    let servo = f.engine.servo_status();
    let model = RingsModel::build(panels, servo.as_ref().map(|s| (usize::from(s.panel.min(2)), usize::from(s.against.min(2)))));
    state.pulse(&model, f.now);
    Reading { model, servo, notice: notice(f.status, state.keys.missed), level_dbfs: f.level_dbfs }
}

/// The two orders of the notes: the name on the switch and what it is for.
pub const ORDERS: [(NoteOrder, &str, &str); 2] = [
    (NoteOrder::Semitones, "SEMITONES", "The notes in the order of the keys and the pots: COARSE turns a ring"),
    (NoteOrder::Fifths, "FIFTHS", "Each note a fifth from the next: a major chord's notes stand close"),
];

/// Every beat with one rate, "LEFT A3 with CENTER A3: 3.05 Hz", as [`RingsModel::listed`] orders them.
/// Two notes that stand together say so in place of a rate.
fn beat_rows(m: &RingsModel) -> Vec<String> {
    let row = |x: Beat| {
        let rate = if x.still() { together(&x).trim_start_matches("in ").to_string() } else { format!("{:.2} Hz", x.hz) };
        format!("{} {} with {} {}: {rate}", PANEL_NAMES[x.a.from.panel], x.a.name(), PANEL_NAMES[x.b.from.panel], x.b.name())
    };
    m.listed().into_iter().filter(|x| x.mover.is_none()).map(row).collect()
}

/// The figure about `center` in a square of half side `r`, with what the pointer reads on it.
pub fn figure(ui: &mut Ui, state: &RingsState, reading: &Reading, center: Pos2, r: f32) {
    let square = Rect::from_center_size(center, Vec2::splat(2.0 * r));
    let resp = ui.interact(square, ui.scope_id().with("rings-figure"), Sense::hover());
    let pen = Pen { painter: ui.painter_at(square.expand(1.0)), origin: center, ps: 1.0, s: 1.0, dx: 0.0, dy: 0.0, overview: false };
    figures::rings(&pen, r, &reading.look(state));
    let text = summary(&reading.model, reading.servo.as_ref());
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, text.as_str()));
    // The square's corners hold the page's own words.
    if let Some(pos) = resp.hover_pos().filter(|pos| pos.distance(center) <= r) {
        let hit = Geometry { center, r }.hit_test(&reading.model, state.order, pos);
        resp.on_hover_text_at_pointer(hit.map_or_else(|| ABOUT.to_string(), |hit| hover_words(reading, hit)));
    }
}

#[cfg(test)]
mod tests {
    use ps3300_core::codec::bipolar_to_ten_bit;
    use ps3300_core::hardware::HardwarePatch;
    use ps3300_core::pot_law::{InUse, PotLawTables};
    use ps3300_core::profile::CorrectionSource;
    use ps3300_core::scala::TuningCorrection;

    use super::*;
    use crate::app::figures;
    use crate::app::panel_pen::tests::drawn;
    use crate::app::panel_pen::{PANEL, SILK};

    const MULTI: WireLayout = WireLayout { global_channel: 15, multi_channel: true };
    const SINGLE: WireLayout = WireLayout { global_channel: 0, multi_channel: false };

    /// A panel at 4', full volume and sustain, every pot at 0 and nothing held.
    fn panel() -> PanelIn {
        PanelIn {
            on: true,
            volume: 1.0,
            sustain: 1.0,
            scale: OctaveFootage::Ft4,
            coarse: 0.0,
            fine: 0.0,
            pots: [0.0; 12],
            law: InUse::CURVE.laws()[0],
            correction: None,
            mg1_cents: 0.0,
            ext: false,
            sent: 0,
            own: 0,
        }
    }

    /// Three such panels at `fine` cents, each sent `keys`.
    fn panels(fine: [f64; 3], keys: &[u8]) -> [PanelIn; 3] {
        fine.map(|fine| PanelIn { fine, sent: key_bits(keys), ..panel() })
    }

    fn calibrated(age_s: u64, correction: TuningCorrection) -> Option<PanelCorrection> {
        Some(PanelCorrection { correction, age_s, source: CorrectionSource::Session, minutes_since_power_on: None })
    }

    fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} against {b}");
    }

    fn pair(b: &Beat) -> (usize, usize) {
        (b.a.from.panel, b.b.from.panel)
    }

    /// COARSE between two semitones is a detune the rings show, and it is read from the synth's
    /// 10-bit value. Seen failing with it rounded to a semitone ("1 against 1.4") and with the ring
    /// not turned by it (C on cell 0, not 1).
    #[test]
    fn coarse_is_read_unrounded_from_what_the_synth_holds() {
        let patch = HardwarePatch::default();
        let mut image = ProgramImage::from_patch(&patch);
        assert!(image.set_ten_bit(CcTarget::Panel(1), pn::SG_COARSE, bipolar_to_ten_bit(1.4, 7.0)));
        let coarse = coarse_semitones(Some(&image), &SemanticPatch::from_hardware(&patch));
        near(coarse[1], 1.4, 0.01);
        let m = RingsModel::build([panel(), PanelIn { coarse: coarse[1], ..panel() }, panel()], None);
        let c = &m.wedges[1][0];
        assert_eq!(c.cell, 1, "C sounds nearest C#");
        near(c.cents, 40.0, 1.0);
    }

    /// The octave is the footage's. Seen failing with the footage left out: the lowest note was LEFT's
    /// A4.
    #[test]
    fn eight_foot_sounds_an_octave_under_four() {
        let mut p = panels([0.0; 3], &[69]);
        p[2].scale = OctaveFootage::Ft8;
        let m = RingsModel::build(p, None);
        assert_eq!((m.tones[0].from.panel, m.tones[0].name()), (2, "A3".to_string()));
        near(m.tones[0].hz, 220.0, 1e-9);
        near(m.tones[2].hz, 440.0, 1e-9);
        assert_eq!(m.chord, "A3");
    }

    /// FINE between two CC steps is what the engine says sounds, not what the patch's CC reads.
    /// Seen failing with the patch's FINE read: "1.587 against 0.794".
    #[test]
    fn fine_between_two_cc_steps_is_the_10_bit_value() {
        let fake = ps3300_midi::FakeSynth::new();
        let ten = bipolar_to_ten_bit(0.8, 100.0);
        let mut image = ProgramImage::from_patch(&HardwarePatch::default());
        assert!(image.set_ten_bit(CcTarget::Panel(1), pn::SG_FINE, ten));
        fake.set_edit_buffer(image);
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
        engine.request_current_dump();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while engine.image_on_synth().is_none() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let read = PanelIn::read(&engine, &SemanticPatch::from_hardware(&engine.live_patch()), [None; 3]);
        let (held, on_the_grid) = (read[1].fine, engine.live_patch().get(CcTarget::Panel(1), pn::SG_FINE));
        engine.shutdown();
        near(held, f64::from(ten_bit_to_bipolar(ten, 100.0)), 1e-6);
        assert!((held - f64::from(ps3300_core::codec::cc_to_bipolar(on_the_grid, 100.0))).abs() > 0.3, "the CC cannot say {held}");
    }

    /// The pot goes through the panel's law and the calibration: at the calibration's own point the
    /// key sounds equal, and a table's level is what its pot sounds. Seen failing with
    /// the pot's own cents read: "12 against 0".
    #[test]
    fn the_pot_goes_through_its_law_and_its_calibration() {
        let mut correction = TuningCorrection { fine_cents: 7.0, ..Default::default() };
        correction.pot_cents[9] = 12.0;
        let mut p = PanelIn { fine: 7.0, correction: calibrated(0, correction), ..panel() };
        p.pots[9] = 12.0;
        near(p.cents(9), 0.0, 1e-4);

        let table = r#"{"format":"ps3300-pot-law/2","what":"three levels of this test","panels":{"CENTER":
            {"levels":[[300,450,-30.0],[451,700,0.0],[701,900,25.0]]}}}"#;
        let law = InUse::of(PotLawTables::parse(table).expect("the table reads"), "a table of this test").laws()[1];
        let mut p = PanelIn { law, ..panel() };
        p.pots[4] = 20.0;
        near(p.cents(4), 0.0, 1e-9);
        p.pots[4] = 50.0;
        near(p.cents(4), 25.0, 1e-9);
    }

    /// However far COARSE is off and the pots are pulled, a panel's twelve bars stand on twelve
    /// notes, and two panels' bars a cell apart but 2 cents from each other still meet.
    /// Seen failing with each generator's cell rounded by itself (cells 0, 0, 2, 2, 4, 4 at COARSE
    /// -6.9) and with bridges paired by cell (none between the two neighbours).
    #[test]
    fn cells_never_collide_and_neighbours_meet_across_an_edge() {
        for step in -70..=70 {
            let mut p = PanelIn { coarse: f64::from(step) / 10.0, ..panel() };
            p.pots = std::array::from_fn(|k| if k % 2 == 0 { 60.0 } else { -60.0 });
            let m = RingsModel::build([p; 3], None);
            let mut cells = m.wedges[0].iter().map(|w| w.cell).collect::<Vec<_>>();
            cells.sort_unstable();
            assert_eq!(cells, (0..12).collect::<Vec<_>>(), "COARSE {}", p.coarse);
        }
        let mut p = panels([49.0, -49.0, 0.0], &[]);
        p[0].sent = key_bits(&[60]);
        p[1].sent = key_bits(&[61]);
        let m = RingsModel::build(p, None);
        assert_eq!((m.wedges[0][0].cell, m.wedges[1][1].cell), (0, 1));
        assert_eq!(m.bridges.len(), 1);
        near(m.beat.expect("they beat").cents.abs(), 2.0, 1e-6);
    }

    /// The loudest beat is the one named: a quiet panel's loses, equal ones give the slowest, and a
    /// unison gives way to a beat. Seen failing with the first pair taken (LEFT and CENTER, not
    /// CENTER and RIGHT), with ties left as they came, and with a unison winning one ("0 against 8").
    #[test]
    fn the_strongest_pair_is_the_loudest_then_the_slowest() {
        let mut p = panels([0.0, 10.0, 4.0], &[57]);
        p[0].volume = 0.4;
        assert_eq!(RingsModel::build(p, None).beat.map(|b| pair(&b)), Some((1, 2)));
        p[0].volume = 1.0;
        assert_eq!(RingsModel::build(p, None).beat.map(|b| pair(&b)), Some((0, 2)));
        let b = RingsModel::build(panels([0.0, 0.0, 8.0], &[57]), None).beat.expect("a beat");
        near(b.cents.abs(), 8.0, 1e-6);
        assert_eq!(RingsModel::build(p, Some((1, 0))).beat.map(|b| pair(&b)), Some((0, 1)), "the servo's pair");
    }

    /// Leaving out the pairs that cannot win changes no answer: against every pair worked out, over
    /// chords at three levels and detunes. Seen failing with two keys on one note held to
    /// the bound of two far apart: seed 24 gave a beat 4.2 dB weaker.
    #[test]
    fn leaving_out_hopeless_pairs_changes_no_answer() {
        for seed in 0..200u32 {
            let r = |n: u32| seed.wrapping_mul(2_654_435_761).rotate_left(n * 5) % 97;
            let mut p = panels([f64::from(r(1)) / 5.0, f64::from(r(2)) / 4.0, 0.0], &[]);
            for (i, p) in p.iter_mut().enumerate() {
                let i = i as u32;
                p.volume = 0.4 + 0.6 * f64::from(r(3 + i)) / 97.0;
                p.sent = key_bits(&[40 + (r(6 + i) % 24) as u8, 52 + (r(9 + i) % 24) as u8, 64 + (r(12 + i) % 12) as u8]);
            }
            let m = RingsModel::build(p, None);
            let mut all = Vec::new();
            for a in &m.tones {
                for b in m.tones.iter().filter(|b| b.from.panel > a.from.panel) {
                    all.extend(beat_of(*a, *b, &m.panels).filter(|x| x.hz <= MAX_PULSE_HZ));
                }
            }
            all.sort_by(by_strength);
            assert_eq!(m.beat.map(|b| (b.hz, b.strength)), all.first().map(|b| (b.hz, b.strength)), "seed {seed}");
        }
    }

    /// The band is as wide as the older calibration says, and as the whole uncalibrated spread with
    /// none. Seen failing with the age left out: "2 against 8.8".
    #[test]
    fn the_drift_band_widens_with_the_calibrations_age() {
        near(drift_cents(Some(0), Some(0)), 2.0, 1e-9);
        near(drift_cents(Some(0), Some(20 * 60)), 2.0 + 20.0 * 0.34, 1e-9);
        near(drift_cents(Some(0), None), 30.0, 1e-9);
        let (slow, fast) = drift_band(440.0, 10.0, 2.0);
        near(slow, beats::beat_hz(440.0, 8.0), 1e-9);
        near(fast, beats::beat_hz(440.0, 12.0), 1e-9);
        assert_eq!(drift_band(440.0, -1.0, 2.0).0, 0.0, "drift can bring them together");
        let at = |age| {
            let mut p = panels([0.0, 10.0, 0.0], &[69]);
            p[2].on = false;
            for p in &mut p {
                p.correction = calibrated(age, TuningCorrection::default());
            }
            RingsModel::build(p, None).beat.expect("a beat").band
        };
        assert!(at(1200).1 > at(0).1 + 1.0, "{:?} against {:?}", at(1200), at(0));
    }

    /// MG1 on the pitch leaves no one rate: nothing travels and no rate is said. Seen failing with
    /// the modulation not read: the hub said "ASKED 1.27 Hz".
    #[test]
    fn a_bent_pitch_has_no_one_rate() {
        let mut p = panels([0.0, 10.0, 4.0], &[57]);
        (p[0].mg1_cents, p[1].ext) = (30.0, true);
        let m = RingsModel::build(p, Some((0, 1)));
        assert_eq!(hub_words(&m, None).asked, ["MG1 moves", "the pitch"]);
        assert!(!beat_words(&m, None)[1].contains("Hz"));
        let mut state = RingsState::default();
        state.pulse(&m, 0);
        state.pulse(&m, 100);
        assert!(!state.moving, "every pair has a bent end or is EXT's");
    }

    fn servo(beat_hz: Option<f64>) -> ServoStatus {
        ServoStatus { panel: 1, against: 0, target_hz: 3.0, beat_hz, confidence: beat_hz.map(|_| 0.91), locked: beat_hz.is_some(), started_ms: 0, duration_ms: 1 }
    }

    /// HEARD is a measurement or it is not there. Seen failing with the rate asked in its place:
    /// "HEARD 0.51 Hz" with nothing listening.
    #[test]
    fn heard_is_only_ever_measured() {
        let m = RingsModel::build(panels([0.0, 10.0, 4.0], &[57]), None);
        assert_eq!(hub_words(&m, None).heard, None);
        assert_eq!(hub_words(&m, Some(&servo(None))).heard, None);
        assert_eq!(beat_words(&m, None)[3], "HEARD: nothing is measuring");
        assert_eq!(hub_words(&m, Some(&servo(Some(2.98)))).heard.as_deref(), Some("HEARD 2.98 Hz"));
        assert!(summary(&m, None).ends_with("HEARD nothing"), "{}", summary(&m, None));
    }

    /// Chords by the pitch that sounds, over the note that sounds lowest. Seen failing with the bass
    /// left out (E, C and G read "C") and with the sixths and ninths left out (A6 read "F#m7/A").
    #[test]
    fn chords_are_named_from_what_sounds() {
        let name = |keys: &[u8]| {
            let mut p = panels([0.0; 3], &[]);
            p[0].sent = key_bits(keys);
            RingsModel::build(p, None).chord
        };
        for (keys, want) in [
            (&[60u8, 64, 67][..], "C"),
            (&[52, 60, 67], "C/E"),
            (&[54, 57, 61, 64], "F#m7"),
            (&[57, 61, 64, 66], "A6"),
            (&[52, 54, 57, 61], "F#m7/E"),
            (&[60, 64, 67, 74], "Cadd9"),
            (&[60, 64, 67, 70, 74], "C9"),
            (&[60, 64, 67, 71, 74], "Cmaj9"),
            (&[57, 60, 64, 67, 71], "Am9"),
            (&[57, 64], "A5"),
            (&[52, 57], "A5/E"),
            (&[60, 61, 62], "C C# D"),
            (&[62, 61, 72], "C# D C"),
            (&[60], "C4"),
        ] {
            assert_eq!(name(keys), want, "{keys:?}");
        }
        // COARSE at +2 turns the chord, and the same key an octave down at 8' is its bass.
        let mut p = panels([0.0; 3], &[]);
        for x in &mut p {
            x.coarse = 2.0;
        }
        p[0].sent = key_bits(&[60, 67]);
        p[2].sent = key_bits(&[64]);
        assert_eq!(RingsModel::build(p, None).chord, "D");
        p[2].scale = OctaveFootage::Ft8;
        assert_eq!(RingsModel::build(p, None).chord, "D/F#");
        // Cents are said when every tone agrees on them.
        assert_eq!(RingsModel::build(panels([-12.0; 3], &[60]), None).chord, "C4 -12");
        assert_eq!(RingsModel::build(panels([-12.0, 0.0, 0.0], &[60]), None).chord, "C4");
    }

    /// A new rate goes on from where the pulse is. Seen failing with the place worked out as rate times
    /// time: it jumped by 0.61 of a beat, not 0.064.
    #[test]
    fn a_pulse_goes_on_through_a_change_of_rate() {
        let mut state = RingsState::default();
        let model = |cents: f64| RingsModel::build(panels([0.0, cents, 0.0], &[69]), None);
        let (slow, fast) = (model(4.0), model(5.0));
        let at = |s: &RingsState| s.phases[&(Generator { panel: 0, k: 9 }, Generator { panel: 1, k: 9 })];
        for i in 0..=200u64 {
            state.pulse(&slow, i * 50);
        }
        let (was, hz) = (at(&state), beats::beat_hz(440.0, 5.0));
        state.pulse(&fast, 201 * 50);
        near((at(&state) - was).rem_euclid(1.0), hz * 0.05, 1e-3);
        assert!(state.moving);
    }

    /// All in unison: nothing moves and the summary says what drift alone can do. Detuned and at rest
    /// nothing moves either, since no bar sounds; the same tuning with a key held pulses. Seen failing
    /// with the hub not told of a unison ("AT REST", "0.00 Hz").
    #[test]
    fn a_unison_at_rest_does_not_move() {
        // Half a thousandth of a cent, which rounding can leave, is a unison too.
        let m = RingsModel::build(panels([0.0, 0.0005, 0.0], &[]), None);
        let mut state = RingsState::default();
        state.pulse(&m, 0);
        state.pulse(&m, 200);
        assert!(!state.moving && state.phases.values().all(|&x| x == 0.5), "something moves");
        let hub = hub_words(&m, None);
        assert_eq!((hub.head.as_str(), hub.asked[0].as_str()), ("UNISON", "drift alone"));
        let mut one = panels([0.0; 3], &[]);
        (one[0].on, one[2].on) = (false, false);
        let hub = hub_words(&RingsModel::build(one, None), None);
        assert_eq!((hub.head.as_str(), hub.asked[0].as_str()), ("AT REST", "nothing to beat"));
        // Detuned.
        let m = RingsModel::build(panels([0.0, 3.0, 0.0], &[]), None);
        state.pulse(&m, 400);
        assert!(!state.moving, "nothing sounds");
        assert_eq!(hub_words(&m, None).head, "AT REST");
        state.pulse(&RingsModel::build(panels([0.0, 3.0, 0.0], &[60]), None), 600);
        assert!(state.moving);
    }

    /// At rest only a panel whose volume is open can beat. The modes whose keys wait for the voice
    /// leave all three shut. Seen failing with the switch enough: a beat of 2.86 Hz.
    #[test]
    fn a_shut_volume_beats_with_nothing_at_rest() {
        let mut p = panels([0.0, 10.0, 0.0], &[]);
        p[1].volume = 0.0;
        p[2].on = false;
        let said = |p: [PanelIn; 3]| {
            let m = RingsModel::build(p, None);
            let mut state = RingsState::default();
            state.pulse(&m, 0);
            state.pulse(&m, 100);
            assert!(m.beat.is_none() && m.bridges.is_empty() && !state.moving, "{:?}", m.beat);
            (hub_words(&m, None).asked.join(" "), beat_words(&m, None)[0].clone(), panel_words(&m, 1)[0].clone())
        };
        let shut = "CENTER SHUT, not calibrated".to_string();
        assert_eq!(said(p), ("nothing to beat".into(), "Fewer than two panels are open".into(), shut.clone()));
        p[0].volume = 0.0;
        assert_eq!(said(p), ("volumes shut".into(), "Every volume is shut".into(), shut));
    }

    /// At rest the beat is one key's, on every panel, and the same as when that key is held. Seen
    /// failing with any two keys paired (14.16 Hz for C4's 0.47) and with the bridges joining the
    /// generators that sound alike (12 of them for two panels a fifth apart).
    #[test]
    fn at_rest_a_beat_is_one_keys() {
        for coarse in [7.0, 4.0, 0.0] {
            let set = |keys: &[u8]| {
                let mut p = panels([0.0, 3.0, 0.0], keys);
                p[1].coarse = coarse;
                p[2].on = false;
                p
            };
            let m = RingsModel::build(set(&[]), None);
            assert_eq!(hub_words(&m, None).head, "AT REST", "COARSE {coarse}");
            assert_eq!(m.bridges.len(), if coarse == 0.0 { 12 } else { 0 }, "two keys side by side are not one key's beat");
            for key in REST_KEY..REST_KEY + 12 {
                let held = RingsModel::build(set(&[key]), None).beat.map(|b| b.hz);
                assert_eq!(m.rest.iter().find(|b| b.a.key == key).map(|b| b.hz), held, "COARSE {coarse}, key {key}");
            }
        }
        // As set, a fifth of equal temperament beats: 3 x 220 against 2 x 329.628 Hz, on A3 an octave up here.
        let mut p = panels([0.0; 3], &[]);
        p[1].coarse = 7.0;
        p[2].on = false;
        let m = RingsModel::build(p, None);
        near(m.rest.iter().find(|b| b.a.key == 69).expect("A beats").hz, 2.0 * (3.0 * 220.0 - 2.0 * 329.628), 0.01);
        assert!(!beat_words(&m, None)[1].contains("unison"));
        // LEFT and CENTER together with RIGHT where nothing meets is not all in unison.
        let mut p = panels([0.0; 3], &[]);
        p[2].coarse = 1.0;
        let hub = hub_words(&RingsModel::build(p, None), None);
        assert_eq!((hub.head.as_str(), hub.asked[0].as_str()), ("AT REST", "in unison"));
        // Octaves are in tune, not one pitch.
        let mut p = panels([0.0; 3], &[]);
        p[2].scale = OctaveFootage::Ft8;
        assert_eq!(hub_words(&RingsModel::build(p, None), None).head, "IN TUNE");
    }

    /// With every pot equal the cents are too, and the hub's beat is still the fastest, at the head
    /// of a list in order. Seen failing ranked by cents: 0.97 Hz first, over a list with 1.37.
    #[test]
    fn at_rest_the_fastest_is_first() {
        let m = RingsModel::build(panels([0.0, 4.8, -4.7], &[]), None);
        let rates: Vec<f64> = m.listed().iter().map(|b| b.hz).collect();
        assert_eq!(rates.len(), 36);
        assert!(rates.windows(2).all(|w| w[0] >= w[1] - 1e-6), "{rates:?}");
        assert_eq!(m.beat.map(|b| b.hz), rates.first().copied());
        assert_eq!(beat_words(&m, None)[0], "Fastest: CENTER B4 with RIGHT B4");
        assert!(beat_rows(&m)[0].starts_with("CENTER B4 with RIGHT B4: "), "{}", beat_rows(&m)[0]);
    }

    /// The hub's note and the lit tile are one, however far a pot pulls the pitch. Seen failing with
    /// the pitch rounded by itself: "C#4 -37" over a lit C.
    #[test]
    fn the_hub_names_the_lit_tile() {
        let mut p = panels([0.0; 3], &[]);
        p[0].sent = key_bits(&[60]);
        p[0].pots[0] = 60.0;
        let m = RingsModel::build(p, None);
        let cents = m.wedges[0][0].cents;
        assert!(cents > 55.0 && m.wedges[0][0].cell == 0);
        assert_eq!(m.chord, format!("C4 {cents:+.0}"));
        for step in 0..60 {
            let x = f64::from(step);
            let mut p = panels([x * 3.3 - 99.0, 49.0, x - 30.0], &[60, 64, 67, 71]);
            p[1].coarse = x / 5.0 - 6.0;
            p[1].pots = std::array::from_fn(|k| if k % 2 == 0 { 70.0 } else { -70.0 });
            let m = RingsModel::build(p, None);
            for t in &m.tones {
                let w = m.wedge(t.from);
                assert_eq!(t.class(), w.cell, "{t:?}");
                near(t.off(), w.cents, 1e-6);
            }
        }
    }

    /// The number says it is a beat, and whose. Seen failing with the caption and the verb left out:
    /// "ASKED 0.71 Hz" alone, "LEFT C4 with CENTER C4".
    #[test]
    fn a_beat_is_called_a_beat() {
        let m = RingsModel::build(panels([0.0, 4.7, 30.0], &[60]), None);
        assert_eq!(hub_words(&m, None).asked, ["BEATS", "ASKED 0.71 Hz"]);
        let [pair, rate, ..] = beat_words(&m, None);
        assert_eq!((pair.as_str(), rate.as_str()), ("LEFT C4 beats with CENTER C4", "ASKED 0.71 Hz, every 1.4 s"));
        assert_eq!((period(3.05), period(0.05)), ("every 0.33 s".into(), "every 20 s".into()));
    }

    /// A key in tune on three panels is in unison, not beating at 0.00 Hz. Seen failing with the
    /// still beat given as a rate: "ASKED 0.00 Hz".
    #[test]
    fn a_held_unison_says_so() {
        let m = RingsModel::build(panels([24.0; 3], &[60]), None);
        assert_eq!(hub_words(&m, None).asked, ["in unison"]);
        let [pair, rate, band, _] = beat_words(&m, None);
        assert_eq!((pair.as_str(), rate.as_str()), ("LEFT C4 with CENTER C4", "In unison as set"));
        assert!(band.starts_with("drift alone: up to ") && !band.contains(" 0.00"), "{band}");
        assert!(beat_rows(&m).iter().all(|r| r.ends_with("unison")), "{:?}", beat_rows(&m));
        // Whatever would print as 0.00 Hz is one.
        let m = RingsModel::build(panels([0.0, 0.03, 0.0], &[60]), None);
        assert!(!format!("{:?}", (hub_words(&m, None), beat_rows(&m))).contains("0.00 Hz"));
    }

    /// While MG1 bends two panels a little, the rate stands as about and its pulse goes on; the
    /// band takes the bend in. Past 10 cents between the two there is no one rate. Seen failing with
    /// any bend enough to drop it ("MG1 moves", no pulse) and with the bend left out of the band.
    #[test]
    fn a_small_bend_keeps_the_rate() {
        let at = |bend: f64| {
            let mut p = panels([0.0, 4.7, 0.0], &[60]);
            p[2].on = false;
            (p[0].mg1_cents, p[1].mg1_cents) = (bend, 1.0);
            let m = RingsModel::build(p, None);
            let mut state = RingsState::default();
            state.pulse(&m, 0);
            (m, state.moving)
        };
        let (m, moving) = at(4.0);
        assert_eq!(hub_words(&m, None).asked, ["BEATS", "about 0.71 Hz"]);
        assert_eq!(beat_words(&m, None)[1], "ASKED about 0.71 Hz, every 1.4 s");
        assert!(moving && beat_words(&m, None)[2].ends_with("Hz, MG1 bends it 5.0 cents"), "{:?}", beat_words(&m, None));
        assert!(m.beat.expect("a beat").band.1 > at(0.0).0.beat.expect("a beat").band.1 + 0.5);
        let (m, moving) = at(9.1);
        assert_eq!(hub_words(&m, None).asked, ["MG1 moves", "the pitch"]);
        assert!(!moving);
        // A unison MG1 bends is not left to drift alone.
        let mut p = panels([0.0; 3], &[60]);
        p[0].mg1_cents = 4.0;
        assert!(beat_words(&RingsModel::build(p, None), None)[2].starts_with("drift and MG1: up to "));
    }

    /// COARSE is in semitones and FINE in cents, each with its unit. Seen failing with COARSE in
    /// cents: "COARSE +300".
    #[test]
    fn a_panels_tuning_has_its_units() {
        let mut p = panels([23.8, -0.01, 0.0], &[]);
        p[0].coarse = 3.0;
        let m = RingsModel::build(p, None);
        assert_eq!(panel_words(&m, 0)[1], "4' COARSE +3.00 st FINE +23.8 c");
        assert_eq!(panel_words(&m, 1)[1], "4' COARSE +0.00 st FINE +0.0 c");
    }

    /// A note's bars pulse at the beat the words name when it is on that note, else at the strongest on
    /// it. A note one panel plays alone has none and stays white.
    #[test]
    fn a_notes_bars_pulse_at_the_beat_named_on_it() {
        let mut p = panels([0.0, 7.0, 3.0], &[60, 64]);
        p[0].sent |= key_bits(&[67]);
        let rate = |m: &RingsModel, note: usize| m.note_beat(note).map(|b| (pair(&b), (b.hz * 100.0).round() / 100.0));
        let free = RingsModel::build(p, None);
        assert_eq!(rate(&free, 0), Some(((0, 2), 0.45)), "the slowest of three as loud");
        let held = RingsModel::build(p, Some((1, 0)));
        assert_eq!(rate(&held, 0), Some(((0, 1), 1.06)), "the servo's two panels");
        assert_eq!((rate(&held, 4), rate(&held, 7)), (Some(((0, 2), 0.57)), None));
        let light = RingsState::default().light(&held);
        assert_eq!(light, [1.0; 12], "white where nothing moved yet");
    }

    /// The bars go from white to grey and back once a beat, up to 4 a second, and stay white over it.
    #[test]
    fn a_pulse_is_one_beat_long() {
        // C at 0, 50, ... 5000 ms, with CENTER `cents` over LEFT.
        let run = |cents: f64| {
            let mut p = panels([0.0, cents, 0.0], &[60]);
            p[2].on = false;
            let m = RingsModel::build(p, None);
            let mut state = RingsState::default();
            let light: Vec<f32> = (0..=100)
                .map(|i| {
                    state.pulse(&m, i * 50);
                    state.light(&m)[0]
                })
                .collect();
            (m.beat.expect("a beat").hz, light, state.moving)
        };
        let (hz, light, moving) = run(7.0);
        assert!(moving && light[0] == 1.0, "{light:?}");
        let falls = light.windows(2).filter(|w| w[0] > 0.5 && w[1] <= 0.5).count();
        // White at the start, so it falls early in each of the 5.3 beats.
        assert_eq!(falls, 6, "{hz} a second for 5 s: {light:?}");
        assert!(light.iter().any(|&x| x < 0.02) && light.iter().any(|&x| x > 0.98 && x < 1.0), "{light:?}");
        let (hz, light, moving) = run(30.0);
        assert!(hz > PULSE_SHOWN_HZ && !moving && light.iter().all(|&x| x == 1.0), "{hz}: {light:?}");
    }

    /// The reading of `m`, with nothing measuring.
    fn reading(m: RingsModel) -> Reading {
        Reading { model: m, servo: None, notice: None, level_dbfs: None }
    }

    /// The figure's numbers are the model's: a ring COARSE turned stands by the note it sounds, a
    /// panel that is shut has no wide bar, and what is not there is not shown.
    #[test]
    fn the_figure_shows_the_model() {
        let mut p = panels([0.0, 7.0, 0.0], &[60]);
        p[1].coarse = 2.0;
        p[2].volume = 0.0;
        let look = reading(RingsModel::build(p, None)).look(&RingsState::default());
        let on = |panel: usize| look.sounds[panel].iter().enumerate().filter(|(_, on)| **on).map(|(note, _)| note).collect::<Vec<_>>();
        assert_eq!((on(0), on(1), on(2)), (vec![0], vec![2], vec![]), "CENTER sounds D");
        near(f64::from(look.cents[1][2]), 7.0, 1e-3);

        let look = |p: [PanelIn; 3]| reading(RingsModel::build(p, None)).look(&RingsState::default());
        let held = look(panels([0.0, 7.0, 0.0], &[60]));
        assert!(held.bracket.is_some_and(|(lo, hi)| lo < hi) && held.heard.is_none(), "{held:?}");
        near(f64::from(held.rate.expect("one rate")), beats::beat_hz(261.6256, 7.0), 1e-3);
        assert_eq!(look(panels([24.0; 3], &[60])).rate, Some(0.0), "all stand together");
        let rest = look(panels([0.0, 7.0, 0.0], &[]));
        assert!(rest.rate.is_some_and(|hz| hz > 1.0) && rest.bracket.is_none(), "the fastest if played: {rest:?}");
        let mut bent = panels([0.0, 7.0, 0.0], &[60]);
        bent[0].mg1_cents = 30.0;
        bent[2].on = false;
        let bent = look(bent);
        assert_eq!((bent.rate, bent.bracket), (None, None), "no one rate");
        // The knob's own bar is white for a rate, a unison's 0 too, and grey with none.
        let knob = |look: &RingsLook| {
            let shapes = drawn(Vec2::splat(600.0), 1.0, 1.0, |pen| figures::rings(&pen.at(300.0, 300.0), 300.0, look));
            let bar = shapes.iter().rev().find_map(|shape| match shape {
                eframe::egui::Shape::LineSegment { points, stroke } if points.iter().all(|p| p.distance(Pos2::new(300.0, 300.0)) < 57.0) => Some(stroke.color),
                _ => None,
            });
            bar.expect("the knob has a bar").r()
        };
        let unison = look(panels([24.0; 3], &[60]));
        assert!(knob(&held) > 230 && knob(&unison) > 230 && knob(&bent) < 170 && knob(&rest) < 170, "{} {} {} {}", knob(&held), knob(&unison), knob(&bent), knob(&rest));
        let mut heard = reading(RingsModel::build(panels([0.0, 7.0, 0.0], &[60]), None));
        heard.servo = Some(servo(Some(2.98)));
        assert_eq!(heard.look(&RingsState::default()).heard, Some(2.98));
    }

    /// What each place says. Seen on hover: all that the smaller places have no room for.
    #[test]
    fn each_place_says_its_own() {
        let says = |p: [PanelIn; 3], pair| {
            let words = reading(RingsModel::build(p, pair)).words();
            (words.beat.text, words.beat.note)
        };
        let said = |text: &str, note: &str| (text.to_string(), note.to_string());
        let drawn = panels([0.0, 7.0, 3.0], &[60, 64, 67]);
        assert_eq!(says(drawn, Some((1, 0))), said("1.06 BEATS A SECOND", "on C, LEFT with CENTER"));
        assert_eq!(says(panels([24.0; 3], &[60]), None), said("IN UNISON", "on C, LEFT with CENTER"));
        assert_eq!(says(panels([0.0; 3], &[]), None), said("ALL IN UNISON", "drift alone can move them"));
        assert_eq!(says(panels([0.0, 4.8, -4.7], &[]), None), said("AT REST", "up to 2.71 beats a second if played"));
        let with = |change: &dyn Fn(&mut [PanelIn; 3]), keys: &[u8]| {
            let mut p = panels([0.0, 4.7, 0.0], keys);
            change(&mut p);
            says(p, None)
        };
        assert_eq!(with(&|p| (p[0].mg1_cents, p[2].on) = (4.0, false), &[60]), said("ABOUT 0.71 A SECOND", "on C, LEFT with CENTER"));
        assert_eq!(with(&|p| (p[0].mg1_cents, p[2].on) = (40.0, false), &[60]), said("MG1 MOVES THE PITCH", "so no one rate holds"));
        assert_eq!(with(&|p| p.iter_mut().for_each(|x| x.volume = 0.0), &[60]), said("VOLUMES SHUT", "keys held, nothing sounds"));
        assert_eq!(with(&|p| p.iter_mut().for_each(|x| x.on = false), &[]), said("PANELS OFF", "nothing would sound"));
        assert_eq!(with(&|p| (p[1].on, p[2].on) = (false, false), &[]), said("AT REST", "one panel is open, nothing to beat"));
        assert_eq!(with(&|p| (p[1].on, p[2].on) = (false, false), &[60]), said("NO BEAT", "no two panels beat under 20 Hz"));
        assert_eq!(with(&|p| (p[1].coarse, p[2].on) = (7.0, false), &[60]).1, "C on LEFT, G on CENTER");

        // The panels: cents off the notes, and COARSE with the ring.
        let mut p = drawn;
        (p[1].coarse, p[2].on) = (3.0, false);
        let words = reading(RingsModel::build(p, None)).words();
        assert_eq!(words.panels.clone().map(|x| (x.text, x.note)), [said("0 c", "outer ring"), said("+7 c", "middle ring, +3 st"), said("OFF", "inner ring")]);
        assert_eq!(words.panels[1].hover, "CENTER, not calibrated\n4' COARSE +3.00 st FINE +7.0 c");

        // The keys: who holds them and where.
        let keys = |sent: [&[u8]; 3], own: [&[u8]; 3]| {
            let mut p = panels([0.0; 3], &[]);
            for (i, x) in p.iter_mut().enumerate() {
                (x.sent, x.own) = (key_bits(sent[i]), key_bits(own[i]));
            }
            let keys = reading(RingsModel::build(p, None)).words().keys;
            (keys.text, keys.note)
        };
        let (none, c): ([&[u8]; 3], &[u8]) = ([&[]; 3], &[60, 64, 67]);
        assert_eq!(keys(none, [c; 3]), said("C4 E4 G4", "on the synth, all three panels"));
        assert_eq!(keys([c, &[], c], none), said("C4 E4 G4", "sent, LEFT and RIGHT"));
        assert_eq!(keys([c, &[60], &[]], [&[60], &[], &[]]), said("C4 E4 G4", "on the synth and sent, panels differ"));
        assert_eq!(keys([&[60, 61, 62, 63, 64], &[], &[]], none), said("5 keys", "sent, LEFT"));
        assert_eq!(keys(none, none), said("", "none held"));

        // What is heard is measured or not there.
        let heard = |servo: Option<ServoStatus>| {
            let words = Reading { servo, ..reading(RingsModel::build(drawn, None)) }.words();
            (words.heard.text, words.heard.note)
        };
        assert_eq!(heard(None), said("", "nothing is measuring"));
        assert_eq!(heard(Some(servo(None))), said("", "no beat read yet"));
        assert_eq!(heard(Some(servo(Some(0.986)))), said("0.99", "locked"));
        assert_eq!(heard(Some(ServoStatus { locked: false, ..servo(Some(0.986)) })), said("0.99", "not locked yet"));
    }

    /// The page gives the state 275 points at 22 and 216 at 17, the fact 314 at 17 and 270 at 14, and the
    /// line under the keys 320 at 14: nothing said there is longer, in any tuning. The keys have 172,
    /// which three naturals fill at 30 points and the widest four names at 20. While a mode has the top
    /// of the page, the beat has 290 beside the large figure and 240 under the small one. A panel's ring
    /// has 144 under its cents.
    #[test]
    fn the_words_fit_their_places_on_the_page() {
        let wide = |px: f32, text: &str| {
            let shapes = drawn(Vec2::splat(100.0), 1.0, 1.0, |pen| {
                pen.ink_left(0.0, 0.0, px, text, SILK);
            });
            let Some(eframe::egui::Shape::Text(line)) = shapes.last() else { panic!("no text") };
            line.galley.size().x
        };
        let mut seen: Vec<PageWords> = Vec::new();
        for keys in [&[][..], &[60], &[61, 63, 66, 68], &[60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 70, 71]] {
            for center in [0.0, 0.3, 4.7, 27.0, 50.0] {
                for coarse in [0.0, 1.0, -7.0] {
                    for mg1 in [0.0, 4.0, 40.0] {
                        for change in 0..4 {
                            let mut p = panels([0.0, center, -center], keys);
                            (p[1].coarse, p[1].mg1_cents) = (coarse, mg1);
                            p[2].on = change & 1 == 0;
                            p[0].volume = if change & 2 == 0 { 1.0 } else { 0.0 };
                            p[1].own = p[1].sent;
                            if change == 1 {
                                p[0].sent = key_bits(&[72]);
                            }
                            seen.push(reading(RingsModel::build(p, None)).words());
                        }
                    }
                }
            }
        }
        // The widest rate there is, on the widest names.
        let mut fast = panels([0.0, 30.0, 0.0], &[90]);
        fast[2].on = false;
        fast[1].mg1_cents = 1.0;
        seen.push(reading(RingsModel::build(fast, None)).words());
        assert!(seen.iter().any(|w| w.beat.text.starts_with("ABOUT 1") && w.beat.text.len() == 20), "a rate of two digits");
        for w in &seen {
            for (text, px, room) in [
                (&w.beat.text, 22.0, 275.0),
                (&w.beat.text, 17.0, 216.0),
                (&w.beat.note, 17.0, 314.0),
                (&w.beat.note, 14.0, 270.0),
                (&w.keys.text, 20.0, 172.0),
                (&w.keys.note, 14.0, 320.0),
                (&w.beat.text, 16.0, 290.0),
                (&w.beat.note, 14.0, 290.0),
                (&w.beat.text, 13.0, 240.0),
                (&w.beat.note, 13.0, 240.0),
                (&w.panels[1].note, 14.5, 144.0),
            ] {
                assert!(wide(px, text) <= room, "{text} at {px} is {} wide, not {room}", wide(px, text));
            }
        }
    }

    /// Between two reads of the file a correction grows older by the clock, and closing the rings and
    /// opening it reads the file again. Seen failing with the age left as it was read (0 s a minute
    /// later) and with the corrections kept through the toggle (60 s, not 0).
    #[test]
    fn a_correction_ages_and_is_read_again_at_the_next_opening() {
        let mut state = RingsState::default();
        let read = |state: &mut RingsState, now| state.corrections(None, [None; 3], now, || [calibrated(0, TuningCorrection::default()); 3])[1].map(|c| c.age_s);
        assert_eq!(read(&mut state, 5_000), Some(0));
        assert_eq!(read(&mut state, 65_000), Some(60));
        assert_eq!(state.correction_reads, 1);
        state.toggle();
        state.toggle();
        assert_eq!(read(&mut state, 65_000), Some(0));
        assert_eq!(state.correction_reads, 2);
    }

    /// A window that drew nothing for 10 s moves a pulse on by 250 ms. Seen failing without the cap.
    #[test]
    fn a_pulse_does_not_catch_up() {
        let m = RingsModel::build(panels([0.0, 4.7, 30.0], &[60]), None);
        let beat = m.beat.expect("a beat");
        let mut state = RingsState::default();
        state.pulse(&m, 0);
        state.pulse(&m, 10_000);
        near(state.phases[&(beat.a.from, beat.b.from)], 0.5 + beat.hz * 0.25, 1e-9);
    }

    /// Each thing to warn of, the worst first. Seen failing with each of the three left out in turn.
    #[test]
    fn the_notice_is_the_worst_there_is() {
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let mut s = engine.status();
        engine.shutdown();
        s.connection = ps3300_midi::ConnectionStatus::Disconnected;
        s.mode_detected = false;
        assert!(notice(&s, true).is_some_and(|(_, whole)| whole.starts_with("No synth")));
        s.connection = ps3300_midi::ConnectionStatus::Connected { port_name: "PS-3300".into() };
        assert!(notice(&s, true).is_some_and(|(_, whole)| whole.contains("missed")));
        assert!(notice(&s, false).is_some_and(|(_, whole)| whole.starts_with("MIDI mode not read")));
        s.mode_detected = true;
        assert_eq!(notice(&s, false), None);
    }

    /// A shut panel lights nothing, and the words say why there is no beat. Seen failing with
    /// either the switch or the volume enough: all three lit.
    #[test]
    fn a_shut_panel_is_held_and_does_not_sound() {
        let mut p = panels([0.0, 10.0, 0.0], &[57]);
        p[1].volume = 0.0;
        p[2].on = false;
        let m = RingsModel::build(p, None);
        assert_eq!([0, 1, 2].map(|panel| m.sounds(Generator { panel, k: 9 })), [true, false, false]);
        assert_eq!((m.beat, m.tones.len()), (None, 1));
        p[0].volume = 0.0;
        let hub = hub_words(&RingsModel::build(p, None), None);
        assert_eq!((hub.head.as_str(), hub.asked[0].as_str()), ("A3", "volumes shut"));
    }

    /// The bars of `look` as they are painted at half side `r` about the middle of the page: the two
    /// ends of each, the wide ones alone.
    fn painted_bars(look: &RingsLook, r: f32) -> Vec<[Pos2; 2]> {
        let shapes = drawn(Vec2::splat(2.0 * r), 1.0, 1.0, |pen| figures::rings(&pen.at(r, r), r, look));
        let far = |p: Pos2| p.distance(Pos2::new(r, r)) > 0.33 * r;
        let bar = |shape: &eframe::egui::Shape| match shape {
            eframe::egui::Shape::LineSegment { points, stroke } if stroke.width > 0.025 * r && points.iter().all(|&p| far(p)) => Some(*points),
            _ => None,
        };
        shapes.iter().filter_map(bar).collect()
    }

    /// Every bar that sounds is found where it is painted, end to end and out to its edges, in both
    /// orders and at each size the figure has.
    #[test]
    fn the_pointer_finds_every_sounding_bar_where_it_is_painted() {
        for r in [121.5, 155.0, 284.0, 333.0, 380.0] {
            for order in [NoteOrder::Semitones, NoteOrder::Fifths] {
                for key in 60..72 {
                    let mut p = panels([-48.0, 30.0, 7.0], &[key]);
                    p[1].coarse = 1.0;
                    let r_of = reading(RingsModel::build(p, None));
                    let state = RingsState { order, ..Default::default() };
                    let bars = painted_bars(&r_of.look(&state), r);
                    assert_eq!(bars.len(), 3, "key {key} at {r}");
                    let geo = Geometry { center: Pos2::new(r, r), r };
                    for (panel, [a, b]) in bars.into_iter().enumerate() {
                        // The notes are painted by pitch, so the bars of a turned ring come in their own order.
                        let edge = (b - a).normalized().rot90() * (0.014 * r);
                        for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
                            for side in [-1.0, 0.0, 1.0] {
                                let hit = geo.hit_test(&r_of.model, order, a.lerp(b, t) + edge * side);
                                let Some(RingHit::Wedge(g)) = hit else { panic!("bar {panel} of key {key} at {r}, {t} along: {hit:?}") };
                                assert_eq!(g.k, usize::from(key - 60), "bar {panel} at {r}, {t} along");
                                let foot = ((a.distance(geo.center) + b.distance(geo.center)) / 2.0) / r;
                                let ring = if foot > 0.57 { 0 } else if foot > 0.455 { 1 } else { 2 };
                                assert_eq!(g.panel, ring, "bar {panel} at {r}, {t} along");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Each part of the figure answers for itself, in both orders. Seen failing with bridges not
    /// looked for and with no gap between two notes.
    #[test]
    fn the_pointer_finds_each_part() {
        let geo = Geometry { center: Pos2::new(230.0, 250.0), r: 200.0 };
        let m = RingsModel::build(panels([0.0, 1.0, 0.0], &[]), None);
        let hit = |order, radius: f32, deg: f32| {
            let (sin, cos) = deg.to_radians().sin_cos();
            geo.hit_test(&m, order, geo.center + Vec2::new(sin, -cos) * (radius * geo.r))
        };
        let middle = |panel: usize| (RING_BARS[panel].0 + RING_BARS[panel].1) / 2.0;
        for order in [NoteOrder::Semitones, NoteOrder::Fifths] {
            for (panel, k) in (0..3).flat_map(|p| (0..12).map(move |k| (p, k))) {
                let deg = 30.0 * order.place(k) as f32 - 11.0;
                assert_eq!(hit(order, middle(panel), deg), Some(RingHit::Wedge(Generator { panel, k })), "{order:?}");
            }
        }
        let semitones = NoteOrder::Semitones;
        assert_eq!(hit(semitones, 0.1, 200.0), Some(RingHit::Hub));
        assert_eq!(hit(semitones, middle(1), 15.0), Some(RingHit::Ring { panel: 1 }), "between two notes");
        assert_eq!(hit(semitones, 0.57, 11.0), None, "between two rings");
        assert_eq!(hit(semitones, 0.9, 0.0), None, "the names");
        // Between two bars that lean apart, on the way from one's middle to the other's.
        let wide = RingsModel::build(panels([-20.0, 25.0, 0.0], &[]), None);
        let (a, b) = (Generator { panel: 0, k: 0 }, Generator { panel: 1, k: 0 });
        let large = Geometry { center: Pos2::new(380.0, 380.0), r: 380.0 };
        let on_the_way = large.center - Vec2::new(0.0, 0.590 * 380.0);
        assert_eq!(large.hit_test(&wide, semitones, on_the_way), Some(RingHit::Bridge(a, b)));
        let words = |hit| hover_words(&reading(m.clone()), hit);
        assert_eq!(words(RingHit::Bridge(a, b)).lines().count(), 3, "{}", words(RingHit::Bridge(a, b)));
        let away = m.bridges.iter().filter(|x| x.drawn).count();
        assert_eq!((m.bridges.len(), away), (36, 24), "LEFT to RIGHT goes through CENTER");
        for cell in 0..12 {
            assert_eq!(NoteOrder::Fifths.place(NoteOrder::Fifths.place(cell)), cell);
        }
    }

    /// What the words beside the figure leave out is on hover: a bar's beats with the other panels, and
    /// over the knob the chord, drift's range, what is heard, the synth's level and every beat by name.
    #[test]
    fn hovering_says_the_rest() {
        let mut r = reading(RingsModel::build(panels([0.0, 7.0, 3.0], &[60, 64, 67]), Some((1, 0))));
        r.level_dbfs = Some(-12.3);
        r.servo = Some(servo(Some(0.986)));
        let bar = hover_words(&r, RingHit::Wedge(Generator { panel: 0, k: 0 }));
        for part in ["LEFT C, key C: +0.0 cents", "Pot at", "Held: C4", "dB asked", "LEFT with CENTER: beats 1.06 Hz", "LEFT with RIGHT: beats 0.45 Hz"] {
            assert!(bar.contains(part), "no {part}: {bar}");
        }
        let knob = hover_words(&r, RingHit::Hub);
        for part in ["C\n", "LEFT C4 beats with CENTER C4", "ASKED 1.06 Hz, every 0.94 s", "with drift", "HEARD 0.99 Hz for 3.00, 91% sure, locked", "-12 dBFS, all panels in one", "LEFT E4 with RIGHT E4: "] {
            assert!(knob.contains(part), "no {part}: {knob}");
        }
        assert_eq!(r.words().beat.hover, knob);
    }

    /// The figure as the page has it at its two sizes, worked out from three tuned panels, held keys and
    /// a running servo: LEFT at 0 cents, CENTER at +7, RIGHT at +3, C major.
    #[test]
    fn snapshot_rings_on_the_page() {
        let mut p = panels([0.0, 7.0, 3.0], &[]);
        for x in &mut p {
            x.own = key_bits(&[60, 64, 67]);
            // Drift of 2.7 cents.
            x.correction = calibrated(124, TuningCorrection::default());
        }
        let model = RingsModel::build(p, Some((1, 0)));
        // How far each note is through its beat: 0.78, 0.67 and 0.56 of full light.
        let mut state = RingsState::default();
        for (note, light) in [(0, 0.7818f64), (4, 0.672), (7, 0.5637)] {
            let beat = model.note_beat(note).expect("each note beats");
            state.phases.insert((beat.a.from, beat.b.from), (1.0 - 2.0 * light.powf(2.0 / 3.0)).acos() / std::f64::consts::TAU);
        }
        let mut results = egui_kittest::SnapshotResults::new();
        for (r, name) in [(380.0, "rings_1560"), (284.0, "rings_900")] {
            let mut reading = reading(model.clone());
            reading.servo = Some(ServoStatus { target_hz: 1.0, ..servo(Some(0.9858)) });
            let state = RingsState { phases: state.phases.clone(), ..Default::default() };
            let mut h = egui_kittest::Harness::builder().with_size(Vec2::splat(2.0 * r)).with_pixels_per_point(1.0).wgpu().build_ui(move |ui| {
                let page = Rect::from_min_size(Pos2::ZERO, Vec2::splat(2.0 * r));
                ui.set_clip_rect(page);
                ui.painter().rect_filled(page, 0.0, PANEL);
                figure(ui, &state, &reading, page.center(), r);
            });
            h.run_steps(3);
            h.snapshot(name);
            results.extend_harness(&mut h);
        }
    }

    fn note(channel: u8, key: u8, velocity: u8) -> Vec<u8> {
        vec![0x90 | channel, key, velocity]
    }

    /// `messages` as the port took them.
    fn took(messages: &[Vec<u8>]) -> impl Iterator<Item = (Outcome, &[u8])> {
        messages.iter().map(|m| (Outcome::Accepted, m.as_slice()))
    }

    /// A message the port refused, or that met no port, sounded nothing. Seen failing with every
    /// message counted: C4 lit.
    #[test]
    fn a_refused_note_lights_nothing() {
        let (on, off) = (note(0, 60, 100), note(0, 60, 0));
        for outcome in [Outcome::Refused, Outcome::NoPort] {
            let mut keys = KeysOnWire::default();
            keys.take([(outcome, on.as_slice())].into_iter(), 0, true, MULTI);
            assert_eq!(keys.on[0], 0, "{outcome:?}");
            keys.take([(Outcome::Accepted, on.as_slice()), (outcome, off.as_slice())].into_iter(), 0, true, MULTI);
            assert_eq!(keys.on[0], key_bits(&[60]), "its note off was not taken either");
        }
    }

    /// Keys as the channel says: 1 to 3 are a panel each on a multi-channel synth, one channel is
    /// all three, and the synth's own keys play LEFT or all three the same way. Seen
    /// failing with the layout not read, for the keys sent and for the synth's own: all three lit.
    #[test]
    fn a_channel_lights_its_panel() {
        let (mut keys, bit) = (KeysOnWire::default(), key_bits(&[60]));
        let send = [note(1, 60, 100)];
        keys.take(took(&send), 0, true, MULTI);
        assert_eq!(keys.panels(MULTI), [0, bit, 0]);
        let mut keys = KeysOnWire::default();
        keys.take(took(&send), 0, true, SINGLE);
        assert_eq!(keys.panels(SINGLE), [bit; 3]);
        assert_eq!(own_keys(&[60], MULTI), [bit, 0, 0]);
        assert_eq!(own_keys(&[60], SINGLE), [bit; 3]);
    }

    /// Everything that ends a held key. Seen failing with each switched off in turn: the note off,
    /// All Notes Off, messages lost, the port closed and the layout changed.
    #[test]
    fn a_key_goes_out_on_every_way_it_ends() {
        let held = |then: &[Vec<u8>], lost, connected, layout| {
            let mut keys = KeysOnWire::default();
            let first = [note(0, 60, 100), note(2, 64, 100)];
            keys.take(took(&first), 0, true, MULTI);
            keys.take(took(then), lost, connected, layout);
            ((keys.on[0], keys.on[2]), keys.missed)
        };
        let (c, e) = (key_bits(&[60]), key_bits(&[64]));
        assert_eq!(held(&[], 0, true, MULTI), ((c, e), false));
        assert_eq!(held(&[note(0, 60, 0)], 0, true, MULTI), ((0, e), false), "a note on at velocity 0");
        assert_eq!(held(&[vec![0x80, 60, 64]], 0, true, MULTI), ((0, e), false));
        assert_eq!(held(&[vec![0xB2, CC_ALL_NOTES_OFF, 0]], 0, true, MULTI), ((c, 0), false));
        assert_eq!(held(&[vec![0xB2, CC_ALL_SOUND_OFF, 0]], 0, true, MULTI), ((c, 0), false));
        assert_eq!(held(&[note(0, 62, 90)], 5, true, MULTI), ((key_bits(&[62]), 0), true), "messages missed");
        assert_eq!(held(&[], 0, false, MULTI), ((0, 0), false), "the port closed");
        assert_eq!(held(&[], 0, true, SINGLE), ((0, 0), false), "the layout changed");
    }
}
