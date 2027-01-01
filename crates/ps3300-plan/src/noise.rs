//! The unvoiced part of a clip, fitted to two panels at once, one unvoiced stretch at a time.
//!
//! RIGHT plays a key cluster under noise on its pitch (six measured kinds), through its three
//! resonators at RESONANCE INT 1.0 or bypassed at INT 0: bursts and frication. CENTER holds the
//! next voiced stretch's own key early under noise on its pitch, through its resonators at
//! RESONANCE INT 1.0: aspiration on the formants the vowel will use. When the voice starts, the
//! noise switch turns off on the held key (measured: the switch acts within 10 ms and makes no
//! new attack).
//!
//! Each frame's target is its own sixth-octave band spectrum from 250 Hz up, smoothed over
//! neither bands nor frames, so a burst one frame long keeps its shape beside the aspiration
//! after it. The eight controls of every frame in a stretch (three band knobs and a level per
//! panel) are fitted together with a cost on how far a band moves in 10 ms, and CENTER's bands
//! are tied to where the voiced fit puts them in the voiced frame next to the stretch, so the
//! bands do not jump when the voice starts.
//!
//! A band the fit puts over the clip counts `over_w` times a band it leaves under. So the fit
//! would sooner leave a band short than fill one the clip keeps quiet.

use std::sync::OnceLock;

use crate::analysis::Class;
use crate::dsp;
use crate::laws::{self, BANDS, Bank, Laws, grid};
use crate::lsq::{self, Pattern, Problem, Status, Work};
use crate::table::{Table, runs};
use crate::{Error, GoOn};

/// One row of the fit, per frame: RIGHT's knobs 1 to 3, RIGHT's level, CENTER's knobs 1 to 3,
/// CENTER's level.
pub const CONTROLS: usize = 8;
/// How far under a frame's strongest band its target and the fit are floored, dB.
pub const FLOOR_DB: f64 = 30.0;
/// A band centred over this many Hz counts [`TOP_BANDS_WEIGHT`] of what any other band counts.
pub const TOP_BANDS_HZ: f64 = 9000.0;
pub const TOP_BANDS_WEIGHT: f64 = 0.7;

/// A step the solver takes as one unit: 0.05 of a knob, 3 dB of level.
const SCALE: [f64; CONTROLS] = [0.05, 0.05, 0.05, 3.0, 0.05, 0.05, 0.05, 3.0];

/// What a solve of a stretch's average spectrum costs, in frames of a solve of the stretch frame by frame.
/// It counts for the progress line alone.
const ON_AVERAGE: f64 = 0.3;

/// What the noise fit can be told.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Cost of moving a band, per octave it moves in 10 ms.
    pub mu: f64,
    /// Pull of CENTER's bands toward the voiced fit's beside the stretch, per octave apart.
    pub mu_anchor: f64,
    /// A band the fit puts over the clip counts this many times a band it leaves under.
    pub over_w: f64,
    /// Lowest and highest centre of a RIGHT band, Hz.
    pub r_lo: f64,
    pub r_hi: f64,
    /// Lowest and highest centre of a CENTER band, Hz.
    pub c_lo: f64,
    pub c_hi: f64,
    /// dB added to the error of a fit that uses both panels.
    pub layer_cost: f64,
    /// How many of the choices made on the average spectrum are fitted frame by frame.
    pub top: usize,
    /// The key CENTER holds under noise when no voiced stretch is beside the stretch.
    pub key_default: u8,
    /// The most frames a burst cut off the front of a stretch may have, 0 to never cut.
    pub split: usize,
    /// The share of the cost a cut must save before it is made.
    pub split_gain: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            mu: 2.0,
            mu_anchor: 2.0,
            over_w: 2.5,
            r_lo: 420.0,
            r_hi: 9000.0,
            c_lo: 300.0,
            c_hi: 6000.0,
            layer_cost: 0.25,
            top: 2,
            key_default: 55,
            split: 3,
            split_gain: 0.15,
        }
    }
}

/// How RIGHT's noise reaches the mixer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Through its resonators at RESONANCE INT 1.0.
    Bank,
    /// Past them, at INT 0.
    Flat,
}

/// Which panels a fit plays, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    /// RIGHT's noise kind as its place in the laws' sources, or None when RIGHT is silent.
    pub kind: Option<usize>,
    pub shape: Shape,
    pub use_center: bool,
}

/// One solve of a stretch fit, from where it started to where it ended. A stretch fit keeps them
/// all, in the order they ran, so it can be laid beside the reference solve by solve.
#[derive(Clone, Debug, PartialEq)]
pub struct Solved {
    pub choice: Choice,
    /// (frames, CONTROLS), one frame for a fit of the stretch's average spectrum.
    pub start: Table,
    /// (frames, CONTROLS)
    pub controls: Table,
    /// Half the summed squares it ended on, the cost of motion and the ties included.
    pub cost: f64,
    /// Weighted rms error in dB, of the bands alone.
    pub error: f64,
    /// Jacobians estimated.
    pub njev: usize,
    pub status: Status,
    pub work: Work,
}

/// One unvoiced stretch, or one piece of it, as fitted.
#[derive(Clone, Debug, PartialEq)]
pub struct StretchFit {
    /// (frames, CONTROLS)
    pub controls: Table,
    /// Weighted rms error in dB, with the cost of a second panel added.
    pub error: f64,
    /// RIGHT's noise kind as its place in the laws' sources, or None when RIGHT is silent.
    pub kind: Option<usize>,
    pub shape: Shape,
    pub use_center: bool,
    /// Every solve it took, the ones that lost included.
    pub solves: Vec<Solved>,
    pub work: Work,
}

/// The noise fit of a clip, one row a frame; nan, None, false or 0 where a panel makes no noise.
/// Knobs are as their 7-bit values will land. Levels are dB against the law's level at mixer
/// value 40.
#[derive(Clone, Debug, PartialEq)]
pub struct NoiseFit {
    /// (frames, 3), nan too where RIGHT is bypassed.
    pub right_knobs: Table,
    pub right_level_db: Vec<f64>,
    /// (frames, 3)
    pub center_knobs: Table,
    pub center_level_db: Vec<f64>,
    /// The key CENTER holds under noise.
    pub center_key: Vec<u8>,
    pub right_on: Vec<bool>,
    pub center_on: Vec<bool>,
    /// (frames, BANDS) what the laws predict of the noise, -200 where none.
    pub model_db: Table,
    pub right_model_db: Table,
    pub center_model_db: Table,
    /// (frames, BANDS) the clip's band levels.
    pub target_db: Table,
    pub error_db: Vec<f64>,
    /// RIGHT's noise kind, as its place in the laws' sources.
    pub kind: Vec<Option<usize>>,
    pub shape: Vec<Option<Shape>>,
    /// (first frame, end frame, where the stretch was cut) per stretch.
    pub splits: Vec<(usize, usize, Vec<usize>)>,
    /// The settings the fit ran with.
    pub settings: Settings,
    pub work: Work,
}

fn band_weight() -> &'static [f64; BANDS] {
    static WEIGHT: OnceLock<[f64; BANDS]> = OnceLock::new();
    WEIGHT.get_or_init(|| grid().map(|hz| if hz > TOP_BANDS_HZ { TOP_BANDS_WEIGHT } else { 1.0 }))
}

/// Three points across each band, where a bank's gain is read and averaged.
fn points_hz() -> &'static [f64; BANDS * 3] {
    static POINTS: OnceLock<[f64; BANDS * 3]> = OnceLock::new();
    POINTS.get_or_init(|| {
        let across = [-1.0f64, 0.0, 1.0].map(|step| 2f64.powf(step / 18.0));
        std::array::from_fn(|at| grid()[at / 3] * across[at % 3])
    })
}

/// Centres of a bank's three bands, Hz, at these knob positions.
pub fn band_hz(bank: &Bank, knobs: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|band| {
        let [c0, c1, c2] = bank.poly[band];
        10f64.powf(c0 + c1 * knobs[band] + c2 * (knobs[band] * knobs[band]))
    })
}

fn band_octaves(bank: &Bank, knobs: [f64; 3]) -> [f64; 3] {
    band_hz(bank, knobs).map(f64::log2)
}

/// Band-averaged power gain of a bank at RESONANCE INT 1.0 against the same panel at INT 0, dB.
///
/// RIGHT's bands are wider at the bottom: Q 3.4 at 405 Hz, 4.8 from 920 Hz up. CENTER's are 4.7.
pub fn bank_db(bank: &Bank, is_right: bool, knobs: [f64; 3], out: &mut [f64]) {
    let centre = band_hz(bank, knobs);
    let q = if is_right {
        centre.map(|hz| (3.4 + 1.4 * (hz / 405.0).ln() / (921.0f64 / 405.0).ln()).clamp(3.0, 4.8))
    } else {
        [4.7; 3]
    };
    let points = points_hz();
    let mut power = [0.0; 3];
    for band in 0..BANDS {
        for (place, slot) in power.iter_mut().enumerate() {
            let point = points[band * 3 + place];
            let (mut real, mut imaginary) = (0.0, 0.0);
            for resonator in 0..3 {
                // wet * (j w / q) / (1 - w^2 + j w / q), divided as numpy divides: by the larger
                // part of the divisor.
                let w = point / centre[resonator];
                let across = w * (1.0 / q[resonator]);
                let along = 1.0 - w * w;
                let over = bank.wet * across;
                let (re, im) = if along.abs() >= across.abs() {
                    let ratio = across / along;
                    let scale = 1.0 / (along + across * ratio);
                    (over * ratio * scale, over * scale)
                } else {
                    let ratio = along / across;
                    let scale = 1.0 / (across + along * ratio);
                    (over * scale, over * ratio * scale)
                };
                if resonator == 0 {
                    (real, imaginary) = (re, im);
                } else {
                    real += re;
                    imaginary += im;
                }
            }
            let size = (bank.dry + real).hypot(imaginary);
            *slot = size * size;
        }
        out[band] = 10.0 * ((power[0] + power[1] + power[2]) / 3.0 + 1e-12).log10();
    }
}

/// The panels a fit plays and what each one's source is.
#[derive(Clone, Copy)]
struct Voices<'a> {
    laws: &'a Laws,
    right_source: Option<&'a [f64]>,
    shape: Shape,
    center_source: Option<&'a [f64]>,
}

impl Voices<'_> {
    /// What the laws predict of one frame, dB by band: both panels together, RIGHT alone, CENTER
    /// alone. A panel that is left out reads -300.
    fn model(&self, controls: &[f64], both: &mut [f64], right: &mut [f64], center: &mut [f64]) {
        right[..BANDS].fill(-300.0);
        center[..BANDS].fill(-300.0);
        let mut bank = [0.0; BANDS];
        if let Some(source) = self.right_source {
            if self.shape == Shape::Bank {
                bank_db(&self.laws.right_bank, true, [controls[0], controls[1], controls[2]], &mut bank);
            }
            for band in 0..BANDS {
                right[band] = source[band] + controls[3] + bank[band];
            }
        }
        if let Some(source) = self.center_source {
            bank_db(&self.laws.center_bank, false, [controls[4], controls[5], controls[6]], &mut bank);
            for band in 0..BANDS {
                center[band] = source[band] + controls[7] + bank[band];
            }
        }
        for band in 0..BANDS {
            both[band] = 10.0 * (10f64.powf(right[band] / 10.0) + 10f64.powf(center[band] / 10.0) + 1e-30).log10();
        }
    }

    /// The model of every row of `controls`: (both, right, center), each (frames, BANDS).
    fn model_of(&self, controls: &Table) -> (Table, Table, Table) {
        let frames = controls.rows();
        let mut both = Table::filled(frames, BANDS, 0.0);
        let mut right = Table::filled(frames, BANDS, 0.0);
        let mut center = Table::filled(frames, BANDS, 0.0);
        for i in 0..frames {
            self.model(controls.row(i), both.row_mut(i), right.row_mut(i), center.row_mut(i));
        }
        (both, right, center)
    }
}

/// What the laws predict of fitted controls, dB by band: both panels together, RIGHT alone,
/// CENTER alone, each (frames, BANDS). A source of `None` leaves that panel out.
pub fn model(
    laws: &Laws,
    controls: &Table,
    right_source: Option<&[f64]>,
    shape: Shape,
    center_source: Option<&[f64]>,
) -> (Table, Table, Table) {
    Voices { laws, right_source, shape, center_source }.model_of(controls)
}

/// Power of each row of dB levels, summed over its bands.
fn row_power(levels: &[f64], scratch: &mut Vec<f64>) -> f64 {
    scratch.clear();
    scratch.extend(levels.iter().map(|db| 10f64.powf(db / 10.0)));
    dsp::sum(scratch)
}

/// The `count` band centres within `low` to `high` Hz that most need lifting, more than `apart`
/// octaves from each other, sorted. Short of that many, defaults fill in.
fn peaks(need_db: &[f64], low: f64, high: f64, apart: f64) -> [f64; 3] {
    let grid = grid();
    let mut out: Vec<f64> = Vec::with_capacity(3);
    let down: Vec<f64> = need_db.iter().map(|need| -need).collect();
    for band in dsp::argsort(&down) {
        let hz = grid[band];
        if low <= hz && hz <= high && out.iter().all(|other| (hz / other).log2().abs() > apart) {
            out.push(hz);
        }
        if out.len() == 3 {
            break;
        }
    }
    for hz in [700.0, 1800.0, 3000.0] {
        if out.len() < 3 && low <= hz && hz <= high {
            out.push(hz);
        }
    }
    while out.len() < 3 {
        out.push((low * high).sqrt());
    }
    out.sort_by(f64::total_cmp);
    [out[0], out[1], out[2]]
}

/// dB by which a model misses a floored target in one band, a band over the target counted
/// `over_w` times.
#[inline]
fn miss(model_db: f64, floor: f64, floored: f64, over_w: f64) -> f64 {
    let miss = model_db.max(floor) - floored;
    if miss > 0.0 { miss * over_w } else { miss }
}

/// A tie that holds CENTER's bands in one frame near the voiced fit's: (frame, knobs, weight).
type Tie = (usize, [f64; 3], f64);

/// One fit of some frames to their band levels.
struct Solve<'a> {
    voices: Voices<'a>,
    /// (frames, BANDS)
    target: &'a Table,
    low: &'a [f64; CONTROLS],
    high: &'a [f64; CONTROLS],
    /// (frames, BANDS)
    weight: &'a Table,
    motion_cost: f64,
    ties: &'a [Tie],
    over_w: f64,
    max_nfev: usize,
}

impl Solve<'_> {
    /// Fit from `start`: (frames, CONTROLS). Controls of a panel that is left out, and RIGHT's
    /// knobs when it is bypassed, stay as they start. `go_on` is asked before each round of the solver.
    fn run(&self, choice: Choice, start: &Table, go_on: &mut dyn FnMut() -> Result<(), Error>) -> Result<Solved, Error> {
        let frames = self.target.rows();
        let voices = &self.voices;
        let floor: Vec<f64> =
            (0..frames).map(|i| self.target.row(i).iter().copied().fold(f64::NEG_INFINITY, f64::max) - FLOOR_DB).collect();
        let floored: Vec<f64> =
            (0..frames).flat_map(|i| self.target.row(i).iter().map(move |level| (i, *level))).map(|(i, level)| level.max(floor[i])).collect();
        let right_moves = voices.right_source.is_some() && voices.shape == Shape::Bank;
        let center_moves = voices.center_source.is_some();
        let mut free_at: Vec<usize> = Vec::with_capacity(CONTROLS);
        if right_moves {
            free_at.extend([0, 1, 2]);
        }
        if voices.right_source.is_some() {
            free_at.push(3);
        }
        if center_moves {
            free_at.extend([4, 5, 6, 7]);
        }
        let unknowns = free_at.len();
        let ties: &[Tie] = if center_moves { self.ties } else { &[] };
        let tied_octaves: Vec<[f64; 3]> =
            ties.iter().map(|tie| band_octaves(&voices.laws.center_bank, tie.1)).collect();
        let moving = usize::from(right_moves) + usize::from(center_moves);
        let motion_rows = if frames > 1 { (frames - 1) * 3 * moving } else { 0 };
        let rows = frames * BANDS + motion_rows + 3 * ties.len();

        let unpack = |flat: &[f64], controls: &mut Table| {
            controls.data.copy_from_slice(&start.data);
            for i in 0..frames {
                for (at, &control) in free_at.iter().enumerate() {
                    controls.row_mut(i)[control] = flat[i * unknowns + at];
                }
            }
        };
        let mut controls = start.clone();
        let (mut both, mut right, mut center) = ([0.0; BANDS], [0.0; BANDS], [0.0; BANDS]);
        let mut octaves = vec![[[0.0; 3]; 2]; frames];
        let mut residuals = |flat: &[f64], out: &mut [f64]| {
            unpack(flat, &mut controls);
            for i in 0..frames {
                let row = controls.row(i);
                voices.model(row, &mut both, &mut right, &mut center);
                let weight = self.weight.row(i);
                for band in 0..BANDS {
                    out[i * BANDS + band] = miss(both[band], floor[i], floored[i * BANDS + band], self.over_w) * weight[band];
                }
                if right_moves {
                    octaves[i][0] = band_octaves(&voices.laws.right_bank, [row[0], row[1], row[2]]);
                }
                if center_moves {
                    octaves[i][1] = band_octaves(&voices.laws.center_bank, [row[4], row[5], row[6]]);
                }
            }
            let mut at = frames * BANDS;
            for (panel, moves) in [right_moves, center_moves].into_iter().enumerate() {
                if !moves {
                    continue;
                }
                for pair in octaves.windows(2) {
                    for (here, next) in pair[0][panel].iter().zip(&pair[1][panel]) {
                        out[at] = (next - here) * self.motion_cost;
                        at += 1;
                    }
                }
            }
            for (tie, held) in ties.iter().zip(&tied_octaves) {
                for band in 0..3 {
                    out[at] = (octaves[tie.0][1][band] - held[band]) * tie.2;
                    at += 1;
                }
            }
        };

        let mut from = Vec::with_capacity(frames * unknowns);
        let (mut lower, mut upper, mut scale) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..frames {
            for &control in &free_at {
                from.push(inside(start.row(i)[control], self.low[control], self.high[control]));
                lower.push(self.low[control]);
                upper.push(self.high[control]);
                scale.push(SCALE[control]);
            }
        }
        // With one or two unknowns the sparse solver has too little to work on.
        let pattern = (frames * unknowns > 2).then(|| {
            let mut depends = Vec::with_capacity(rows);
            for i in 0..frames {
                let own: Vec<usize> = (i * unknowns..(i + 1) * unknowns).collect();
                depends.extend(std::iter::repeat_n(own, BANDS));
            }
            let column = |control: usize| free_at.iter().position(|&free| free == control).unwrap_or(0);
            if frames > 1 {
                for (first, moves) in [(0, right_moves), (4, center_moves)] {
                    if !moves {
                        continue;
                    }
                    for i in 0..frames - 1 {
                        for band in 0..3 {
                            let at = column(first + band);
                            depends.push(vec![i * unknowns + at, (i + 1) * unknowns + at]);
                        }
                    }
                }
            }
            for tie in ties {
                for band in 0..3 {
                    depends.push(vec![tie.0 * unknowns + column(4 + band)]);
                }
            }
            Pattern::from_rows(frames * unknowns, &depends)
        });
        let problem = Problem {
            residuals: rows,
            lower: &lower,
            upper: &upper,
            scale: &scale,
            pattern: pattern.as_ref(),
            max_nfev: self.max_nfev,
        };
        let solved = match lsq::least_squares_while(&mut residuals, &from, &problem, &mut || go_on().is_ok()) {
            Err(lsq::Error::Stopped) => return Err(Error::Stopped),
            solved => solved.expect("a start inside its bounds"),
        };
        let mut work = Work::default();
        work.add(&solved);
        let mut fitted = start.clone();
        unpack(&solved.x, &mut fitted);
        let mut squares = Vec::with_capacity(frames * BANDS);
        let mut weights = Vec::with_capacity(frames * BANDS);
        for i in 0..frames {
            voices.model(fitted.row(i), &mut both, &mut right, &mut center);
            let weight = self.weight.row(i);
            for band in 0..BANDS {
                let missed = miss(both[band], floor[i], floored[i * BANDS + band], self.over_w) * weight[band];
                squares.push(missed * missed);
                weights.push(weight[band] * weight[band]);
            }
        }
        Ok(Solved {
            choice,
            start: start.clone(),
            controls: fitted,
            cost: solved.cost,
            error: (dsp::sum(&squares) / dsp::sum(&weights)).sqrt(),
            njev: solved.njev,
            status: solved.status,
            work,
        })
    }
}

/// How much each frame of a stretch counts, by its level: 1 within 10 dB of the stretch's
/// loudest frame, falling to 0.35 at 23 dB under it.
fn frame_weight(total_db: &[f64]) -> Vec<f64> {
    let top = total_db.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    total_db.iter().map(|total| ((total - (top - 30.0)) / 20.0).clamp(0.35, 1.0)).collect()
}

/// Each frame's level over all its bands, dB.
fn totals(target: &Table, scratch: &mut Vec<f64>) -> Vec<f64> {
    (0..target.rows()).map(|i| 10.0 * row_power(target.row(i), scratch).log10()).collect()
}

/// The measured source of each panel a fitted piece uses, None for a panel it leaves out.
fn sources_of<'a>(
    laws: &'a Laws,
    piece: &StretchFit,
    center_source: &'a [f64],
) -> (Option<&'a [f64]>, Option<&'a [f64]>) {
    (piece.kind.map(|kind| &laws.noise_sources[kind].1[..]), piece.use_center.then_some(center_source))
}

/// One yardstick for a stretch made in one piece or in several.
///
/// Each frame's own band levels, floored [`FLOOR_DB`] under its peak and weighted as the fit
/// weights them, against the model with each frame put at its own power. `pieces`: (first frame,
/// end frame, fit).
pub fn cost_of(laws: &Laws, target: &Table, pieces: &[(usize, usize, &StretchFit)], key: u8, cfg: &Settings) -> f64 {
    let mut scratch = Vec::new();
    let total = totals(target, &mut scratch);
    let frame_weights = frame_weight(&total);
    let band_weights = band_weight();
    let center_source = laws.center_noise_src(f64::from(key));
    let mut cost = 0.0;
    let mut squares = Vec::new();
    for &(a, b, piece) in pieces {
        let (right_source, center_source) = sources_of(laws, piece, &center_source);
        let (both, _, _) = model(laws, &piece.controls, right_source, piece.shape, center_source);
        squares.clear();
        for i in a..b {
            let row = both.row(i - a);
            let lift = total[i] - 10.0 * (row_power(row, &mut scratch) + 1e-20).log10();
            let peak = target.row(i).iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let floor = peak - FLOOR_DB;
            for band in 0..BANDS {
                let floored = target.row(i)[band].max(floor);
                let missed = miss(row[band] + lift, floor, floored, cfg.over_w) * (frame_weights[i] * band_weights[band]);
                squares.push(missed * missed);
            }
        }
        cost += dsp::sum(&squares);
    }
    let weights: Vec<f64> = frame_weights
        .iter()
        .flat_map(|frame| band_weights.iter().map(move |band| frame * band))
        .map(|weight| weight * weight)
        .collect();
    cost / dsp::sum(&weights)
}

/// What a stretch is fitted beside.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Beside {
    /// The key CENTER holds under noise, or None to leave CENTER out and fit RIGHT alone.
    pub key: Option<u8>,
    /// CENTER's knobs in the voiced frame just before the stretch.
    pub before: Option<[f64; 3]>,
    /// CENTER's knobs in the voiced frame just after the stretch.
    pub after: Option<[f64; 3]>,
    /// The most RIGHT's level may ask.
    pub right_top: f64,
    /// The most CENTER's level may ask.
    pub center_top: f64,
}

/// A control held a hair inside its bounds. As with `numpy.clip` the upper bound wins where the
/// two cross.
fn inside(control: f64, low: f64, high: f64) -> f64 {
    control.max(low + 1e-6).min(high - 1e-6)
}

/// The mean of some numbers, as `numpy.mean` takes it.
fn mean(values: &[f64]) -> f64 {
    dsp::sum(values) / values.len() as f64
}

/// What the solves of one stretch share: its frames, their average spectrum, what each band of
/// each frame counts, the bounds of the controls, and CENTER's noise on the key it holds.
///
/// [`fit_stretch`] takes its steps in order. Each step can also be taken alone, from a start that
/// another fit gave, to see where two fits part.
pub struct Stretch<'a> {
    laws: &'a Laws,
    cfg: &'a Settings,
    beside: &'a Beside,
    /// (frames, BANDS)
    target: &'a Table,
    /// Each frame's level over all its bands, dB.
    total: Vec<f64>,
    /// (frames, BANDS)
    weight: Table,
    /// (1, BANDS) the frames' mean spectrum, each frame counted by the square of its weight.
    average: Table,
    /// (1, BANDS)
    average_weight: Table,
    low: [f64; CONTROLS],
    high: [f64; CONTROLS],
    center_source: Option<Vec<f64>>,
}

impl<'a> Stretch<'a> {
    /// `target`: (frames, BANDS) the stretch's band levels.
    pub fn new(laws: &'a Laws, target: &'a Table, beside: &'a Beside, cfg: &'a Settings) -> Stretch<'a> {
        let frames = target.rows();
        let total = totals(target, &mut Vec::new());
        let frame_weights = frame_weight(&total);
        let band_weights = band_weight();
        let squared: Vec<f64> = frame_weights.iter().map(|weight| weight * weight).collect();
        let squared_sum = dsp::sum(&squared);
        let mut average = Table::filled(1, BANDS, 0.0);
        let mut weight = Table::filled(frames, BANDS, 0.0);
        for (band, band_weight) in band_weights.iter().enumerate() {
            let mut power = 0.0;
            for i in 0..frames {
                power += 10f64.powf(target.row(i)[band] / 10.0) * squared[i];
                weight.row_mut(i)[band] = frame_weights[i] * band_weight;
            }
            average.row_mut(0)[band] = 10.0 * (power / squared_sum + 1e-20).log10();
        }
        let bounds = |right_hz: f64, right_level: f64, center_hz: f64, center_level: f64| {
            let right = [0, 1, 2].map(|band| laws.right_bank.knob(band, right_hz));
            let center = [0, 1, 2].map(|band| laws.center_bank.knob(band, center_hz));
            [right[0], right[1], right[2], right_level, center[0], center[1], center[2], center_level]
        };
        Stretch {
            laws,
            cfg,
            beside,
            target,
            total,
            weight,
            average,
            average_weight: Table::from_data(BANDS, band_weights.to_vec()),
            low: bounds(cfg.r_lo, -90.0, cfg.c_lo, -90.0),
            high: bounds(cfg.r_hi, beside.right_top, cfg.c_hi, beside.center_top),
            center_source: beside.key.map(|key| laws.center_noise_src(f64::from(key))),
        }
    }

    fn voices(&self, choice: Choice) -> Voices<'_> {
        Voices {
            laws: self.laws,
            right_source: choice.kind.map(|kind| &self.laws.noise_sources[kind].1[..]),
            shape: choice.shape,
            center_source: if choice.use_center { self.center_source.as_deref() } else { None },
        }
    }

    /// One frame's controls, each held inside its bounds.
    fn hold_inside(&self, controls: &mut [f64]) {
        for (control, (low, high)) in controls.iter_mut().zip(self.low.iter().zip(&self.high)) {
            *control = inside(*control, *low, *high);
        }
    }

    /// Where the fit of the average spectrum starts: RIGHT's bands on the places that most need
    /// lifting, or RIGHT as `right_from` has it, and CENTER's on what RIGHT leaves over.
    pub fn start(&self, choice: Choice, right_from: Option<&[f64]>) -> Table {
        let (cfg, right_bank, center_bank) = (self.cfg, &self.laws.right_bank, &self.laws.center_bank);
        let voices = self.voices(choice);
        let average = self.average.row(0);
        let average_top = average.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let floored: Vec<f64> = average.iter().map(|level| level.max(average_top - FLOOR_DB)).collect();
        let anchor = self.beside.after.or(self.beside.before);
        let mut controls = [0.0; CONTROLS];
        controls[3] = -90.0;
        controls[7] = -90.0;
        for (band, hz) in [1500.0, 3000.0, 5500.0].into_iter().enumerate() {
            controls[band] = right_bank.knob(band, hz);
        }
        match anchor {
            Some(knobs) => controls[4..7].copy_from_slice(&knobs),
            None => {
                for (band, hz) in [700.0, 1800.0, 2800.0].into_iter().enumerate() {
                    controls[4 + band] = center_bank.knob(band, hz);
                }
            }
        }
        let mut left_over = average.to_vec();
        let mut bank = [0.0; BANDS];
        if let Some(source) = voices.right_source {
            if choice.shape == Shape::Bank {
                let need: Vec<f64> = (0..BANDS).map(|band| average[band] - source[band]).collect();
                let places = peaks(&need, cfg.r_lo * 1.2, cfg.r_hi * 0.95, 0.45);
                for band in 0..3 {
                    controls[band] = right_bank.knob(band, places[band]);
                }
                bank_db(right_bank, true, [controls[0], controls[1], controls[2]], &mut bank);
            }
            let short: Vec<f64> = (0..BANDS).map(|band| floored[band] - source[band] - bank[band]).collect();
            controls[3] = mean(&short);
            if let Some(from) = right_from {
                controls[..4].copy_from_slice(&from[..4]);
            }
            let right_alone = Voices { center_source: None, ..voices };
            let (mut both, mut right, mut center) = ([0.0; BANDS], [0.0; BANDS], [0.0; BANDS]);
            right_alone.model(&controls, &mut both, &mut right, &mut center);
            let least = 10f64.powf((average_top - 40.0) / 10.0);
            for band in 0..BANDS {
                let over = 10f64.powf(average[band] / 10.0) - 10f64.powf(both[band] / 10.0);
                left_over[band] = 10.0 * over.max(least).log10();
            }
        }
        if let Some(source) = voices.center_source {
            let mut places = peaks(&left_over, 800.0, (cfg.c_hi * 0.95).min(4800.0), 0.3);
            if let Some(knobs) = anchor {
                places = nearest_order(places, band_octaves(center_bank, knobs));
            }
            for band in 0..3 {
                controls[4 + band] = center_bank.knob(band, places[band]);
            }
            bank_db(center_bank, false, [controls[4], controls[5], controls[6]], &mut bank);
            let level = if choice.kind.is_some() {
                (0..BANDS).map(|band| left_over[band] - source[band] - bank[band]).fold(f64::NEG_INFINITY, f64::max) - 3.0
            } else {
                let short: Vec<f64> = (0..BANDS).map(|band| floored[band] - source[band] - bank[band]).collect();
                mean(&short)
            };
            controls[7] = level.max(-80.0).min(self.beside.center_top - 1.0);
        }
        self.hold_inside(&mut controls);
        Table::from_data(CONTROLS, controls.to_vec())
    }

    /// Fit one frame, the stretch's average spectrum, with no cost on motion and no ties.
    pub fn solve_average(&self, choice: Choice, start: &Table) -> Solved {
        Solve {
            voices: self.voices(choice),
            target: &self.average,
            low: &self.low,
            high: &self.high,
            weight: &self.average_weight,
            motion_cost: 0.0,
            ties: &[],
            over_w: self.cfg.over_w,
            max_nfev: if choice.use_center { 60 } else { 50 },
        }
        .run(choice, start, &mut || Ok(()))
        .expect("nobody stops it")
    }

    /// Where the fit of the frames starts: every frame as the average spectrum was fitted
    /// (`on_average`, one row of controls), each at its own power.
    pub fn start_by_frame(&self, choice: Choice, on_average: &[f64]) -> Table {
        let (mut both, mut right, mut center) = ([0.0; BANDS], [0.0; BANDS], [0.0; BANDS]);
        self.voices(choice).model(on_average, &mut both, &mut right, &mut center);
        let model_total = 10.0 * row_power(&both, &mut Vec::new()).log10();
        let mut start = Table::filled(self.target.rows(), CONTROLS, 0.0);
        for (i, total) in self.total.iter().enumerate() {
            let row = start.row_mut(i);
            row.copy_from_slice(on_average);
            let lift = total - model_total;
            row[3] += lift;
            row[7] += lift;
            self.hold_inside(row);
        }
        start
    }

    /// Fit every frame of the stretch together, with the cost on motion and CENTER's ties to the
    /// voice on either side. A long stretch takes a second or more, so `go_on` is asked on the way.
    pub fn solve_by_frame(
        &self,
        choice: Choice,
        start: &Table,
        go_on: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<Solved, Error> {
        let mut ties: Vec<Tie> = Vec::with_capacity(2);
        if choice.use_center {
            ties.extend(self.beside.before.map(|knobs| (0, knobs, self.cfg.mu_anchor)));
            ties.extend(self.beside.after.map(|knobs| (self.target.rows() - 1, knobs, self.cfg.mu_anchor)));
        }
        Solve {
            voices: self.voices(choice),
            target: self.target,
            low: &self.low,
            high: &self.high,
            weight: &self.weight,
            motion_cost: self.cfg.mu,
            ties: &ties,
            over_w: self.cfg.over_w,
            max_nfev: 70,
        }
        .run(choice, start, go_on)
    }
}

/// The order of three places, Hz, that puts each nearest a band's own octave, the first of equals.
fn nearest_order(places: [f64; 3], octaves: [f64; 3]) -> [f64; 3] {
    let mut nearest = (places, f64::INFINITY);
    for order in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
        let tried = order.map(|at| places[at]);
        let apart = (0..3).fold(0.0, |sum, band| sum + (tried[band].log2() - octaves[band]).abs());
        if apart < nearest.1 {
            nearest = (tried, apart);
        }
    }
    nearest.0
}

/// What [`fit_stretch`] costs for so many frames, in frames of one solve frame by frame.
fn cost_in_frames(laws: &Laws, frames: usize, with_center: bool, cfg: &Settings) -> f64 {
    let on_average = 2 * laws.noise_sources.len() + if with_center { 5 } else { 0 };
    ON_AVERAGE * on_average as f64 + (cfg.top * frames) as f64
}

/// Fit one unvoiced stretch, or one piece of one.
///
/// `target`: (frames, BANDS) the stretch's band levels. The kind, the shape and whether CENTER
/// joins in are chosen on the stretch's average spectrum first, and the best `top` choices are
/// then fitted frame by frame.
pub fn fit_stretch(
    laws: &Laws,
    target: &Table,
    beside: &Beside,
    cfg: &Settings,
    go_on: &mut GoOn<'_>,
) -> Result<StretchFit, Error> {
    go_on(0.0)?;
    let stretch = Stretch::new(laws, target, beside, cfg);
    let mut solves: Vec<Solved> = Vec::with_capacity(2 * laws.noise_sources.len() + 5 + cfg.top);
    for kind in 0..laws.noise_sources.len() {
        for shape in [Shape::Bank, Shape::Flat] {
            let choice = Choice { kind: Some(kind), shape, use_center: false };
            solves.push(stretch.solve_average(choice, &stretch.start(choice, None)));
        }
    }
    // Solves by their place in `solves`, the least error first and the first of equals before the
    // others.
    let mut right_alone: Vec<usize> = (0..solves.len()).collect();
    right_alone.sort_by(|&a, &b| solves[a].error.total_cmp(&solves[b].error));
    let mut choices: Vec<(f64, usize)> = right_alone.iter().take(3).map(|&at| (solves[at].error, at)).collect();
    if beside.key.is_some() {
        for &at in right_alone.iter().take(4) {
            let choice = Choice { use_center: true, ..solves[at].choice };
            let layered = stretch.solve_average(choice, &stretch.start(choice, Some(solves[at].controls.row(0))));
            choices.push((layered.error + cfg.layer_cost, solves.len()));
            solves.push(layered);
        }
        let choice = Choice { kind: None, shape: Shape::Bank, use_center: true };
        let alone = stretch.solve_average(choice, &stretch.start(choice, None));
        choices.push((alone.error, solves.len()));
        solves.push(alone);
    }
    choices.sort_by(|a, b| a.0.total_cmp(&b.0));
    let whole = cost_in_frames(laws, target.rows(), beside.key.is_some(), cfg);
    let mut done = ON_AVERAGE * solves.len() as f64 / whole;
    let mut best: Option<(f64, usize)> = None;
    for &(_, at) in choices.iter().take(cfg.top) {
        let choice = solves[at].choice;
        let start = stretch.start_by_frame(choice, solves[at].controls.row(0));
        let solved = stretch.solve_by_frame(choice, &start, &mut || go_on(done))?;
        done += target.rows() as f64 / whole;
        let error = solved.error + if choice.use_center && choice.kind.is_some() { cfg.layer_cost } else { 0.0 };
        if best.is_none_or(|(least, _)| error < least) {
            best = Some((error, solves.len()));
        }
        solves.push(solved);
    }
    let (error, at) = best.expect("one choice or more");
    let mut work = Work::default();
    solves.iter().for_each(|solved| work.merge(&solved.work));
    let Choice { kind, shape, use_center } = solves[at].choice;
    Ok(StretchFit { controls: solves[at].controls.clone(), error, kind, shape, use_center, solves, work })
}

/// The most a level may ask, dB against the law's level at mixer value 40: mixer value 90 under
/// the plan's common gain.
pub fn level_top(gain_db: f64) -> f64 {
    laws::vol_db(90.0) - laws::vol_db(laws::REF_CC) - gain_db
}

/// What the noise fit reads of the voiced fit: each frame's key (0 where no voice is fitted) and
/// CENTER's knobs there.
#[derive(Clone, Copy, Debug)]
pub struct Voice<'a> {
    pub keys: &'a [u8],
    /// (frames, 3), nan where no voice is fitted.
    pub center_knobs: &'a Table,
}

/// Fit every unvoiced stretch of a clip.
///
/// `target`: (frames, BANDS) the clip's band levels. `voice`: the voiced fit's keys and CENTER
/// knobs, or None. `gain_db`: the plan's common gain, which bounds what a mixer volume can give.
/// `tail`: how many frames RIGHT may run on into a voiced stretch.
#[allow(clippy::too_many_arguments)]
pub fn fit(
    laws: &Laws,
    target: &Table,
    classes: &[Class],
    voice: Option<Voice<'_>>,
    gain_db: f64,
    tail: usize,
    cfg: &Settings,
    go_on: &mut GoOn<'_>,
) -> Result<NoiseFit, Error> {
    let frames = classes.len();
    let top = level_top(gain_db);
    let mut out = NoiseFit {
        right_knobs: Table::filled(frames, 3, f64::NAN),
        right_level_db: vec![f64::NAN; frames],
        center_knobs: Table::filled(frames, 3, f64::NAN),
        center_level_db: vec![f64::NAN; frames],
        center_key: vec![0; frames],
        right_on: vec![false; frames],
        center_on: vec![false; frames],
        model_db: Table::filled(frames, BANDS, -200.0),
        right_model_db: Table::filled(frames, BANDS, -200.0),
        center_model_db: Table::filled(frames, BANDS, -200.0),
        target_db: target.clone(),
        error_db: vec![f64::NAN; frames],
        kind: vec![None; frames],
        shape: vec![None; frames],
        splits: Vec::new(),
        settings: cfg.clone(),
        work: Work::default(),
    };
    // CENTER's knobs in a voiced frame beside a stretch, or None when there is no such frame.
    let voiced_knobs = |frame: Option<usize>| -> Option<[f64; 3]> {
        let (voice, frame) = (voice?, frame.filter(|&frame| frame < frames)?);
        let knobs = voice.center_knobs.row(frame);
        (classes[frame] == Class::Voiced && knobs.iter().all(|knob| knob.is_finite())).then(|| [knobs[0], knobs[1], knobs[2]])
    };
    let unvoiced: Vec<bool> = classes.iter().map(|class| *class == Class::Unvoiced).collect();
    // The cuts tried on a stretch, each of which fits all its frames again.
    let cuts = |frames: usize| 1..=if frames >= 3 { cfg.split.min(frames - 2) } else { 0 };
    let cost = |frames: usize| cost_in_frames(laws, frames, true, cfg);
    let whole: f64 = runs(&unvoiced)
        .into_iter()
        .map(|(a, b)| cost(b - a) + cuts(b - a).map(|cut| cost(cut) + cost(b - a - cut)).sum::<f64>())
        .sum();
    let mut done = 0.0;
    let mut fit_piece = |target: &Table, beside: &Beside| {
        let own = cost(target.rows());
        let fitted = fit_stretch(laws, target, beside, cfg, &mut |share| go_on((done + share * own) / whole));
        done += own;
        fitted
    };
    let mut scratch = Vec::new();
    for (a, b) in runs(&unvoiced) {
        let after = voiced_knobs(Some(b));
        let before = voiced_knobs(a.checked_sub(1));
        let key = match (voice, after, before) {
            (Some(voice), Some(_), _) => voice.keys[b],
            (Some(voice), None, Some(_)) => voice.keys[a - 1],
            _ => cfg.key_default,
        };
        let stretch = target.slice(a, b);
        let beside = Beside { key: Some(key), before, after, right_top: top, center_top: top };
        let in_one = fit_piece(&stretch, &beside)?;
        out.work.merge(&in_one.work);
        let mut pieces: Vec<(usize, usize, StretchFit)> = vec![(0, b - a, in_one)];
        if !cuts(b - a).is_empty() {
            // A stop is two shapes, its burst and its aspiration. Cut the stretch in two where
            // that fits better by more than split_gain of the cost.
            let mut best = cost_of(laws, &stretch, &[(0, b - a, &pieces[0].2)], key, cfg) * (1.0 - cfg.split_gain);
            for cut in cuts(b - a) {
                let burst = fit_piece(&stretch.slice(0, cut), &Beside { after: None, ..beside })?;
                let rest = fit_piece(&stretch.slice(cut, b - a), &Beside { before: None, ..beside })?;
                out.work.merge(&burst.work);
                out.work.merge(&rest.work);
                let cost = cost_of(laws, &stretch, &[(0, cut, &burst), (cut, b - a, &rest)], key, cfg);
                if cost < best {
                    best = cost;
                    pieces = vec![(0, cut, burst), (cut, b - a, rest)];
                }
            }
        }
        out.splits.push((a, b, pieces.iter().skip(1).map(|piece| piece.0).collect()));
        let center_noise = laws.center_noise_src(f64::from(key));
        let mut last_right = [0.0; BANDS];
        for (piece_from, piece_to, piece) in &pieces {
            let (first, end) = (a + piece_from, a + piece_to);
            let mut controls = piece.controls.clone();
            // The knobs as their 7-bit values will land.
            for k in 0..controls.rows() {
                for j in [0, 1, 2, 4, 5, 6] {
                    let row = controls.row_mut(k);
                    row[j] = dsp::round_half_even(row[j] * 127.0) / 127.0;
                }
            }
            let (right_source, center_source) = sources_of(laws, piece, &center_noise);
            let voices = Voices { laws, right_source, shape: piece.shape, center_source };
            let (both, _, _) = voices.model_of(&controls);
            // Each frame is put at its own measured power, as far as the mixer can give it.
            for i in first..end {
                let k = i - first;
                let wanted = 10.0 * (row_power(target.row(i), &mut scratch) + 1e-20).log10();
                let lift = wanted - 10.0 * (row_power(both.row(k), &mut scratch) + 1e-20).log10();
                let row = controls.row_mut(k);
                if right_source.is_some() {
                    row[3] = (row[3] + lift).min(top);
                }
                if center_source.is_some() {
                    row[7] = (row[7] + lift).min(top);
                }
            }
            let (both, right, center) = voices.model_of(&controls);
            for i in first..end {
                let k = i - first;
                let row = controls.row(k);
                if right_source.is_some() {
                    if piece.shape == Shape::Bank {
                        out.right_knobs.row_mut(i).copy_from_slice(&row[0..3]);
                    } else {
                        out.right_knobs.row_mut(i).fill(f64::NAN);
                    }
                    out.right_level_db[i] = row[3];
                    out.kind[i] = piece.kind;
                    out.shape[i] = Some(piece.shape);
                    out.right_on[i] = true;
                    out.right_model_db.row_mut(i).copy_from_slice(right.row(k));
                }
                if center_source.is_some() {
                    out.center_knobs.row_mut(i).copy_from_slice(&row[4..7]);
                    out.center_level_db[i] = row[7];
                    out.center_on[i] = true;
                    out.center_key[i] = key;
                    out.center_model_db.row_mut(i).copy_from_slice(center.row(k));
                }
                out.model_db.row_mut(i).copy_from_slice(both.row(k));
                out.error_db[i] = piece.error;
            }
            last_right.copy_from_slice(right.row(right.rows() - 1));
        }
        let last = &pieces[pieces.len() - 1].2;
        if last.kind.is_some() && b - a >= 2 {
            // RIGHT runs on into the voice, falling 4 dB a frame: the voice starts while the
            // burst is still sounding.
            for j in 0..tail {
                let i = b + j;
                if !(i < frames && classes[i] == Class::Voiced) {
                    break;
                }
                let fall = 4.0 * (j + 1) as f64;
                let held: [f64; 3] = [out.right_knobs.row(b - 1)[0], out.right_knobs.row(b - 1)[1], out.right_knobs.row(b - 1)[2]];
                out.right_knobs.row_mut(i).copy_from_slice(&held);
                out.right_level_db[i] = out.right_level_db[b - 1] - fall;
                out.kind[i] = last.kind;
                out.shape[i] = Some(last.shape);
                out.right_on[i] = true;
                for (band, level) in last_right.iter().enumerate() {
                    out.right_model_db.row_mut(i)[band] = level - fall;
                    out.model_db.row_mut(i)[band] = level - fall;
                }
                out.error_db[i] = last.error;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laws() -> &'static Laws {
        Laws::measured()
    }

    #[test]
    fn a_bank_lifts_the_bands_its_resonators_sit_on() {
        let laws = laws();
        let knobs = [0, 1, 2].map(|band| laws.center_bank.knob(band, [700.0, 1800.0, 2800.0][band]));
        let mut gain = [0.0; BANDS];
        bank_db(&laws.center_bank, false, knobs, &mut gain);
        let at = |hz: f64| (0..BANDS).min_by(|&a, &b| (grid()[a] / hz).log2().abs().total_cmp(&(grid()[b] / hz).log2().abs())).unwrap();
        // On a resonator the bank reads near its wet gain over the dry path; between and far
        // from them it reads well under.
        assert!(gain[at(700.0)] > gain[at(1100.0)] + 3.0, "{gain:?}");
        assert!(gain[at(1800.0)] > gain[at(1100.0)] + 3.0);
        assert!(gain[at(2800.0)] > gain[at(8000.0)] + 6.0);
        // RIGHT's bands are wider at the bottom than CENTER's, so a low RIGHT band is lower and
        // broader at its top.
        let right_knobs = [0, 1, 2].map(|band| laws.right_bank.knob(band, [500.0, 1800.0, 2800.0][band]));
        let mut right_gain = [0.0; BANDS];
        bank_db(&laws.right_bank, true, right_knobs, &mut right_gain);
        assert!(right_gain[at(500.0)] > right_gain[at(1000.0)] + 3.0);
    }

    #[test]
    fn the_model_adds_the_panels_in_power() {
        let laws = laws();
        let source = &laws.noise_sources[0].1[..];
        let center_source = laws.center_noise_src(55.0);
        let controls = Table::from_data(CONTROLS, vec![0.3, 0.5, 0.7, -6.0, 0.4, 0.6, 0.8, -200.0]);
        let (both, right, center) = model(laws, &controls, Some(source), Shape::Flat, Some(&center_source));
        // Bypassed, RIGHT is its source at its level. CENTER 200 dB down adds nothing.
        for (band, level) in source.iter().enumerate() {
            assert!((right.row(0)[band] - (level - 6.0)).abs() < 1e-12);
            assert!((both.row(0)[band] - right.row(0)[band]).abs() < 1e-9);
            assert!(center.row(0)[band] < -150.0);
        }
        let (both, right, center) = model(laws, &controls, None, Shape::Bank, None);
        assert!(right.data.iter().chain(&center.data).all(|&level| level == -300.0));
        assert!(both.data.iter().all(|&level| level < -290.0));
    }

    #[test]
    fn peaks_are_the_bands_most_in_need_apart_from_each_other() {
        let mut need = [0.0; BANDS];
        // Bands 9, 10 and 20 need most. 9 and 10 are a sixth of an octave apart, so only the
        // stronger of the two is taken, and the third place goes to the next band far enough off.
        need[9] = 30.0;
        need[10] = 29.0;
        need[20] = 20.0;
        need[26] = 10.0;
        let places = peaks(&need, 300.0, 9000.0, 0.45);
        assert_eq!(places, [grid()[9], grid()[20], grid()[26]]);
        // 640 to 690 Hz holds no band and no default, so the middle of the range fills in.
        assert_eq!(peaks(&need, 640.0, 690.0, 0.45), [(640.0f64 * 690.0).sqrt(); 3]);
        // 600 to 650 Hz holds band 8 (630 Hz), which is taken though it needs nothing.
        let middle = (600.0f64 * 650.0).sqrt();
        assert_eq!(peaks(&need, 600.0, 650.0, 0.45), [middle, middle, grid()[8]]);
        // One band is in range (1782 Hz), then the default 1800 Hz, then the middle of the range.
        let places = peaks(&[0.0; BANDS], 1700.0, 1900.0, 5.0);
        assert_eq!(places, [grid()[17], (1700.0f64 * 1900.0).sqrt(), 1800.0]);
    }

    #[test]
    fn center_s_bands_take_the_places_nearest_to_where_the_voice_has_them() {
        let places = [1000.0, 2000.0, 4000.0];
        let near = |hz: [f64; 3]| nearest_order(places, hz.map(f64::log2));
        assert_eq!(near([900.0, 2100.0, 3900.0]), places);
        assert_eq!(near([3900.0, 900.0, 2100.0]), [4000.0, 1000.0, 2000.0]);
        assert_eq!(near([2100.0, 900.0, 3900.0]), [2000.0, 1000.0, 4000.0]);
        // Every order is as near to three bands on one spot under them all: the places stay as
        // they are.
        assert_eq!(near([1.0, 1.0, 1.0]), places);
    }

    #[test]
    fn a_band_over_the_target_counts_more_than_a_band_under() {
        assert_eq!(miss(-20.0, -50.0, -24.0, 2.5), 10.0);
        assert_eq!(miss(-28.0, -50.0, -24.0, 2.5), -4.0);
        // Under the floor a model reads the floor.
        assert_eq!(miss(-80.0, -50.0, -50.0, 2.5), 0.0);
    }

    #[test]
    fn a_frame_counts_by_its_level() {
        assert_eq!(frame_weight(&[-20.0, -30.0, -40.0, -43.0, -60.0]), vec![1.0, 1.0, 0.5, 0.35, 0.35]);
    }

    fn noise_like(laws: &Laws, kind: usize, level: f64, frames: usize) -> Table {
        let row: Vec<f64> = laws.noise_sources[kind].1.iter().map(|band| band + level).collect();
        Table::from_data(BANDS, row.repeat(frames))
    }

    #[test]
    fn a_stretch_that_is_one_of_the_sources_is_fitted_by_that_source_bypassed() {
        let laws = laws();
        let target = noise_like(laws, 4, -12.0, 3);
        let beside = Beside { key: None, before: None, after: None, right_top: 20.0, center_top: 20.0 };
        let fitted = fit_stretch(laws, &target, &beside, &Settings::default(), &mut |_| Ok(())).expect("a fit");
        assert_eq!((fitted.kind, fitted.shape, fitted.use_center), (Some(4), Shape::Flat, false));
        assert!(fitted.error < 0.01, "{}", fitted.error);
        for i in 0..3 {
            assert!((fitted.controls.row(i)[3] + 12.0).abs() < 0.01, "{:?}", fitted.controls.row(i));
        }
        // 12 fits of the average spectrum and 2 frame by frame, none with CENTER.
        assert_eq!(fitted.work.solves, 14);
    }

    #[test]
    fn a_stretch_is_cut_in_two_only_where_that_saves_enough() {
        let laws = laws();
        // One frame of one noise and three of another, each with a ripple no noise here has.
        let mut target = noise_like(laws, 3, -20.0, 4);
        target.row_mut(0).copy_from_slice(noise_like(laws, 0, -20.0, 1).row(0));
        for i in 0..4 {
            for (band, level) in target.row_mut(i).iter_mut().enumerate() {
                *level += if band % 2 == 0 { 4.0 } else { -4.0 };
            }
        }
        let cfg = Settings { split: 1, ..Settings::default() };
        let top = level_top(0.0);
        let beside = Beside { key: Some(cfg.key_default), before: None, after: None, right_top: top, center_top: top };
        let fitted = |from: usize, to: usize| {
            fit_stretch(laws, &target.slice(from, to), &beside, &cfg, &mut |_| Ok(())).expect("a fit")
        };
        let (whole, burst, rest) = (fitted(0, 4), fitted(0, 1), fitted(1, 4));
        let cost = |pieces: &[(usize, usize, &StretchFit)]| cost_of(laws, &target, pieces, cfg.key_default, &cfg);
        let saved = 1.0 - cost(&[(0, 1, &burst), (1, 4, &rest)]) / cost(&[(0, 4, &whole)]);
        assert!((0.05..0.9).contains(&saved), "{saved}");
        let cuts = |split_gain: f64| {
            let cfg = Settings { split_gain, ..cfg.clone() };
            fit(laws, &target, &[Class::Unvoiced; 4], None, 0.0, 0, &cfg, &mut |_| Ok(())).expect("a fit").splits
        };
        assert_eq!(cuts(saved - 0.01), [(0, 4, vec![1])]);
        assert_eq!(cuts(saved + 0.01), [(0, 4, vec![])]);
    }

    #[test]
    fn a_clip_so_quiet_that_a_level_has_little_room_is_still_fitted() {
        // The gain such a clip takes puts the highest level under the -80 dB CENTER starts over.
        let (laws, top) = (laws(), level_top(96.0));
        assert!(top < -80.0 && top > -90.0, "{top}");
        let target = noise_like(laws, 1, -100.0, 3);
        let beside = Beside { key: Some(55), before: None, after: None, right_top: top, center_top: top };
        let fitted = fit_stretch(laws, &target, &beside, &Settings::default(), &mut |_| Ok(())).expect("a fit");
        // 12 fits of the average spectrum, 4 more with CENTER under RIGHT, CENTER alone, and 2
        // frame by frame.
        assert_eq!(fitted.solves.len(), 19);
        for solved in &fitted.solves {
            for i in 0..solved.controls.rows() {
                assert!((-90.0..=top).contains(&solved.controls.row(i)[3]) && (-90.0..=top).contains(&solved.controls.row(i)[7]));
            }
        }
    }

    #[test]
    fn the_clip_fit_fills_the_unvoiced_frames_and_runs_right_on_into_the_voice() {
        let laws = laws();
        let frames = 8;
        let mut target = Table::filled(frames, BANDS, -120.0);
        let source = noise_like(laws, 2, -10.0, 3);
        for i in 2..5 {
            target.row_mut(i).copy_from_slice(source.row(i - 2));
        }
        use Class::{Silent, Unvoiced, Voiced};
        let classes = [Silent, Silent, Unvoiced, Unvoiced, Unvoiced, Voiced, Voiced, Silent];
        let keys = [0, 0, 0, 0, 0, 57, 57, 0];
        let mut center_knobs = Table::filled(frames, 3, f64::NAN);
        for i in 5..7 {
            center_knobs.row_mut(i).copy_from_slice(&[0.4, 0.6, 0.8]);
        }
        let cfg = Settings { split: 0, ..Settings::default() };
        let voice = Voice { keys: &keys, center_knobs: &center_knobs };
        let fitted = fit(laws, &target, &classes, Some(voice), -10.0, 1, &cfg, &mut |_| Ok(())).expect("a fit");
        assert_eq!(fitted.right_on, vec![false, false, true, true, true, true, false, false]);
        assert_eq!(fitted.splits, vec![(2, 5, vec![])]);
        assert_eq!(fitted.kind[2], Some(2));
        // The frame after the stretch is voiced, so RIGHT runs on one frame, 4 dB down, and the
        // held key is the voice's.
        assert_eq!(fitted.kind[5], fitted.kind[4]);
        assert!((fitted.right_level_db[5] - (fitted.right_level_db[4] - 4.0)).abs() < 1e-12);
        for band in 0..BANDS {
            assert!((fitted.right_model_db.row(5)[band] - (fitted.right_model_db.row(4)[band] - 4.0)).abs() < 1e-12);
        }
        if fitted.center_on[2] {
            assert_eq!(fitted.center_key[2], 57);
        }
        assert!(fitted.error_db[1].is_nan() && fitted.error_db[2] < 1.0, "{:?}", fitted.error_db);
        // No level asks more than mixer value 90 gives under the common gain.
        let top = level_top(-10.0);
        assert!(fitted.right_level_db.iter().filter(|level| level.is_finite()).all(|&level| level <= top));
    }
}
