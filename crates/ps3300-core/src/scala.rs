//! Scala (`.scl`) parser and the built-in temperaments, mapped onto the
//! twelve TEMPERAMENT trimpots of each PSU-3301 panel.
//!
//! Each trimpot shifts one pitch class by up to +/-100 cents, so any scale is
//! expressed as the deviation of each pitch class from 12-TET, measured from
//! a chosen root.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::pot_law::PotLaw;

/// Bundled copies of the files in `presets/scales/`.
pub const JUST_INTONATION_5LIMIT_SCL: &str = include_str!("../../../presets/scales/just_intonation_5limit.scl");
pub const PYTHAGOREAN_12_SCL: &str = include_str!("../../../presets/scales/pythagorean_12.scl");
pub const MEANTONE_QUARTER_COMMA_SCL: &str = include_str!("../../../presets/scales/meantone_quarter_comma.scl");

/// Range of each TEMPERAMENT ADJUST knob in cents either side of equal
/// temperament (Korg MIDI implementation, Table 2 note P3: -100 to +100).
pub const TRIM_RANGE_CENTS: f64 = 100.0;

/// Wendy Carlos alpha step in cents (non-octave scale, about 15.385 steps per octave).
pub const CARLOS_ALPHA_STEP: f64 = 77.965;

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum ScalaError {
    #[error("scala file is empty")]
    Empty,
    #[error("note count line {0:?} is not a number")]
    BadCount(String),
    #[error("expected {expected} pitch lines, found {found}")]
    WrongCount { expected: usize, found: usize },
    #[error("pitch line {0:?} is neither a ratio nor a cents value")]
    BadPitch(String),
    #[error("pitch line {0:?} is not a finite pitch within 100 octaves of 1/1")]
    OutOfRange(String),
    #[error("scale has no pitches")]
    NoPitches,
    #[error("a scale of {found} notes does not split across the panels as {asked} notes per octave: {why}")]
    NotSplittable { asked: usize, found: usize, why: String },
}

/// A parsed scale: degrees 1..=N in cents above the implied 1/1. The last
/// degree is the period (normally 1200 cents).
#[derive(Debug, Clone, PartialEq)]
pub struct Scale {
    pub description: String,
    pub cents: Vec<f64>,
}

/// Largest degree a Scala file may hold, cents either side of 1/1: 100 octaves. The keyboard spans
/// 127 semitones (12,700 cents), so a degree past this is a typo or a hostile file, not a tuning.
pub const MAX_DEGREE_CENTS: f64 = 120_000.0;

/// One pitch line in cents. Refused when it is not finite (`inf`, `nan`, a ratio that overflows to
/// infinity or underflows to 0) or lies past [`MAX_DEGREE_CENTS`], so every step after the parse
/// works on finite numbers of a size a tuning can have.
fn parse_pitch(line: &str) -> Result<f64, ScalaError> {
    let token = line.split_whitespace().next().ok_or_else(|| ScalaError::BadPitch(line.into()))?;
    let bad = || ScalaError::BadPitch(line.into());
    let cents = if token.contains('.') {
        token.parse::<f64>().map_err(|_| bad())?
    } else {
        let (num, den) = match token.split_once('/') {
            Some((n, d)) => (n.parse::<f64>().map_err(|_| bad())?, d.parse::<f64>().map_err(|_| bad())?),
            None => (token.parse::<f64>().map_err(|_| bad())?, 1.0),
        };
        if num <= 0.0 || den <= 0.0 {
            return Err(bad());
        }
        1200.0 * (num / den).log2()
    };
    if !cents.is_finite() || cents.abs() > MAX_DEGREE_CENTS {
        return Err(ScalaError::OutOfRange(line.into()));
    }
    Ok(cents)
}

impl Scale {
    /// Parse `.scl` text.
    ///
    /// Standard files have a description line, a count line, then pitches.
    /// Files that omit the description (count first) are also accepted: when
    /// the first non-comment line is an integer that equals the number of
    /// pitch lines after it, it is taken as the count.
    pub fn parse(text: &str) -> Result<Self, ScalaError> {
        let lines: Vec<&str> = text
            .lines()
            .map(|l| l.trim_end_matches('\r'))
            .filter(|l| !l.trim_start().starts_with('!'))
            .collect();
        let first = *lines.first().ok_or(ScalaError::Empty)?;
        let pitch_lines_after = |start: usize| lines[start..].iter().filter(|l| !l.trim().is_empty()).count();

        let (description, count_idx) = match first.trim().parse::<usize>() {
            Ok(n) if pitch_lines_after(1) == n => (String::new(), 0),
            _ => (first.trim().to_string(), 1),
        };
        let count_line = lines
            .get(count_idx..)
            .and_then(|rest| rest.iter().find(|l| !l.trim().is_empty()))
            .ok_or(ScalaError::Empty)?;
        let count_pos = lines[count_idx..].iter().position(|l| l == count_line).unwrap_or(0) + count_idx;
        let expected: usize = count_line
            .split_whitespace()
            .next()
            .and_then(|t| t.parse().ok())
            .ok_or_else(|| ScalaError::BadCount(count_line.to_string()))?;
        let pitches: Vec<&str> = lines[count_pos + 1..].iter().copied().filter(|l| !l.trim().is_empty()).collect();
        if pitches.len() < expected {
            return Err(ScalaError::WrongCount { expected, found: pitches.len() });
        }
        if expected == 0 {
            return Err(ScalaError::NoPitches);
        }
        let cents = pitches[..expected].iter().map(|l| parse_pitch(l)).collect::<Result<Vec<_>, _>>()?;
        Ok(Self { description, cents })
    }

    pub fn period(&self) -> f64 {
        self.cents.last().copied().unwrap_or(1200.0)
    }

    /// Whether the scale's degrees rise from 1/1: each above the one before it and the first above
    /// 1/1, as a `.scl` file must hold. `split_across_panels` refuses a scale that fails this;
    /// `temperament_offsets` cannot, having no error to return, so a caller that takes a scale
    /// from a user's file checks here first and refuses the file instead of tuning pots from it.
    pub fn degrees_rise(&self) -> bool {
        self.cents.windows(2).all(|w| w[1] > w[0]) && self.cents.first().is_some_and(|&c| c > 0.0)
    }

    /// `n` equal steps to the octave, e.g. 36-EDO (steps of 33.33 cents).
    pub fn equal_division(n: usize) -> Self {
        Self { description: format!("{n} equal divisions of the octave"), cents: (1..=n).map(|k| 1200.0 * k as f64 / n as f64).collect() }
    }

    /// Fold an octave of 12, 24 or 36 notes onto one, two or three panels. Degree `d` (0 is the
    /// root) plays on panel `d % panels` at the key `d / panels` semitones above the root, and
    /// that panel's pot for the key's pitch class is tuned to the degree's pitch. In 36-EDO each
    /// panel is a 12-TET keyboard: LEFT at 0, CENTER at +33.3 and RIGHT at +66.7 cents.
    /// The scale's last degree must be the octave (within a cent) and the degrees must rise.
    pub fn split_across_panels(&self, notes_per_octave: usize) -> Result<PanelSplit, ScalaError> {
        let bad = |why: String| ScalaError::NotSplittable { asked: notes_per_octave, found: self.cents.len(), why };
        if !matches!(notes_per_octave, 12 | 24 | 36) {
            return Err(bad("three panels of 12 keys hold 12, 24 or 36 notes per octave".into()));
        }
        if self.cents.len() != notes_per_octave {
            return Err(bad(format!("the scale has {} degrees", self.cents.len())));
        }
        if (self.period() - 1200.0).abs() >= 1.0 {
            return Err(bad(format!("its last degree is {:.2} cents, not the octave", self.period())));
        }
        if self.cents.windows(2).any(|w| w[1] <= w[0]) || self.cents[0] <= 0.0 {
            return Err(bad("its degrees do not rise".into()));
        }
        let panels = notes_per_octave / 12;
        let mut offsets = vec![[0.0f32; 12]; panels];
        let mut clamped = Vec::new();
        for d in 0..notes_per_octave {
            let pitch = if d == 0 { 0.0 } else { self.cents[d - 1] };
            let (panel, step) = (d % panels, d / panels);
            let off = pitch - step as f64 * 100.0;
            if off.abs() > TRIM_RANGE_CENTS {
                clamped.push((panel, step));
            }
            offsets[panel][step] = off.clamp(-TRIM_RANGE_CENTS, TRIM_RANGE_CENTS) as f32;
        }
        Ok(PanelSplit { notes_per_octave, offsets, clamped })
    }
}

/// An octave of more than 12 notes folded onto the panels by `Scale::split_across_panels`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PanelSplit {
    pub notes_per_octave: usize,
    /// One row per panel used, indexed by semitones above the root (0 to 11): cents from that
    /// key's equal-tempered pitch.
    pub offsets: Vec<[f32; 12]>,
    /// (panel, semitone) pairs whose offset passed +/-100 cents and stopped there.
    pub clamped: Vec<(usize, usize)>,
}

impl PanelSplit {
    /// Panels the split uses: 1, 2 or 3.
    pub fn panels(&self) -> usize {
        self.offsets.len()
    }

    /// Each used panel's 12 targets by pitch class (C to B), with degree 0 on pitch class `root`.
    pub fn targets(&self, root: u8) -> Vec<[f32; 12]> {
        let root = usize::from(root % 12);
        self.offsets.iter().map(|row| std::array::from_fn(|pc| row[(pc + 12 - root) % 12])).collect()
    }

    /// Where the file's `key` plays when key `root_key` is degree 0 and consecutive keys are
    /// consecutive degrees: (zero-based panel, key on that panel). The key played lies between
    /// `root_key` and `key`, so it stays on the MIDI range.
    pub fn route(&self, root_key: u8, key: u8) -> (u8, u8) {
        let (n, panels) = (self.notes_per_octave as i32, self.panels() as i32);
        let i = i32::from(key) - i32::from(root_key);
        let (octave, d) = (i.div_euclid(n), i.rem_euclid(n));
        let out = i32::from(root_key) + 12 * octave + d / panels;
        ((d % panels) as u8, out.clamp(0, 127) as u8)
    }
}

impl Scale {

    /// Per-pitch-class trimpot offsets (C..B) for this scale rooted on `root`
    /// (`0` = C). Values are clamped to the knob range of +/-100 cents.
    pub fn temperament_offsets(&self, root: u8) -> [f32; 12] {
        let twelve_note_octave = self.cents.len() == 12 && (self.period() - 1200.0).abs() < 1.0;
        let mut out = [0.0f32; 12];
        for (pc, slot) in out.iter_mut().enumerate() {
            let degree = (pc + 12 - usize::from(root % 12)) % 12;
            let target = degree as f64 * 100.0;
            let actual = if twelve_note_octave {
                if degree == 0 { 0.0 } else { self.cents[degree - 1] }
            } else {
                // Nearest scale pitch (folded into one period) to the 12-TET target.
                std::iter::once(0.0)
                    .chain(self.cents.iter().map(|c| c.rem_euclid(1200.0)))
                    .chain(std::iter::once(1200.0))
                    .min_by(|a, b| (a - target).abs().total_cmp(&(b - target).abs()))
                    .unwrap_or(target)
            };
            let off = fold_to_half_octave(actual - target);
            *slot = off.clamp(-TRIM_RANGE_CENTS, TRIM_RANGE_CENTS) as f32;
        }
        out
    }
}

/// Below this many cents an f64 still holds whole cents exactly (2^53), so taking whole octaves
/// off a value is exact and the fold can match the old loops bit for bit.
const EXACT_FOLD_CENTS: f64 = 9_007_199_254_740_992.0;

/// `off` cents moved by whole octaves to within 600 of 0, in constant time. Below
/// `EXACT_FOLD_CENTS` it lands bit for bit where the two loops this replaced left it: a value past
/// +600 in (-600, 600], one past -600 in [-600, 600), one between unchanged. Those loops never
/// ended for `inf`, nor for a finite value so large that taking 1200 from it leaves it unchanged;
/// past `EXACT_FOLD_CENTS` this takes `rem_euclid`, still within 600 of 0. A value that is not
/// finite reads as 0.
fn fold_to_half_octave(off: f64) -> f64 {
    if !off.is_finite() {
        return 0.0;
    }
    if off.abs() <= 600.0 {
        return off;
    }
    if off.abs() >= EXACT_FOLD_CENTS {
        return (off + 600.0).rem_euclid(1200.0) - 600.0;
    }
    // Whole octaves toward 0, from a quotient that may round one octave either way; the step
    // after puts it right. Each subtraction is exact here, as each of the loops' was.
    let octaves = ((off.abs() - 600.0) / 1200.0).ceil();
    let folded = off - off.signum() * 1200.0 * octaves;
    if off > 0.0 {
        if folded > 600.0 {
            folded - 1200.0
        } else if folded <= -600.0 {
            folded + 1200.0
        } else {
            folded
        }
    } else if folded < -600.0 {
        folded + 1200.0
    } else if folded >= 600.0 {
        folded - 1200.0
    } else {
        folded
    }
}

/// Built-in temperaments.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Temperament {
    Equal,
    JustIntonationMajor,
    Pythagorean,
    MeantoneQuarterComma,
    WendyCarlosAlphaApproximation,
    /// Deterministic per-pot detune imitating 1977-era divide-down drift.
    Vintage1977Drift {
        seed: u32,
        max_cents: f32,
    },
}

fn xorshift32(state: &mut u32) -> u32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    x
}

impl Temperament {
    /// Offsets for one panel (`0..=2`). Only the drift differs per panel,
    /// so the three banks of pots never drift in lockstep.
    pub fn offsets(&self, root: u8, panel: usize) -> [f32; 12] {
        let scl = |text| Scale::parse(text).map(|s| s.temperament_offsets(root)).unwrap_or([0.0; 12]);
        match *self {
            Temperament::Equal => [0.0; 12],
            Temperament::JustIntonationMajor => scl(JUST_INTONATION_5LIMIT_SCL),
            Temperament::Pythagorean => scl(PYTHAGOREAN_12_SCL),
            Temperament::MeantoneQuarterComma => scl(MEANTONE_QUARTER_COMMA_SCL),
            Temperament::WendyCarlosAlphaApproximation => {
                let s = Scale {
                    description: "Carlos alpha".into(),
                    cents: (1..=16).map(|k| k as f64 * CARLOS_ALPHA_STEP).collect(),
                };
                s.temperament_offsets(root)
            }
            Temperament::Vintage1977Drift { seed, max_cents } => {
                let max = max_cents.abs().min(TRIM_RANGE_CENTS as f32);
                let mut state = seed ^ (panel as u32 + 1).wrapping_mul(0x9E37_79B9);
                if state == 0 {
                    state = 0x1234_5678;
                }
                let mut out = [0.0; 12];
                for o in &mut out {
                    let r = xorshift32(&mut state) as f32 / u32::MAX as f32;
                    *o = (r * 2.0 - 1.0) * max;
                }
                out
            }
        }
    }
}

/// Pitch class names, C to B, as results print them.
pub const PITCH_CLASS_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// The nearest equal-tempered step above the root for partial `n` (`n >= 1`), and how far the
/// partial sits from it in cents.
pub fn partial_interval(n: u32) -> (u32, f64) {
    let cents = 1200.0 * f64::from(n.max(1)).log2();
    let semitones = (cents / 100.0).round();
    (semitones as u32, cents - semitones * 100.0)
}

/// One pitch class of a natural harmonic series.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Overtone {
    /// The lowest partial whose nearest equal-tempered note has this pitch class.
    pub partial: u32,
    /// That partial's offset from equal temperament, cents.
    pub cents: f64,
}

/// Highest partial searched. Every class is found by h27 (the class a major sixth above the root).
const OVERTONE_SEARCH: u32 = 64;

/// The natural harmonic series on `root` (`0` = C) folded onto the 12 pitch classes, C to B:
/// each class takes the lowest partial that lands on it. Partials 1 to 22 never put two different
/// offsets on one class (h22 is h11 an octave up); h23 is the first that would, on the class of
/// h11, and it is left out because h11 holds that class. The class a major sixth above the root
/// first appears at h27 (+5.9 cents).
pub fn overtone_series(root: u8) -> [Overtone; 12] {
    let mut out: [Option<Overtone>; 12] = [None; 12];
    for n in 1..=OVERTONE_SEARCH {
        let (semitones, cents) = partial_interval(n);
        let pc = (u32::from(root % 12) + semitones) as usize % 12;
        out[pc].get_or_insert(Overtone { partial: n, cents });
    }
    out.map(|o| o.unwrap_or(Overtone { partial: 0, cents: 0.0 }))
}

/// A tuning correction measured by calibrate_tuning on one panel: the FINE it proposed, and per
/// pitch class how far its proposed pot sits from the target it was asked for. Adding `pot_cents`
/// to a new target, with FINE at `fine_cents`, is what calibrate_tuning would have proposed had
/// it been given that target if every pot sounded one cent per cent sent (its `target_cents`
/// mechanism, and how a preset load adds it). The pot laws ([`pot_sounds`], [`pot_for`]) instead
/// read each pot from the one point the calibration measured: the proposed pot, `pot_cents` plus
/// `target_cents`, sounds `target_cents`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct TuningCorrection {
    pub fine_cents: f32,
    pub pot_cents: [f32; 12],
    /// Per pitch class, the pot's own gain, measured by calibrate_tuning with `pot_gains`: the
    /// key's move between two fixed pot positions, the same for every pot, over the pot law's move
    /// there (cents sounded per cent sent under the shipped curve). Gains saved before the fixed
    /// positions were read from wherever the pot stood and carry the shared law's local slope
    /// there (0.82 to 1.13 on 2026-12-10). `None` where it was not measured; the panel's pot law
    /// (`pot_law::InUse::for_panel`) stands in there, and under a table, which applies no gain,
    /// for every pot.
    #[serde(skip_serializing_if = "no_gains")]
    pub pot_gain: [Option<f32>; 12],
    /// The target the calibration aimed each class at, cents from equal temperament: zero for a
    /// calibration to equal temperament.
    #[serde(skip_serializing_if = "all_zero")]
    pub target_cents: [f32; 12],
    /// Set by a calibration made under a measured pot law table: per pitch class, what the key
    /// sounded, cents from equal temperament, less the table's level for the 10-bit value its pot
    /// held, sent by 41h dump at the level's middle. Under a table a pot then sounds its level plus
    /// this offset ([`pot_sounds`]); FINE stays at `fine_cents` and no gain applies. `None` for a
    /// calibration made by CC under the curve, which a table does not read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_offset_cents: Option<[f32; 12]>,
}

impl TuningCorrection {
    /// Whether the pot law `law` can plan from this correction: always under the curve; under a
    /// table only when the calibration was made under one (`table_offset_cents`).
    pub fn readable_under(&self, law: PotLaw) -> bool {
        matches!(law, PotLaw::Curve) || self.table_offset_cents.is_some()
    }
}

/// Class `k`'s table offset, when `law` is a table and the correction was made under one.
fn table_offset(law: PotLaw, k: usize, correction: Option<&TuningCorrection>) -> Option<f64> {
    match law {
        PotLaw::Table(_) => correction.and_then(|c| c.table_offset_cents).map(|o| f64::from(o[k])),
        PotLaw::Curve => None,
    }
}

fn no_gains(g: &[Option<f32>; 12]) -> bool {
    g.iter().all(Option::is_none)
}

fn all_zero(t: &[f32; 12]) -> bool {
    t.iter().all(|c| *c == 0.0)
}

/// A measured pot gain outside this range is taken for a bad reading and not kept. The 2026-12-10
/// readings were 0.82 to 1.13; on a 15-cent move a key misread by 7 cents (as a release tail
/// biased one panel that day, -20.7 against -13.7) read a gain of 1 as 1.491 in the offline test,
/// past this end and inside a range of 0.5 to 1.5. It catches gross misreads only. Since the move
/// is 28.3 cents between two fixed points and the first point is read twice
/// (`measure::pot_gains`), a misread at the first point shows as the two readings disagreeing;
/// one at the second point still keeps a gain inside the range when it is under 0.3 times 28.3
/// cents, 8.5 cents, and the profile keeps it until a later `pot_gains` run reads that pot again.
pub const POT_GAIN_RANGE: (f32, f32) = (0.7, 1.3);

/// The pot the calibration proposed for class `k` and the target it sounded there, cents: (0, 0)
/// uncalibrated.
fn calibrated_point(k: usize, correction: Option<&TuningCorrection>) -> (f32, f32) {
    correction.map_or((0.0, 0.0), |c| (c.pot_cents[k] + c.target_cents[k], c.target_cents[k]))
}

/// The gain a pot plan applies to class `k`: the calibration's measured gain, where the law in use
/// applies one (`pot_law::PotLaw::applies_pot_gain`).
pub fn gain_in_use(law: PotLaw, k: usize, correction: Option<&TuningCorrection>) -> Option<f32> {
    correction.and_then(|c| c.pot_gain[k]).filter(|_| law.applies_pot_gain())
}

/// Cents from equal temperament class `k` sounds, with FINE at the correction's, when its pot is
/// at `pot` cents sent, through `law`, the panel's ([`pot_law::for_panel`]). The calibration's
/// proposed pot sounds its target: the pot is the law plus that offset. From there the pot's own
/// gain times the law's move when the law applies one (under the shipped curve, the move in
/// cents sent), else the law read at both ends. A gain of 0.82 read about the proposal minus a
/// -31.2 cent target would be 5.6 cents off at the target itself. A calibration made under a
/// table reads the pot as its level plus the key's measured offset (`table_offset_cents`).
pub fn pot_sounds(law: PotLaw, pot: f32, k: usize, correction: Option<&TuningCorrection>) -> f64 {
    if let Some(off) = table_offset(law, k, correction) {
        return law.sounds(k, f64::from(pot)).value + off;
    }
    let (at, sounded) = calibrated_point(k, correction);
    let (pot, at) = (f64::from(pot), f64::from(at));
    f64::from(sounded)
        + match gain_in_use(law, k, correction) {
            Some(g) => f64::from(g) * (law.gain_basis(k, pot) - law.gain_basis(k, at)),
            None => law.sounds(k, pot).value - law.sounds(k, at).value,
        }
}

/// The pot, cents sent, that makes class `k` sound `offset` cents from equal temperament (FINE at
/// the correction's), and where that lies on the pot: the inverse of [`pot_sounds`]. Under a
/// table, the middle of the nearest level.
pub fn pot_for(law: PotLaw, offset: f64, k: usize, correction: Option<&TuningCorrection>) -> (f64, crate::curves::Range) {
    if let Some(off) = table_offset(law, k, correction) {
        let s = law.sent_for(k, offset - off);
        return (s.knob, s.range);
    }
    let (at, sounded) = calibrated_point(k, correction);
    let (from_target, at) = (offset - f64::from(sounded), f64::from(at));
    let s = match gain_in_use(law, k, correction) {
        Some(g) => law.from_gain_basis(k, law.gain_basis(k, at) + from_target / f64::from(g)),
        None => law.sent_for(k, from_target + law.sounds(k, at).value),
    };
    (s.knob, s.range)
}

/// TEMPERAMENT pots for a target, C to B.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PotPlan {
    /// The offset each pitch class should sound, cents from equal temperament.
    pub target_cents: [f32; 12],
    /// The pots to send, cents. The pots then move in 7-bit steps of about 1.6 cents.
    pub temperament_cents: [f32; 12],
    /// FINE to set with them, from the calibration; `None` when uncalibrated.
    pub fine_cents: Option<f32>,
    /// Pitch classes whose pot passed +/-100 cents and stopped there.
    pub clamped: Vec<&'static str>,
    /// Pitch classes whose target lies past the measured pot law (+52 or -86 cents sounded).
    pub extrapolated: Vec<&'static str>,
    /// Pitch classes planned with their own measured pot gain rather than the shared law alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub per_pot_gain: Vec<&'static str>,
}

/// The pots that make each pitch class sound `target`. With `pot_law`, each class starts from the
/// pot the calibration proposed, which sounded the calibration's target. A class whose pot gain
/// the calibration measured, under a law that applies it, moves from there by the new target's
/// distance from that one over the gain; any other class has that pot read through the pot law
/// `law`, the panel's ([`pot_law::for_panel`]: its measured levels when the table lists it, else
/// `curves::TEMPERAMENT_POT`), the distance added, and the sum read back through the law once
/// ([`pot_for`]). Without `pot_law`, the correction and the target are added as cents sent.
pub fn plan_pots(law: PotLaw, target: &[f32; 12], pot_law: bool, correction: Option<&TuningCorrection>) -> PotPlan {
    let mut clamped = Vec::new();
    let mut extrapolated = Vec::new();
    let mut per_pot_gain = Vec::new();
    let temperament_cents: [f32; 12] = std::array::from_fn(|k| {
        let cal = correction.map_or(0.0, |c| f64::from(c.pot_cents[k]));
        let (want, range) = if pot_law {
            if gain_in_use(law, k, correction).is_some() {
                per_pot_gain.push(PITCH_CLASS_NAMES[k]);
            }
            pot_for(law, f64::from(target[k]), k, correction)
        } else {
            (f64::from(target[k]) + cal, crate::curves::Range::Measured)
        };
        if range == crate::curves::Range::Clamped || want.abs() > TRIM_RANGE_CENTS {
            clamped.push(PITCH_CLASS_NAMES[k]);
        } else if range == crate::curves::Range::Extrapolated {
            extrapolated.push(PITCH_CLASS_NAMES[k]);
        }
        want.clamp(-TRIM_RANGE_CENTS, TRIM_RANGE_CENTS) as f32
    });
    PotPlan { target_cents: *target, temperament_cents, fine_cents: correction.map(|c| c.fine_cents), clamped, extrapolated, per_pot_gain }
}

/// What a pot sends on the wire, as cents: its 7-bit value read back.
pub fn pot_on_grid(cents: f32) -> f32 {
    PotGrid::Cc.on_grid(cents)
}

/// The steps a TEMPERAMENT pot is sent in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PotGrid {
    /// A 7-bit CC: 128 steps over +/-100 cents, about 1.57 cents each.
    #[default]
    Cc,
    /// The pot's 10-bit field in a 41h edit-buffer dump: 1024 steps, about 0.1955 cents each. The
    /// synth follows 10-bit CUTOFF, FINE and pots (reference/measured-response.md, 2026-12-10):
    /// notes fit the 10-bit pots at 0.233 cents RMS, against 0.336 for 7-bit rounding.
    TenBit,
}

impl PotGrid {
    /// Highest step.
    pub fn top(self) -> u16 {
        match self {
            PotGrid::Cc => 127,
            PotGrid::TenBit => 1023,
        }
    }

    /// The step nearest `cents`.
    pub fn step(self, cents: f32) -> u16 {
        let range = TRIM_RANGE_CENTS as f32;
        match self {
            PotGrid::Cc => u16::from(crate::codec::bipolar_to_cc(cents, range)),
            PotGrid::TenBit => crate::codec::bipolar_to_ten_bit(cents, range),
        }
    }

    /// The cents a step sends.
    pub fn cents(self, step: u16) -> f32 {
        let range = TRIM_RANGE_CENTS as f32;
        match self {
            PotGrid::Cc => crate::codec::cc_to_bipolar(step.min(127) as u8, range),
            PotGrid::TenBit => crate::codec::ten_bit_to_bipolar(step, range),
        }
    }

    /// `cents` rounded to the nearest step.
    pub fn on_grid(self, cents: f32) -> f32 {
        self.cents(self.step(cents))
    }

    pub fn name(self) -> &'static str {
        match self {
            PotGrid::Cc => "cc",
            PotGrid::TenBit => "fine",
        }
    }
}

/// Most chord classes whose pots are chosen together; past it each pot is rounded on its own.
pub const SNAP_MAX_CLASSES: usize = 7;

/// Highest partial searched for the pair of partials two chord notes share.
const PAIR_MAX_PARTIAL: u32 = 16;
/// How close, in cents, two target pitches must sit to a ratio of partials for that ratio to name
/// where they beat. Just targets sit on their ratio to well under this.
const PAIR_RATIO_CENTS: f64 = 0.1;

/// How one pair of keys in a chord beats.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PairBeat {
    pub low_key: u8,
    pub high_key: u8,
    /// The lower key's partial that meets a partial of the upper key: 5 for a major third (5:4).
    pub partial: u32,
    /// That partial's frequency at the target pitch, Hz.
    pub partial_hz: f64,
    /// The interval's error from the targets, cents: the upper pot's error less the lower's.
    pub error_cents: f64,
    /// The beat, Hz: `partial_hz * |2^(error_cents/1200) - 1|`, as `beats::beat_hz` reads it.
    pub beat_hz: f64,
}

/// A key's target pitch, Hz: its equal-tempered pitch (A4 = 440 Hz) moved by its class's target,
/// on a panel that sounds `transpose` semitones from the key it plays (its footage and COARSE:
/// 4' sounds at the key, 8' an octave below, so -12). Before 2026-12-10 every key was read at 4',
/// and at 8' the beats the model gave were twice the real ones.
fn target_hz(key: u8, target: &[f32; 12], transpose: f32) -> f64 {
    let cents = f64::from(target[usize::from(key % 12)]);
    440.0 * ((f64::from(key) + f64::from(transpose) - 69.0) / 12.0 + cents / 1200.0).exp2()
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The lower note's partial where two notes at `f_low` and `f_high` Hz beat: the pair of partials
/// `beats::coincidence` finds within `PAIR_RATIO_CENTS`, up to partial `PAIR_MAX_PARTIAL`. A pair of
/// target pitches on no such ratio (a held class kept at another tuning, or an interval wider than
/// the search) takes the 5-limit ratio of its interval, `semitones` wide, instead.
fn coincident_partial(f_low: f64, f_high: f64, semitones: u8) -> u32 {
    crate::beats::coincidence(f_low, f_high, PAIR_MAX_PARTIAL, PAIR_RATIO_CENTS).map_or_else(
        || {
            let (n, d) = crate::adaptive::RATIOS_5_LIMIT[usize::from(semitones % 12)];
            let n = n << (semitones / 12).min(16);
            n / gcd(n, d)
        },
        |c| c.reference_partial,
    )
}

/// One pair of notes to score: their classes, keys and the beating partial's frequency.
#[derive(Debug, Clone, Copy)]
struct Pair {
    low: (u8, usize),
    high: (u8, usize),
    partial: u32,
    partial_hz: f64,
}

/// Every pair of distinct keys in `keys`, and of a key in `keys` with one in `fixed_keys`, whose
/// classes differ (two keys of one class share a pot, so their interval cannot move), on a panel
/// `transpose` semitones from its keys ([`target_hz`]).
fn chord_pairs(target: &[f32; 12], keys: &[u8], fixed_keys: &[u8], transpose: f32) -> Vec<Pair> {
    let mut chord: Vec<u8> = keys.to_vec();
    chord.sort_unstable();
    chord.dedup();
    let mut held: Vec<u8> = fixed_keys.iter().copied().filter(|k| !chord.contains(k)).collect();
    held.sort_unstable();
    held.dedup();
    let mut out = Vec::new();
    for (i, &a) in chord.iter().enumerate() {
        for &b in chord[i + 1..].iter().chain(&held) {
            let (lo, hi) = if a < b { (a, b) } else { (b, a) };
            if lo % 12 == hi % 12 {
                continue;
            }
            let f_low = target_hz(lo, target, transpose);
            let partial = coincident_partial(f_low, target_hz(hi, target, transpose), hi - lo);
            out.push(Pair { low: (lo, usize::from(lo % 12)), high: (hi, usize::from(hi % 12)), partial, partial_hz: f64::from(partial) * f_low });
        }
    }
    out
}

/// What `pot` cents on class `k` sounds against its target, read from the pot the calibration
/// proposed, through the pot's own gain where measured and applied, else the pot law in use
/// ([`pot_sounds`]).
fn pot_error(law: PotLaw, pot: f32, k: usize, target: &[f32; 12], correction: Option<&TuningCorrection>) -> f64 {
    pot_sounds(law, pot, k, correction) - f64::from(target[k])
}

/// The beat of every pair of the chord `keys` with these `pots`, and of each chord key with the
/// `fixed_keys` still sounding on the panel, predicted from the calibration, its measured pot
/// gains where the law applies them, and `law`, the panel's ([`pot_law::for_panel`]), for the rest. A pair's beat is its interval error in cents read at the
/// frequency where the two notes' partials meet, the lower note's partial `p` times its pitch as
/// the panel sounds it, `transpose` semitones from the key (SCALE and COARSE of the panel's patch).
///
/// What it leaves out ([`PREDICTION_LEAVES_OUT`]): each key's error after the calibration's
/// correction, which no run measures (calibrate_tuning reads the error before it and proposes the
/// pots that would remove it), the calibration's own reading error, and drift since it ran. It
/// counts only what the pots' grid and gains do to the targets. On the first synth run of "Thirty-Six
/// Strings" (2026-12-10) the measured worst beats of movement II, against this model at 8', were
/// above it in 58 of 60 chords, a median of 17 times it.
pub fn chord_beats(
    law: PotLaw,
    pots: &[f32; 12],
    target: &[f32; 12],
    correction: Option<&TuningCorrection>,
    keys: &[u8],
    fixed_keys: &[u8],
    transpose: f32,
) -> Vec<PairBeat> {
    chord_pairs(target, keys, fixed_keys, transpose)
        .iter()
        .map(|p| {
            let error = pot_error(law, pots[p.high.1], p.high.1, target, correction) - pot_error(law, pots[p.low.1], p.low.1, target, correction);
            PairBeat {
                low_key: p.low.0,
                high_key: p.high.0,
                partial: p.partial,
                partial_hz: p.partial_hz,
                error_cents: error,
                beat_hz: crate::beats::beat_hz(p.partial_hz, error),
            }
        })
        .collect()
}

/// The fastest beat of [`chord_beats`], Hz; 0 for a lone note.
pub fn worst_beat_hz(
    law: PotLaw,
    pots: &[f32; 12],
    target: &[f32; 12],
    correction: Option<&TuningCorrection>,
    keys: &[u8],
    fixed_keys: &[u8],
    transpose: f32,
) -> f64 {
    chord_beats(law, pots, target, correction, keys, fixed_keys, transpose).iter().map(|b| b.beat_hz).fold(0.0, f64::max)
}

/// What [`chord_beats`] and every `predicted_worst_beat_hz` built on it leave out, for results
/// and docs.
pub const PREDICTION_LEAVES_OUT: &str = "Predicted from the pots' grid, each pot's gain (measured or the shared law) and \
    the panel's footage only. It leaves out each key's error after the calibration's correction (never measured: \
    calibrate_tuning reads the error before it), the calibration's own reading error and drift since it ran, so it is a \
    floor, not an estimate: on 2026-12-10 movement II of Thirty-Six Strings measured above it in 58 of 60 chords, a \
    median of 17 times it. Measure the take to know the beats.";

/// Puts the pots of one chord on `grid` together. The criterion is a beat in Hz, and rounding each
/// pot on its own can leave two neighbours rounded in opposite directions, an interval a whole
/// step off. Each pot of the chord's classes (the classes of `keys`) may take its nearest step or
/// the one either side. The choice minimises the fastest beat among the chord's pairs and the
/// pairs of a chord key with a `fixed_keys` note still sounding on the panel, then the sum of
/// those beats, both predicted by [`chord_beats`]; then each class's own error from its target,
/// then the distance from the pots asked for. Classes of `fixed_keys` keep their pots. Pots
/// outside the chord are returned on the grid unchanged. Past `SNAP_MAX_CLASSES` classes each pot
/// is rounded on its own.
///
/// Under a table ([`pot_law::PotLaw::Table`]) a pot inside it chooses among levels, not grid
/// steps: the level holding it and the one either side, each at the middle of its run of 10-bit
/// values ([`PotLaw::choices`]), which only `PotGrid::TenBit` sends as it stands (the server
/// refuses a table on the 7-bit grid, `pot_law::refuse_cc_pots`). A pot past the table's ends
/// uses the grid.
pub fn snap_chord(
    law: PotLaw,
    pots: &[f32; 12],
    target: &[f32; 12],
    correction: Option<&TuningCorrection>,
    keys: &[u8],
    fixed_keys: &[u8],
    grid: PotGrid,
) -> [f32; 12] {
    let nearest = |k: usize, c: f32| match law.choices(k, f64::from(c)) {
        Some(levels) => {
            let held = law.sounds(k, f64::from(c)).value;
            let mid = levels.iter().copied().find(|&s| law.sounds(k, s).value == held).unwrap_or(levels[0]);
            mid as f32
        }
        None => grid.on_grid(c),
    };
    let mut out: [f32; 12] = std::array::from_fn(|k| nearest(k, pots[k]));
    let fixed: Vec<usize> = fixed_keys.iter().map(|&k| usize::from(k % 12)).collect();
    let mut free: Vec<usize> = keys.iter().map(|&k| usize::from(k % 12)).filter(|c| !fixed.contains(c)).collect();
    free.sort_unstable();
    free.dedup();
    if free.is_empty() || free.len() > SNAP_MAX_CLASSES {
        return out;
    }
    // A panel's footage scales every pair's beat by one factor, so the choice is the same at any:
    // the pairs are read at the key.
    let pairs = chord_pairs(target, keys, fixed_keys, 0.0);
    let choices: Vec<Vec<f32>> = free
        .iter()
        .map(|&k| match law.choices(k, f64::from(pots[k])) {
            Some(levels) => levels.into_iter().map(|s| s as f32).collect(),
            None => {
                let step = grid.step(pots[k]);
                let mut c: Vec<f32> = [step.saturating_sub(1), step, step.saturating_add(1).min(grid.top())].iter().map(|&s| grid.cents(s)).collect();
                c.dedup();
                c
            }
        })
        .collect();
    let mut pick = vec![0usize; free.len()];
    // (fastest beat, sum of beats, sum of squared own errors, distance from the pots asked for).
    type Cost = (f64, f64, f64, f64);
    let mut best: Option<(Cost, Vec<usize>)> = None;
    let mut trial = out;
    loop {
        for ((&k, &i), c) in free.iter().zip(&pick).zip(&choices) {
            trial[k] = c[i];
        }
        let errors: [f64; 12] = std::array::from_fn(|k| pot_error(law, trial[k], k, target, correction));
        let (mut worst, mut sum) = (0.0f64, 0.0f64);
        for p in &pairs {
            let beat = crate::beats::beat_hz(p.partial_hz, errors[p.high.1] - errors[p.low.1]);
            worst = worst.max(beat);
            sum += beat;
        }
        let own: f64 = free.iter().map(|&k| errors[k] * errors[k]).sum();
        let drift: f64 = free.iter().map(|&k| f64::from((trial[k] - pots[k]).abs())).sum();
        let cost = (worst, sum, own, drift);
        if best.as_ref().is_none_or(|(b, _)| cost.partial_cmp(b) == Some(std::cmp::Ordering::Less)) {
            best = Some((cost, pick.clone()));
        }
        let mut d = 0;
        while d < pick.len() {
            pick[d] += 1;
            if pick[d] < choices[d].len() {
                break;
            }
            pick[d] = 0;
            d += 1;
        }
        if d == pick.len() {
            break;
        }
    }
    if let Some((_, pick)) = best {
        for ((&k, &i), c) in free.iter().zip(&pick).zip(&choices) {
            out[k] = c[i];
        }
    }
    out
}

/// Lowest key, the root, and highest key of the PS-3010 keyboard as the workstation plays it.
pub const SPECTRUM_KEYS: (u8, u8) = (48, 96);

/// One partial of `play_spectrum`: the key that plays it and the offset its pitch class needs.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct SpectrumKey {
    pub partial: u32,
    pub key: u8,
    /// Partial minus the key's equal-tempered pitch, cents.
    pub cents: f64,
}

/// Keys that play `partials` of the series on `root_key`: partial n is the key nearest
/// 12 log2(n) semitones above the root. Partials whose key is past the keyboard are returned in
/// the second list.
pub fn spectrum_keys(root_key: u8, partials: &[u32]) -> (Vec<SpectrumKey>, Vec<u32>) {
    let mut keys = Vec::new();
    let mut off = Vec::new();
    for &n in partials {
        let (semitones, cents) = partial_interval(n);
        match u8::try_from(u32::from(root_key) + semitones) {
            // The lower bound is unreachable through play_spectrum, whose caller holds root_key
            // in SPECTRUM_KEYS, but the function's own contract is "keys on the keyboard", so it
            // enforces both ends and hands a partial below the keyboard to the off list too.
            Ok(key) if n >= 1 && key >= SPECTRUM_KEYS.0 && key <= SPECTRUM_KEYS.1 => keys.push(SpectrumKey { partial: n, key, cents }),
            _ => off.push(n),
        }
    }
    (keys, off)
}

/// Parse a note name such as `C`, `F#`, `Bb` or a number `0..=11`.
pub fn parse_root_note(s: &str) -> Option<u8> {
    let s = s.trim();
    if let Ok(n) = s.parse::<u8>() {
        return (n < 12).then_some(n);
    }
    let mut chars = s.chars();
    // Counted in i64: in i8, a letter and its accidentals summing past 127 overflowed and panicked.
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0i64,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let shift: i64 = chars
        .map(|c| match c {
            '#' | '♯' => 1,
            'b' | '♭' => -1,
            _ => 0,
        })
        .sum();
    Some((base + shift).rem_euclid(12) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The law these tests plan through: the shipped curve, whatever table the build holds, so
    /// the figures they pin stay the curve's.
    const LAW: PotLaw = PotLaw::Curve;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn all_bundled_scl_files_parse() {
        for text in [JUST_INTONATION_5LIMIT_SCL, PYTHAGOREAN_12_SCL, MEANTONE_QUARTER_COMMA_SCL] {
            let s = Scale::parse(text).unwrap();
            assert_eq!(s.cents.len(), 12);
            assert!((s.period() - 1200.0).abs() < 1e-9);
        }
    }

    #[test]
    fn just_fifth_is_plus_1_955_cents() {
        let s = Scale::parse(JUST_INTONATION_5LIMIT_SCL).unwrap();
        assert!((s.cents[6] - 701.955).abs() < 0.001);
        let off = s.temperament_offsets(0);
        assert!(approx(off[7], 1.955), "G = {}", off[7]);
        assert!(approx(off[4], -13.686), "E = {}", off[4]);
        assert_eq!(off[0], 0.0);
    }

    #[test]
    fn root_d_just_intonation_keeps_d_and_lowers_its_third() {
        let off = Temperament::JustIntonationMajor.offsets(parse_root_note("D").unwrap(), 0);
        assert_eq!(off[2], 0.0);
        assert!(approx(off[6], -13.686), "F# = {}", off[6]);
        assert!(approx(off[9], 1.955), "A = {}", off[9]);
    }

    #[test]
    fn standard_file_with_description() {
        let text = "! test.scl\n!\nA fifths scale\n 2\n!\n 3/2\n 2/1\n";
        let s = Scale::parse(text).unwrap();
        assert_eq!(s.description, "A fifths scale");
        assert_eq!(s.cents.len(), 2);
    }

    #[test]
    fn integer_pitch_is_a_ratio_and_cents_are_literal() {
        let s = Scale::parse("x\n3\n100.0\n3\n2\n").unwrap();
        assert!((s.cents[0] - 100.0).abs() < 1e-9);
        assert!((s.cents[1] - 1901.955).abs() < 0.001);
        assert!((s.cents[2] - 1200.0).abs() < 1e-9);
    }

    #[test]
    fn errors() {
        assert_eq!(Scale::parse(""), Err(ScalaError::Empty));
        assert!(matches!(Scale::parse("d\n3\n3/2\n"), Err(ScalaError::WrongCount { .. })));
        assert!(matches!(Scale::parse("d\n1\nabc\n"), Err(ScalaError::BadPitch(_))));
        assert_eq!(Scale::parse("d\n1\ninf\n"), Err(ScalaError::OutOfRange("inf".into())));
    }

    /// The octave fold lands where the two loops it replaced did, bit for bit, on the edges at 600
    /// and 1800 either way and on 20,000 seeded values within a million cents. Seen failing with
    /// the fold written as the plain wrap `(off + 600).rem_euclid(1200) - 600` for every value:
    /// +600 came out as -600, which the clamp turns from +100 to -100. A first `rem_euclid` form
    /// that kept the half-open ends also failed: 600.0000001 landed one bit off, where adding 1200
    /// to a tiny remainder rounds.
    #[test]
    fn the_octave_fold_matches_the_loops_it_replaced() {
        fn loops(mut off: f64) -> f64 {
            while off > 600.0 {
                off -= 1200.0;
            }
            while off < -600.0 {
                off += 1200.0;
            }
            off
        }
        let mut values = vec![600.0, -600.0, 1800.0, -1800.0, 600.000_000_1, -600.000_000_1, 0.0, -0.0, 1200.0, -1200.0, 999_999.5];
        let mut state = 0x5CA1_AF01u32;
        for _ in 0..20_000 {
            let r = f64::from(xorshift32(&mut state)) / f64::from(u32::MAX);
            values.push((r * 2.0 - 1.0) * 1e6);
        }
        for v in values {
            assert_eq!(fold_to_half_octave(v).to_bits(), loops(v).to_bits(), "{v} folds to {}, the loops to {}", fold_to_half_octave(v), loops(v));
        }
    }

    #[test]
    fn pythagorean_and_meantone_signatures() {
        let p = Temperament::Pythagorean.offsets(0, 0);
        assert!(approx(p[7], 1.955));
        assert!(approx(p[4], 7.820), "Pythagorean E = {}", p[4]);
        let m = Temperament::MeantoneQuarterComma.offsets(0, 0);
        assert!(approx(m[4], -13.686), "meantone E = {}", m[4]);
        assert!(approx(m[7], -3.422), "meantone G = {}", m[7]);
    }

    #[test]
    fn carlos_alpha_stays_in_pot_range() {
        let a = Temperament::WendyCarlosAlphaApproximation.offsets(0, 0);
        assert!(a.iter().all(|c| f64::from(c.abs()) <= TRIM_RANGE_CENTS));
        assert_eq!(a[0], 0.0);
    }

    #[test]
    fn drift_is_deterministic_bounded_and_differs_per_panel() {
        let t = Temperament::Vintage1977Drift { seed: 1977, max_cents: 3.0 };
        let a = t.offsets(0, 0);
        assert_eq!(a, t.offsets(0, 0));
        assert_ne!(a, t.offsets(0, 1));
        assert!(a.iter().all(|c| c.abs() <= 3.0));
    }

    #[test]
    fn the_overtone_series_lands_on_the_known_offsets() {
        let s = overtone_series(0);
        let at = |pc: usize| (s[pc].partial, (s[pc].cents * 10.0).round() / 10.0);
        assert_eq!(at(0), (1, 0.0));
        assert_eq!(at(7), (3, 2.0), "G is h3, +1.96");
        assert_eq!(at(4), (5, -13.7), "E is h5");
        assert_eq!(at(10), (7, -31.2), "Bb is h7");
        assert_eq!(at(2), (9, 3.9));
        assert_eq!(at(6), (11, -48.7), "F# is h11");
        assert_eq!(at(8), (13, 40.5), "G# is h13");
        assert_eq!(at(11), (15, -11.7));
        assert_eq!(at(1), (17, 5.0));
        assert_eq!(at(3), (19, -2.5));
        assert_eq!(at(5), (21, -29.2), "F is h21");
        assert_eq!(at(9), (27, 5.9), "A first appears at h27");
    }

    #[test]
    fn no_class_collision_through_h22_and_the_first_at_h23() {
        let class = |n: u32| (partial_interval(n).0 % 12, partial_interval(n).1);
        for a in 1..=22u32 {
            for b in 1..a {
                if class(a).0 == class(b).0 {
                    assert!((class(a).1 - class(b).1).abs() < 1e-9, "h{a} and h{b} share a class at different offsets");
                }
            }
        }
        let collides = (1..23u32).any(|b| class(b).0 == class(23).0 && (class(b).1 - class(23).1).abs() > 1.0);
        assert!(collides, "h23 lands on h11's class at another offset");
        assert_eq!(class(23).0, class(11).0);
    }

    #[test]
    fn the_series_moves_with_its_root() {
        let d = overtone_series(2);
        assert_eq!(d[2].partial, 1);
        assert_eq!(d[6].partial, 5, "F# is the major third over D");
        assert!((d[8].cents + 48.7).abs() < 0.05, "G# is h11 over D");
    }

    #[test]
    fn spectrum_keys_place_partials_1_to_16_on_the_keyboard() {
        let all: Vec<u32> = (1..=16).collect();
        let (keys, off) = spectrum_keys(48, &all);
        assert!(off.is_empty());
        let ks: Vec<u8> = keys.iter().map(|k| k.key).collect();
        assert_eq!(ks, [48, 60, 67, 72, 76, 79, 82, 84, 86, 88, 90, 91, 92, 94, 95, 96]);
        // Each partial's own offset is the one the series gives its pitch class.
        let s = overtone_series(0);
        for k in &keys {
            assert!((s[usize::from(k.key % 12)].cents - k.cents).abs() < 1e-9, "h{}", k.partial);
        }
        let (keys, off) = spectrum_keys(50, &[1, 14, 15, 0]);
        assert_eq!(keys.iter().map(|k| k.key).collect::<Vec<_>>(), [50, 96], "h14 of D3 is C7");
        assert_eq!(off, [15, 0], "h15 of D3 is past C7, and h0 is no partial");
    }

    #[test]
    fn pots_follow_the_pot_law_and_add_a_calibration() {
        let series = overtone_series(0).map(|o| o.cents as f32);
        let plain = plan_pots(LAW, &series, false, None);
        assert_eq!(plain.temperament_cents, series);
        assert!(plain.fine_cents.is_none());
        let law = plan_pots(LAW, &series, true, None);
        assert!((law.temperament_cents[6] + 55.0).abs() < 0.05, "F# -48.7 needs about -55.0 sent: {law:?}");
        assert!((law.temperament_cents[8] - 39.15).abs() < 0.05, "G# +40.5 needs about +39.2 sent: {law:?}");
        assert!(law.clamped.is_empty() && law.extrapolated.is_empty(), "{law:?}");
        let cal = TuningCorrection { fine_cents: 9.5, pot_cents: [-2.0; 12], ..Default::default() };
        let both = plan_pots(LAW, &series, true, Some(&cal));
        let cal_sounds = LAW.sounds(0, -2.0).value;
        for (k, s) in series.iter().enumerate() {
            let want = LAW.sent_for(k, f64::from(*s) + cal_sounds).knob as f32;
            assert!((both.temperament_cents[k] - want).abs() < 1e-4, "{k}: {} against {want}", both.temperament_cents[k]);
        }
        assert!((both.temperament_cents[6] + 57.4).abs() < 0.05, "F# with a -2 cent pot: {both:?}");
        assert_eq!(both.fine_cents, Some(9.5));
        let mut far = [0.0f32; 12];
        far[3] = -95.0;
        far[4] = 70.0;
        let p = plan_pots(LAW, &far, true, Some(&TuningCorrection::default()));
        assert_eq!((p.clamped.as_slice(), p.extrapolated.as_slice()), (["D#"].as_slice(), ["E"].as_slice()));
        assert_eq!(p.temperament_cents[3], -100.0);
    }

    /// The calibrated pot already sounds the panel's correction through the same law, so a
    /// target is added to what that pot sounds and the sum goes back through the law once.
    #[test]
    fn a_calibrated_pot_and_a_target_share_one_pass_through_the_law() {
        let mut target = [0.0f32; 12];
        target[6] = -50.0;
        let cal = TuningCorrection { pot_cents: [8.0; 12], ..Default::default() };
        let p = plan_pots(LAW, &target, true, Some(&cal));
        let want = LAW.sent_for(6, -50.0 + LAW.sounds(6, 8.0).value).knob;
        assert!((f64::from(p.temperament_cents[6]) - want).abs() < 1e-3, "{} against {want}", p.temperament_cents[6]);
        assert!((p.temperament_cents[0] - 8.0).abs() < 1e-3, "a class with no target keeps the calibrated pot: {p:?}");
    }

    /// The rotating JI check (2026-12-09) found that rounding each pot on its own left 8 of 24
    /// triad intervals over 0.5 Hz even with a perfect pot law. Every 5-limit major and minor
    /// triad, in every inversion and on every root, is snapped here and compared with rounding
    /// each pot alone: never worse, and better on some.
    #[test]
    fn a_chords_pots_are_rounded_together_for_its_intervals() {
        let law = |c: f32| LAW.sounds(0, f64::from(c)).value as f32;
        let ji = [0.0f32, 11.73, 3.91, 15.64, -13.69, -1.96, -9.78, 1.96, 13.69, -15.64, 17.6, -11.73];
        let cal = TuningCorrection { pot_cents: [-4.8, -2.8, -4.8, 4.3, -5.8, 6.3, 1.3, 6.3, -2.8, 5.3, -1.8, -0.8], ..Default::default() };
        let cents_worst = |pots: &[f32; 12], target: &[f32; 12], classes: &[usize]| -> f32 {
            let e: Vec<f32> = classes.iter().map(|&k| law(pots[k]) - law(cal.pot_cents[k]) - target[k]).collect();
            let mut worst = 0.0f32;
            for a in 0..e.len() {
                for b in a + 1..e.len() {
                    worst = worst.max((e[a] - e[b]).abs());
                }
            }
            worst
        };
        let (mut better, mut total) = (0, 0);
        for root in 0..12u8 {
            for shape in [[0u8, 4, 7], [0, 3, 7]] {
                let keys: Vec<u8> = shape.iter().map(|s| 60 + root + s).collect();
                let classes: Vec<usize> = keys.iter().map(|&k| usize::from(k % 12)).collect();
                let target: [f32; 12] = std::array::from_fn(|pc| ji[(pc + 12 - usize::from(root)) % 12]);
                let raw = plan_pots(LAW, &target, true, Some(&cal)).temperament_cents;
                let alone = raw.map(pot_on_grid);
                let together = snap_chord(LAW, &raw, &target, Some(&cal), &keys, &[], PotGrid::Cc);
                let a = worst_beat_hz(LAW, &alone, &target, Some(&cal), &keys, &[], 0.0);
                let t = worst_beat_hz(LAW, &together, &target, Some(&cal), &keys, &[], 0.0);
                assert!(t <= a + 1e-9, "root {root} {shape:?}: together {t} Hz against alone {a} Hz");
                let worst = cents_worst(&together, &target, &classes);
                assert!(worst < 1.7, "root {root} {shape:?}: an interval a step off ({worst})");
                for k in 0..12 {
                    assert_eq!(together[k], pot_on_grid(together[k]), "on the grid");
                    if !classes.contains(&k) {
                        assert_eq!(together[k], alone[k], "a class outside the chord is untouched");
                    }
                }
                total += 1;
                better += usize::from(t < a - 1e-3);
            }
        }
        assert!(better > 0, "{better} of {total} chords improved");
    }

    #[test]
    fn a_chords_pots_keep_a_sounding_class_and_tune_to_it() {
        let law = |c: f32| LAW.sounds(0, f64::from(c)).value as f32;
        let mut target = [0.0f32; 12];
        target[4] = -13.69;
        target[7] = 1.96;
        let mut pots = plan_pots(LAW, &target, true, None).temperament_cents;
        pots[0] = pot_on_grid(0.8);
        let out = snap_chord(LAW, &pots, &target, None, &[60, 64, 67], &[48], PotGrid::Cc);
        assert_eq!(out[0], pots[0], "the sounding C keeps its pot");
        let c = law(out[0]);
        for k in [4, 7] {
            let interval = law(out[k]) - c - target[k];
            assert!(interval.abs() <= 0.8, "class {k}: interval to the sounding C off by {interval}");
        }
    }

    /// The chord rule 46b08ff shipped, kept here to compare against: every pair's interval error
    /// in cents weighs the same, with a quarter weight on each class's own error.
    fn cents_pick(pots: &[f32; 12], target: &[f32; 12], cal: &TuningCorrection, classes: &[usize]) -> [f32; 12] {
        let law = |c: f32| LAW.sounds(0, f64::from(c)).value as f32;
        let error = |k: usize, pot: f32| law(pot) - law(cal.pot_cents[k]) - target[k];
        let mut out = pots.map(pot_on_grid);
        let choices: Vec<Vec<f32>> = classes
            .iter()
            .map(|&k| {
                let cc = crate::codec::bipolar_to_cc(pots[k], 100.0);
                [cc - 1, cc, cc + 1].iter().map(|&v| crate::codec::cc_to_bipolar(v, 100.0)).collect()
            })
            .collect();
        let mut best = (f32::INFINITY, [0usize; 3]);
        for pick in (0..27).map(|n| [n % 3, n / 3 % 3, n / 9]) {
            let e: Vec<f32> = (0..3).map(|i| error(classes[i], choices[i][pick[i]])).collect();
            let mut cost = 1e-4 * (0..3).map(|i| (choices[i][pick[i]] - pots[classes[i]]).abs()).sum::<f32>();
            for a in 0..3 {
                cost += 0.25 * e[a] * e[a];
                for b in a + 1..3 {
                    cost += (e[a] - e[b]).powi(2);
                }
            }
            if cost < best.0 {
                best = (cost, pick);
            }
        }
        for i in 0..3 {
            out[classes[i]] = choices[i][best.1[i]];
        }
        out
    }

    /// The calibration the 2026-12-10 JI recheck ran on was not saved, so this stands in for it:
    /// the proposals of the 2026-12-09 calibration (`reference/calibration/2026-12-09-after.json`),
    /// LEFT, CENTER and RIGHT.
    fn stand_in_calibration() -> [TuningCorrection; 3] {
        let json: serde_json::Value = serde_json::from_str(include_str!("../../../reference/calibration/2026-12-09-after.json")).unwrap();
        crate::profile::tunings_from_calibration(&json).map(|t| t.expect("all three panels calibrated").correction())
    }

    /// The JI recheck (reference/measured-response.md, 2026-12-10) failed with pairs over 0.5 Hz,
    /// and weighting each pair by its beat instead of its cents was found to lower F major in second
    /// inversion. Here, on the stand-in calibration, F major in second inversion (C4 F4 A4, rooted
    /// on C) and D minor (D4 F4 A4, rooted on D), each on every panel: the pick scored in Hz never
    /// leaves a faster worst beat than the cents pick, and lowers it on at least one panel per
    /// chord. Seen failing with snap_chord scoring cents.
    ///
    /// This shows the rounding rule only, on a model and a stand-in calibration; it does not show
    /// the recheck's failure fixed. The predicted fastest beats, cents pick then Hz pick, LEFT,
    /// CENTER, RIGHT: F major 0.681 to 0.657, 0.528 and 0.409 unchanged; D minor 0.664 to 0.533,
    /// 0.673 unchanged, 0.676 to 0.609. Four of the six stay over 0.5 Hz. Per-pot gains were the
    /// main error in 7 of 10 failing pairs (knowledge.rs), and only a recheck on the synth shows
    /// the criterion met.
    #[test]
    fn scoring_the_beat_in_hz_never_raises_the_chords_fastest_pair() {
        let cal = stand_in_calibration();
        let chords: [(&str, [u8; 3], u8); 2] = [("F major 2nd inversion", [60, 65, 69], 0), ("D minor", [62, 65, 69], 2)];
        let mut lowered = [false; 2];
        let mut seen = Vec::new();
        for (c, (name, keys, root)) in chords.iter().enumerate() {
            let target: [f32; 12] =
                std::array::from_fn(|pc| crate::adaptive::ji_offset_cents(crate::adaptive::JiLimit::Five, (pc + 12 - usize::from(*root)) % 12) as f32);
            let classes: Vec<usize> = keys.iter().map(|&k| usize::from(k % 12)).collect();
            for (p, cal) in cal.iter().enumerate() {
                let raw = plan_pots(LAW, &target, true, Some(cal)).temperament_cents;
                let by_cents = worst_beat_hz(LAW, &cents_pick(&raw, &target, cal, &classes), &target, Some(cal), keys, &[], 0.0);
                let by_hz = worst_beat_hz(LAW, &snap_chord(LAW, &raw, &target, Some(cal), keys, &[], PotGrid::Cc), &target, Some(cal), keys, &[], 0.0);
                seen.push(format!("{name} panel {}: cents {by_cents:.3} Hz, beats {by_hz:.3} Hz", p + 1));
                assert!(by_hz <= by_cents + 1e-9, "{seen:?}");
                lowered[c] |= by_hz < by_cents - 0.01;
            }
        }
        assert_eq!(lowered, [true, true], "{seen:?}");
    }

    /// Pair beats read as beats.rs reads them: a major third 5:4 beats at partial 5 of the lower
    /// note, a fifth at partial 3; a cent of error at 5 x 261.6 Hz is 0.756 Hz.
    #[test]
    fn a_pair_beats_at_its_coincident_partial() {
        let target = [0.0, 0.0, 0.0, 0.0, -13.686, 0.0, 0.0, 1.955, 0.0, 0.0, 0.0, 0.0];
        let mut pots = plan_pots(LAW, &target, true, None).temperament_cents;
        let beats = chord_beats(LAW, &pots, &target, None, &[60, 64, 67], &[], 0.0);
        assert_eq!(beats.iter().map(|b| (b.low_key, b.high_key, b.partial)).collect::<Vec<_>>(), [(60, 64, 5), (60, 67, 3), (64, 67, 6)]);
        assert!(beats.iter().all(|b| b.beat_hz < 1e-3), "{beats:?}");
        // Sharpen E by one cent of sound.
        pots[4] = LAW.sent_for(4, -12.686).knob as f32;
        let ce = chord_beats(LAW, &pots, &target, None, &[60, 64, 67], &[], 0.0)[0];
        let want = crate::beats::beat_hz(5.0 * 261.6256, 1.0);
        assert!((ce.beat_hz - want).abs() < 1e-3 && (want - 0.756).abs() < 1e-3, "{ce:?} against {want}");
        // At 8' the panel sounds an octave below its keys: the same cent beats at half the rate, and
        // two octaves down at a quarter (2026-12-10: the model read every key at 4').
        for (transpose, share) in [(-12.0, 0.5), (-24.0, 0.25), (12.0, 2.0)] {
            let low = chord_beats(LAW, &pots, &target, None, &[60, 64, 67], &[], transpose)[0];
            assert!((low.beat_hz - share * ce.beat_hz).abs() < 1e-9, "{transpose}: {low:?} against {ce:?}");
            assert!((low.partial_hz - share * ce.partial_hz).abs() < 1e-9 && low.partial == ce.partial, "{low:?}");
        }
        let at_8ft = worst_beat_hz(LAW, &pots, &target, None, &[60, 64, 67], &[], -12.0);
        assert!((at_8ft - 0.5 * worst_beat_hz(LAW, &pots, &target, None, &[60, 64, 67], &[], 0.0)).abs() < 1e-9);
        // A held class at another tuning is no just ratio: the pair falls back to the 5-limit table.
        let mut off = target;
        off[7] = 13.686;
        let fifth = chord_beats(LAW, &pots, &off, None, &[60, 67], &[], 0.0)[0];
        assert_eq!(fifth.partial, 3);
        assert_eq!(chord_beats(LAW, &pots, &target, None, &[48, 64], &[], 0.0)[0].partial, 5, "a major tenth, 5:2");
    }

    /// On the 10-bit grid the chord's pots land on 10-bit steps, and the fastest beat is no worse
    /// than on the 7-bit grid for any 5-limit triad on the stand-in calibration.
    #[test]
    fn the_ten_bit_grid_rounds_finer() {
        let cal = stand_in_calibration();
        let ji = [0.0f32, 11.73, 3.91, 15.64, -13.69, -1.96, -9.78, 1.96, 13.69, -15.64, 17.6, -11.73];
        let (mut finer, mut total) = (0, 0);
        for cal in &cal {
            for root in 0..12u8 {
                for shape in [[0u8, 4, 7], [0, 3, 7]] {
                    let keys: Vec<u8> = shape.iter().map(|s| 60 + root + s).collect();
                    let target: [f32; 12] = std::array::from_fn(|pc| ji[(pc + 12 - usize::from(root)) % 12]);
                    let raw = plan_pots(LAW, &target, true, Some(cal)).temperament_cents;
                    let seven = snap_chord(LAW, &raw, &target, Some(cal), &keys, &[], PotGrid::Cc);
                    let ten = snap_chord(LAW, &raw, &target, Some(cal), &keys, &[], PotGrid::TenBit);
                    assert!(ten.iter().all(|&c| PotGrid::TenBit.on_grid(c) == c), "{ten:?}");
                    let (a, b) = (worst_beat_hz(LAW, &seven, &target, Some(cal), &keys, &[], 0.0), worst_beat_hz(LAW, &ten, &target, Some(cal), &keys, &[], 0.0));
                    assert!(b <= a + 1e-9, "root {root} {shape:?}: 10-bit {b} Hz against 7-bit {a} Hz");
                    assert!(b < 0.2, "root {root} {shape:?}: {b} Hz on the 10-bit grid");
                    finer += usize::from(b < a - 1e-3);
                    total += 1;
                }
            }
        }
        assert!(finer > total / 2, "{finer} of {total}");
    }

    #[test]
    fn note_names() {
        assert_eq!(parse_root_note("C"), Some(0));
        assert_eq!(parse_root_note("f#"), Some(6));
        assert_eq!(parse_root_note("Bb"), Some(10));
        assert_eq!(parse_root_note("Cb"), Some(11));
        assert_eq!(parse_root_note("11"), Some(11));
        assert_eq!(parse_root_note("H"), None);
    }

    #[test]
    fn thirty_six_edo_folds_to_three_offset_keyboards() {
        let split = Scale::equal_division(36).split_across_panels(36).unwrap();
        assert_eq!(split.panels(), 3);
        assert!(split.clamped.is_empty());
        for (panel, want) in [(0, 0.0), (1, 33.333), (2, 66.667)] {
            assert!(split.offsets[panel].iter().all(|&c| approx(c, want)), "panel {panel}: {:?}", split.offsets[panel]);
        }
        // Degree 0 on key 60; consecutive keys are consecutive degrees.
        assert_eq!(split.route(60, 60), (0, 60));
        assert_eq!(split.route(60, 61), (1, 60));
        assert_eq!(split.route(60, 62), (2, 60));
        assert_eq!(split.route(60, 63), (0, 61));
        assert_eq!(split.route(60, 95), (2, 71), "degree 35, the last of the octave");
        assert_eq!(split.route(60, 96), (0, 72), "the octave");
        assert_eq!(split.route(60, 59), (2, 59), "one degree below the root: B at +66.7");
        assert_eq!(split.route(60, 0), (0, 40), "60 degrees down is two octaves down and 12 degrees up: E2");
        assert_eq!(split.route(0, 127), (1, 42), "three octaves and 19 degrees up");
    }

    #[test]
    fn a_split_scale_lands_each_degree_on_its_panel_and_pitch_class() {
        // A 36-note scale whose degree d is 33.33 d plus d/10 cents, so every degree differs.
        let cents: Vec<f64> = (1..=36).map(|d| if d == 36 { 1200.0 } else { 1200.0 * d as f64 / 36.0 + d as f64 / 10.0 }).collect();
        let scale = Scale { description: "uneven".into(), cents };
        let split = scale.split_across_panels(36).unwrap();
        let targets = split.targets(2);
        for key in 62u8..98 {
            let (panel, played) = split.route(62, key);
            let d = usize::from(key - 62);
            let pitch = if d == 0 { 0.0 } else { scale.cents[d - 1] };
            let sounding = f64::from(played - 62) * 100.0 + f64::from(targets[usize::from(panel)][usize::from(played % 12)]);
            assert!((sounding - pitch).abs() < 0.01, "degree {d}: sounds {sounding}, wants {pitch}");
        }
    }

    #[test]
    fn splits_that_do_not_fit_are_refused() {
        let twelve = Scale::parse(JUST_INTONATION_5LIMIT_SCL).unwrap();
        assert!(matches!(twelve.split_across_panels(36), Err(ScalaError::NotSplittable { asked: 36, found: 12, .. })));
        assert_eq!(twelve.split_across_panels(12).unwrap().offsets[0], twelve.temperament_offsets(0), "12 notes is one panel");
        assert!(Scale::equal_division(30).split_across_panels(30).is_err(), "30 does not fill whole panels");
        let mut stretched = Scale::equal_division(36);
        *stretched.cents.last_mut().unwrap() = 1210.0;
        assert!(stretched.split_across_panels(36).is_err(), "not an octave");
        let mut falling = Scale::equal_division(36);
        falling.cents.swap(3, 4);
        assert!(falling.split_across_panels(36).is_err());
        // Degree 1 at 105 cents plays on CENTER's root key, 105 cents above it.
        let mut wide = Scale::equal_division(24);
        wide.cents[0] = 105.0;
        wide.cents[1] = 110.0;
        assert_eq!(wide.split_across_panels(24).unwrap().clamped, vec![(1, 0)]);
    }

    #[test]
    fn degrees_rise_names_what_the_split_refuses() {
        // The same malformed file the split refuses must fail degrees_rise, so a caller without
        // an error to return (set_microtuning's ScalaScl mode) can refuse it at the same place.
        let twelve = Scale::parse(JUST_INTONATION_5LIMIT_SCL).unwrap();
        assert!(twelve.degrees_rise());
        let mut falling = Scale::equal_division(36);
        falling.cents.swap(3, 4);
        assert!(!falling.degrees_rise());
        let mut below = Scale::equal_division(12);
        below.cents[0] = -25.0;
        assert!(!below.degrees_rise(), "the first degree sits below 1/1");
        let mut at = Scale::equal_division(12);
        at.cents[2] = at.cents[1];
        assert!(!at.degrees_rise(), "two equal degrees do not rise");
    }

    /// A synthetic panel with the 2026-12-10 shape: every pot a staircase of 0.9555-cent levels,
    /// each with its own run width and phase (the sweeps put CENTER A 1 to 3 values off LEFT D),
    /// and the plant that sounds it: pot `k`'s levels at the 10-bit value the synth stores, plus
    /// the pot's own offset, which makes the calibrated pot `at[k]` sound 0.
    struct Staircases {
        law: PotLaw,
        at: [u16; 12],
    }

    impl Staircases {
        fn new() -> Self {
            let mut panel = crate::pot_law::PanelTable::uniform(crate::pot_law::Levels::staircase(300, 724, 4.88, 0.0));
            for k in 0..12 {
                panel = panel.with_pot(k, crate::pot_law::Levels::staircase(300, 724, 4.7 + 0.03 * k as f64, 0.37 * k as f64));
            }
            Self { law: PotLaw::Table(Box::leak(Box::new(panel))), at: [487, 498, 487, 534, 482, 544, 519, 544, 498, 539, 503, 508] }
        }

        fn sent(x: u16) -> f32 {
            crate::codec::ten_bit_to_bipolar(x, 100.0)
        }

        fn plant(&self, k: usize, pot: f32) -> f64 {
            self.law.sounds(k, f64::from(pot)).value - self.law.sounds(k, f64::from(Self::sent(self.at[k]))).value
        }

        /// A calibration to equal temperament at the pots `at`, with a gain read the old way, from
        /// the calibrated pot to 30 cents toward the centre.
        fn calibration(&self) -> TuningCorrection {
            let proposal: [f32; 12] = std::array::from_fn(|k| Self::sent(self.at[k]));
            let gain: [Option<f32>; 12] = std::array::from_fn(|k| {
                let a = proposal[k];
                let b = if a > 0.0 { a - 30.0 } else { a + 30.0 };
                Some(((self.plant(k, b) - self.plant(k, a)) / f64::from(b - a)) as f32)
            });
            TuningCorrection { pot_cents: proposal, pot_gain: gain, ..Default::default() }
        }
    }

    fn ji5() -> [f64; 12] {
        std::array::from_fn(|k| {
            let (n, d) = crate::adaptive::RATIOS_5_LIMIT[k];
            1200.0 * (f64::from(n) / f64::from(d)).log2() - 100.0 * k as f64
        })
    }

    /// The 2026-12-10 JI takes missed because each pot was planned on a straight line through its
    /// calibrated point, with a gain read about where the pot stood, while every pot is a
    /// staircase of its own. On a synthetic panel of that shape, calibrated to equal temperament,
    /// the straight line mispredicts what its own plan sounds by over 0.3 cents on some class.
    /// Planned through each pot's levels, each class lands within half a level of 5-limit JI, the
    /// most a staircase allows one pot alone. Seen failing with `pot_for` planning on the curve
    /// whatever law it was given: A# 0.558 cents off, past half a level.
    #[test]
    fn a_pots_own_levels_plan_what_a_straight_line_per_pot_misses() {
        let s = Staircases::new();
        let correction = s.calibration();
        for k in 0..12 {
            assert!(s.plant(k, correction.pot_cents[k]).abs() < 1e-12, "the calibrated pot sounds 0");
        }
        let ji = ji5();
        let line = (0..12)
            .map(|k| {
                let pot = PotGrid::TenBit.on_grid(pot_for(PotLaw::Curve, ji[k], k, Some(&correction)).0 as f32);
                (s.plant(k, pot) - pot_sounds(PotLaw::Curve, pot, k, Some(&correction))).abs()
            })
            .fold(0.0, f64::max);
        assert!(line > 0.3, "the straight line with a gain read where the pot stood mispredicts by {line:.3}");
        for (k, &want) in ji.iter().enumerate() {
            let pot = pot_for(s.law, want, k, Some(&correction)).0 as f32;
            let off = (s.plant(k, pot) - want).abs();
            assert!(off <= crate::pot_law::LEVEL_CENTS_MEASURED / 2.0 + 1e-9, "{k}: {off}");
        }
    }

    /// Under a table a chord's pots choose among levels: each pot the level nearest and one either
    /// side, sent at the middle of the level's run, the set with the slowest fastest pair in Hz.
    /// Rounded on their own to the nearest level, 7-limit half-diminished sevenths leave a faster
    /// pair (0.82 against 0.63 Hz on C); snapped, no chord does, and every pot sent is a level's
    /// middle value. Seen failing with snap_chord trying only the 10-bit grid steps either side
    /// of each level's middle, which stay inside the level: 0 of 48 chords improved.
    #[test]
    fn under_a_table_a_chords_pots_choose_among_levels() {
        let s = Staircases::new();
        let correction = s.calibration();
        let (mut better, mut total) = (0, 0);
        for root in 0..12u8 {
            for shape in [&[0u8, 4, 7][..], &[0, 3, 7], &[0, 4, 7, 10], &[0, 3, 6, 10]] {
                let keys: Vec<u8> = shape.iter().map(|x| 60 + root + x).collect();
                let target: [f32; 12] =
                    std::array::from_fn(|pc| crate::adaptive::ji_offset_cents(crate::adaptive::JiLimit::Seven, (pc + 12 - usize::from(root)) % 12) as f32);
                let raw = plan_pots(s.law, &target, true, Some(&correction)).temperament_cents;
                let snapped = snap_chord(s.law, &raw, &target, Some(&correction), &keys, &[], PotGrid::TenBit);
                for &key in &keys {
                    let k = usize::from(key % 12);
                    let x = crate::codec::bipolar_to_ten_bit(snapped[k], 100.0);
                    let PotLaw::Table(t) = s.law else { unreachable!() };
                    assert!(t.levels_of(k).levels().iter().any(|l| l.mid() == x), "root {root} {shape:?} class {k}: {x} is no level's middle");
                }
                let alone = worst_beat_hz(s.law, &raw, &target, Some(&correction), &keys, &[], 0.0);
                let together = worst_beat_hz(s.law, &snapped, &target, Some(&correction), &keys, &[], 0.0);
                assert!(together <= alone + 1e-9, "root {root} {shape:?}: {together} Hz against {alone} Hz alone");
                better += usize::from(together < alone - 1e-3);
                total += 1;
            }
        }
        assert!(better > 0, "{better} of {total} chords improved");
    }
}
