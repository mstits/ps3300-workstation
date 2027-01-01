//! The rotating tuning buffer. Each chord of a MIDI file goes to a panel that is silent when the
//! chord comes, after that panel's 12 TEMPERAMENT pots are set for the chord, so no sounding note
//! bends. The same machinery plays an octave of 24 or 36 notes split across the panels.
//!
//! The rules `plan_adaptive` applies:
//!
//! - A chord is the notes that start less than `CHORD_WINDOW_MS` (one worker tick) after its
//!   first note. A lone note is a chord of one.
//! - Its root is the lowest key among the chord and the notes still sounding when it starts. A
//!   root from the chord sits at equal temperament; a root still sounding keeps the pitch it
//!   sounds at. Every pitch class of the chosen panel is tuned to the just ratio of its interval
//!   above the root (`ratio`), so all 12 pots are set, not only the chord's.
//! - The pots move `settle_ms` before the chord (pot settle and clicks are unmeasured, so this is
//!   a parameter). Every note of the file starts `settle_ms` later than written, so the first
//!   chord has that time too.
//! - The chord goes to a panel with no note sounding from the pot move to the chord. Among those,
//!   one already tuned for the chord (no pot moves) wins. Else, when every free panel is
//!   calibrated, the one whose calibrated grid gives the chord the slowest fastest-pair beat
//!   (`scala::worst_beat_hz` on the pots `scala::snap_chord` picks for that panel; ties within
//!   `GRID_FIT_TIE_HZ`), then the one silent longest, then LEFT first. A panel counts as silent
//!   from its last note-off: a long RELEASE still rings then, and would bend.
//! - The pots go out on `TuningInput::grid`: 7-bit CCs, or 10-bit fields in 41h dumps when an edit
//!   buffer has been read (`PotDump`). The chord's pots are chosen together on that grid.
//! - When all three panels are sounding, the chord goes to the panel with the fewest sounding
//!   notes, ties to the one whose tuning is nearest the chord's (summed over the chord's pitch
//!   classes), then LEFT first. Its pots for the pitch classes it is sounding stay where they are;
//!   chord notes on those classes play at the held pitch, and the chord is reported as a
//!   compromise with each such class's wanted and sounding cents. The other pots of that panel
//!   move while it sounds.
//!
//! - Under a measured pot law table a chord's own pots stay inside the table (on 2026-12-10's
//!   table-mode JI run 53 retune pots went past its top, up to 10-bit 667, planned through the
//!   curve's extrapolation). When one would pass an end, the panel's FINE moves by whole 10-bit
//!   steps and every pot aims that much the other way, the smallest move that brings them all in
//!   (`choose_fine`); FINE moves only on a silent panel and rides in the retune's dump
//!   (`Retune::fine_ten_bit`), and the next chord that fits at the calibrated FINE puts it back.
//!   The plan counts a step as `codec::ten_bit_to_bipolar` reads it (0.174 to 0.198 cents, by
//!   where it falls between CC points); the synth's FINE was measured at 0.188 to 0.194 a step.
//!   That difference moves the whole panel alike and leaves the chord's intervals alone. A silent panel no FINE can fit is passed over for another,
//!   and the plan is refused when none fits, or when the chord must share a sounding panel that
//!   does not fit at the FINE it has. Other pots of the panel may still lie past an end
//!   (`Retune::past_table`).
//!
//! A pot never moves while a note of its pitch class sounds on its panel. `retuned_while_held`
//! checks a plan for that, and both planners refuse a plan that fails it.

use serde::Serialize;

use crate::pot_law::PotLaw;
use crate::scala::{PITCH_CLASS_NAMES, PanelSplit, PotGrid, TuningCorrection, plan_pots, snap_chord, worst_beat_hz};
use crate::semantic::PartialSemanticPatch;
use crate::trajectory::{MIN_SEQUENCE_HOLD_MS, PotDump, TimedControl, TimedNote};

/// Notes starting less than this long after a chord's first note belong to it: one worker tick.
pub const CHORD_WINDOW_MS: u64 = 10;
/// Two panels whose predicted fastest beat for a chord differs by less than this, Hz, fit it
/// equally, and the one silent longer takes it.
pub const GRID_FIT_TIE_HZ: f64 = 1e-3;
/// Default time between a pot move and the chord it tunes. Three worker ticks, as play_spectrum
/// waits; how long a pot takes to settle is unmeasured.
pub const DEFAULT_SETTLE_MS: u64 = 30;

/// Just ratios by semitones above the root, 5-limit: the intervals of
/// `presets/scales/just_intonation_5limit.scl`.
pub const RATIOS_5_LIMIT: [(u32, u32); 12] =
    [(1, 1), (16, 15), (9, 8), (6, 5), (5, 4), (4, 3), (45, 32), (3, 2), (8, 5), (5, 3), (9, 5), (15, 8)];

/// Which primes the just ratios use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JiLimit {
    /// `RATIOS_5_LIMIT`.
    Five,
    /// `RATIOS_5_LIMIT` with the tritone at 7/5 and the minor seventh at 7/4.
    Seven,
}

/// The just ratio for an interval of `semitones` (folded to one octave) above the root.
pub fn ratio(limit: JiLimit, semitones: usize) -> (u32, u32) {
    match (limit, semitones % 12) {
        (JiLimit::Seven, 6) => (7, 5),
        (JiLimit::Seven, 10) => (7, 4),
        (_, s) => RATIOS_5_LIMIT[s],
    }
}

/// Cents the just interval sits from the equal-tempered one, e.g. -13.69 for 5/4.
pub fn ji_offset_cents(limit: JiLimit, semitones: usize) -> f64 {
    let (n, d) = ratio(limit, semitones);
    1200.0 * (f64::from(n) / f64::from(d)).log2() - 100.0 * (semitones % 12) as f64
}

/// What a tuning plan starts from.
#[derive(Debug, Clone)]
pub struct TuningInput<'a> {
    /// The file's notes, `panel` unset, times as written.
    pub notes: &'a [TimedNote],
    /// Each panel's TEMPERAMENT pots when the playback starts, cents, C to B.
    pub start_pots: [[f32; 12]; 3],
    /// Each panel's calibration. Its pot correction is added to every pot and its FINE is set
    /// once, before the first note.
    pub corrections: [Option<TuningCorrection>; 3],
    /// Time from a pot move to the chord it tunes, ms.
    pub settle_ms: u64,
    /// The steps `plan_adaptive` sends the pots in. `plan_split` sends CCs whatever this says.
    pub grid: PotGrid,
    /// Semitones each panel sounds from the key it plays: SCALE (4' at the key, 8' -12, 16' -24,
    /// 2' +12) plus COARSE, from the patch the playback starts with. The predicted beats scale
    /// with it.
    pub transpose: [f32; 3],
    /// Each panel's pot law, `pot_law::for_panel` in a playback. Under a table the planner picks
    /// levels, not grid steps (`scala::snap_chord`).
    pub laws: [PotLaw; 3],
    /// Each panel's FINE as the synth holds it when the playback starts, cents: where an
    /// uncalibrated panel's FINE stands, from which a table plan's FINE shift is counted.
    pub start_fine: [f32; 3],
}

/// One panel's pots set at one moment.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Retune {
    pub at_ms: u64,
    /// Zero-based.
    pub panel: u8,
    /// The offset each pitch class should sound, cents from equal temperament, C to B.
    pub target_cents: [f32; 12],
    /// The pots sent, through the measured pot law and the calibration, C to B.
    pub temperament_cents: [f32; 12],
    /// Pitch classes left where they were because a note of theirs was sounding on this panel.
    pub kept: Vec<&'static str>,
    /// Pitch classes whose pot passed +/-100 cents and stopped there.
    pub clamped: Vec<&'static str>,
    /// Under a table: pitch classes whose pot lies past the table's ends, planned through the
    /// curve's extrapolation. A chord's own classes never are (`plan_adaptive`); this names the
    /// panel's other pots.
    pub past_table: Vec<&'static str>,
    /// Under a table: FINE at 10 bits sent in this retune's dump, when the retune moves it (the
    /// panel's whole set shifted to keep the chord's pots inside the table, or back).
    pub fine_ten_bit: Option<u16>,
}

/// A chord class that could not move to its just pitch.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClassCompromise {
    pub pitch_class: &'static str,
    pub wanted_cents: f32,
    pub sounding_cents: f32,
}

/// How a chord was placed when every panel was sounding.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Compromise {
    /// Notes sounding on the chosen panel when its pots moved.
    pub sounding_notes: usize,
    /// The chord's pitch classes held at another tuning; empty when none of them collided.
    pub classes: Vec<ClassCompromise>,
}

/// Where one chord went.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChordPlacement {
    /// When the chord sounds, ms from the start of the plan.
    pub at_ms: u64,
    pub keys: Vec<u8>,
    pub root_key: u8,
    /// The root was a note still sounding, not one of the chord's.
    pub root_sounding: bool,
    /// Zero-based.
    pub panel: u8,
    /// False when the panel was already tuned for the chord and no pot moved.
    pub retuned: bool,
    /// The tuning the chord sounds on: the offset each pitch class of the panel should sound,
    /// cents from equal temperament, C to B, as `Retune::target_cents` (kept classes included).
    pub target_cents: [f32; 12],
    /// The panel's 12 pots as sent for this chord, cents, C to B; `None` when no pot moved.
    pub pots: Option<[f32; 12]>,
    /// The chord's fastest pair beat on the panel's pots, Hz, predicted from the calibration, each
    /// pot's own gain where calibrate_tuning measured it, and the shared pot law for the rest
    /// (`scala::worst_beat_hz` through `scala::pot_sounds`), at the panel's footage
    /// (`TuningInput::transpose`); pairs with notes still sounding on the panel count. Not a
    /// measurement, and a floor: what it leaves out is `scala::PREDICTION_LEAVES_OUT`.
    pub predicted_worst_beat_hz: f64,
    /// Set when all three panels were sounding.
    pub compromise: Option<Compromise>,
    /// How far the panel's FINE stands from its calibrated (or starting) value for this chord,
    /// cents, as 10-bit FINE steps read through `codec::ten_bit_to_bipolar`: nonzero where the
    /// chord's pots would have gone past the table's ends ([`plan_adaptive`]).
    pub fine_shift_cents: f64,
}

/// Notes routed to panels plus the pot moves that tune them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TuningPlan {
    /// The notes, each on a panel, `settle_ms` later than written.
    pub notes: Vec<TimedNote>,
    /// In time order.
    pub retunes: Vec<Retune>,
    /// FINE set on each panel at the start, from its calibration.
    pub fine_cents: [Option<f32>; 3],
    /// Empty for a split scale.
    pub chords: Vec<ChordPlacement>,
    /// The steps the retunes' pots are on.
    pub grid: PotGrid,
}

impl TuningPlan {
    /// The pot moves as timed patch changes: FINE at 0, then each retune. On the 10-bit grid each
    /// retune also carries its pots as a `PotDump`.
    pub fn controls(&self) -> Vec<TimedControl> {
        let mut out = Vec::with_capacity(self.retunes.len() + 1);
        if self.fine_cents.iter().any(Option::is_some) {
            let mut patch = PartialSemanticPatch::default();
            for (i, f) in self.fine_cents.iter().enumerate() {
                if let Some(f) = f {
                    patch.panel_mut(i).fine_cents = Some(*f);
                }
            }
            out.push(TimedControl { at_ms: 0, patch, ccs: vec![], pot_dump: None });
        }
        for r in &self.retunes {
            let mut patch = PartialSemanticPatch::default();
            patch.panel_mut(usize::from(r.panel)).temperament_cents = Some(r.temperament_cents);
            // A FINE shift rides in the dump alone: as a patch change it would leave by CC, on
            // the 7-bit grid, whenever the dump waits (a slot write, no edit buffer yet).
            let pot_dump = (self.grid == PotGrid::TenBit)
                .then(|| PotDump { panel: r.panel, pots: on_wire(&r.temperament_cents, PotGrid::TenBit), fine: r.fine_ten_bit });
            out.push(TimedControl { at_ms: r.at_ms, patch, ccs: vec![], pot_dump });
        }
        out
    }

    pub fn compromises(&self) -> usize {
        self.chords.iter().filter(|c| c.compromise.is_some()).count()
    }
}

/// A pot that moved while a note of its pitch class sounded on its panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct HeldRetune {
    pub at_ms: u64,
    pub panel: u8,
    pub pitch_class: u8,
}

fn end_ms(n: &TimedNote) -> u64 {
    n.start_ms.saturating_add(n.hold_ms.max(MIN_SEQUENCE_HOLD_MS))
}

/// The pots as the steps of `grid` they are sent as.
fn on_wire(pots: &[f32; 12], grid: PotGrid) -> [u16; 12] {
    pots.map(|c| grid.step(c))
}

/// Every pot move in `retunes` that changes a pot's value on `grid` while a note of that pitch
/// class sounds on that panel. At equal times the sequencer sends releases, then patch changes,
/// then new notes, so a note ending or starting at the moment of the move is not sounding through
/// it. The MIDI worker keeps that order on the wire within a tick: offs of keys already sounding go
/// out before the tick's control changes and dumps (`ps3300-midi` engine, `send_tick`).
pub fn retuned_while_held(notes: &[TimedNote], retunes: &[Retune], start_pots: [[f32; 12]; 3], grid: PotGrid) -> Vec<HeldRetune> {
    // (time, rank, what): rank 0 note-off, 1 pot move, 2 note-on, as the sequencer orders them.
    enum Ev<'a> {
        Off(usize, usize),
        Move(&'a Retune),
        On(usize, usize),
    }
    let mut events: Vec<(u64, u8, Ev)> = Vec::with_capacity(notes.len() * 2 + retunes.len());
    for n in notes {
        let Some(p) = n.panel else { continue };
        let (p, pc) = (usize::from(p.min(2)), usize::from(n.note % 12));
        events.push((n.start_ms, 2, Ev::On(p, pc)));
        events.push((end_ms(n), 0, Ev::Off(p, pc)));
    }
    for r in retunes {
        events.push((r.at_ms, 1, Ev::Move(r)));
    }
    events.sort_by_key(|(t, rank, _)| (*t, *rank));
    let mut cc = start_pots.map(|p| on_wire(&p, grid));
    let mut sounding = [[0usize; 12]; 3];
    let mut out = Vec::new();
    for (t, _, ev) in events {
        match ev {
            Ev::On(p, pc) => sounding[p][pc] += 1,
            Ev::Off(p, pc) => sounding[p][pc] = sounding[p][pc].saturating_sub(1),
            Ev::Move(r) => {
                let p = usize::from(r.panel.min(2));
                let new = on_wire(&r.temperament_cents, grid);
                for pc in 0..12 {
                    if new[pc] != cc[p][pc] && sounding[p][pc] > 0 {
                        out.push(HeldRetune { at_ms: t, panel: r.panel, pitch_class: pc as u8 });
                    }
                }
                cc[p] = new;
            }
        }
    }
    out
}

fn refuse_held(plan: &TuningPlan, start_pots: [[f32; 12]; 3]) -> Result<(), String> {
    match retuned_while_held(&plan.notes, &plan.retunes, start_pots, plan.grid).first() {
        None => Ok(()),
        Some(h) => Err(format!(
            "internal planning fault: panel {} pot {} would move at {} ms under a sounding note; nothing was played",
            h.panel + 1,
            PITCH_CLASS_NAMES[usize::from(h.pitch_class)],
            h.at_ms
        )),
    }
}

/// One panel as the planner tracks it.
#[derive(Debug, Clone)]
struct PanelState {
    /// What each pitch class sounds at, cents from equal temperament.
    targets: [f32; 12],
    /// The pots as last sent.
    pots: [f32; 12],
    /// Notes placed here that have not ended yet: (end, key).
    active: Vec<(u64, u8)>,
    /// The latest note-off placed here; `None` before any note.
    last_end: Option<u64>,
    /// FINE at 10 bits as the plan leaves it.
    fine: u16,
    /// FINE at 10 bits the plan starts from: the calibration's, as its CC lands
    /// (`codec::cc_to_ten_bit`), else the synth's at the start.
    base: u16,
}

/// The cents FINE moves from 10-bit `base` to `x`.
fn fine_shift(base: u16, x: u16) -> f64 {
    f64::from(crate::codec::ten_bit_to_bipolar(x, 100.0)) - f64::from(crate::codec::ten_bit_to_bipolar(base, 100.0))
}

/// Under a table, the FINE shifts, cents, that keep the pot of every class in `classes` inside
/// the table while its key sounds `target`: a key sounds its pot ([`crate::scala::pot_sounds`],
/// FINE at the calibration's) plus the shift, and a pot inside reaches from its first level's
/// middle to its last's. `None` under the curve, which has no ends; the window may be empty.
fn shift_window(law: PotLaw, target: &[f32; 12], classes: &[usize], cal: Option<&TuningCorrection>) -> Option<(f64, f64)> {
    let mut w = (f64::NEG_INFINITY, f64::INFINITY);
    for &k in classes {
        let (lo, hi) = law.end_mids(k)?;
        let (lo, hi) = (crate::scala::pot_sounds(law, lo as f32, k, cal), crate::scala::pot_sounds(law, hi as f32, k, cal));
        let t = f64::from(target[k]);
        w = (w.0.max(t - hi), w.1.min(t - lo));
    }
    Some(w)
}

/// FINE at 10 bits for a chord on a panel at `current` (from `base`): with no table window the
/// panel's FINE as it is; with one, the value nearest `base` whose shift lies in the window when
/// the panel is silent and FINE may move (`can_shift`), else `current` when its shift does.
/// `None` when no FINE keeps the chord's pots inside the table.
fn choose_fine(base: u16, current: u16, window: Option<(f64, f64)>, can_shift: bool) -> Option<u16> {
    const EPS: f64 = 1e-6;
    let Some((lo, hi)) = window else { return Some(current) };
    let fits = |x: u16| (lo - EPS..=hi + EPS).contains(&fine_shift(base, x));
    if !can_shift {
        return fits(current).then_some(current);
    }
    (0..=1023i32).flat_map(|n| [i32::from(base) - n, i32::from(base) + n]).filter(|x| (0..=1023).contains(x)).map(|x| x as u16).find(|&x| fits(x))
}

/// Route every chord to a silent panel and retune that panel first. See the module docs for the
/// rules.
pub fn plan_adaptive(input: &TuningInput, limit: JiLimit) -> Result<TuningPlan, String> {
    let settle = input.settle_ms;
    let mut notes: Vec<TimedNote> = input.notes.iter().cloned().map(|mut n| {
        n.start_ms += settle;
        n.panel = None;
        n
    }).collect();
    notes.sort_by_key(|n| n.start_ms);
    let grid = input.grid;
    let pots_for = |panel: usize, target: &[f32; 12]| plan_pots(input.laws[panel], target, true, input.corrections[panel].as_ref());
    let mut panels: Vec<PanelState> = (0..3)
        .map(|p| {
            let base = match input.corrections[p] {
                Some(c) => crate::codec::cc_to_ten_bit(crate::codec::bipolar_to_cc(c.fine_cents, 100.0)),
                None => crate::codec::bipolar_to_ten_bit(input.start_fine[p], 100.0),
            };
            PanelState { targets: input.start_pots[p], pots: input.start_pots[p], active: Vec::new(), last_end: None, fine: base, base }
        })
        .collect();
    // With FINE moved `shift` cents every pot aims at its target less the shift.
    let shifted = |targets: &[f32; 12], shift: f64| -> [f32; 12] { targets.map(|t| t - shift as f32) };
    let mut plan = TuningPlan { fine_cents: input.corrections.map(|c| c.map(|c| c.fine_cents)), grid, ..Default::default() };

    let mut i = 0;
    while i < notes.len() {
        let t = notes[i].start_ms;
        let mut j = i;
        while j < notes.len() && notes[j].start_ms - t < CHORD_WINDOW_MS {
            j += 1;
        }
        let move_at = t - settle;
        for ps in panels.iter_mut() {
            ps.active.retain(|(end, _)| *end > move_at);
        }
        let chord: Vec<usize> = (i..j).collect();
        let chord_classes: Vec<usize> = chord.iter().map(|&k| usize::from(notes[k].note % 12)).collect();
        let chord_keys: Vec<u8> = chord.iter().map(|&k| notes[k].note).collect();
        let lowest_new = chord.iter().copied().min_by_key(|&k| notes[k].note).unwrap_or(i);

        // The lowest note still sounding when the chord starts, on any panel, with its pitch.
        let mut sounding_root: Option<(u8, f32)> = None;
        for ps in &panels {
            for &(end, key) in &ps.active {
                if end > t && sounding_root.is_none_or(|(k, _)| key < k) {
                    sounding_root = Some((key, ps.targets[usize::from(key % 12)]));
                }
            }
        }
        let (root_key, root_sounding, held_anchor) = match sounding_root {
            Some((k, cents)) if k < notes[lowest_new].note => (k, true, Some(cents)),
            _ => (notes[lowest_new].note, false, None),
        };
        let root_pc = usize::from(root_key % 12);
        let wanted_from = |anchor: f32| -> [f32; 12] {
            std::array::from_fn(|pc| anchor + ji_offset_cents(limit, (pc + 12 - root_pc) % 12) as f32)
        };
        let mut wanted = wanted_from(held_anchor.unwrap_or(0.0));

        // Choose the panel.
        let mut chord_set = chord_classes.clone();
        chord_set.sort_unstable();
        chord_set.dedup();
        // Under a table a panel takes the chord only with the chord's pots inside the table, its
        // FINE moved by whole 10-bit steps when that keeps them there (`choose_fine`).
        let fine_for = |p: usize, targets: &[f32; 12], classes: &[usize], can_shift: bool| {
            choose_fine(panels[p].base, panels[p].fine, shift_window(input.laws[p], targets, classes, input.corrections[p].as_ref()), can_shift)
        };
        let past_ends = |why: &str| {
            format!(
                "the chord at {:.3} s (keys {chord_keys:?}) needs a TEMPERAMENT pot past the pot law table's ends {why}; \
                 nothing was played",
                t as f64 / 1000.0
            )
        };
        let all_free: Vec<usize> = (0..3).filter(|&p| panels[p].active.is_empty()).collect();
        let free: Vec<(usize, u16)> = all_free.iter().filter_map(|&p| fine_for(p, &wanted, &chord_set, true).map(|f| (p, f))).collect();
        if free.is_empty() && !all_free.is_empty() {
            return Err(past_ends("on every silent panel, even with the panel's FINE moved to shift its whole set"));
        }
        let (panel, fallback) = if free.is_empty() {
            let distance = |p: usize| -> f32 { chord_classes.iter().map(|&pc| (wanted[pc] - panels[p].targets[pc]).abs()).sum() };
            let best = (0..3)
                .min_by(|&a, &b| {
                    panels[a].active.len().cmp(&panels[b].active.len()).then(distance(a).total_cmp(&distance(b))).then(a.cmp(&b))
                })
                .unwrap_or(0);
            (best, true)
        } else {
            // What each free panel would send for the chord, and the fastest beat that predicts.
            // An uncalibrated panel's prediction assumes it is in tune, so the fit only ranks
            // panels when every free one is calibrated.
            let rank_by_fit = free.iter().all(|&(p, _)| input.corrections[p].is_some());
            let fits: Vec<(usize, f64, bool)> = free
                .iter()
                .map(|&(p, fine)| {
                    let cal = input.corrections[p].as_ref();
                    let law = input.laws[p];
                    let aim = shifted(&wanted, fine_shift(panels[p].base, fine));
                    let snapped = snap_chord(law, &pots_for(p, &aim).temperament_cents, &aim, cal, &chord_keys, &[], grid);
                    let ready = fine == panels[p].fine && on_wire(&snapped, grid) == on_wire(&panels[p].pots, grid);
                    let fit = if rank_by_fit { worst_beat_hz(law, &snapped, &aim, cal, &chord_keys, &[], input.transpose[p]) } else { 0.0 };
                    (p, fit, ready)
                })
                .collect();
            let ready = fits.iter().find(|f| f.2).map(|f| f.0);
            let best_fit = fits.iter().map(|f| f.1).fold(f64::INFINITY, f64::min);
            let longest = fits
                .iter()
                .filter(|f| f.1 <= best_fit + GRID_FIT_TIE_HZ)
                .map(|f| f.0)
                .min_by_key(|&p| (panels[p].last_end, p))
                .unwrap_or(free[0].0);
            (ready.unwrap_or(longest), false)
        };

        // Pitch classes sounding on the chosen panel keep their pots.
        let mut kept = [false; 12];
        for &(_, key) in &panels[panel].active {
            kept[usize::from(key % 12)] = true;
        }
        if !root_sounding && kept[root_pc] {
            wanted = wanted_from(panels[panel].targets[root_pc]);
        }
        let mut targets = wanted;
        for pc in 0..12 {
            if kept[pc] {
                targets[pc] = panels[panel].targets[pc];
            }
        }
        // FINE moves only on a silent panel; on a sounding one the chord's free pots plan from
        // the shift it already has.
        let moved_classes: Vec<usize> = chord_set.iter().copied().filter(|&pc| !kept[pc]).collect();
        let Some(fine) = fine_for(panel, &targets, &moved_classes, panels[panel].active.is_empty()) else {
            return Err(past_ends("on the panel it must share, which is sounding, so its FINE cannot move"));
        };
        let shift = fine_shift(panels[panel].base, fine);
        let aim = shifted(&targets, shift);
        let fresh = pots_for(panel, &aim);
        let merged: [f32; 12] = std::array::from_fn(|pc| if kept[pc] { panels[panel].pots[pc] } else { fresh.temperament_cents[pc] });
        let sounding: Vec<u8> = panels[panel].active.iter().map(|&(_, key)| key).collect();
        let cal = input.corrections[panel].as_ref();
        let law = input.laws[panel];
        let snapped = snap_chord(law, &merged, &aim, cal, &chord_keys, &sounding, grid);
        let pots: [f32; 12] = std::array::from_fn(|pc| if kept[pc] { panels[panel].pots[pc] } else { snapped[pc] });
        let fine_moved = fine != panels[panel].fine;
        let retuned = fine_moved || on_wire(&pots, grid) != on_wire(&panels[panel].pots, grid);
        let predicted_worst_beat_hz = worst_beat_hz(law, &pots, &aim, cal, &chord_keys, &sounding, input.transpose[panel]);
        if retuned {
            plan.retunes.push(Retune {
                at_ms: move_at,
                panel: panel as u8,
                target_cents: targets,
                temperament_cents: pots,
                kept: (0..12).filter(|&pc| kept[pc]).map(|pc| PITCH_CLASS_NAMES[pc]).collect(),
                clamped: fresh.clamped.iter().copied().filter(|name| !kept[PITCH_CLASS_NAMES.iter().position(|n| n == name).unwrap_or(0)]).collect(),
                past_table: (0..12).filter(|&pc| !kept[pc] && !law.inside(pc, f64::from(pots[pc]))).map(|pc| PITCH_CLASS_NAMES[pc]).collect(),
                fine_ten_bit: fine_moved.then_some(fine),
            });
        }
        let compromise = fallback.then(|| {
            let mut classes: Vec<ClassCompromise> = Vec::new();
            for &pc in &chord_classes {
                if kept[pc] && (wanted[pc] - targets[pc]).abs() > 0.005 && !classes.iter().any(|c| c.pitch_class == PITCH_CLASS_NAMES[pc]) {
                    classes.push(ClassCompromise { pitch_class: PITCH_CLASS_NAMES[pc], wanted_cents: wanted[pc], sounding_cents: targets[pc] });
                }
            }
            Compromise { sounding_notes: panels[panel].active.len(), classes }
        });
        let ps = &mut panels[panel];
        ps.targets = targets;
        ps.pots = pots;
        ps.fine = fine;
        let mut keys = Vec::with_capacity(chord.len());
        for &k in &chord {
            notes[k].panel = Some(panel as u8);
            let end = end_ms(&notes[k]);
            ps.active.push((end, notes[k].note));
            ps.last_end = Some(ps.last_end.map_or(end, |e| e.max(end)));
            keys.push(notes[k].note);
            plan.notes.push(notes[k].clone());
        }
        plan.chords.push(ChordPlacement {
            at_ms: t,
            keys,
            root_key,
            root_sounding,
            panel: panel as u8,
            retuned,
            target_cents: targets,
            pots: retuned.then_some(pots),
            predicted_worst_beat_hz,
            compromise,
            fine_shift_cents: shift,
        });
        i = j;
    }
    refuse_held(&plan, input.start_pots)?;
    Ok(plan)
}

/// Play an octave split across the panels by `Scale::split_across_panels`: the file's key
/// `root_key` is degree 0, consecutive keys are consecutive degrees, and each panel used is tuned
/// once before the first note.
pub fn plan_split(input: &TuningInput, split: &PanelSplit, root_key: u8) -> Result<TuningPlan, String> {
    let settle = input.settle_ms;
    let targets = split.targets(root_key % 12);
    let mut plan = TuningPlan::default();
    for (p, target) in targets.iter().enumerate() {
        let pots = plan_pots(input.laws[p], target, true, input.corrections[p].as_ref());
        plan.fine_cents[p] = input.corrections[p].map(|c| c.fine_cents);
        plan.retunes.push(Retune {
            at_ms: 0,
            panel: p as u8,
            target_cents: *target,
            temperament_cents: pots.temperament_cents,
            kept: Vec::new(),
            clamped: pots.clamped,
            past_table: (0..12).filter(|&k| !input.laws[p].inside(k, f64::from(pots.temperament_cents[k]))).map(|k| PITCH_CLASS_NAMES[k]).collect(),
            fine_ten_bit: None,
        });
    }
    plan.notes = input
        .notes
        .iter()
        .map(|n| {
            let (panel, key) = split.route(root_key, n.note);
            TimedNote { start_ms: n.start_ms + settle, note: key, panel: Some(panel), ..n.clone() }
        })
        .collect();
    plan.notes.sort_by_key(|n| n.start_ms);
    refuse_held(&plan, input.start_pots)?;
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scala::Scale;

    fn note(start_ms: u64, hold_ms: u64, note: u8) -> TimedNote {
        TimedNote { start_ms, hold_ms, note, velocity: 100, panel: None }
    }

    fn input(notes: &[TimedNote]) -> TuningInput<'_> {
        TuningInput { notes, start_pots: [[0.0; 12]; 3], corrections: [None; 3], settle_ms: DEFAULT_SETTLE_MS, grid: PotGrid::Cc, transpose: [0.0; 3], laws: [PotLaw::Curve; 3], start_fine: [0.0; 3] }
    }

    fn panel_of(plan: &TuningPlan, start_ms: u64, key: u8) -> u8 {
        plan.notes.iter().find(|n| n.start_ms == start_ms && n.note == key).and_then(|n| n.panel).expect("note placed")
    }

    fn close(a: f32, b: f64) -> bool {
        (f64::from(a) - b).abs() < 0.01
    }

    #[test]
    fn the_ratio_tables_are_the_bundled_scale_and_two_septimal_swaps() {
        let scl = Scale::parse(crate::scala::JUST_INTONATION_5LIMIT_SCL).unwrap();
        for s in 1..12 {
            let (n, d) = ratio(JiLimit::Five, s);
            assert!((1200.0 * (f64::from(n) / f64::from(d)).log2() - scl.cents[s - 1]).abs() < 1e-9, "interval {s}");
        }
        assert!((ji_offset_cents(JiLimit::Five, 4) - -13.686).abs() < 0.001, "5/4");
        assert!((ji_offset_cents(JiLimit::Five, 7) - 1.955).abs() < 0.001, "3/2");
        assert!((ji_offset_cents(JiLimit::Seven, 10) - -31.174).abs() < 0.001, "7/4");
        assert!((ji_offset_cents(JiLimit::Seven, 6) - -17.488).abs() < 0.001, "7/5");
        assert_eq!(ratio(JiLimit::Seven, 4), (5, 4), "the rest are 5-limit");
    }

    #[test]
    fn a_progression_rotates_to_the_silent_panel_and_tunes_it_first() {
        // C major, F major, G7 (lowest note the root), each 500 ms, legato with a 100 ms overlap.
        let mut song = Vec::new();
        for (i, chord) in [[48u8, 52, 55, 0], [53, 57, 60, 0], [43, 47, 50, 53]].iter().enumerate() {
            for &k in chord.iter().filter(|&&k| k > 0) {
                song.push(note(i as u64 * 500, 600, k));
            }
        }
        let plan = plan_adaptive(&input(&song), JiLimit::Seven).unwrap();
        assert_eq!(plan.chords.iter().map(|c| c.panel).collect::<Vec<_>>(), [0, 1, 2], "each chord on a fresh panel");
        assert!(plan.chords.iter().all(|c| c.retuned && c.compromise.is_none()));
        // F major starts while C major still rings, so its root is the held C: F at 4/3, A at 5/3.
        assert_eq!(plan.chords.iter().map(|c| (c.root_key, c.root_sounding)).collect::<Vec<_>>(), [(48, false), (48, true), (43, false)]);
        let f = &plan.retunes[1].target_cents;
        assert!(close(f[5], -1.955) && close(f[9], -15.641) && close(f[0], 0.0), "{f:?}");
        assert_eq!(plan.retunes.iter().map(|r| (r.at_ms, r.panel)).collect::<Vec<_>>(), [(0, 0), (500, 1), (1000, 2)]);
        for n in &plan.notes {
            let chord = n.start_ms / 500;
            assert_eq!(n.panel, Some(chord as u8), "{n:?}");
            assert_eq!(n.start_ms % 500, DEFAULT_SETTLE_MS, "every note {DEFAULT_SETTLE_MS} ms after its pot move");
        }
        // C major on LEFT: E at 5/4, G at 3/2.
        let c = &plan.retunes[0].target_cents;
        assert!(close(c[0], 0.0) && close(c[4], -13.686) && close(c[7], 1.955), "{c:?}");
        // G7 on RIGHT from G: B at 5/4 (pitch class 11), F at 7/4 (pitch class 5), D at 3/2.
        let g = &plan.retunes[2].target_cents;
        assert!(close(g[7], 0.0) && close(g[11], -13.686) && close(g[2], 1.955) && close(g[5], -31.174), "{g:?}");
        // The pots go through the measured pot law, so they differ from the targets a little.
        assert!(plan.retunes[2].temperament_cents[5] != g[5]);
        assert!(retuned_while_held(&plan.notes, &plan.retunes, [[0.0; 12]; 3], PotGrid::Cc).is_empty());
    }

    #[test]
    fn a_repeated_chord_reuses_the_panel_already_tuned_for_it() {
        let song = [note(0, 400, 60), note(0, 400, 64), note(500, 400, 60), note(500, 400, 64)];
        let plan = plan_adaptive(&input(&song), JiLimit::Five).unwrap();
        assert_eq!(plan.chords.iter().map(|c| (c.panel, c.retuned)).collect::<Vec<_>>(), [(0, true), (0, false)]);
        assert_eq!(plan.retunes.len(), 1, "no pot moves for the repeat");
    }

    #[test]
    fn a_melody_note_over_a_held_chord_is_tuned_from_the_sounding_root() {
        // C-E-G held two seconds; D enters at 500 ms over it.
        let song = [note(0, 2000, 48), note(0, 2000, 52), note(0, 2000, 55), note(500, 300, 62)];
        let plan = plan_adaptive(&input(&song), JiLimit::Five).unwrap();
        let d = &plan.chords[1];
        assert!(d.root_sounding && d.root_key == 48 && d.panel == 1, "{d:?}");
        assert_eq!(panel_of(&plan, 500 + DEFAULT_SETTLE_MS, 62), 1);
        assert!(close(plan.retunes[1].target_cents[2], ji_offset_cents(JiLimit::Five, 2)), "D at 9/8 over the held C");
    }

    #[test]
    fn with_every_panel_sounding_the_fewest_held_panel_takes_the_chord_and_keeps_its_held_pots() {
        // Three long notes, one per panel (they start far enough apart to need separate panels),
        // then a fourth chord while all three still sound. RIGHT holds one note, LEFT and CENTER two.
        let song = [
            note(0, 5000, 60),
            note(0, 5000, 64),
            note(100, 5000, 62),
            note(100, 5000, 65),
            note(200, 5000, 67),
            note(1000, 500, 59),
            note(1000, 500, 67),
            note(1000, 500, 74),
        ];
        let plan = plan_adaptive(&input(&song), JiLimit::Five).unwrap();
        assert_eq!(plan.chords.iter().map(|c| c.panel).collect::<Vec<_>>(), [0, 1, 2, 2]);
        let last = plan.chords.last().unwrap();
        let comp = last.compromise.as_ref().expect("reported as a compromise");
        assert_eq!(comp.sounding_notes, 1);
        // G is held on RIGHT at 3/2 above the held C (+1.96); B-G-D, rooted on its own B, wants
        // G at 8/5 above B (+13.69).
        assert_eq!((last.root_key, last.root_sounding), (59, false));
        assert_eq!(comp.classes.len(), 1, "{comp:?}");
        assert_eq!(comp.classes[0].pitch_class, "G");
        assert!(close(comp.classes[0].sounding_cents, 1.955) && close(comp.classes[0].wanted_cents, 13.686), "{comp:?}");
        let r = plan.retunes.last().unwrap();
        assert_eq!((r.panel, r.kept.as_slice()), (2, ["G"].as_slice()));
        assert_eq!(r.temperament_cents[7], plan.retunes[2].temperament_cents[7], "the held G's pot did not move");
        assert!(retuned_while_held(&plan.notes, &plan.retunes, [[0.0; 12]; 3], PotGrid::Cc).is_empty());
    }

    #[test]
    fn the_checker_sees_a_pot_moved_under_a_sounding_note() {
        let notes = [TimedNote { panel: Some(1), ..note(0, 500, 64) }];
        let mut pots = [0.0; 12];
        pots[4] = -13.7;
        let mv = |at_ms| Retune { at_ms, panel: 1, target_cents: pots, temperament_cents: pots, kept: vec![], clamped: vec![], past_table: vec![], fine_ten_bit: None };
        assert_eq!(retuned_while_held(&notes, &[mv(200)], [[0.0; 12]; 3], PotGrid::Cc), [HeldRetune { at_ms: 200, panel: 1, pitch_class: 4 }]);
        assert!(retuned_while_held(&notes, &[mv(0)], [[0.0; 12]; 3], PotGrid::Cc).is_empty(), "a move at the note-on comes before it");
        assert!(retuned_while_held(&notes, &[mv(500)], [[0.0; 12]; 3], PotGrid::Cc).is_empty(), "a move at the note-off comes after it");
        let mut other = mv(200);
        other.panel = 0;
        assert!(retuned_while_held(&notes, &[other], [[0.0; 12]; 3], PotGrid::Cc).is_empty(), "another panel");
        let mut tiny = mv(200);
        tiny.temperament_cents[4] = 0.4;
        assert!(retuned_while_held(&notes, &[tiny], [[0.0; 12]; 3], PotGrid::Cc).is_empty(), "the same 7-bit value is no move");
    }

    /// Random dense chord streams never move a pot under a sounding note, and every note lands.
    #[test]
    fn no_held_note_is_retuned_in_random_streams() {
        let mut state = 0x2545_F491u32;
        let mut rnd = |n: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % n
        };
        let mut compromises = 0;
        for round in 0..40 {
            let mut song = Vec::new();
            let mut t = 0;
            for _ in 0..60 {
                t += u64::from(rnd(400));
                for _ in 0..=rnd(4) {
                    song.push(note(t + u64::from(rnd(8)), u64::from(20 + rnd(2500)), 36 + rnd(60) as u8));
                }
            }
            let limit = if round % 2 == 0 { JiLimit::Five } else { JiLimit::Seven };
            let mut inp = input(&song);
            inp.settle_ms = u64::from(rnd(60));
            let plan = plan_adaptive(&inp, limit).unwrap();
            assert_eq!(plan.notes.len(), song.len());
            assert!(retuned_while_held(&plan.notes, &plan.retunes, [[0.0; 12]; 3], PotGrid::Cc).is_empty(), "round {round}");
            compromises += plan.compromises();
        }
        assert!(compromises > 100, "the streams reach the all-sounding fallback often: {compromises}");
    }

    /// F major in second inversion was the worst chord of the 2026-12-09 check after the pot law:
    /// its pots, rounded each on its own, left F to A a step off.
    #[test]
    fn a_chords_pots_are_chosen_together_on_the_grid() {
        let song = [note(0, 400, 60), note(0, 400, 65), note(0, 400, 69)];
        let mut inp = input(&song);
        let cal = TuningCorrection { pot_cents: [-4.8, -2.8, -4.8, 4.3, -5.8, 6.3, 1.3, 6.3, -2.8, 5.3, -1.8, -0.8], ..Default::default() };
        inp.corrections[0] = Some(cal);
        let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
        let r = &plan.retunes[0];
        let raw = plan_pots(PotLaw::Curve, &r.target_cents, true, Some(&cal)).temperament_cents;
        let want = crate::scala::snap_chord(PotLaw::Curve, &raw, &r.target_cents, Some(&cal), &[60, 65, 69], &[], PotGrid::Cc);
        assert_eq!(r.temperament_cents, want);
        assert_eq!(plan.chords[0].pots, Some(want), "the placement carries the pots sent");
    }

    /// The proposals of the 2026-12-09 calibration (`reference/calibration/2026-12-09-after.json`),
    /// standing in for the 2026-12-10 one, which was not saved.
    fn stand_in_calibration() -> [Option<TuningCorrection>; 3] {
        let json: serde_json::Value = serde_json::from_str(include_str!("../../../reference/calibration/2026-12-09-after.json")).unwrap();
        crate::profile::tunings_from_calibration(&json).map(|t| t.map(|t| t.correction()))
    }

    /// The predicted beat is read at the panel's footage: at 8', an octave below the keys, half the
    /// rate at 4'. Seen failing when every key was read at its MIDI pitch.
    #[test]
    fn the_predicted_beat_follows_the_panels_footage() {
        let song = [note(0, 400, 60), note(0, 400, 65), note(0, 400, 69)];
        let mut inp = input(&song);
        inp.corrections = stand_in_calibration();
        let at_4 = plan_adaptive(&inp, JiLimit::Five).unwrap();
        inp.transpose = [-12.0; 3];
        let at_8 = plan_adaptive(&inp, JiLimit::Five).unwrap();
        assert_eq!(at_8.chords[0].panel, at_4.chords[0].panel, "one footage on every panel ranks them alike");
        let (a, b) = (at_4.chords[0].predicted_worst_beat_hz, at_8.chords[0].predicted_worst_beat_hz);
        assert!(a > 0.0 && (b - 0.5 * a).abs() < 1e-9, "{a} Hz at 4', {b} Hz at 8'");
    }

    /// Free panels are ranked by how the chord fits their calibrated grid before by silence. On
    /// the stand-in calibration F major in second inversion fits RIGHT best and D minor fits LEFT
    /// best (`scala::worst_beat_hz`), so each goes there although silence alone would send the
    /// first to LEFT and the second, after a note on LEFT, to CENTER. Seen failing with the panel
    /// chosen by silence alone.
    #[test]
    fn a_free_panel_is_chosen_by_how_the_chord_fits_its_grid_then_by_silence() {
        let cal = stand_in_calibration();
        let fits = |keys: &[u8], root: usize| -> Vec<f64> {
            let target: [f32; 12] = std::array::from_fn(|pc| ji_offset_cents(JiLimit::Five, (pc + 12 - root) % 12) as f32);
            (0..3)
                .map(|p| {
                    let c = cal[p].as_ref();
                    let law = PotLaw::Curve;
                    let pots = snap_chord(law, &plan_pots(law, &target, true, c).temperament_cents, &target, c, keys, &[], PotGrid::Cc);
                    worst_beat_hz(law, &pots, &target, c, keys, &[], 0.0)
                })
                .collect()
        };
        let f = fits(&[60, 65, 69], 0);
        let d = fits(&[62, 65, 69], 2);
        assert!(f[2] < f[0] && f[2] < f[1], "F major 2nd inversion fits RIGHT best: {f:?}");
        assert!(d[0] < d[1] && d[0] < d[2], "D minor fits LEFT best: {d:?}");

        let song = [note(0, 400, 60), note(0, 400, 65), note(0, 400, 69)];
        let mut inp = input(&song);
        inp.corrections = cal;
        let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
        assert_eq!(plan.chords[0].panel, 2, "F major 2nd inversion on RIGHT: {:?}", plan.chords[0]);
        assert!((plan.chords[0].predicted_worst_beat_hz - f[2]).abs() < 1e-9, "{:?}", plan.chords[0]);

        // A lone note fits every panel alike and goes to LEFT; then D minor, with CENTER and RIGHT
        // silent longer, still goes to LEFT.
        let song = [note(0, 100, 48), note(1000, 400, 62), note(1000, 400, 65), note(1000, 400, 69)];
        let mut inp = input(&song);
        inp.corrections = cal;
        let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
        assert_eq!(plan.chords.iter().map(|c| c.panel).collect::<Vec<_>>(), [0, 0], "{:?}", plan.chords);
        assert!(plan.chords[1].retuned && plan.chords[1].pots == Some(plan.retunes[1].temperament_cents));
    }

    /// On the 10-bit grid the plan's pots sit on 10-bit steps, each retune carries them as a dump,
    /// and the held-note check compares 10-bit values: a move inside one 7-bit step under a held
    /// note is a move.
    #[test]
    fn ten_bit_retunes_carry_their_pots_as_dumps() {
        let song = [note(0, 400, 60), note(0, 400, 64), note(0, 400, 67), note(500, 400, 62), note(500, 400, 65), note(500, 400, 69)];
        let mut inp = input(&song);
        inp.corrections = stand_in_calibration();
        inp.grid = PotGrid::TenBit;
        let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
        assert_eq!(plan.grid, PotGrid::TenBit);
        let controls = plan.controls();
        let dumps: Vec<&PotDump> = controls.iter().filter_map(|c| c.pot_dump.as_ref()).collect();
        assert_eq!(dumps.len(), plan.retunes.len());
        for (d, r) in dumps.iter().zip(&plan.retunes) {
            assert_eq!(d.panel, r.panel);
            for k in 0..12 {
                assert_eq!(PotGrid::TenBit.cents(d.pots[k]), r.temperament_cents[k], "pot {k} on the 10-bit grid");
            }
        }
        assert!(
            plan.retunes.iter().any(|r| r.temperament_cents.iter().any(|&c| PotGrid::Cc.on_grid(c) != c)),
            "some pot lies between 7-bit steps"
        );
        let cc = plan_adaptive(&input(&song), JiLimit::Five).unwrap();
        assert!(cc.controls().iter().all(|c| c.pot_dump.is_none()), "no dumps on the 7-bit grid");

        let notes = [TimedNote { panel: Some(1), ..note(0, 500, 64) }];
        let mut pots = [0.0; 12];
        pots[4] = 0.4;
        let mv = Retune { at_ms: 200, panel: 1, target_cents: pots, temperament_cents: pots, kept: vec![], clamped: vec![], past_table: vec![], fine_ten_bit: None };
        assert!(retuned_while_held(&notes, std::slice::from_ref(&mv), [[0.0; 12]; 3], PotGrid::Cc).is_empty());
        assert_eq!(retuned_while_held(&notes, &[mv], [[0.0; 12]; 3], PotGrid::TenBit).len(), 1, "two 10-bit steps under a held E");
    }

    /// The calibration check under a table: with a synthetic table and a calibration made under it
    /// (each key's offset over the table), a just chord planned on the 10-bit grid predicts each
    /// key at exactly the table's level for the 10-bit value its pot is sent at plus that key's
    /// offset, read from the table itself, and every chord key lands within one level of its just
    /// target. Seen failing with the offsets left out of `pot_sounds` and `pot_for` (the
    /// calibrated-point reading of a curve calibration): key 0 predicted 4 cents from its level
    /// plus offset. Runs under the synthetic table and the shipped one.
    #[test]
    fn under_a_table_a_just_chord_sounds_each_key_at_its_level_plus_its_offset() {
        for laws in crate::pot_law::tests::tables() {
            just_chord_under(laws);
        }
    }

    fn just_chord_under(laws: crate::pot_law::InUse) {
        let offsets: [f32; 12] = [4.0, -3.5, 6.2, 1.1, -2.4, 7.9, 0.3, -5.6, 3.3, 8.8, -1.7, 2.6];
        let cal = TuningCorrection { fine_cents: 1.5, table_offset_cents: Some(offsets), ..Default::default() };
        // C E G B: a major seventh chord, every key in it planned together.
        let song = [note(0, 800, 60), note(0, 800, 64), note(0, 800, 67), note(0, 800, 71)];
        let mut inp = input(&song);
        inp.laws = laws.laws();
        inp.grid = PotGrid::TenBit;
        inp.corrections = [Some(cal); 3];
        let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
        let r = &plan.retunes[0];
        let law = laws.for_panel(usize::from(r.panel));
        let crate::pot_law::PotLaw::Table(table) = law else { panic!("panel {} reads the table", r.panel) };
        for (k, off) in offsets.iter().enumerate() {
            let sent = PotGrid::TenBit.on_grid(r.temperament_cents[k]);
            let x = crate::codec::bipolar_to_ten_bit(sent, 100.0);
            let level = table.levels_of(k).at(x).value;
            let predicted = crate::scala::pot_sounds(law, sent, k, Some(&cal));
            assert!((predicted - (level + f64::from(*off))).abs() < 1e-9, "key {k}: predicted {predicted}, level {level} plus {off}");
        }
        // Each chord key sits on the level nearest its target or one either side, the choices a
        // chord plan weighs for its slowest fastest beat. On the synthetic table, whose levels are
        // all 0.9555 apart, that came within one level of the target; the shipped table's levels
        // run 0.5 to 1.24 apart, and its CENTER C chose the level 1.199 over its target for the
        // chord, one past the nearest (0.213 over).
        let uniform = matches!(laws.describe_panel(0)["from"].as_str(), Some(f) if f.ends_with("pot_law_synthetic.json"));
        for k in [0usize, 4, 7, 11] {
            let sent = PotGrid::TenBit.on_grid(r.temperament_cents[k]);
            let predicted = crate::scala::pot_sounds(law, sent, k, Some(&cal));
            let target = f64::from(r.target_cents[k]);
            let levels = table.levels_of(k).levels();
            let at = |x: u16| levels.iter().position(|l| l.first <= x && x <= l.last);
            let chosen = at(crate::codec::bipolar_to_ten_bit(sent, 100.0)).expect("inside the table");
            let nearest = (0..levels.len()).min_by(|&a, &b| (levels[a].cents + f64::from(offsets[k]) - target).abs().total_cmp(&(levels[b].cents + f64::from(offsets[k]) - target).abs())).unwrap();
            assert!(chosen.abs_diff(nearest) <= 1, "key {k}: level {chosen}, nearest its target {nearest}: {predicted} for {target}");
            if uniform {
                assert!((predicted - target).abs() <= crate::pot_law::LEVEL_CENTS_MEASURED + 0.05, "key {k}: {predicted} for {target}");
            }
        }
    }

    /// A table calibration whose pot `k` must reach `beyond` cents past the table's top level
    /// (or, negative, past its bottom) to sound `target`, every other offset 0.
    fn offset_past_end(law: PotLaw, k: usize, target: f64, beyond: f64) -> f32 {
        let (lo, hi) = law.end_mids(k).unwrap();
        let end = if beyond > 0.0 { law.sounds(k, hi).value } else { law.sounds(k, lo).value };
        (target - (end + beyond)) as f32
    }

    /// Under a table a chord whose pot would sit past the table's top on every panel (as LEFT F
    /// did for D minor on 2026-12-10, 10-bit 658 against a top of 630) moves the panel's FINE by
    /// whole 10-bit steps and every pot down by as much, so the chord's pots stay inside and each
    /// chord key still sounds its just target; the retune's dump carries the FINE and the next
    /// chord that fits at the calibrated FINE puts it back. Seen failing with `choose_fine` always
    /// keeping the panel's FINE: shift 0, F's pot planned past the top.
    #[test]
    fn under_a_table_a_chord_past_the_top_shifts_fine_and_keeps_its_pots_inside() {
        for laws in crate::pot_law::tests::tables() {
            let law = laws.for_panel(0);
            let mut offsets = [0.0f32; 12];
            offsets[5] = offset_past_end(law, 5, ji_offset_cents(JiLimit::Five, 3), 5.0);
            let cal = TuningCorrection { fine_cents: 0.0, table_offset_cents: Some(offsets), ..Default::default() };
            // D minor (F 5 cents past the top), then C major on the same notes' panel: every panel is
            // calibrated alike, so after D minor ends the chord goes to the panel silent longest.
            let song = [note(0, 400, 62), note(0, 400, 65), note(0, 400, 69)];
            let mut inp = input(&song);
            inp.laws = laws.laws();
            inp.grid = PotGrid::TenBit;
            inp.corrections = [Some(cal); 3];
            let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
            let c = &plan.chords[0];
            let r = &plan.retunes[0];
            // 5 cents past LEFT's top; the other panels' F tops sit a little apart on the shipped table.
            assert!(c.fine_shift_cents > 3.0 && c.fine_shift_cents < 7.0, "shift {}", c.fine_shift_cents);
            let base = crate::codec::cc_to_ten_bit(crate::codec::bipolar_to_cc(0.0, 100.0));
            assert_eq!(r.fine_ten_bit.map(|x| fine_shift(base, x)), Some(c.fine_shift_cents), "the dump carries the FINE");
            assert_eq!(plan.controls().last().and_then(|t| t.pot_dump.and_then(|d| d.fine)), r.fine_ten_bit);
            let law = laws.for_panel(usize::from(r.panel));
            for k in [2usize, 5, 9] {
                assert!(law.inside(k, f64::from(r.temperament_cents[k])), "pot {k} at {} is inside", r.temperament_cents[k]);
                assert!(!r.past_table.contains(&crate::scala::PITCH_CLASS_NAMES[k]), "{:?}", r.past_table);
                let heard = crate::scala::pot_sounds(law, r.temperament_cents[k], k, Some(&cal)) + c.fine_shift_cents;
                assert!((heard - f64::from(r.target_cents[k])).abs() < 1.3, "key {k} sounds {heard} for {}", r.target_cents[k]);
            }

            // On LEFT only (the other two panels' offsets put D minor and C major past both ends):
            // D minor shifts FINE, then C major fits at the calibrated FINE and brings it back in
            // its own dump.
            let mut wide = [0.0f32; 12];
            for (k, target, beyond) in [(0usize, 0.0, -10.0), (2, 0.0, -10.0), (4, ji_offset_cents(JiLimit::Five, 4), 10.0), (5, ji_offset_cents(JiLimit::Five, 3), 10.0)] {
                wide[k] = offset_past_end(laws.for_panel(1), k, target, beyond);
            }
            let wide = TuningCorrection { table_offset_cents: Some(wide), ..Default::default() };
            let song = [note(0, 400, 62), note(0, 400, 65), note(0, 400, 69), note(1000, 400, 60), note(1000, 400, 64), note(1000, 400, 67)];
            let mut inp = input(&song);
            inp.laws = laws.laws();
            inp.grid = PotGrid::TenBit;
            inp.corrections = [Some(cal), Some(wide), Some(wide)];
            let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
            assert!(plan.chords.iter().all(|c| c.panel == 0), "{:?}", plan.chords);
            assert!(plan.chords[0].fine_shift_cents > 3.0, "{:?}", plan.chords[0]);
            assert_eq!(plan.chords[1].fine_shift_cents, 0.0);
            assert_eq!(plan.retunes[1].fine_ten_bit, Some(base), "FINE goes back: {:?}", plan.retunes);
        }
    }

    /// When the chord's pots cannot all sit inside the table on a silent panel, even with FINE
    /// moved, another silent panel whose pots fit takes it, and with none the plan is refused with
    /// the reason. Seen failing with `choose_fine` always keeping the panel's FINE: LEFT took the
    /// chord with C and E past the table's ends.
    #[test]
    fn under_a_table_a_chord_no_fine_can_fit_goes_to_another_panel_or_is_refused() {
        for laws in crate::pot_law::tests::tables() {
            let law = laws.for_panel(0);
            let mut wide = [0.0f32; 12];
            wide[0] = offset_past_end(law, 0, 0.0, -10.0);
            wide[4] = offset_past_end(law, 4, ji_offset_cents(JiLimit::Five, 4), 10.0);
            let wide = TuningCorrection { table_offset_cents: Some(wide), ..Default::default() };
            let fits = TuningCorrection { table_offset_cents: Some([0.0; 12]), ..Default::default() };
            let song = [note(0, 400, 60), note(0, 400, 64), note(0, 400, 67)];
            let mut inp = input(&song);
            inp.laws = laws.laws();
            inp.grid = PotGrid::TenBit;
            inp.corrections = [Some(wide), Some(fits), Some(wide)];
            let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
            assert_eq!(plan.chords[0].panel, 1, "CENTER fits");
            assert_eq!(plan.chords[0].fine_shift_cents, 0.0);
            inp.corrections = [Some(wide); 3];
            let err = plan_adaptive(&inp, JiLimit::Five).expect_err("no panel fits");
            assert!(err.contains("past the pot law table's ends") && err.contains("[60, 64, 67]"), "{err}");
        }
    }

    #[test]
    fn a_calibration_shifts_the_pots_and_sets_fine_once() {
        let song = [note(0, 400, 60), note(0, 400, 64)];
        let mut inp = input(&song);
        inp.corrections[0] = Some(TuningCorrection { fine_cents: 6.0, pot_cents: [2.0; 12], ..Default::default() });
        let plan = plan_adaptive(&inp, JiLimit::Five).unwrap();
        assert_eq!(plan.fine_cents, [Some(6.0), None, None]);
        let bare = plan_adaptive(&input(&song), JiLimit::Five).unwrap();
        // G is outside the chord, so its pot is rounded on its own; the chord's two pots are picked
        // together for their interval, which a correction the same on every pot leaves alone.
        let moved = plan.retunes[0].temperament_cents[7] - bare.retunes[0].temperament_cents[7];
        assert!((moved - 2.0).abs() <= 1.6, "pots sit on the 7-bit grid, so a 2 cent correction moves G by whole steps: {moved}");
        let controls = plan.controls();
        assert_eq!(controls[0].at_ms, 0);
        assert_eq!(controls[0].patch.panel_1.as_ref().and_then(|p| p.fine_cents), Some(6.0));
        assert_eq!(controls.iter().filter(|c| c.patch.panel_1.as_ref().is_some_and(|p| p.fine_cents.is_some())).count(), 1);
    }

    #[test]
    fn thirty_six_notes_play_on_three_panels_tuned_before_the_first_note() {
        let split = Scale::equal_division(36).split_across_panels(36).unwrap();
        let song: Vec<TimedNote> = (0..6).map(|d| note(d * 100, 90, 60 + d as u8)).collect();
        let plan = plan_split(&input(&song), &split, 60).unwrap();
        let placed: Vec<(u8, u8)> = plan.notes.iter().map(|n| (n.panel.unwrap(), n.note)).collect();
        assert_eq!(placed, [(0, 60), (1, 60), (2, 60), (0, 61), (1, 61), (2, 61)]);
        assert_eq!(plan.retunes.iter().map(|r| (r.at_ms, r.panel)).collect::<Vec<_>>(), [(0, 0), (0, 1), (0, 2)]);
        assert!(plan.notes.iter().all(|n| n.start_ms >= DEFAULT_SETTLE_MS));
        assert!(plan.retunes[1].target_cents.iter().all(|&c| close(c, 33.333)));
        assert!(plan.chords.is_empty());
    }
}
