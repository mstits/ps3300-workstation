//! Beat clocks: rhythm made by tuning alone (reference/frontier.md, section 3).
//!
//! Each panel has twelve tone generators, one per pitch class, each with its TEMPERAMENT pot, and
//! every octave of a class on one panel comes from the same generator. So a pot detunes every
//! octave of its class by the same cents, and the beat between one key on two panels doubles
//! with each octave up. A clock here is one pair of partials, partial `p` of a reference key on
//! one panel against partial `q` of a trimmed key on another, held at a rate. [`plan`] sets the
//! pots for a list of clocks, or for a chord whose beat rates stand in the chord's own ratios,
//! and reports what each clock will do once the pots are rounded through the pot law.
//!
//! # The model
//!
//! Key `n` on panel `i` sounds `ET(n + o_i) * 2^((c + F)/1200)` Hz, where `o_i` is the panel's
//! footage and COARSE in semitones (`measure::sounding_offset` in the MCP crate), `c` is the
//! class's pot read as every pot plan reads it (`scala::pot_sounds`, through the panel's pot law
//! from `pot_law::InUse::for_panel` and its calibration), and `F` is FINE away from the FINE the
//! calibration was made at (from 0 uncalibrated). A clock asks `q * f_trim = P + r` (sharp) or
//! `P - r` (flat) with `P = p * f_ref`, solved exactly, not linearised.
//!
//! # Not 36 independent clocks
//!
//! The pots are the nodes of a graph, `(panel, pitch class)`, 36 in all, and each clock is an
//! edge. Each connected set is anchored on the first clock's reference pot at the base tuning and
//! solved outward. On one pitch class, clocks LEFT to CENTER and CENTER to RIGHT already fix LEFT
//! to RIGHT (`r_LR = |r_LC +/- r_CR|`), so a third clock that asks for anything else closes a loop
//! that does not meet, and is refused naming the clocks in the loop. The plan reports such pairs
//! as derived clocks. A loop closes when it meets within half the widest level of the pot it
//! closes on; the gap let through goes into that clock's worst rounding.
//!
//! # The octave ladder
//!
//! A second clock on the same two pots an octave up is the same edge again, so it must ask for
//! twice the rate (four times two octaves up), and it is refused otherwise. Each clock's result
//! lists every held octave of its pair, which beats at `r * 2^m`, and its higher partials, which
//! beat at `h * r`. Each rung is checked as the clock is (the servo's range, its band) and marked
//! pulse or roughness: past [`MAX_PULSE_HZ`] a rung is warned about as roughness.
//!
//! # Pots inside the table
//!
//! A pot sounds from about -35 to +37 cents inside the shipped table (10-bit 330 to 700). When a
//! panel's pots need more (8 Hz at C3 is a 103 cent detune), the common part goes on that
//! panel's FINE at 10 bits and the pots carry the rest; when no FINE puts all of a panel's held
//! and clocked pots inside the table, the plan is refused. `fine_spill: false` refuses instead of
//! moving FINE.
//!
//! # Rounding
//!
//! Every pot is placed through the pot law (`scala::pot_for`) at the middle of a level and read
//! back (`scala::pot_sounds`). The anchor is placed first and every other pot is solved from the
//! placed pot it hangs from, so a clock on that tree carries one pot's rounding, up to half that
//! pot's own level. The shipped table's steps are not even: a mean of 0.95 cents, up to 1.10 on
//! CENTER B, so half a level runs to 0.55 cents. A clock that closes a loop, or repeats another
//! an octave up, carries every pot round the loop and the gap the loop was let through with;
//! `worst_rounding_hz` sums them through what each pot does to the rate. Its error in Hz depends
//! on the coincident partial, not the rate: a beat moves `P * (2^(L/1200) - 1)` Hz a level, so
//! half a mean level is 0.018 Hz at 65 Hz and 0.144 at 523. Plan each clock on the lowest partial
//! that gives its rate; a clock whose rounding or cost of a cent of drift passes 10% of its rate
//! is warned about with the keys that would hold it.
//!
//! # Tolerance and hold
//!
//! Every clock is judged against one BPM of its tempo (one sixtieth of a Hz a throb), whatever
//! its role. `hold_cents` is the drift it takes before it leaves that with no servo, and
//! `hold_minutes` that at the worst drift measured, [`KEY_DRIFT_CENTS_PER_MINUTE`].
//!
//! # Servo roles
//!
//! One master a trimmed panel, the clock on its lowest partial unless `master_clock` names one,
//! and only a clock whose reference is on another panel: FINE moves every pot of its panel, so on
//! a clock with both keys on one panel it moves both partials. Two masters where one's panel is
//! the other's reference are named as coupled.
//!
//! Pair search (`pair_search`) moves both pots of a clock whose two pots form a set of their own
//! through nearby levels, up to `max_common_cents` of pitch, and keeps the pair whose difference
//! lands nearest. On the shipped table, over unison clocks on every class and panel pair, it
//! reaches 0.175 cents rms within 3 cents of common pitch, against 0.236 for one pot's rounding,
//! and 0.15 only with 6 to 10 cents of pitch given up
//! (`pair_search_on_the_shipped_table_misses_the_0_15_cent_gate_at_3_cents`). The gate set for
//! offering it was 0.15 at 3 cents, so the MCP tool does not offer it; it stays here, measured,
//! for the day a table or a search does better.
//!
//! # Not modelled
//!
//! Partial levels are a full sawtooth's `1/k`, which matched the measured C4 sawtooth to h10
//! (reference/measured-response.md), times the panel's mixer level ([`PanelModel::level`]); a
//! closed filter, the speaker saver or another waveform makes the upper partials weaker than
//! reported, and none of them is read. Keys drift on their own by up to about 1 cent over
//! minutes: each clock reports what one cent costs it in Hz (`drift_hz_per_cent`), and a
//! calibration right before a take is what the plan rests on.

use std::collections::VecDeque;

use serde::Serialize;

use crate::beats::{self, FineResolution};
use crate::codec::bipolar_to_ten_bit;
use crate::curves::Range;
use crate::pot_law::PotLaw;
use crate::scala::{self, PITCH_CLASS_NAMES, PotGrid, TRIM_RANGE_CENTS, Temperament, TuningCorrection};

/// Panel names, zero-based panel order.
pub const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];
/// MIDI keys a clock may hold: the synth's own range (`trajectory::NoteSequence` folds into it).
pub const KEYS: (u8, u8) = (48, 96);
/// The fastest clock planned at all, Hz. Past `beats::MAX_BEAT_HZ` a clock is planned unservoed.
pub const MAX_UNSERVOED_HZ: f64 = 20.0;
/// A clock other than its panel's master is servoed only this far from the coincidence, cents, so
/// the sign of a reading is never in doubt.
pub const MIN_SLAVE_DETUNE_CENTS: f64 = 3.0;
/// The widest half band a clock is read in, Hz: the estimator's default
/// (`ps3300_audio::beat::DEFAULT_BAND_HZ`, held equal by a test in the MCP crate).
pub const MAX_BAND_HZ: f64 = 12.0;
/// A band's half width is at most this fraction of the distance to the nearest partial outside it.
pub const BAND_FRACTION: f64 = 0.4;
/// Partials found for a clock must sit this close at the base tuning, cents.
pub const COINCIDENCE_MAX_CENTS: f64 = 50.0;
pub const DEFAULT_MAX_PARTIAL: u32 = 8;
pub const MAX_PARTIAL: u32 = 16;
/// Every clock holds within this many BPM, scaled by its throbs: the Phase 3 criterion.
pub const HOLD_BPM: f64 = 1.0;
/// How fast a key drifts on its own, cents a minute, worst measured: LEFT F at 10-bit 512 read
/// -11.05, -11.34 and -12.41 cents over about 4 minutes during the pot table sweeps
/// (reference/measured-response.md). A clock's hold estimate divides by it.
pub const KEY_DRIFT_CENTS_PER_MINUTE: f64 = 0.34;
/// A clock whose worst rounding, or whose cost of one cent of drift, is more than this share of
/// its rate is warned about, naming the keys that would hold it.
pub const MAX_SHARE_OF_RATE: f64 = 0.1;
/// A clock whose swing is shallower than this (2 min / sum of its two partials' amplitudes) is
/// warned about: it may barely pulse.
pub const MIN_DEPTH: f64 = 0.3;
/// Past this rate a beat is heard as roughness, not pulse: the fastest a clock is planned at.
pub const MAX_PULSE_HZ: f64 = MAX_UNSERVOED_HZ;
/// FINE stays this far inside its 100 cents.
pub const FINE_REACH_CENTS: f64 = beats::FINE_LIMIT_CENTS - 5.0;
pub const DEFAULT_MAX_COMMON_CENTS: f64 = 3.0;
/// Incidental clocks listed at most, deepest first.
const MAX_INCIDENTAL_ROWS: usize = 40;
/// Two beat rates in one band closer than this, Hz (or 2% of the rate), are one rate.
const SAME_RATE_HZ: f64 = 0.02;
/// Beats slower than this between two partials are not counted as a rate in a band.
const SLOWEST_COUNTED_HZ: f64 = 0.05;

/// One held key: a MIDI key on a zero-based panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HeldKey {
    pub panel: usize,
    pub key: u8,
}

impl HeldKey {
    fn node(self) -> Node {
        Node { panel: self.panel, pc: usize::from(self.key % 12) }
    }
}

/// One pot: a panel and a pitch class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Node {
    panel: usize,
    pc: usize,
}

impl Node {
    fn name(self) -> String {
        format!("{} {}", PANEL_NAMES[self.panel], PITCH_CLASS_NAMES[self.pc])
    }
}

/// One clock asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockSpec {
    pub reference: HeldKey,
    pub trim: HeldKey,
    /// Partial of the reference key and of the trimmed key; `None` finds the coincidence at the
    /// base tuning (`beats::coincidence`).
    pub partials: Option<(u32, u32)>,
    pub rate_hz: f64,
    /// The trimmed partial above the reference partial, else below.
    pub sharp: bool,
    /// Throbs per beat when the rate came from a tempo: one BPM is this over 60 Hz.
    pub throbs_per_beat: Option<f64>,
}

/// What a panel holds now and how its pots read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelModel {
    /// The panel's pot law, `pot_law::InUse::for_panel`.
    pub law: PotLaw,
    /// Its calibration, when one is in use.
    pub correction: Option<TuningCorrection>,
    /// Footage plus COARSE, semitones from the key to the pitch that sounds.
    pub offset_semitones: f64,
    /// FINE as the synth holds it, cents.
    pub fine_now_cents: f64,
    /// The pots as the synth holds them, cents sent, C to B: read by [`BaseTuning::Current`].
    pub pots_now_sent: [f32; 12],
    /// The panel's amplitude in the mix, linear, against the other panels: its mixer channel
    /// volume through the measured mixer law. Only ratios between panels matter; 1.0 on every
    /// panel models equal volumes.
    pub level: f64,
}

/// What the pots that no clock sets sound, and where each set of clocks is anchored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseTuning {
    Equal,
    /// 5-limit just intonation on `root` (0 = C), as set_microtuning tunes it.
    Just { root: u8 },
    /// The pots as they are, read through the calibration.
    Current,
}

/// A chord whose unison beats stand in the chord's own ratios.
#[derive(Debug, Clone, PartialEq)]
pub struct ChordSpec {
    pub reference_panel: usize,
    pub trim_panel: usize,
    /// Just: both panels in just intonation (base tuning just), the trimmed panel offset on FINE
    /// alone, so every unison beats in proportion to its frequency (4:5:6 for a major triad).
    /// Else each chord key's pot gets its own detune for its own rate.
    pub just: bool,
    /// The unison rate of each chord key, lowest key first. Under `just` only the first, the
    /// root's, is read; the others follow from the tuning.
    pub rates_hz: Vec<f64>,
    /// Throbs per beat of each voice when its rate came from a tempo.
    pub throbs_per_beat: Vec<f64>,
    pub sharp: bool,
}

/// A whole request.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub notes: Vec<HeldKey>,
    pub base: BaseTuning,
    pub clocks: Vec<ClockSpec>,
    pub chord: Option<ChordSpec>,
    pub max_partial: u32,
    /// Let a panel's FINE carry what its pots cannot.
    pub fine_spill: bool,
    pub pair_search: bool,
    pub max_common_cents: f64,
    /// The clock that is its trimmed panel's master; others default to the lowest partial.
    pub master_clock: Option<usize>,
}

impl Request {
    /// A request with the defaults: equal base, partials up to 8, FINE may carry, no pair search.
    pub fn new(notes: Vec<HeldKey>, clocks: Vec<ClockSpec>) -> Self {
        Self {
            notes,
            base: BaseTuning::Equal,
            clocks,
            chord: None,
            max_partial: DEFAULT_MAX_PARTIAL,
            fine_spill: true,
            pair_search: false,
            max_common_cents: DEFAULT_MAX_COMMON_CENTS,
            master_clock: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Result
// ---------------------------------------------------------------------------

/// One pot as planned.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PotRow {
    pub pitch_class: &'static str,
    /// The cents to send, on the grid it goes out on.
    pub sent_cents: f32,
    /// Its 10-bit value in a 41h dump.
    pub ten_bit: u16,
    /// What the pot sounds, cents from equal temperament with FINE at the calibration's
    /// (`scala::pot_sounds`).
    pub sounded_cents: f64,
    /// What the class sounds with this panel's planned FINE, cents from equal temperament.
    pub total_cents: f64,
    /// Inside the measured table (or the curve's measured points).
    pub inside_table: bool,
    /// The clocks this pot sets: moving it moves all of them.
    pub clocks: Vec<usize>,
}

/// One panel as planned.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PanelPlan {
    /// 1 to 3.
    pub panel: usize,
    pub name: &'static str,
    pub law: &'static str,
    pub calibrated: bool,
    pub fine_now_cents: f64,
    /// FINE to send, cents; the same as now unless the pots needed it to move.
    pub fine_send_cents: f64,
    /// FINE's 10-bit value, when it moves.
    pub fine_ten_bit: Option<u16>,
    /// FINE moved this much to keep the pots inside the table, or for a just chord.
    pub fine_shift_cents: f64,
    pub pots: Vec<PotRow>,
    pub pots_ten_bit: [u16; 12],
}

/// One held octave of a clock's pair.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LadderRow {
    /// Octaves above the clock's keys.
    pub octave: i32,
    pub reference_key: u8,
    pub trim_key: u8,
    pub coincident_hz: f64,
    pub planned_hz: f64,
    /// "pulse" up to [`MAX_PULSE_HZ`], "roughness" past it.
    pub heard_as: &'static str,
    /// Inside the range a servo reads.
    pub servoable: bool,
    /// Its band leaves room for its rate (the clock's own band check, at this rung).
    pub readable: bool,
}

/// One partial inside a clock's band.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BandPartial {
    pub panel: usize,
    pub key: u8,
    pub partial: u32,
    pub hz: f64,
    /// Amplitude: the panel's mixer level ([`PanelModel::level`]) times `1/partial`.
    pub level: f64,
}

/// Two partials inside a band and the beat between them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BandRate {
    pub a: usize,
    pub b: usize,
    pub rate_hz: f64,
    /// `2 min / (a + b)` of their amplitudes: 1 swings to silence.
    pub depth: f64,
}

/// What the estimator would hear around a clock's coincidence.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BandReport {
    /// Where the estimator mixes down: midway between the clock's two partials.
    pub center_hz: f64,
    /// Half width, Hz: [`MAX_BAND_HZ`] or [`BAND_FRACTION`] of the way to the nearest other
    /// partial.
    pub band_hz: f64,
    pub nearest_other_hz: Option<f64>,
    pub partials: Vec<BandPartial>,
    pub rates: Vec<BandRate>,
    /// More than one distinct rate shares the band, so a reading mixes them.
    pub muddy: bool,
}

/// One clock as planned.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClockPlan {
    pub index: usize,
    pub reference: HeldKey,
    pub trim: HeldKey,
    pub partials: [u32; 2],
    pub side: &'static str,
    /// The reference partial as planned, Hz.
    pub coincident_hz: f64,
    pub target_hz: f64,
    /// The rate before rounding, from the exact solution.
    pub ideal_hz: f64,
    /// The rate from the pots as placed.
    pub planned_hz: f64,
    pub error_hz: f64,
    pub error_pct: f64,
    pub error_bpm: f64,
    pub detune_cents: f64,
    /// One level of the trimmed pot where it landed, Hz.
    pub hz_per_level: f64,
    /// The most `error_hz` can be: half of each pot's own level (the table's steps differ pot
    /// to pot) through what it does to this rate, summed over every pot that sets it, plus the
    /// gap a loop or octave repeat was let through with.
    pub worst_rounding_hz: f64,
    pub drift_hz_per_cent: f64,
    /// With no servo, the cents of drift the clock takes before it leaves `tolerance_hz`.
    pub hold_cents: f64,
    /// [`Self::hold_cents`] at [`KEY_DRIFT_CENTS_PER_MINUTE`].
    pub hold_minutes: f64,
    /// How deep the beat swings: `2 min / sum` of the two partials' amplitudes, mixer levels
    /// included; 1 swings to silence.
    pub depth: f64,
    pub fine_half_step_hz: f64,
    pub reading_sd_hz: f64,
    /// "master" (its panel's FINE servo), "slave" (a pot nudger), or "unservoed". A clock with
    /// both keys on one panel is never master.
    pub role: &'static str,
    /// One BPM of the clock's tempo ([`HOLD_BPM`] times its throbs over 60), every role.
    pub tolerance_hz: f64,
    pub rounding_within_tolerance: bool,
    pub ladder: Vec<LadderRow>,
    /// `[h * coincident_hz, h * planned_hz]` for partials 2 to 4 of the pair.
    pub partial_bands: Vec<[f64; 2]>,
    pub band: BandReport,
    /// Pair search's result for this clock, when it ran.
    pub pair_search: Option<PairSearch>,
}

/// What pair search did for one clock.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PairSearch {
    pub rounding_cents_before: f64,
    pub rounding_cents_after: f64,
    /// How far the reference pot moved from its base, cents.
    pub common_shift_cents: f64,
}

/// A beat between two held keys that no clock asked for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PairRate {
    pub a: HeldKey,
    pub b: HeldKey,
    pub partials: [u32; 2],
    pub hz: f64,
    pub rate_hz: f64,
    pub depth: f64,
}

/// The plan.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub panels: Vec<PanelPlan>,
    pub clocks: Vec<ClockPlan>,
    /// Beats between pots the clocks fix, which no clock asked for: on one class, LEFT to RIGHT
    /// when LEFT to CENTER and CENTER to RIGHT are clocks.
    pub derived_clocks: Vec<PairRate>,
    /// Every other beat between held keys from 0.2 to 20 Hz, deepest first.
    pub incidental_clocks: Vec<PairRate>,
    pub incidental_total: usize,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// The model
// ---------------------------------------------------------------------------

fn et_hz(midi: f64) -> f64 {
    440.0 * ((midi - 69.0) / 12.0).exp2()
}

/// Hz of `k` sounding `total` cents from equal temperament.
fn hz(panels: &[PanelModel; 3], k: HeldKey, total: f64) -> f64 {
    et_hz(f64::from(k.key) + panels[k.panel].offset_semitones) * (total / 1200.0).exp2()
}

/// FINE's part of a class's pitch, cents: FINE sent less the FINE its calibration was made at.
fn fine_part(m: &PanelModel, fine_send: f64) -> f64 {
    fine_send - m.correction.map_or(0.0, |c| f64::from(c.fine_cents))
}

/// The grid a pot goes out on: 10-bit by dump under a table, else the 7-bit CC.
fn grid(law: PotLaw) -> PotGrid {
    if law.is_table() { PotGrid::TenBit } else { PotGrid::Cc }
}

#[derive(Debug, Clone, Copy)]
struct Placed {
    sent: f32,
    sounded: f64,
    inside: bool,
    /// [`half_level_cents`] where it landed.
    half_cents: f64,
}

/// Half the widest step from the level pot `pc` holds at `sent` to the level either side, cents
/// sounded: the most a pot placed at its nearest level is off what it was asked. The shipped
/// table's steps are not even (a mean of 0.95 cents, up to 1.10 on CENTER B), so this reads the
/// pot's own. Past
/// the table or under the curve, half the widest move one step of the pot's grid makes there.
fn half_level_cents(m: &PanelModel, pc: usize, sent: f32) -> f64 {
    if let PotLaw::Table(t) = m.law {
        let levels = t.levels_of(pc).levels();
        let x = bipolar_to_ten_bit(sent, TRIM_RANGE_CENTS as f32);
        if let Some(i) = levels.iter().position(|l| l.first <= x && x <= l.last) {
            let below = i.checked_sub(1).map(|j| levels[i].cents - levels[j].cents);
            let above = levels.get(i + 1).map(|l| l.cents - levels[i].cents);
            return below.into_iter().chain(above).fold(0.0, f64::max) / 2.0;
        }
    }
    let g = grid(m.law);
    let at = g.step(sent);
    let s = |step: u16| scala::pot_sounds(m.law, g.cents(step), pc, m.correction.as_ref());
    let here = s(at);
    let up = if at < g.top() { (s(at + 1) - here).abs() } else { 0.0 };
    let down = if at > 0 { (here - s(at - 1)).abs() } else { 0.0 };
    up.max(down) / 2.0
}

/// Half pot `pc`'s widest step anywhere in its table, cents sounded; under the curve,
/// [`half_level_cents`] at the centre.
fn widest_half_cents(m: &PanelModel, pc: usize) -> f64 {
    match m.law {
        PotLaw::Table(t) => t.levels_of(pc).levels().windows(2).map(|w| w[1].cents - w[0].cents).fold(0.0, f64::max) / 2.0,
        PotLaw::Curve => half_level_cents(m, pc, 0.0),
    }
}

/// The pot for class `pc` that sounds nearest `pot_cents`, through the law, on its grid.
fn place(m: &PanelModel, pc: usize, pot_cents: f64) -> Placed {
    let (sent, range) = scala::pot_for(m.law, pot_cents, pc, m.correction.as_ref());
    let sent = grid(m.law).on_grid(sent.clamp(-TRIM_RANGE_CENTS, TRIM_RANGE_CENTS) as f32);
    read_pot(m, pc, sent, range)
}

fn read_pot(m: &PanelModel, pc: usize, sent: f32, range: Range) -> Placed {
    let sounded = scala::pot_sounds(m.law, sent, pc, m.correction.as_ref());
    let inside = range == Range::Measured && m.law.inside(pc, f64::from(sent));
    Placed { sent, sounded, inside, half_cents: half_level_cents(m, pc, sent) }
}

/// The lowest and highest a pot sounds inside the table, cents (the middles of its end levels),
/// or at the ends of its travel under the curve.
fn pot_bounds(m: &PanelModel, pc: usize) -> (f64, f64) {
    let (lo, hi) = m.law.end_mids(pc).unwrap_or((-TRIM_RANGE_CENTS, TRIM_RANGE_CENTS));
    let s = |x: f64| scala::pot_sounds(m.law, x as f32, pc, m.correction.as_ref());
    (s(lo), s(hi))
}

/// A clock with its partials settled.
#[derive(Debug, Clone, Copy)]
struct Edge {
    spec: ClockSpec,
    p: u32,
    q: u32,
}

impl Edge {
    fn from(&self) -> Node {
        self.spec.reference.node()
    }
    fn to(&self) -> Node {
        self.spec.trim.node()
    }

    /// The trimmed class's total cents for the reference class at `ref_total`.
    fn trim_from(&self, panels: &[PanelModel; 3], ref_total: f64, rate: f64) -> Option<f64> {
        let big_p = f64::from(self.p) * hz(panels, self.spec.reference, ref_total);
        let want = if self.spec.sharp { big_p + rate } else { big_p - rate };
        (want > 0.0).then(|| 1200.0 * (want / (f64::from(self.q) * hz(panels, self.spec.trim, 0.0))).log2())
    }

    /// The reference class's total cents for the trimmed class at `trim_total`.
    fn ref_from(&self, panels: &[PanelModel; 3], trim_total: f64, rate: f64) -> Option<f64> {
        let qt = f64::from(self.q) * hz(panels, self.spec.trim, trim_total);
        let want = if self.spec.sharp { qt - rate } else { qt + rate };
        (want > 0.0).then(|| 1200.0 * (want / (f64::from(self.p) * hz(panels, self.spec.reference, 0.0))).log2())
    }

    /// The other end's cents from this end's, walking the edge `forward` (reference to trim).
    fn across(&self, panels: &[PanelModel; 3], forward: bool, at: f64) -> Option<f64> {
        if forward { self.trim_from(panels, at, self.spec.rate_hz) } else { self.ref_from(panels, at, self.spec.rate_hz) }
    }

    /// (signed rate trim minus reference, reference partial Hz) with the classes at `cents`.
    fn rate(&self, panels: &[PanelModel; 3], cents: &Cents) -> (f64, f64) {
        let big_p = f64::from(self.p) * hz(panels, self.spec.reference, cents.get(self.from()));
        (f64::from(self.q) * hz(panels, self.spec.trim, cents.get(self.to())) - big_p, big_p)
    }
}

/// Total cents per class, set where planned.
#[derive(Debug, Clone, Copy)]
struct Cents([[Option<f64>; 12]; 3]);

impl Cents {
    fn get(&self, n: Node) -> f64 {
        self.0[n.panel][n.pc].unwrap_or(0.0)
    }
    fn set(&mut self, n: Node, v: f64) {
        self.0[n.panel][n.pc] = Some(v);
    }
    fn has(&self, n: Node) -> bool {
        self.0[n.panel][n.pc].is_some()
    }
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// How a node was reached: from the anchor (none), or across clock `edge` from its other end.
#[derive(Debug, Clone, Copy)]
struct Step {
    node: Node,
    via: Option<(usize, bool)>,
}

/// The clocks from `n` back to its component's anchor.
fn path_to_anchor(n: Node, parent: &[[Option<(usize, Node)>; 12]; 3]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = n;
    while let Some((e, from)) = parent[at.panel][at.pc] {
        out.push(e);
        at = from;
    }
    out
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

/// Plan the pots for `req` on panels as `panels` describe them. Err lists every refusal.
pub fn plan(req: &Request, panels: &[PanelModel; 3]) -> Result<Plan, Vec<String>> {
    let mut refusals: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // Held notes.
    let mut notes: Vec<HeldKey> = Vec::new();
    for &n in &req.notes {
        if n.panel > 2 {
            refusals.push(format!("note on panel {}: panels are 1 to 3", n.panel + 1));
        } else if !(KEYS.0..=KEYS.1).contains(&n.key) {
            refusals.push(format!("key {} on {}: keys are {} to {}", n.key, PANEL_NAMES[n.panel], KEYS.0, KEYS.1));
        } else if !notes.contains(&n) {
            notes.push(n);
        }
    }
    if notes.is_empty() {
        refusals.push("no notes to hold".into());
    }
    if !(1..=MAX_PARTIAL).contains(&req.max_partial) {
        refusals.push(format!("max_partial {}: 1 to {MAX_PARTIAL}", req.max_partial));
    }
    if !(req.max_common_cents.is_finite() && (0.0..=10.0).contains(&req.max_common_cents)) {
        refusals.push(format!("max_common_cents {}: 0 to 10", req.max_common_cents));
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }

    // Base tuning, total cents per class.
    let base = |n: Node| -> f64 {
        let m = &panels[n.panel];
        match req.base {
            BaseTuning::Equal => 0.0,
            BaseTuning::Just { root } => f64::from(Temperament::JustIntonationMajor.offsets(root, n.panel)[n.pc]),
            BaseTuning::Current => scala::pot_sounds(m.law, m.pots_now_sent[n.pc], n.pc, m.correction.as_ref()) + fine_part(m, m.fine_now_cents),
        }
    };

    // Clocks, the chord's included.
    let mut specs = req.clocks.clone();
    let mut forced_shift: [Option<f64>; 3] = [None; 3];
    if let Some(ch) = &req.chord {
        match chord_clocks(ch, &notes, req.base, panels, &base) {
            Ok((c, shift)) => {
                specs.extend(c);
                if let Some(s) = shift {
                    forced_shift[ch.trim_panel] = Some(s);
                }
            }
            Err(e) => refusals.push(e),
        }
    }
    if specs.is_empty() && refusals.is_empty() {
        refusals.push("no clocks: give clocks or a chord".into());
    }
    let mut edges: Vec<Edge> = Vec::new();
    for (i, s) in specs.iter().enumerate() {
        match check_clock(i, s, &notes, req.max_partial, panels, &base) {
            Ok((e, w)) => {
                edges.push(e);
                warnings.extend(w);
            }
            Err(e) => refusals.push(e),
        }
    }
    if let Some(m) = req.master_clock
        && m >= specs.len()
    {
        refusals.push(format!("master_clock {m}: there are {} clocks, numbered from 0", specs.len()));
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }

    // Exact solve, breadth first from each component's anchor.
    let mut adj: [[Vec<(usize, bool)>; 12]; 3] = Default::default();
    for (i, e) in edges.iter().enumerate() {
        adj[e.from().panel][e.from().pc].push((i, true));
        adj[e.to().panel][e.to().pc].push((i, false));
    }
    let mut exact = Cents([[None; 12]; 3]);
    let mut parent: [[Option<(usize, Node)>; 12]; 3] = [[None; 12]; 3];
    let mut component = [[usize::MAX; 12]; 3];
    let mut order: Vec<Step> = Vec::new();
    let mut checked = vec![false; edges.len()];
    let mut n_components = 0;
    for start in 0..edges.len() {
        let anchor = edges[start].from();
        if exact.has(anchor) {
            continue;
        }
        let comp = n_components;
        n_components += 1;
        exact.set(anchor, base(anchor));
        component[anchor.panel][anchor.pc] = comp;
        order.push(Step { node: anchor, via: None });
        let mut queue = VecDeque::from([anchor]);
        while let Some(n) = queue.pop_front() {
            for &(ei, forward) in &adj[n.panel][n.pc] {
                if checked[ei] {
                    continue;
                }
                checked[ei] = true;
                let e = &edges[ei];
                let other = if forward { e.to() } else { e.from() };
                let Some(need) = e.across(panels, forward, exact.get(n)) else {
                    refusals.push(format!("clock {ei}: no pitch gives {:.3} Hz on the flat side of its partial", e.spec.rate_hz));
                    continue;
                };
                if exact.has(other) {
                    let gap = need - exact.get(other);
                    // Half the widest level of `other`: what its rounding could hide wherever
                    // FINE, not chosen yet, puts it. The gap let through is added to the clock's
                    // worst rounding.
                    let half = widest_half_cents(&panels[other.panel], other.pc);
                    if gap.abs() > half {
                        refusals.push(loop_refusal(ei, other, n, gap, half, &edges, &parent, panels, &exact));
                    }
                    continue;
                }
                exact.set(other, need);
                parent[other.panel][other.pc] = Some((ei, n));
                component[other.panel][other.pc] = comp;
                order.push(Step { node: other, via: Some((ei, forward)) });
                queue.push_back(other);
            }
        }
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }

    // The panels planned: those that hold a note or carry a clocked pot.
    let mut planned = [false; 3];
    for n in &notes {
        planned[n.panel] = true;
    }
    for s in &order {
        planned[s.node.panel] = true;
    }
    let mut targets = exact;
    for (pi, &on) in planned.iter().enumerate() {
        for pc in 0..12 {
            let n = Node { panel: pi, pc };
            if on && !targets.has(n) {
                targets.set(n, base(n));
            }
        }
    }

    // FINE where the pots cannot reach.
    let mut fine_send = [0.0f64; 3];
    let mut shift = [0.0f64; 3];
    for pi in 0..3 {
        let m = &panels[pi];
        fine_send[pi] = m.fine_now_cents;
        if !planned[pi] {
            continue;
        }
        let held: Vec<usize> = (0..12)
            .filter(|&pc| notes.iter().any(|k| k.node() == Node { panel: pi, pc }) || exact.has(Node { panel: pi, pc }))
            .collect();
        // FINE shift s keeps target - fine_part(now + s) inside [lo, hi] for every held pot.
        let (mut lo_s, mut hi_s) = (f64::NEG_INFINITY, f64::INFINITY);
        for &pc in &held {
            let (lo, hi) = pot_bounds(m, pc);
            let need = targets.get(Node { panel: pi, pc }) - fine_part(m, m.fine_now_cents);
            lo_s = lo_s.max(need - hi);
            hi_s = hi_s.min(need - lo);
        }
        let s = match forced_shift[pi] {
            Some(f) => f,
            None if lo_s <= 0.0 && 0.0 <= hi_s => 0.0,
            // One 10-bit FINE step inside the edge, so FINE's rounding cannot push a pot out.
            None if lo_s > 0.0 => lo_s + beats::FINE_TEN_BIT_STEP_CENTS,
            None => hi_s - beats::FINE_TEN_BIT_STEP_CENTS,
        };
        if lo_s > hi_s {
            let need: Vec<f64> = held.iter().map(|&pc| targets.get(Node { panel: pi, pc }) - fine_part(m, m.fine_now_cents)).collect();
            let named: Vec<String> = held.iter().zip(&need).map(|(&pc, c)| format!("{} {c:+.1}", PITCH_CLASS_NAMES[pc])).collect();
            let spread = need.iter().copied().fold(f64::NEG_INFINITY, f64::max) - need.iter().copied().fold(f64::INFINITY, f64::min);
            let (lo, hi) = pot_bounds(m, held[0]);
            refusals.push(format!(
                "{} would need its pots at {} cents sounded with FINE where it is, a spread of {spread:.1} cents; a pot reaches \
                 about {lo:.1} to {hi:.1} inside the {} and FINE moves them all together, so no FINE puts every one inside. \
                 Ask for lower rates, take the clocks on this panel to a lower partial, or split them across panels.",
                PANEL_NAMES[pi],
                named.join(", "),
                if m.law.is_table() { "measured table" } else { "pot's travel" }
            ));
            continue;
        }
        if let Some(f) = forced_shift[pi]
            && !(lo_s - 1e-9 <= f && f <= hi_s + 1e-9)
        {
            refusals.push(format!(
                "{}: the just chord's offset of {f:.2} cents on FINE leaves a pot outside the table (FINE may move {lo_s:.2} to \
                 {hi_s:.2} cents from where it is)",
                PANEL_NAMES[pi]
            ));
            continue;
        }
        if s != 0.0 {
            if !req.fine_spill && forced_shift[pi].is_none() {
                refusals.push(format!(
                    "{}'s pots need {s:+.2} cents that only FINE can carry (the table reaches about {:.1} to {:.1} cents a pot), \
                     and fine_spill is false",
                    PANEL_NAMES[pi],
                    pot_bounds(m, 0).0,
                    pot_bounds(m, 0).1
                ));
                continue;
            }
            let f = FineResolution::TenBit.quantize(m.fine_now_cents + s);
            if (m.fine_now_cents + s).abs() > FINE_REACH_CENTS {
                refusals.push(format!(
                    "{} needs FINE at {:.1} cents, past the {FINE_REACH_CENTS} cents a plan keeps within",
                    PANEL_NAMES[pi],
                    m.fine_now_cents + s
                ));
                continue;
            }
            fine_send[pi] = f;
            shift[pi] = f - m.fine_now_cents;
        }
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }

    // Place the pots: each anchor, then each pot from the placed pot it hangs from.
    let mut placed: [[Option<Placed>; 12]; 3] = [[None; 12]; 3];
    let mut actual = Cents([[None; 12]; 3]);
    let put = |n: Node, total: f64, placed: &mut [[Option<Placed>; 12]; 3], actual: &mut Cents| {
        let m = &panels[n.panel];
        let fp = fine_part(m, fine_send[n.panel]);
        let p = place(m, n.pc, total - fp);
        placed[n.panel][n.pc] = Some(p);
        actual.set(n, p.sounded + fp);
    };
    for s in &order {
        let total = match s.via {
            None => targets.get(s.node),
            Some((ei, forward)) => {
                let e = &edges[ei];
                let from = if forward { e.from() } else { e.to() };
                e.across(panels, forward, actual.get(from)).unwrap_or_else(|| targets.get(s.node))
            }
        };
        put(s.node, total, &mut placed, &mut actual);
    }
    for (pi, &on) in planned.iter().enumerate() {
        for pc in 0..12 {
            let n = Node { panel: pi, pc };
            if on && placed[pi][pc].is_none() {
                put(n, targets.get(n), &mut placed, &mut actual);
            }
        }
    }

    // Pair search on clocks whose two pots are a set of their own.
    let mut searched: Vec<Option<PairSearch>> = vec![None; edges.len()];
    if req.pair_search {
        for (ei, e) in edges.iter().enumerate() {
            let (a, b) = (e.from(), e.to());
            let comp = component[a.panel][a.pc];
            let alone = order.iter().filter(|s| component[s.node.panel][s.node.pc] == comp).count() == 2;
            let anchored = order.iter().any(|s| s.node == a && s.via.is_none());
            let first = edges.iter().position(|x| x.from() == a && x.to() == b) == Some(ei);
            if !(alone && anchored && first) {
                continue;
            }
            if !(panels[a.panel].law.is_table() && panels[b.panel].law.is_table()) {
                warnings.push(format!("clock {ei}: pair search runs under a measured table only"));
                continue;
            }
            let found = pair_search(e, panels, &fine_send, targets.get(a), req.max_common_cents);
            if let Some((ra, rb, ps)) = found {
                placed[a.panel][a.pc] = Some(ra);
                placed[b.panel][b.pc] = Some(rb);
                actual.set(a, ra.sounded + fine_part(&panels[a.panel], fine_send[a.panel]));
                actual.set(b, rb.sounded + fine_part(&panels[b.panel], fine_send[b.panel]));
                searched[ei] = Some(ps);
            }
        }
    }

    // What each clocked pot came out off what was asked of it as placed: the anchor against its
    // base, every other pot against what the clock it hangs from asks of the placed pot before.
    let asked_of = |s: &Step, at: &Cents| -> f64 {
        match s.via {
            None => targets.get(s.node),
            Some((ei, forward)) => {
                let e = &edges[ei];
                let from = if forward { e.from() } else { e.to() };
                e.across(panels, forward, at.get(from)).unwrap_or_else(|| targets.get(s.node))
            }
        }
    };
    let mut rounding = Cents([[None; 12]; 3]);
    for s in &order {
        rounding.set(s.node, actual.get(s.node) - asked_of(s, &actual));
    }
    // The pots again with one pot's rounding moved `by` cents and every pot after it re-solved
    // from it: how a clock's rate depends on each pot's rounding, the loop-closing clocks
    // included, whose two pots hang from different branches.
    let nudged = |pot: Node, by: f64| -> Cents {
        let mut at = Cents([[None; 12]; 3]);
        for s in &order {
            let v = asked_of(s, &at) + rounding.get(s.node) + if s.node == pot { by } else { 0.0 };
            at.set(s.node, v);
        }
        at
    };
    let on_tree: Vec<bool> = (0..edges.len()).map(|ei| order.iter().any(|s| s.via.is_some_and(|(x, _)| x == ei))).collect();

    // Reports.
    let clock_nodes =|n: Node| -> Vec<usize> { edges.iter().enumerate().filter(|(_, e)| e.from() == n || e.to() == n).map(|(i, _)| i).collect() };
    let mut panel_plans = Vec::new();
    for pi in (0..3).filter(|&pi| planned[pi]) {
        let m = &panels[pi];
        let fp = fine_part(m, fine_send[pi]);
        let pots: Vec<PotRow> = (0..12)
            .map(|pc| {
                let p = placed[pi][pc].unwrap_or_else(|| place(m, pc, 0.0));
                PotRow {
                    pitch_class: PITCH_CLASS_NAMES[pc],
                    sent_cents: p.sent,
                    ten_bit: bipolar_to_ten_bit(p.sent, TRIM_RANGE_CENTS as f32),
                    sounded_cents: p.sounded,
                    total_cents: p.sounded + fp,
                    inside_table: p.inside,
                    clocks: clock_nodes(Node { panel: pi, pc }),
                }
            })
            .collect();
        let held_outside: Vec<&str> = pots
            .iter()
            .enumerate()
            .filter(|(pc, r)| !r.inside_table && notes.iter().any(|k| k.node() == Node { panel: pi, pc: *pc }))
            .map(|(_, r)| r.pitch_class)
            .collect();
        if !held_outside.is_empty() {
            warnings.push(format!("{}: held pots {} sit past the measured law, extrapolated", PANEL_NAMES[pi], held_outside.join(", ")));
        }
        let moved = shift[pi] != 0.0;
        panel_plans.push(PanelPlan {
            panel: pi + 1,
            name: PANEL_NAMES[pi],
            law: if m.law.is_table() { "table" } else { "curve" },
            calibrated: m.correction.is_some(),
            fine_now_cents: m.fine_now_cents,
            fine_send_cents: fine_send[pi],
            fine_ten_bit: moved.then(|| bipolar_to_ten_bit(fine_send[pi] as f32, beats::FINE_LIMIT_CENTS as f32)),
            fine_shift_cents: shift[pi],
            pots_ten_bit: std::array::from_fn(|pc| pots[pc].ten_bit),
            pots,
        });
    }

    // Masters: one per trimmed panel, the lowest partial unless master_clock names one. Only a
    // clock whose reference is on another panel: FINE moves every pot of its panel by the same
    // cents, so on a clock with both keys on one panel it moves both partials and the beat only
    // scales by 2^(c/1200), about 0.06% a cent. A servo there would wind FINE to its end.
    let across_panels = |e: &Edge| e.spec.reference.panel != e.spec.trim.panel;
    let mut master = [None::<usize>; 3];
    for (i, e) in edges.iter().enumerate().filter(|(_, e)| across_panels(e)) {
        let pi = e.spec.trim.panel;
        if master[pi].is_none_or(|cur| e.rate(panels, &actual).1 < edges[cur].rate(panels, &actual).1) {
            master[pi] = Some(i);
        }
    }
    if let Some(m) = req.master_clock {
        let e = &edges[m];
        if across_panels(e) {
            master[e.spec.trim.panel] = Some(m);
        } else {
            refusals.push(format!(
                "master_clock {m}: both its keys are on {}, so its FINE moves both partials by the same cents and cannot hold \
                 the beat; name a clock whose reference is on another panel",
                PANEL_NAMES[e.spec.trim.panel]
            ));
        }
    }
    for (i, e) in edges.iter().enumerate().filter(|(_, e)| !across_panels(e)) {
        let pi = e.spec.trim.panel;
        warnings.push(format!(
            "clock {i}: both its keys are on {}, so FINE moves both partials together and never servos it{}",
            PANEL_NAMES[pi],
            if master[pi].is_none() { format!("; {} has no FINE servo", PANEL_NAMES[pi]) } else { String::new() }
        ));
    }
    // A master whose reference panel carries another master: that panel's FINE servo moves this
    // clock's reference partial, so the two servos chase each other.
    for (pi, m) in master.iter().enumerate() {
        let Some(j) = *m else { continue };
        let rp = edges[j].spec.reference.panel;
        if let Some(i) = master[rp] {
            warnings.push(format!(
                "the FINE servos on {} (clock {i}) and {} (clock {j}) are coupled: {}'s FINE moves clock {j}'s reference \
                 partial, so {}'s servo follows every move the other makes; a live hold servos one of them",
                PANEL_NAMES[rp], PANEL_NAMES[pi], PANEL_NAMES[rp], PANEL_NAMES[pi]
            ));
        }
    }

    let all_partials: Vec<HeldPartial> = notes
        .iter()
        .flat_map(|&k| {
            (1..=req.max_partial).map(move |h| HeldPartial {
                key: k,
                partial: h,
                hz: f64::from(h) * hz(panels, k, actual.get(k.node())),
                nominal: nominal(panels, k, h),
                level: panels[k.panel].level / f64::from(h),
            })
        })
        .collect();
    let mut clocks = Vec::new();
    for (i, e) in edges.iter().enumerate() {
        let (signed, big_p) = e.rate(panels, &actual);
        let (ideal_signed, _) = e.rate(panels, &exact);
        let planned_hz = signed.abs();
        let target = e.spec.rate_hz;
        if (signed > 0.0) != e.spec.sharp {
            warnings.push(format!("clock {i}: after rounding the trimmed partial sits on the other side of the reference partial"));
        }
        let detune = beats::cents(big_p, big_p + signed);
        let step = |c: f64| beats::beat_step_hz(big_p, detune, c);
        let half_at = |n: Node| placed[n.panel][n.pc].map_or(0.0, |p| p.half_cents);
        // One level of the trimmed pot where it landed, in Hz.
        let hz_per_level = step(2.0 * half_at(e.to()));
        // Worst rounding: each pot of the clock's set at the most its level can be off, through
        // what moving it does to this clock's rate, plus the gap a loop was let through with
        // (the exact solution's own miss). A clock on the tree carries its trimmed pot alone; one
        // that closes a loop carries every pot round the loop.
        let comp = component[e.from().panel][e.from().pc];
        let mut worst = (ideal_signed.abs() - target).abs();
        let mut carried: Vec<String> = Vec::new();
        for s in order.iter().filter(|s| component[s.node.panel][s.node.pc] == comp) {
            const BY: f64 = 0.01;
            let per_cent = (e.rate(panels, &nudged(s.node, BY)).0 - signed) / BY;
            let hz = per_cent.abs() * half_at(s.node);
            worst += hz;
            if hz > 1e-4 {
                carried.push(s.node.name());
            }
        }
        if !on_tree[i] {
            warnings.push(format!(
                "clock {i} closes a loop or repeats another clock an octave up: its rate carries the rounding of pots {} and a \
                 gap of {:.4} Hz the loop was let through with, {worst:.4} Hz at worst",
                carried.join(", "),
                (ideal_signed.abs() - target).abs()
            ));
        }
        let reading_sd = step(beats::EXPECTED_READING_NOISE_CENTS);
        let drift = step(1.0);
        let level_ref = panels[e.spec.reference.panel].level / f64::from(e.p);
        let level_trim = panels[e.spec.trim.panel].level / f64::from(e.q);
        let depth = 2.0 * level_ref.min(level_trim) / (level_ref + level_trim);
        if depth < MIN_DEPTH {
            warnings.push(format!(
                "clock {i}: its partials stand {:.1} dB apart (partials {} and {}, mixer levels included), so it swings only \
                 {depth:.2} deep and may barely pulse",
                20.0 * (level_ref / level_trim).log10().abs(),
                e.p,
                e.q
            ));
        }
        let throbs = e.spec.throbs_per_beat.unwrap_or(1.0);
        let one_bpm = HOLD_BPM * throbs / 60.0;
        let servoable = (beats::MIN_BEAT_HZ..=beats::MAX_BEAT_HZ).contains(&target);
        let is_master = master[e.spec.trim.panel] == Some(i);
        let role = match (servoable, is_master) {
            (false, _) => "unservoed",
            (true, true) => "master",
            (true, false) if detune.abs() >= MIN_SLAVE_DETUNE_CENTS => "slave",
            (true, false) => "unservoed",
        };
        if role == "unservoed" && servoable {
            warnings.push(format!(
                "clock {i}: its detune is {:.2} cents, under the {MIN_SLAVE_DETUNE_CENTS} a pot nudger needs to know the side; it is \
                 not servoed",
                detune.abs()
            ));
        }
        if !servoable {
            warnings.push(format!("clock {i}: {target:.2} Hz is past the {} Hz a servo holds; it is planned unservoed", beats::MAX_BEAT_HZ));
        }
        // The same musical tolerance for every role: one BPM of the clock's tempo.
        let tolerance = one_bpm;
        let error = planned_hz - target;
        let hold_cents = (tolerance - error.abs()).max(0.0) / drift;
        let share = worst.max(drift) / target;
        if share > MAX_SHARE_OF_RATE {
            warnings.push(lower_keys_hint(i, e, worst, drift, target));
        }
        let mut ladder = Vec::new();
        for m in -4i32..=4 {
            let (rk, tk) = (i32::from(e.spec.reference.key) + 12 * m, i32::from(e.spec.trim.key) + 12 * m);
            let (Ok(rk), Ok(tk)) = (u8::try_from(rk), u8::try_from(tk)) else { continue };
            let (r, t) = (HeldKey { panel: e.spec.reference.panel, key: rk }, HeldKey { panel: e.spec.trim.panel, key: tk });
            if notes.contains(&r) && notes.contains(&t) {
                let pp = f64::from(e.p) * hz(panels, r, actual.get(r.node()));
                let qq = f64::from(e.q) * hz(panels, t, actual.get(t.node()));
                let rate = (qq - pp).abs();
                // Each rung checked as the clock is: the servo's range, the pulse limit, its band.
                let (_, crowded) = band_report(i, pp, qq, [(r, e.p), (t, e.q)], nominal(panels, r, e.p), rate, &all_partials);
                let at = format!("clock {i}'s rung {m:+} octaves (keys {rk} and {tk})");
                if m != 0 {
                    if rate > MAX_PULSE_HZ {
                        warnings.push(format!("{at} beats at {rate:.2} Hz, past {MAX_PULSE_HZ} Hz: heard as roughness, not pulse"));
                    } else if rate > beats::MAX_BEAT_HZ {
                        warnings.push(format!("{at} beats at {rate:.2} Hz, past the {} Hz a servo reads", beats::MAX_BEAT_HZ));
                    }
                    if let Some(why) = &crowded {
                        warnings.push(format!("{at}: {}", why.trim_start_matches(&format!("clock {i}: "))));
                    }
                }
                ladder.push(LadderRow {
                    octave: m,
                    reference_key: rk,
                    trim_key: tk,
                    coincident_hz: pp,
                    planned_hz: rate,
                    heard_as: if rate > MAX_PULSE_HZ { "roughness" } else { "pulse" },
                    servoable: (beats::MIN_BEAT_HZ..=beats::MAX_BEAT_HZ).contains(&rate),
                    readable: crowded.is_none(),
                });
            }
        }
        let own = [(e.spec.reference, e.p), (e.spec.trim, e.q)];
        let (band, crowded) = band_report(i, big_p, big_p + signed, own, nominal(panels, e.spec.reference, e.p), target, &all_partials);
        // A clock a servo holds must read; one past the servo's range is not read, so a crowded
        // band only warns.
        if let Some(why) = crowded {
            if servoable { refusals.push(why) } else { warnings.push(why) }
        }
        if band.muddy {
            warnings.push(format!("clock {i}: more than one rate shares its band, so a reading there mixes them"));
        }
        clocks.push(ClockPlan {
            index: i,
            reference: e.spec.reference,
            trim: e.spec.trim,
            partials: [e.p, e.q],
            side: if e.spec.sharp { "sharp" } else { "flat" },
            coincident_hz: big_p,
            target_hz: target,
            ideal_hz: ideal_signed.abs(),
            planned_hz,
            error_hz: error,
            error_pct: 100.0 * error / target,
            error_bpm: beats::beat_hz_to_bpm(error, throbs),
            detune_cents: detune,
            hz_per_level,
            worst_rounding_hz: worst,
            drift_hz_per_cent: drift,
            hold_cents,
            hold_minutes: hold_cents / KEY_DRIFT_CENTS_PER_MINUTE,
            depth,
            fine_half_step_hz: step(beats::FINE_TEN_BIT_STEP_CENTS) / 2.0,
            reading_sd_hz: reading_sd,
            role,
            tolerance_hz: tolerance,
            rounding_within_tolerance: error.abs() <= tolerance,
            ladder,
            partial_bands: (2..=4).map(|h| [f64::from(h) * big_p, f64::from(h) * planned_hz]).collect(),
            band,
            pair_search: searched[i].clone(),
        });
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }

    // Derived and incidental beats.
    let mut derived = Vec::new();
    let mut incidental = Vec::new();
    for (i, &a) in notes.iter().enumerate() {
        for &b in &notes[i + 1..] {
            let (na, nb) = (a.node(), b.node());
            if na == nb || edges.iter().any(|e| (e.from(), e.to()) == (na, nb) || (e.from(), e.to()) == (nb, na)) {
                continue;
            }
            let same = component[na.panel][na.pc] != usize::MAX && component[na.panel][na.pc] == component[nb.panel][nb.pc];
            let (fa, fb) = (hz(panels, a, actual.get(na)), hz(panels, b, actual.get(nb)));
            for p in 1..=req.max_partial {
                for q in 1..=req.max_partial {
                    if gcd(p, q) != 1 {
                        continue;
                    }
                    let (x, y) = (f64::from(p) * fa, f64::from(q) * fb);
                    let rate = (x - y).abs();
                    if !(beats::MIN_BEAT_HZ..=MAX_UNSERVOED_HZ).contains(&rate) {
                        continue;
                    }
                    let (la, lb) = (panels[a.panel].level / f64::from(p), panels[b.panel].level / f64::from(q));
                    let row = PairRate { a, b, partials: [p, q], hz: x, rate_hz: rate, depth: 2.0 * la.min(lb) / (la + lb) };
                    if same { derived.push(row) } else { incidental.push(row) }
                }
            }
        }
    }
    incidental.sort_by(|x, y| y.depth.total_cmp(&x.depth).then(x.rate_hz.total_cmp(&y.rate_hz)));
    let incidental_total = incidental.len();
    incidental.truncate(MAX_INCIDENTAL_ROWS);
    if req.chord.as_ref().is_some_and(|c| !c.just) && incidental.iter().any(|r| r.depth >= 0.5) {
        warnings.push(
            "the chord keeps its own tuning, so its intervals beat on their own (incidental_clocks) across the rhythm; \
             ratios_by just tunes them out"
                .into(),
        );
    }

    Ok(Plan { panels: panel_plans, clocks, derived_clocks: derived, incidental_clocks: incidental, incidental_total, warnings })
}

/// The clocks a chord asks for, and the FINE offset of its trimmed panel under just.
fn chord_clocks(ch: &ChordSpec, notes: &[HeldKey], base_tuning: BaseTuning, panels: &[PanelModel; 3], base: &dyn Fn(Node) -> f64) -> Result<(Vec<ClockSpec>, Option<f64>), String> {
    if ch.reference_panel > 2 || ch.trim_panel > 2 || ch.reference_panel == ch.trim_panel {
        return Err(format!("chord: reference panel {} and trim panel {} must be two of 1 to 3", ch.reference_panel + 1, ch.trim_panel + 1));
    }
    let mut keys: Vec<u8> = notes.iter().filter(|k| k.panel == ch.reference_panel).map(|k| k.key).collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return Err(format!("chord: no note is held on {}", PANEL_NAMES[ch.reference_panel]));
    }
    let missing: Vec<String> = keys.iter().filter(|&&k| !notes.contains(&HeldKey { panel: ch.trim_panel, key: k })).map(u8::to_string).collect();
    if !missing.is_empty() {
        return Err(format!("chord: keys {} are held on {} but not on {}; a chord clock is a unison", missing.join(", "), PANEL_NAMES[ch.reference_panel], PANEL_NAMES[ch.trim_panel]));
    }
    let throbs = |i: usize| ch.throbs_per_beat.get(i).copied();
    let clock = |i: usize, key: u8, rate: f64| ClockSpec {
        reference: HeldKey { panel: ch.reference_panel, key },
        trim: HeldKey { panel: ch.trim_panel, key },
        partials: Some((1, 1)),
        rate_hz: rate,
        sharp: ch.sharp,
        throbs_per_beat: throbs(i).or_else(|| throbs(0)),
    };
    if ch.just {
        if !matches!(base_tuning, BaseTuning::Just { .. }) {
            return Err("chord ratios_by just tunes the chord in just intonation: base_tuning must be just".into());
        }
        let Some(&root_rate) = ch.rates_hz.first() else { return Err("chord: give the root's rate".into()) };
        let root = HeldKey { panel: ch.reference_panel, key: keys[0] };
        let f_root = hz(panels, root, base(root.node()));
        let d = beats::detune_for_beat(f_root, root_rate, ch.sharp).ok_or_else(|| format!("chord: no flat detune beats at {root_rate} Hz"))?;
        let ratio = (d / 1200.0).exp2();
        let clocks = keys
            .iter()
            .map(|&key| {
                let k = HeldKey { panel: ch.reference_panel, key };
                clock(0, key, hz(panels, k, base(k.node())) * (ratio - 1.0).abs())
            })
            .collect();
        // FINE carries the whole offset; the trimmed pots match the reference pots.
        let gap = fine_part(&panels[ch.trim_panel], panels[ch.trim_panel].fine_now_cents) - fine_part(&panels[ch.reference_panel], panels[ch.reference_panel].fine_now_cents);
        return Ok((clocks, Some(d - gap)));
    }
    if ch.rates_hz.len() != keys.len() {
        return Err(format!("chord: {} keys are held on {} and {} rates were given; give one a key, lowest first", keys.len(), PANEL_NAMES[ch.reference_panel], ch.rates_hz.len()));
    }
    Ok((keys.iter().zip(&ch.rates_hz).enumerate().map(|(i, (&k, &r))| clock(i, k, r)).collect(), None))
}

/// One clock checked against the notes, with its partials settled.
fn check_clock(i: usize, s: &ClockSpec, notes: &[HeldKey], max_partial: u32, panels: &[PanelModel; 3], base: &dyn Fn(Node) -> f64) -> Result<(Edge, Vec<String>), String> {
    for (what, k) in [("reference", s.reference), ("trim", s.trim)] {
        if k.panel > 2 {
            return Err(format!("clock {i}: {what} panel {} is not 1 to 3", k.panel + 1));
        }
        if !notes.contains(&k) {
            return Err(format!("clock {i}: its {what} key {} on {} is not among the notes", k.key, PANEL_NAMES[k.panel]));
        }
    }
    if s.reference.node() == s.trim.node() {
        return Err(format!(
            "clock {i}: both keys are {} on {}, one pot: octaves on one panel come from one generator and do not beat",
            PITCH_CLASS_NAMES[s.trim.node().pc],
            PANEL_NAMES[s.trim.panel]
        ));
    }
    if !(s.rate_hz.is_finite() && (beats::MIN_BEAT_HZ..=MAX_UNSERVOED_HZ).contains(&s.rate_hz)) {
        return Err(format!("clock {i}: {:.3} Hz is outside {} to {MAX_UNSERVOED_HZ} Hz", s.rate_hz, beats::MIN_BEAT_HZ));
    }
    let (p, q) = match s.partials {
        Some((p, q)) if (1..=MAX_PARTIAL).contains(&p) && (1..=MAX_PARTIAL).contains(&q) => (p, q),
        Some((p, q)) => return Err(format!("clock {i}: partials {p} and {q} must be 1 to {MAX_PARTIAL}")),
        None => {
            let (fr, ft) = (hz(panels, s.reference, base(s.reference.node())), hz(panels, s.trim, base(s.trim.node())));
            let c = beats::coincidence(fr, ft, max_partial, COINCIDENCE_MAX_CENTS).ok_or_else(|| {
                format!("clock {i}: no partials of key {} and key {} up to {max_partial} lie within {COINCIDENCE_MAX_CENTS} cents; give partials", s.reference.key, s.trim.key)
            })?;
            (c.reference_partial, c.trim_partial)
        }
    };
    let mut w = Vec::new();
    if gcd(p, q) != 1 {
        w.push(format!("clock {i}: partials {p}:{q} are not in lowest terms, so the pair also beats lower, at {}:{}", p / gcd(p, q), q / gcd(p, q)));
    }
    Ok((Edge { spec: *s, p, q }, w))
}

/// The warning for clock `i`, whose worst rounding or cost of a cent of drift is past
/// [`MAX_SHARE_OF_RATE`] of its rate. Both scale with the coincident partial, so both halve with
/// each octave down: it names the keys that would hold the clock, or says none in range does.
fn lower_keys_hint(i: usize, e: &Edge, worst: f64, drift: f64, rate: f64) -> String {
    let share = worst.max(drift) / rate;
    let head = format!(
        "clock {i}: its worst rounding is {worst:.3} Hz and a cent of drift moves it {drift:.3} Hz, up to {:.0}% of its {rate:.2} \
         Hz, so it may not sound like the pulse asked",
        100.0 * share
    );
    let lower = if e.p.max(e.q) > 1 { " or a coincidence on lower partials" } else { "" };
    let need = (share / MAX_SHARE_OF_RATE).log2().ceil().max(1.0) as i32;
    let room = (i32::from(e.spec.reference.key.min(e.spec.trim.key)) - i32::from(KEYS.0)) / 12;
    let keys = |m: i32| (i32::from(e.spec.reference.key) - 12 * m, i32::from(e.spec.trim.key) - 12 * m);
    if need <= room {
        let (r, t) = keys(need);
        format!("{head}. Both halve each octave down: keys {r} and {t}, {need} octave(s) lower, bring it to {:.0}%", 100.0 * share / f64::from(1 << need))
    } else if room > 0 {
        let (r, t) = keys(room);
        format!("{head}. Keys {r} and {t}, the lowest in range, leave it at {:.0}%: ask a faster rate{lower}", 100.0 * share / f64::from(1 << room))
    } else {
        format!("{head}. The keys are at the bottom of the range: ask a faster rate{lower}")
    }
}

/// The refusal for clock `ei`, which would set `other` from `n` `gap` cents off where the clocks
/// before it put it.
#[allow(clippy::too_many_arguments)]
fn loop_refusal(ei: usize, other: Node, n: Node, gap: f64, half: f64, edges: &[Edge], parent: &[[Option<(usize, Node)>; 12]; 3], panels: &[PanelModel; 3], exact: &Cents) -> String {
    let (a, b) = (path_to_anchor(other, parent), path_to_anchor(n, parent));
    let mut ring: Vec<usize> = a.iter().filter(|x| !b.contains(x)).chain(b.iter().filter(|x| !a.contains(x))).copied().collect();
    ring.push(ei);
    ring.sort_unstable();
    ring.dedup();
    let e = &edges[ei];
    let gives = e.rate(panels, exact).0.abs();
    let same_pair: Vec<usize> = ring.iter().copied().filter(|&j| j != ei && {
        let x = &edges[j];
        (x.from(), x.to()) == (e.from(), e.to()) || (x.from(), x.to()) == (e.to(), e.from())
    }).collect();
    if let Some(&j) = same_pair.first() {
        let x = &edges[j];
        let octaves = (i32::from(e.spec.reference.key) - i32::from(x.spec.reference.key)) as f64 / 12.0;
        return format!(
            "clocks {j} and {ei} share the pots {} and {}, and one pot serves every octave of its class: a detune that beats \
             at r on one key beats at r * 2^m m octaves up (and h * r on partial h). Clock {j} asks {:.3} Hz, so clock {ei}, \
             {octaves:+} octaves from it, beats at {gives:.3} Hz, not {:.3}. Ask {gives:.3} Hz or drop clock {ei}.",
            e.from().name(),
            e.to().name(),
            x.spec.rate_hz,
            e.spec.rate_hz
        );
    }
    format!(
        "clocks {} close a loop over pots that does not meet: going round it the pot {} comes out {gap:+.2} cents from where \
         the other clocks put it, more than half a level ({:.2}). Around a loop the rates are not free: on one class LEFT to \
         RIGHT is LEFT to CENTER plus or minus CENTER to RIGHT. With the others as asked, clock {ei} beats at {gives:.3} Hz, \
         not {:.3}. Ask that, or drop one clock of the loop.",
        ring.iter().map(usize::to_string).collect::<Vec<_>>().join(", "),
        other.name(),
        half,
        e.spec.rate_hz
    )
}

/// One partial of a held key.
#[derive(Debug, Clone, Copy)]
struct HeldPartial {
    key: HeldKey,
    partial: u32,
    hz: f64,
    nominal: i64,
    /// The panel's mixer level over the partial number.
    level: f64,
}

/// The equal-tempered note partial `h` of `k` lies nearest, as a MIDI number: partials that share
/// it are one coincidence, whatever their detune (C2 on three panels, or C2's third partial with
/// G2's second).
fn nominal(panels: &[PanelModel; 3], k: HeldKey, h: u32) -> i64 {
    (f64::from(k.key) + panels[k.panel].offset_semitones + 12.0 * f64::from(h).log2()).round() as i64
}

/// The band around clock `i`'s coincidence (`ref_hz`, `trim_hz`, the partials `own`, on
/// equal-tempered note `at_nominal`): the clock's own partials and every held partial on that
/// note, the half width a reading can use before the nearest partial on another note, and why the
/// band cannot hold the rate, when it cannot.
#[allow(clippy::too_many_arguments)]
fn band_report(i: usize, ref_hz: f64, trim_hz: f64, own: [(HeldKey, u32); 2], at_nominal: i64, target: f64, partials: &[HeldPartial]) -> (BandReport, Option<String>) {
    let mut inside = Vec::new();
    let mut nearest: Option<(f64, &HeldPartial)> = None;
    for x in partials {
        let d = (x.hz - ref_hz).abs();
        if x.nominal == at_nominal || own.contains(&(x.key, x.partial)) {
            inside.push(BandPartial { panel: x.key.panel + 1, key: x.key.key, partial: x.partial, hz: x.hz, level: x.level });
        } else if nearest.is_none_or(|(n, _)| d < n) {
            nearest = Some((d, x));
        }
    }
    let band_hz = nearest.map_or(MAX_BAND_HZ, |(d, _)| (BAND_FRACTION * d).min(MAX_BAND_HZ));
    let crowded = match nearest {
        Some((d, x)) if target >= band_hz => Some(format!(
            "clock {i}: partial {} of key {} on {} is {d:.1} Hz from its coincidence at {ref_hz:.1} Hz, so a reading's band can be \
             {band_hz:.1} Hz wide at most, under the {target:.2} Hz beat. Ask a slower rate, move the clock to another register, or \
             drop that key",
            x.partial,
            x.key.key,
            PANEL_NAMES[x.key.panel]
        )),
        None if target >= band_hz => Some(format!("clock {i}: {target:.2} Hz is past the {band_hz} Hz band a reading uses")),
        _ => None,
    };
    let mut rates = Vec::new();
    for a in 0..inside.len() {
        for b in a + 1..inside.len() {
            let (x, y) = (&inside[a], &inside[b]);
            let rate = (x.hz - y.hz).abs();
            if rate < SLOWEST_COUNTED_HZ {
                continue;
            }
            rates.push(BandRate { a, b, rate_hz: rate, depth: 2.0 * x.level.min(y.level) / (x.level + y.level) });
        }
    }
    let mut sorted: Vec<f64> = rates.iter().map(|r| r.rate_hz).collect();
    sorted.sort_by(f64::total_cmp);
    let distinct = sorted.windows(2).filter(|w| w[1] - w[0] > SAME_RATE_HZ.max(0.02 * w[1])).count() + usize::from(!sorted.is_empty());
    (BandReport { center_hz: (ref_hz + trim_hz) / 2.0, band_hz, nearest_other_hz: nearest.map(|(_, x)| x.hz), partials: inside, rates, muddy: distinct > 1 }, crowded)
}

/// Both pots of a lone clock through nearby levels: the pair whose rate lands nearest, the
/// reference pot within `max_common` cents of its base `ref_target`.
fn pair_search(e: &Edge, panels: &[PanelModel; 3], fine_send: &[f64; 3], ref_target: f64, max_common: f64) -> Option<(Placed, Placed, PairSearch)> {
    let (a, b) = (e.from(), e.to());
    let (ma, mb) = (&panels[a.panel], &panels[b.panel]);
    let (fa, fb) = (fine_part(ma, fine_send[a.panel]), fine_part(mb, fine_send[b.panel]));
    let levels = |m: &PanelModel, pc: usize| -> Vec<f32> {
        match m.law {
            PotLaw::Table(t) => t.levels_of(pc).levels().iter().map(|l| l.mid_sent() as f32).collect(),
            PotLaw::Curve => Vec::new(),
        }
    };
    // The error, cents, of the trimmed pot at `tb` against what the reference at `ra_total` needs.
    let score = |ra_total: f64, rb: &Placed| -> Option<f64> { e.trim_from(panels, ra_total, e.spec.rate_hz).map(|need| rb.sounded + fb - need) };
    let base_a = place(ma, a.pc, ref_target - fa);
    let base_b = {
        let need = e.trim_from(panels, base_a.sounded + fa, e.spec.rate_hz)?;
        place(mb, b.pc, need - fb)
    };
    let before = score(base_a.sounded + fa, &base_b)?;
    let mut best: (f64, f64, Placed, Placed, f64) = (before.abs(), 0.0, base_a, base_b, before);
    for sa in levels(ma, a.pc) {
        let ra = read_pot(ma, a.pc, sa, Range::Measured);
        let common = ra.sounded + fa - ref_target;
        if common.abs() > max_common || !ra.inside {
            continue;
        }
        let need = e.trim_from(panels, ra.sounded + fa, e.spec.rate_hz)?;
        let nearest = place(mb, b.pc, need - fb);
        let mut tries = vec![nearest];
        if let Some(ch) = mb.law.choices(b.pc, f64::from(nearest.sent)) {
            tries.extend(ch.into_iter().map(|s| read_pot(mb, b.pc, s as f32, Range::Measured)));
        }
        for rb in tries.into_iter().filter(|r| r.inside) {
            let err = rb.sounded + fb - need;
            if err.abs() + 1e-12 < best.0 || ((err.abs() - best.0).abs() <= 1e-12 && common.abs() < best.1.abs()) {
                best = (err.abs(), common, ra, rb, err);
            }
        }
    }
    let (_, common, ra, rb, after) = best;
    Some((ra, rb, PairSearch { rounding_cents_before: before, rounding_cents_after: after, common_shift_cents: common }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pot_law::InUse;

    /// 8': key 48 sounds C2, 65.4 Hz.
    const EIGHT_FOOT: f64 = -12.0;

    fn models(law: InUse, offsets: impl Fn(usize) -> [f32; 12]) -> [PanelModel; 3] {
        std::array::from_fn(|pi| PanelModel {
            law: law.for_panel(pi),
            correction: Some(TuningCorrection { table_offset_cents: Some(offsets(pi)), ..Default::default() }),
            offset_semitones: EIGHT_FOOT,
            fine_now_cents: 0.0,
            pots_now_sent: [0.0; 12],
            level: 1.0,
        })
    }

    /// Each key's offset over the table, as a calibration measures it: -20 to +20 cents, every
    /// key its own (the unit read 10 to 30 cents flat by panel and key before calibration).
    fn offsets(pi: usize) -> [f32; 12] {
        std::array::from_fn(|k| ((k * 37 + pi * 11) % 41) as f32 - 20.0)
    }

    /// The shipped table under a calibration with [`offsets`].
    fn shipped() -> [PanelModel; 3] {
        models(crate::pot_law::tests::shipped(), offsets)
    }

    fn k(panel: usize, key: u8) -> HeldKey {
        HeldKey { panel, key }
    }

    fn clock(r: HeldKey, t: HeldKey, rate: f64) -> ClockSpec {
        ClockSpec { reference: r, trim: t, partials: None, rate_hz: rate, sharp: true, throbs_per_beat: None }
    }

    /// The planned pots, read back through the pot law with nothing from the plan but the 10-bit
    /// values and FINE it sends, beat at the rates the plan predicts: the plan goes through the
    /// table and its own model agrees with the table. Each clock lands within the worst rounding
    /// it reports.
    /// Seen failing with `place` asking `pot_for` without the calibration (each key's offset over
    /// the table left out): the C clock read error_hz -0.302 against worst_rounding_hz 0.018.
    #[test]
    fn the_planned_pots_read_back_through_the_table_at_the_planned_rates() {
        let panels = shipped();
        let notes = vec![k(0, 48), k(1, 48), k(0, 55), k(1, 55)];
        let req = Request::new(notes, vec![clock(k(0, 48), k(1, 48), 1.0), clock(k(0, 55), k(1, 55), 1.5)]);
        let plan = plan(&req, &panels).unwrap();
        for c in &plan.clocks {
            let read = |key: HeldKey| {
                let pp = &plan.panels.iter().find(|p| p.panel == key.panel + 1).unwrap();
                let pc = usize::from(key.key % 12);
                let sent = crate::codec::ten_bit_to_bipolar(pp.pots_ten_bit[pc], 100.0);
                let m = &panels[key.panel];
                let pot = m.law.sounds(pc, f64::from(sent)).value + f64::from(m.correction.unwrap().table_offset_cents.unwrap()[pc]);
                hz(&panels, key, pot + pp.fine_send_cents)
            };
            let rate = f64::from(c.partials[1]) * read(c.trim) - f64::from(c.partials[0]) * read(c.reference);
            assert!((rate - c.planned_hz).abs() < 1e-9, "planned {:.4} Hz, read back {rate:.4}", c.planned_hz);
            assert!(c.error_hz.abs() <= c.worst_rounding_hz + 1e-9, "{c:#?}");
        }
    }

    /// One clock worked by hand from reference/calibration/pot_law.json, with nothing from the
    /// planner: 1 Hz on C2, LEFT key 48 against CENTER key 48 at 8', the fixture's offsets LEFT
    /// C -20 and CENTER C -9 cents. LEFT C, the anchor, must sound +20 over its table: the
    /// nearest level is 20.072 cents at 10-bit 612 to 616, sent at 614, so LEFT sounds +0.072
    /// cents, 65.4092 Hz. CENTER must sound 1 Hz above that, 66.4092 Hz, 26.341 cents over
    /// 65.4064; less its -9 offset its pot must sound 35.341 cents. CENTER C's levels there are
    /// 35.152 (691 to 695) and 36.087 (696 to 700): 35.152 is nearer, sent at 693.
    /// Seen failing with `fine_part` adding the calibration's FINE instead of taking it away and
    /// the fixture's FINE at 7 cents: "LEFT C at 541, CENTER C at 619" against (614, 693).
    #[test]
    fn one_clock_lands_on_the_pots_worked_by_hand() {
        let p = plan(&Request::new(vec![k(0, 48), k(1, 48)], vec![clock(k(0, 48), k(1, 48), 1.0)]), &shipped()).unwrap();
        let pot = |panel: usize| p.panels.iter().find(|x| x.panel == panel).unwrap().pots_ten_bit[0];
        assert_eq!((pot(1), pot(2)), (614, 693), "LEFT C at {}, CENTER C at {}", pot(1), pot(2));
        let mut cal = shipped();
        for m in &mut cal {
            m.correction.as_mut().unwrap().fine_cents = 7.0;
            m.fine_now_cents = 7.0;
        }
        let p = plan(&Request::new(vec![k(0, 48), k(1, 48)], vec![clock(k(0, 48), k(1, 48), 1.0)]), &cal).unwrap();
        let pot = |panel: usize| p.panels.iter().find(|x| x.panel == panel).unwrap().pots_ten_bit[0];
        assert_eq!((pot(1), pot(2)), (614, 693), "with FINE where the calibration left it: LEFT C at {}, CENTER C at {}", pot(1), pot(2));
    }

    /// One detune on four held octaves beats at r, 2r, 4r and 8r: the ladder is exact.
    /// Seen failing with each rung read at the clock's own keys instead of the rung's: "rung 1 at
    /// 0.9928 Hz, want 1.9856".
    #[test]
    fn the_octave_ladder_doubles_exactly() {
        let notes: Vec<HeldKey> = [48u8, 60, 72, 84].iter().flat_map(|&n| [k(0, n), k(1, n)]).collect();
        let plan = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 1.0)]), &shipped()).unwrap();
        let ladder = &plan.clocks[0].ladder;
        assert_eq!(ladder.len(), 4, "{ladder:#?}");
        for (m, row) in ladder.iter().enumerate() {
            let want = ladder[0].planned_hz * 2f64.powi(m as i32);
            assert!((row.planned_hz - want).abs() < 1e-9 * want, "rung {m} at {:.4} Hz, want {want:.4}", row.planned_hz);
        }
        assert!(plan.clocks[0].partial_bands.iter().enumerate().all(|(h, b)| (b[1] - (h + 2) as f64 * plan.clocks[0].planned_hz).abs() < 1e-9));
    }

    /// A second clock on the same pots an octave up must ask twice the rate: 2 Hz is accepted,
    /// 3 Hz refused with the rate it would beat at.
    /// Seen failing with the loop check off (`false &&` before the gap test): unwrap_err on an
    /// Ok plan.
    #[test]
    fn a_ladder_that_does_not_double_is_refused() {
        let notes: Vec<HeldKey> = [48u8, 60].iter().flat_map(|&n| [k(0, n), k(1, n)]).collect();
        let ok = plan(&Request::new(notes.clone(), vec![clock(k(0, 48), k(1, 48), 1.0), clock(k(0, 60), k(1, 60), 2.0)]), &shipped());
        assert!(ok.is_ok(), "{ok:?}");
        let err = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 1.0), clock(k(0, 60), k(1, 60), 3.0)]), &shipped()).unwrap_err();
        assert_eq!(err.len(), 1, "{err:?}");
        assert!(err[0].contains("one pot serves every octave") && err[0].contains("2.000 Hz"), "{err:?}");
    }

    /// Three panels on one class: LEFT to CENTER and CENTER to RIGHT fix LEFT to RIGHT. A third
    /// clock asking the sum is accepted, anything else refused naming all three clocks.
    /// Seen failing with the loop check off: unwrap_err on an Ok plan.
    #[test]
    fn a_loop_closes_only_where_the_rates_add() {
        let notes = vec![k(0, 48), k(1, 48), k(2, 48)];
        let two = vec![clock(k(0, 48), k(1, 48), 2.0), clock(k(1, 48), k(2, 48), 1.0)];
        let mut sum = two.clone();
        sum.push(clock(k(0, 48), k(2, 48), 3.0));
        assert!(plan(&Request::new(notes.clone(), sum), &shipped()).is_ok());
        let mut wrong = two;
        wrong.push(clock(k(0, 48), k(2, 48), 5.0));
        let err = plan(&Request::new(notes, wrong), &shipped()).unwrap_err();
        assert!(err[0].contains("clocks 0, 1, 2 close a loop") && err[0].contains("3.000 Hz"), "{err:?}");
    }

    /// A clock that closes a loop, or repeats a clock an octave up, carries the rounding of every
    /// pot round the loop and the gap the loop check let through: its error stays within the
    /// worst it reports. LEFT, CENTER and RIGHT on C2 at 2, 1 and 3.015 Hz (the sum is 3), and
    /// 1 Hz on C2 with 2.03 Hz asked on C3 (the pots give 2).
    /// Seen failing with the worst read from the trimmed pot alone (the loop's other pots and its
    /// gap left out): "key 51, 2 + 1 asked 3.012: clock 1 error -0.0201 Hz past the worst
    /// reported 0.0185".
    #[test]
    fn a_loop_closing_clock_reports_the_rounding_round_the_loop() {
        let notes = vec![k(0, 48), k(1, 48), k(2, 48)];
        let clocks = vec![clock(k(0, 48), k(1, 48), 2.0), clock(k(1, 48), k(2, 48), 1.0), clock(k(0, 48), k(2, 48), 3.015)];
        let p = plan(&Request::new(notes, clocks), &shipped()).unwrap();
        // Planned from LEFT, the tree takes clocks 0 and 2, and clock 1 (CENTER to RIGHT) closes
        // the loop.
        for c in &p.clocks {
            assert!(c.error_hz.abs() <= c.worst_rounding_hz + 1e-9, "clock {}: error {:.4} Hz past the worst reported {:.4}", c.index, c.error_hz, c.worst_rounding_hz);
        }
        let warned = p.warnings.iter().any(|w| w.starts_with("clock 1 closes a loop") && w.contains("CENTER C, RIGHT C"));
        // Over a spread of loops on every class, some asked a little off the sum.
        let mut off_sum = 0;
        for key in 48u8..60 {
            let notes = vec![k(0, key), k(1, key), k(2, key)];
            for (a, b, d) in [(2.0, 1.0, 0.012), (1.3, 0.8, -0.012), (1.7, 1.4, 0.0), (2.4, 0.5, 0.012), (1.0, 1.0, -0.012)] {
                let clocks = vec![clock(k(0, key), k(1, key), a), clock(k(1, key), k(2, key), b), clock(k(0, key), k(2, key), a + b + d)];
                let Ok(p) = plan(&Request::new(notes.clone(), clocks), &shipped()) else { continue };
                off_sum += usize::from(d != 0.0);
                for c in &p.clocks {
                    assert!(
                        c.error_hz.abs() <= c.worst_rounding_hz + 1e-9,
                        "key {key}, {a} + {b} asked {:.3}: clock {} error {:.4} Hz past the worst reported {:.4}",
                        a + b + d,
                        c.index,
                        c.error_hz,
                        c.worst_rounding_hz
                    );
                }
            }
        }
        assert!(off_sum >= 12, "only {off_sum} loops asked off the sum were planned");
        assert!(warned, "the loop-closing clock is named with the pots it carries: {:?}", p.warnings);
        let notes: Vec<HeldKey> = [48u8, 60].iter().flat_map(|&n| [k(0, n), k(1, n)]).collect();
        let p = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 1.0), clock(k(0, 60), k(1, 60), 2.03)]), &shipped()).unwrap();
        let c = &p.clocks[1];
        assert!(c.error_hz.abs() <= c.worst_rounding_hz + 1e-9, "octave: error {:.4} Hz past the worst reported {:.4}", c.error_hz, c.worst_rounding_hz);
        assert!(c.error_hz.abs() > 0.02, "the octave clock is asked off double: {c:#?}");
    }

    /// A clock with both keys on one panel is never its panel's FINE servo: FINE moves both its
    /// partials. LEFT C h3 against LEFT G h2 is the only clock trimmed on LEFT, so it is a pot's
    /// clock, LEFT has no master, and naming it master_clock is refused. Two masters where one's
    /// panel is the other's reference are named as coupled.
    /// Seen failing with every clock eligible as master (the panel filter off): "assertion `left
    /// != right` failed" on clock 0's role, "master".
    #[test]
    fn a_clock_on_one_panel_is_never_a_fine_servo() {
        let notes = vec![k(0, 48), k(0, 55), k(1, 48)];
        let clocks = vec![clock(k(0, 48), k(0, 55), 1.0), clock(k(0, 48), k(1, 48), 1.0)];
        let p = plan(&Request::new(notes.clone(), clocks.clone()), &shipped()).unwrap();
        assert_eq!(p.clocks[0].partials, [3, 2]);
        assert_ne!(p.clocks[0].role, "master", "{:#?}", p.clocks[0]);
        assert_eq!(p.clocks[1].role, "master");
        assert!(p.warnings.iter().any(|w| w.contains("clock 0: both its keys are on LEFT") && w.contains("LEFT has no FINE servo")), "{:?}", p.warnings);
        let mut req = Request::new(notes, clocks);
        req.master_clock = Some(0);
        let err = plan(&req, &shipped()).unwrap_err();
        assert!(err[0].contains("master_clock 0: both its keys are on LEFT"), "{err:?}");
        let notes = vec![k(0, 48), k(1, 48), k(1, 55), k(2, 55)];
        let p = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 1.0), clock(k(1, 55), k(2, 55), 1.0)]), &shipped()).unwrap();
        assert_eq!((p.clocks[0].role, p.clocks[1].role), ("master", "master"));
        assert!(p.warnings.iter().any(|w| w.contains("FINE servos on CENTER (clock 0) and RIGHT (clock 1) are coupled")), "{:?}", p.warnings);
    }

    /// Every clock is judged against one BPM, not against its own rounding, and a clock whose
    /// rounding or drift is a large share of its rate is warned about with the keys that would
    /// hold it: 0.5 Hz on key 84 at 8' (523 Hz) costs about 0.30 Hz a cent, 60% of the rate;
    /// three octaves down, keys 48, it is under 10%.
    /// Seen failing with the share check off: the warning assertion, warnings "[]".
    #[test]
    fn a_clock_too_fine_for_its_partial_names_the_keys_that_would_hold_it() {
        let p = plan(&Request::new(vec![k(0, 84), k(1, 84)], vec![clock(k(0, 84), k(1, 84), 0.5)]), &shipped()).unwrap();
        let c = &p.clocks[0];
        assert!((c.tolerance_hz - HOLD_BPM / 60.0).abs() < 1e-12, "{c:#?}");
        assert!(c.drift_hz_per_cent > 0.25 && c.hold_cents < 0.1, "{c:#?}");
        assert!((c.hold_minutes - c.hold_cents / KEY_DRIFT_CENTS_PER_MINUTE).abs() < 1e-12);
        assert!(p.warnings.iter().any(|w| w.starts_with("clock 0: its worst rounding") && w.contains("keys 48 and 48, 3 octave(s) lower")), "{:?}", p.warnings);
        let low = plan(&Request::new(vec![k(0, 48), k(1, 48)], vec![clock(k(0, 48), k(1, 48), 0.5)]), &shipped()).unwrap();
        assert!(!low.warnings.iter().any(|w| w.contains("its worst rounding")), "{:?}", low.warnings);
    }

    /// Each rung of a clock's ladder is checked as the clock is: 3.9 Hz on key 48 with 60, 72 and
    /// 84 held on both panels gives 7.8, 15.6 and 31.2 Hz. The 15.6 Hz rung is past the servo,
    /// the 31.2 Hz one past pulse and past its band, and each is named.
    /// Seen failing with the rung checks off: the rung +3 warning assertion, warnings "[]".
    #[test]
    fn a_ladder_rung_past_pulse_or_its_band_is_flagged() {
        let notes: Vec<HeldKey> = [48u8, 60, 72, 84].iter().flat_map(|&n| [k(0, n), k(1, n)]).collect();
        let p = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 3.9)]), &shipped()).unwrap();
        let l = &p.clocks[0].ladder;
        assert_eq!(l.iter().map(|r| r.heard_as).collect::<Vec<_>>(), ["pulse", "pulse", "pulse", "roughness"], "{l:#?}");
        assert_eq!(l.iter().map(|r| r.servoable).collect::<Vec<_>>(), [true, true, false, false]);
        assert!(!l[3].readable, "{l:#?}");
        let named = |s: &str| p.warnings.iter().any(|w| w.starts_with("clock 0's rung +3 octaves (keys 84 and 84)") && w.contains(s));
        assert!(named("heard as roughness") && named("band can be"), "{:?}", p.warnings);
        assert!(p.warnings.iter().any(|w| w.starts_with("clock 0's rung +2 octaves") && w.contains("a servo reads")), "{:?}", p.warnings);
    }

    /// The mixer level of each panel goes into a clock's depth: CENTER at a tenth of LEFT's
    /// amplitude leaves a unison swinging 0.18 deep, which is warned about.
    /// Seen failing with the depth warning off: the warning assertion, warnings "[]".
    #[test]
    fn a_quiet_panel_makes_a_shallow_clock() {
        let mut panels = shipped();
        panels[1].level = 0.1;
        let p = plan(&Request::new(vec![k(0, 48), k(1, 48)], vec![clock(k(0, 48), k(1, 48), 1.0)]), &panels).unwrap();
        assert!((p.clocks[0].depth - 0.2 / 1.1).abs() < 1e-9, "{:#?}", p.clocks[0]);
        assert!(p.clocks[0].band.partials.iter().any(|b| b.panel == 2 && (b.level - 0.1).abs() < 1e-12));
        assert!(p.warnings.iter().any(|w| w.contains("may barely pulse")), "{:?}", p.warnings);
        let even = plan(&Request::new(vec![k(0, 48), k(1, 48)], vec![clock(k(0, 48), k(1, 48), 1.0)]), &shipped()).unwrap();
        assert!((even.clocks[0].depth - 1.0).abs() < 1e-12 && !even.warnings.iter().any(|w| w.contains("barely")));
    }

    /// The LEFT to RIGHT beat nobody asked for is reported as derived, at the planned LEFT to
    /// CENTER rate plus the CENTER to RIGHT rate.
    /// Seen failing with derived beats read from the exact solution instead of the placed pots:
    /// "derived 3.0000 against 3.0021".
    #[test]
    fn the_derived_clock_is_the_sum_of_the_two_it_follows_from() {
        let notes = vec![k(0, 48), k(1, 48), k(2, 48)];
        let plan = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 2.0), clock(k(1, 48), k(2, 48), 1.0)]), &shipped()).unwrap();
        let lr = plan.derived_clocks.iter().find(|d| d.partials == [1, 1] && d.a == k(0, 48) && d.b == k(2, 48)).expect("LEFT to RIGHT is derived");
        let sum = plan.clocks[0].planned_hz + plan.clocks[1].planned_hz;
        assert!((lr.rate_hz - sum).abs() < 1e-9, "derived {:.4} against {sum:.4}", lr.rate_hz);
        assert!(plan.incidental_clocks.iter().all(|d| !(d.a == k(0, 48) && d.b == k(2, 48))));
    }

    /// Just chord: C, E and G in just intonation on both panels, CENTER offset on FINE alone,
    /// beat at 4:5:6 before rounding, and within each clock's rounding after.
    /// Before rounding the ratios hold to 1e-6, not 1e-9: the just offsets come through
    /// `Temperament::offsets` as f32, as set_microtuning sends them.
    /// Seen failing with every voice's rate taken from the root's frequency: "E at 0.9910 for
    /// 1.25".
    #[test]
    fn a_just_chord_beats_at_four_five_six() {
        let notes: Vec<HeldKey> = [48u8, 52, 55].iter().flat_map(|&n| [k(0, n), k(1, n)]).collect();
        let mut req = Request::new(notes, vec![]);
        req.base = BaseTuning::Just { root: 0 };
        req.chord = Some(ChordSpec { reference_panel: 0, trim_panel: 1, just: true, rates_hz: vec![1.0], throbs_per_beat: vec![], sharp: true });
        let plan = plan(&req, &shipped()).unwrap();
        let ideal: Vec<f64> = plan.clocks.iter().map(|c| c.ideal_hz).collect();
        for (c, want) in plan.clocks.iter().zip([1.0, 1.25, 1.5]) {
            assert!((c.target_hz - want).abs() < 1e-6 * want, "{} at {:.4} for {want}", PITCH_CLASS_NAMES[usize::from(c.trim.key % 12)], c.target_hz);
            assert!((c.ideal_hz / ideal[0] - want).abs() < 1e-6, "{ideal:?}");
            assert!(c.error_hz.abs() <= c.worst_rounding_hz + 1e-9, "{c:#?}");
        }
        // FINE carries the whole offset: 1 Hz on C2's fundamental, to one 10-bit step.
        let center = plan.panels.iter().find(|p| p.panel == 2).unwrap();
        let d = beats::detune_for_beat(et_hz(36.0), 1.0, true).unwrap();
        assert!((center.fine_shift_cents - d).abs() <= beats::FINE_TEN_BIT_STEP_CENTS, "FINE moved {} for {d}", center.fine_shift_cents);
    }

    /// Three against two at 90 BPM by pots, on C3 and G3: 4.5 and 3 Hz, and the ET chord's own
    /// beats show as incidental with the recommendation to tune it just. (On C2 and G2 it is
    /// refused: 4.5 Hz on 65 Hz is 115 cents and 3 Hz on 98 Hz is 52, a spread one panel's pots
    /// cannot hold under these offsets.)
    /// Seen failing with the chord keys sorted highest first: "the lowest key takes the first
    /// rate".
    #[test]
    fn three_against_two_at_90_bpm() {
        let notes: Vec<HeldKey> = [60u8, 67].iter().flat_map(|&n| [k(0, n), k(1, n)]).collect();
        let rates: Vec<f64> = [3.0, 2.0].iter().map(|n| beats::tempo_to_beat_hz(90.0, *n)).collect();
        let mut req = Request::new(notes, vec![]);
        req.chord = Some(ChordSpec { reference_panel: 0, trim_panel: 1, just: false, rates_hz: rates, throbs_per_beat: vec![3.0, 2.0], sharp: true });
        let plan = plan(&req, &shipped()).unwrap();
        let t: Vec<f64> = plan.clocks.iter().map(|c| c.target_hz).collect();
        assert_eq!(t, [4.5, 3.0]);
        let keys: Vec<u8> = plan.clocks.iter().map(|c| c.trim.key).collect();
        assert_eq!(keys, [60, 67], "the lowest key takes the first rate");
        assert!(plan.clocks.iter().all(|c| c.error_hz.abs() <= c.worst_rounding_hz + 1e-9));
        assert!(plan.warnings.iter().any(|w| w.contains("ratios_by just")), "{:?}", plan.warnings);
    }

    /// 8 Hz on C3 (key 60 at 8', a 131 Hz partial) needs 103 cents, past the table; FINE carries
    /// the common part and the held pot stays inside. With fine_spill false it is refused. Two
    /// clocks on one panel needing a spread past the table are refused either way.
    /// Seen failing with the FINE spill off (`false &&` before `s != 0.0`): the fine_shift_cents
    /// > 60 assertion, CENTER's FINE left at 0.
    #[test]
    fn a_detune_past_the_table_goes_on_fine_or_is_refused() {
        let notes = vec![k(0, 60), k(1, 60)];
        let req = Request::new(notes.clone(), vec![clock(k(0, 60), k(1, 60), 8.0)]);
        let p = plan(&req, &shipped()).unwrap();
        let center = p.panels.iter().find(|x| x.panel == 2).unwrap();
        assert!(center.fine_shift_cents > 60.0, "{center:#?}");
        assert!(center.pots[0].inside_table, "{center:#?}");
        assert!(p.clocks[0].error_hz.abs() <= p.clocks[0].worst_rounding_hz + 0.02, "{:#?}", p.clocks[0]);
        let mut no = req;
        no.fine_spill = false;
        let err = plan(&no, &shipped()).unwrap_err();
        assert!(err[0].contains("fine_spill is false"), "{err:?}");
        let notes = vec![k(0, 60), k(1, 60), k(0, 67), k(1, 67)];
        let mut flat = clock(k(0, 67), k(1, 67), 8.0);
        flat.sharp = false;
        let err = plan(&Request::new(notes, vec![clock(k(0, 60), k(1, 60), 8.0), flat]), &shipped()).unwrap_err();
        assert!(err[0].contains("no FINE puts every one inside"), "{err:?}");
    }

    /// Rounding is at most half the pot's own level wherever the target falls, on a synthetic
    /// staircase and on the shipped table, whose steps differ pot to pot: every clock's error
    /// stays within the worst it reports.
    /// Seen failing with each trimmed pot placed from the exact solution rather than the placed
    /// reference pot, so the anchor's rounding adds in: "worst rounding 0.906 cents". Seen failing
    /// again with the worst read from the one table-wide level (`step(LEVEL_CENTS_MEASURED) /
    /// 2`, as first shipped) on the shipped table: "C# on LEFT at 1.78 Hz: error 0.0395 Hz past the
    /// worst reported 0.0388".
    #[test]
    fn rounding_stays_within_half_a_level() {
        let synthetic = crate::pot_law::PotLawTables::parse(&format!(
            "{{\"format\":\"{}\",\"panels\":{{\"LEFT\":{{\"levels\":{}}},\"CENTER\":{{\"levels\":{}}}}}}}",
            crate::pot_law::FORMAT,
            stair_json(),
            stair_json()
        ))
        .unwrap();
        for panels in [models(InUse::of(synthetic, "staircase"), offsets), shipped()] {
            for pc in 0..12u8 {
                for i in 0..20 {
                    // Up to 7.33 Hz on C3 to B3 (131 to 247 Hz): FINE carries what the pots cannot.
                    let rate = 0.3 + 0.37 * f64::from(i);
                    let key = 60 + pc;
                    for (a, b) in [(0, 1), (1, 0)] {
                        let p = plan(&Request::new(vec![k(a, key), k(b, key)], vec![clock(k(a, key), k(b, key), rate)]), &panels).unwrap();
                        let c = &p.clocks[0];
                        assert!(
                            c.error_hz.abs() <= c.worst_rounding_hz + 1e-9,
                            "{} on {} at {rate:.2} Hz: error {:.4} Hz past the worst reported {:.4}",
                            PITCH_CLASS_NAMES[usize::from(pc)],
                            PANEL_NAMES[b],
                            c.error_hz,
                            c.worst_rounding_hz
                        );
                    }
                }
            }
        }
    }

    fn stair_json() -> String {
        let l = crate::pot_law::Levels::staircase(330, 700, 4.88, 0.0);
        let runs: Vec<String> = l.levels().iter().map(|x| format!("[{},{},{}]", x.first, x.last, x.cents)).collect();
        format!("[{}]", runs.join(","))
    }

    /// Pair search's rounding rms, cents, and one pot's, over the shipped table with every key's
    /// offset 0: unison clocks on every class and panel pair, 0.5 to 8 Hz on C3 to B3, the
    /// reference pot free within `max_common` cents.
    fn pair_search_rms(max_common: f64) -> (f64, f64) {
        let panels = models(crate::pot_law::tests::shipped(), |_| [0.0; 12]);
        let (mut one, mut two, mut n) = (0.0, 0.0, 0.0);
        for (a, b) in [(0, 1), (1, 2), (0, 2)] {
            for pc in 0..12u8 {
                for rate in [0.5, 1.0, 1.7, 2.3, 3.1, 4.4, 5.9, 8.0] {
                    let key = 60 + pc;
                    let mut req = Request::new(vec![k(a, key), k(b, key)], vec![clock(k(a, key), k(b, key), rate)]);
                    req.pair_search = true;
                    req.max_common_cents = max_common;
                    let p = plan(&req, &panels).unwrap();
                    let s = p.clocks[0].pair_search.clone().expect("pair search ran");
                    assert!(s.common_shift_cents.abs() <= max_common + 0.5, "{s:?}");
                    one += s.rounding_cents_before.powi(2);
                    two += s.rounding_cents_after.powi(2);
                    n += 1.0;
                }
            }
        }
        ((one / n).sqrt(), (two / n).sqrt())
    }

    /// The gate the plan set for offering pair search: under 0.15 cents rms within 3 cents of
    /// common pitch. On the shipped table it reaches 0.175 against 0.236 for one pot (0.200 at
    /// 1 cent, 0.150 at 6, under 0.15 only at 10), so hold_beat_clocks does not offer it. The
    /// figures are pinned: a better search or a new table fails this test and reopens the call.
    /// First run asserted `two < 0.15` and failed: "pair search rms 0.175 cents against 0.236".
    #[test]
    fn pair_search_on_the_shipped_table_misses_the_0_15_cent_gate_at_3_cents() {
        let (one, two) = pair_search_rms(DEFAULT_MAX_COMMON_CENTS);
        assert!((one - 0.236).abs() < 0.005 && (two - 0.175).abs() < 0.005, "pair search rms {two:.3} cents against {one:.3} for one pot");
        assert!(two >= 0.15, "pair search now meets the gate ({two:.3}): offer it in hold_beat_clocks");
    }

    /// Refusals: a key not held, one pot for both ends, a rate past 20 Hz, and a band crowded
    /// by a semitone (C#2 about 4 Hz from C2 leaves a band of under 2 Hz, too narrow for a 2 Hz
    /// beat).
    /// The band refusal seen failing with the band never narrowed (`max` for `min` against
    /// MAX_BAND_HZ): unwrap_err on an Ok plan.
    #[test]
    fn requests_the_pots_cannot_serve_are_refused() {
        let notes = vec![k(0, 48), k(1, 48)];
        let e = plan(&Request::new(notes.clone(), vec![clock(k(0, 48), k(1, 60), 1.0)]), &shipped()).unwrap_err();
        assert!(e[0].contains("not among the notes"), "{e:?}");
        let e = plan(&Request::new(vec![k(0, 48), k(0, 60)], vec![clock(k(0, 48), k(0, 60), 1.0)]), &shipped()).unwrap_err();
        assert!(e[0].contains("one pot"), "{e:?}");
        let e = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 48), 25.0)]), &shipped()).unwrap_err();
        assert!(e[0].contains("outside"), "{e:?}");
        let e = plan(&Request::new(vec![k(0, 48), k(1, 48), k(2, 49)], vec![clock(k(0, 48), k(1, 48), 2.0)]), &shipped()).unwrap_err();
        assert!(e[0].contains("key 49 on RIGHT"), "{e:?}");
    }

    /// The ET fifth's own beat: C h3 against G h2 at C2/G2 beats about 0.22 Hz, and a clock on it
    /// finds the 3:2 coincidence with no partials given.
    /// Seen failing with the search capped at partial 2: "clock 0: no partials of key 48 and key
    /// 55 up to 8 lie within 50 cents; give partials".
    #[test]
    fn a_cross_partial_clock_finds_its_coincidence() {
        let notes = vec![k(0, 48), k(1, 55)];
        let p = plan(&Request::new(notes, vec![clock(k(0, 48), k(1, 55), 1.0)]), &shipped()).unwrap();
        assert_eq!(p.clocks[0].partials, [3, 2]);
        assert!((p.clocks[0].coincident_hz - 3.0 * 65.406).abs() < 0.5, "{:#?}", p.clocks[0]);
    }
}
