//! The voiced part of a clip, fitted to two panels that hold one sawtooth key each.
//!
//! LEFT is the voice source and the first formant: its three resonators (each 9 dB over its dry
//! path at the RESONANCE INT the player keeps, which is never written), its low-pass corner and
//! its mixer level. CENTER is the upper formants: the same key and pitch, three resonators at
//! RESONANCE INT 1.0, its low-pass corner and its mixer level.
//!
//! Two fits share one model. [`fit_run`] fits every frame of a voiced stretch together, with a
//! cost on how far a resonator or a corner moves in 10 ms, so a band glides where a frame-by-frame
//! fit would jump across the spectrum. [`fit_frame`] fits one frame with that cost against the
//! frame before it only, which is all a live run can know.

mod chain;
mod frame;

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::laws::{self, Laws};
use crate::lsq::Work;
use crate::lsq::blocks::{Found, Limits, Solver};
use crate::table::Table;
use crate::{Error, GoOn};
use chain::Chain;
use frame::{Frame, Powers, Reading};

/// How many harmonics of a frame are read.
pub const HARMONICS: usize = 60;
/// The highest frequency the fit aims at.
pub const FIT_TOP_HZ: f64 = 5500.0;
/// One row of the fit, per frame: LEFT's knobs 1 to 3, CENTER's knobs 1 to 3, CENTER's level,
/// LEFT's level, log10 of CENTER's corner, log10 of LEFT's corner.
pub const CONTROLS: usize = 10;

/// Starting points a fit can be tried from.
const STARTS: usize = 4;
/// Trial points one solve may evaluate.
const MAX_NFEV: usize = 150;
/// A step the solver takes as one unit: 0.05 of a knob, 3 dB of level, 0.1 of a corner's log10.
const SCALE: [f64; CONTROLS] = [0.05, 0.05, 0.05, 0.05, 0.05, 0.05, 3.0, 3.0, 0.1, 0.1];

/// How far apart LEFT's bands start where a start puts two of them on one place, as part of the
/// knob's travel.
///
/// LEFT's bands follow one law, so two on the same place have the same slopes and would move as
/// one band for good. The reference estimates its slopes by differences, whose rounding pulls the
/// two apart. Slopes worked out exactly have no such noise: with no step here the development
/// clips cost 1.9 percent more. Measured 2026-12-30 from 1e-13 to 1e-3: a wider step finds up to
/// 0.4 percent less cost and lands further from the reference, a narrower one lands a little
/// nearer and costs 0.15 percent more.
const APART: f64 = 1e-11;

/// What the voiced fit can be told.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The target and the fit are floored this far under a frame's strongest harmonic, dB.
    pub floor_db: f64,
    /// Cost of moving a band, per octave it moves in 10 ms. Quiet frames pay down to a quarter.
    pub mu_band: f64,
    /// Cost of moving a low-pass corner, per octave it moves in 10 ms.
    pub mu_corner: f64,
    /// Pitch periods in the window a frame's harmonics are read from.
    pub periods: f64,
    /// How many of the four starting points are fitted, the best one kept.
    pub starts: usize,
    /// Lowest and highest centre of a LEFT band, Hz.
    pub left_lo: f64,
    pub left_hi: f64,
    /// Lowest and highest centre of a CENTER band, Hz.
    pub center_lo: f64,
    pub center_hi: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            floor_db: 50.0,
            mu_band: 10.0,
            mu_corner: 5.0,
            periods: 4.0,
            starts: 4,
            left_lo: 150.0,
            left_hi: 9000.0,
            center_lo: 250.0,
            center_hi: 4800.0,
        }
    }
}

/// Complex gain of one resonator at `freq`, as (real, imaginary).
///
/// The division is taken the way numpy takes a complex one, by the larger part of the divisor.
#[inline]
fn band_pass(freq: f64, centre: f64, q: f64) -> (f64, f64) {
    let w = freq / centre;
    let across = w * (1.0 / q);
    let along = 1.0 - w * w;
    if along.abs() >= across.abs() {
        let ratio = across / along;
        let scale = 1.0 / (along + across * ratio);
        (across * ratio * scale, across * scale)
    } else {
        let ratio = along / across;
        let scale = 1.0 / (across + along * ratio);
        (across * scale, across * ratio * scale)
    }
}

/// LEFT's three bands at the player's RESONANCE INT, dB against LEFT's dry path.
pub fn left_db(laws: &Laws, freq: f64, knobs: [f64; 3]) -> f64 {
    let bank = &laws.left_bank;
    let centres = knobs.map(|knob| bank.hz(knob));
    let qs = centres.map(|centre| bank.q(centre));
    left_db_at(bank.ratio, freq, &centres, &qs)
}

#[inline]
fn left_db_at(ratio: f64, freq: f64, centres: &[f64; 3], qs: &[f64; 3]) -> f64 {
    let (mut real, mut imaginary) = (1.0, 0.0);
    for band in 0..3 {
        let (re, im) = band_pass(freq, centres[band], qs[band]);
        real += ratio * re;
        imaginary += ratio * im;
    }
    20.0 * (real.hypot(imaginary) + 1e-9).log10()
}

/// CENTER's three bands at RESONANCE INT 1.0, dB against CENTER at INT 0.
pub fn center_db(laws: &Laws, freq: f64, knobs: [f64; 3]) -> f64 {
    let bank = &laws.center_bank;
    let centres = [bank.hz(0, knobs[0]), bank.hz(1, knobs[1]), bank.hz(2, knobs[2])];
    center_db_at(bank.dry, bank.wet, freq, &centres)
}

/// Q of a CENTER or RIGHT band at RESONANCE INT 1.0.
const BANK_Q: f64 = 4.7;

#[inline]
fn center_db_at(dry: f64, wet: f64, freq: f64, centres: &[f64; 3]) -> f64 {
    let (mut real, mut imaginary) = (dry, 0.0);
    for centre in centres {
        let (re, im) = band_pass(freq, *centre, BANK_Q);
        real += wet * re;
        imaginary += wet * im;
    }
    20.0 * (real.hypot(imaginary) + 1e-9).log10()
}

/// A sawtooth key's partial on CENTER at INT 0, low-pass open, mixer value 40 (dBFS).
pub fn source_db(laws: &Laws, freq: f64, harmonic: usize) -> f64 {
    laws::interp(freq.ln(), &laws.saw_log_hz, &laws.saw_path_db) - 20.0 * (harmonic as f64).log10()
}

/// What the laws predict of each panel for one partial, dB: (CENTER, LEFT).
pub fn partial(laws: &Laws, controls: &[f64], freq: f64, harmonic: usize) -> (f64, f64) {
    let source = source_db(laws, freq, harmonic);
    let left = source
        + laws::LEFT_DRY_DB
        + left_db(laws, freq, [controls[0], controls[1], controls[2]])
        + laws::lp_db(freq, 10f64.powf(controls[9]))
        + controls[7];
    let center = source
        + center_db(laws, freq, [controls[3], controls[4], controls[5]])
        + laws::lp_db(freq, 10f64.powf(controls[8]))
        + controls[6];
    (center, left)
}

/// A formant track with its gaps drawn straight across and held within `low` to `high`; a track
/// with nothing in it becomes `default` throughout.
fn filled(track: &[f64], low: f64, high: f64, default: f64) -> Vec<f64> {
    let known: Vec<usize> = (0..track.len()).filter(|&i| track[i].is_finite()).collect();
    if known.is_empty() {
        return vec![default; track.len()];
    }
    let at: Vec<f64> = known.iter().map(|&i| i as f64).collect();
    let values: Vec<f64> = known.iter().map(|&i| track[i]).collect();
    (0..track.len()).map(|i| laws::interp(i as f64, &at, &values).clamp(low, high)).collect()
}

/// How many harmonics a fit reads when its lowest pitch is `f0_min`.
fn harmonic_count(f0_min: f64) -> usize {
    (FIT_TOP_HZ / f0_min).floor().min(HARMONICS as f64) as usize
}

/// The bounds of one frame's controls, as (low, high).
fn bounds(laws: &Laws, f0: f64, cfg: &Settings) -> ([f64; CONTROLS], [f64; CONTROLS]) {
    let left_low = laws.left_bank.knob(cfg.left_lo);
    let left_high = laws.left_bank.knob(cfg.left_hi);
    let center_low: [f64; 3] = std::array::from_fn(|band| laws.center_bank.knob(band, cfg.center_lo));
    let center_high: [f64; 3] = std::array::from_fn(|band| laws.center_bank.knob(band, cfg.center_hi));
    // LEFT's corner never comes under 1.15 times the pitch, so the fundamental always passes.
    let left_corner_low = (1.15 * f0).max(180.0).log10();
    (
        [
            left_low,
            left_low,
            left_low,
            center_low[0],
            center_low[1],
            center_low[2],
            -90.0,
            -90.0,
            700f64.log10(),
            left_corner_low,
        ],
        [
            left_high,
            left_high,
            left_high,
            center_high[0],
            center_high[1],
            center_high[2],
            60.0,
            60.0,
            6000f64.log10(),
            3000f64.log10(),
        ],
    )
}

/// One of four places to start a frame from: how many of LEFT's bands sit on the first formant,
/// and where CENTER's three go.
fn start(
    laws: &Laws,
    kind: usize,
    frame: &Frame,
    formants: [f64; 3],
    low: &[f64; CONTROLS],
    high: &[f64; CONTROLS],
    cfg: &Settings,
) -> [f64; CONTROLS] {
    let [f1, f2, f3] = formants;
    let on_f1 = laws.left_bank.knob(f1);
    let parked = laws.left_bank.knob(7000.0);
    let over_f3 = (f3 * 1.22).clamp(3300.0, 4500.0);
    let left_on_f1 = [1, 2, 3, 1][kind];
    // The last start puts a CENTER band under the valley, where it cancels the skirts that fill it.
    let center_at = [[f2, f3, over_f3], [f2, f3, over_f3], [f2 * 0.94, f2 * 1.08, f3], [f1, f2, f3]][kind];
    let mut controls = [0.0; CONTROLS];
    controls[0] = on_f1;
    controls[1] = if left_on_f1 >= 2 { on_f1 } else { parked };
    controls[2] = if left_on_f1 >= 3 { on_f1 } else { parked };
    for band in 0..3 {
        let hz = center_at[band].clamp(cfg.center_lo * 1.02, cfg.center_hi * 0.98);
        controls[3 + band] = laws.center_bank.knob(band, hz);
    }
    controls[8] = 4000f64.log10();
    controls[9] = (1.5 * f1).clamp(500.0, 2500.0).log10().max(low[9] + 0.01);
    let (mut center, mut left) = ([0.0; HARMONICS], [0.0; HARMONICS]);
    frame.panels(laws, &controls, &mut center, &mut left);
    // Each level starts 2 dB under the most its panel's part of the target asks.
    let (mut left_gap, mut center_gap) = (-1e9_f64, -1e9_f64);
    for k in 0..frame.count() {
        let hz = frame.hz(k);
        if !frame.have[k] {
            continue;
        }
        if hz < 1.25 * f1 {
            left_gap = left_gap.max(frame.target[k] - left[k]);
        }
        if hz > 0.8 * f2 && hz < 4000.0 {
            center_gap = center_gap.max(frame.target[k] - center[k]);
        }
    }
    controls[7] = if left_gap > -1e8 { left_gap - 2.0 } else { -40.0 };
    controls[6] = if center_gap > -1e8 { center_gap - 2.0 } else { -40.0 };
    for j in 0..CONTROLS {
        controls[j] = controls[j].clamp(low[j] + 1e-6, high[j] - 1e-6);
    }
    // Last, so that two bands held at one bound come apart too.
    controls[1] += APART;
    controls[2] += 2.0 * APART;
    controls
}

/// A voiced stretch as fitted.
#[derive(Clone, Debug)]
pub struct RunFit {
    /// (frames, CONTROLS)
    pub controls: Table,
    /// Weighted rms error of each frame, dB.
    pub error_db: Vec<f64>,
    /// Half the summed squares the solver ended on, per start tried.
    pub costs: Vec<f64>,
    pub work: Work,
}

/// A voiced stretch made ready to fit. Its starts read it and write nothing, so they can run side
/// by side.
struct Stretch<'a> {
    laws: &'a Laws,
    cfg: &'a Settings,
    powers: Powers,
    frames: Vec<Frame>,
    /// Cost of moving a band from each frame to the next, per octave.
    band_cost: Vec<f64>,
    low: Vec<f64>,
    high: Vec<f64>,
    scale: Vec<f64>,
    /// The first three formants along the stretch, their gaps filled.
    formants: [Vec<f64>; 3],
}

/// Where one start of a stretch ended.
struct Solved {
    controls: Vec<f64>,
    found: Found,
}

impl<'a> Stretch<'a> {
    fn new(laws: &'a Laws, harmonics_db: &Table, f0: &[f64], formants: &Table, cfg: &'a Settings) -> Stretch<'a> {
        let f0_min = f0.iter().copied().fold(f64::INFINITY, f64::min);
        let count = harmonic_count(f0_min);
        let frames: Vec<Frame> = (0..f0.len())
            .map(|i| Frame::new(laws, harmonics_db.row(i), f0[i], count, cfg.floor_db))
            .collect();
        // A quiet frame may move its bands more freely.
        let top = frames.iter().map(|frame| frame.peak).fold(f64::NEG_INFINITY, f64::max);
        let loud: Vec<f64> = frames.iter().map(|frame| ((frame.peak - (top - 30.0)) / 30.0).clamp(0.25, 1.0)).collect();
        let band_cost = loud.windows(2).map(|pair| cfg.mu_band * (pair[0] * pair[1]).sqrt()).collect();
        let (mut low, mut high) = (Vec::new(), Vec::new());
        for frame in &frames {
            let (frame_low, frame_high) = bounds(laws, frame.f0, cfg);
            low.extend(frame_low);
            high.extend(frame_high);
        }
        Stretch {
            laws,
            cfg,
            powers: Powers::new(laws),
            scale: SCALE.repeat(frames.len()),
            frames,
            band_cost,
            low,
            high,
            formants: [
                filled(&formants.column(0), 220.0, 1100.0, 500.0),
                filled(&formants.column(1), 750.0, 2800.0, 1500.0),
                filled(&formants.column(2), 1600.0, 3800.0, 2600.0),
            ],
        }
    }

    /// Fit the stretch from one of its starts.
    fn solve(&self, kind: usize) -> Solved {
        let mut from = Vec::with_capacity(self.scale.len());
        for (i, frame) in self.frames.iter().enumerate() {
            let formants = [self.formants[0][i], self.formants[1][i], self.formants[2][i]];
            let (low, high) = bounds(self.laws, frame.f0, self.cfg);
            from.extend(start(self.laws, kind, frame, formants, &low, &high, self.cfg));
        }
        let mut chain = Chain::new(&self.powers, &self.frames, &self.band_cost, self.cfg.mu_corner, None);
        let limits = Limits { lower: &self.low, upper: &self.high, scale: &self.scale, max_nfev: MAX_NFEV };
        let mut solver = Solver::side_by_side(self.frames.len());
        let found = solver.fit(&mut chain, &from, &limits).expect("a start inside its bounds");
        Solved { controls: solver.x().to_vec(), found }
    }

    /// The fit from what its starts came to, given in their order. Of equals the first is kept.
    fn best(&self, solved: Vec<Solved>) -> RunFit {
        let costs = solved.iter().map(|one| one.found.cost).collect();
        let mut work = Work::default();
        solved.iter().for_each(|one| work.merge(&one.found.work()));
        let best = solved
            .into_iter()
            .reduce(|kept, next| if next.found.cost < kept.found.cost { next } else { kept })
            .expect("one start or more");
        let mut reading = Reading::new();
        let error_db = self
            .frames
            .iter()
            .zip(best.controls.chunks_exact(CONTROLS))
            .map(|(frame, controls)| {
                frame.read::<false>(&self.powers, controls, &mut reading);
                frame.error(&reading.miss)
            })
            .collect();
        RunFit { controls: Table::from_data(CONTROLS, best.controls), error_db, costs, work }
    }
}

/// Fit one voiced stretch, all its frames together.
///
/// `harmonics_db`: (frames, HARMONICS) harmonic amplitudes in dB. `f0`: Hz per frame. `formants`:
/// (frames, 3) Hz from the tracker, nan where it found none, used only to start the fit. `go_on` is asked
/// before each start.
pub fn fit_run(
    laws: &Laws,
    harmonics_db: &Table,
    f0: &[f64],
    formants: &Table,
    cfg: &Settings,
    go_on: &mut GoOn<'_>,
) -> Result<RunFit, Error> {
    let stretch = Stretch::new(laws, harmonics_db, f0, formants, cfg);
    let starts = cfg.starts.min(STARTS);
    let mut solved = Vec::with_capacity(starts);
    for kind in 0..starts {
        go_on(kind as f64 / starts as f64)?;
        solved.push(stretch.solve(kind));
    }
    Ok(stretch.best(solved))
}

/// One voiced stretch as [`fit_run`] takes it.
#[derive(Clone, Copy, Debug)]
pub struct Run<'a> {
    pub harmonics_db: &'a Table,
    pub f0: &'a [f64],
    pub formants: &'a Table,
}

/// Fit voiced stretches on up to `threads` threads, the caller's own among them. Each comes out as
/// [`fit_run`] fits it, to the last bit, however many threads there are.
///
/// Returns when the last stretch is done and leaves no thread behind. The threads it starts have
/// the system's default priority, not the caller's.
pub fn fit_runs(laws: &Laws, runs: &[Run<'_>], cfg: &Settings, threads: usize) -> Vec<RunFit> {
    let stretches: Vec<Stretch<'_>> =
        runs.iter().map(|run| Stretch::new(laws, run.harmonics_db, run.f0, run.formants, cfg)).collect();
    let starts = cfg.starts.min(STARTS);
    // Longest first, so no thread is left alone with a long one at the end.
    let mut pieces: Vec<(usize, usize)> =
        (0..runs.len()).flat_map(|run| (0..starts).map(move |kind| (run, kind))).collect();
    pieces.sort_by_key(|&(run, _)| std::cmp::Reverse(runs[run].f0.len()));
    let next = AtomicUsize::new(0);
    let take = || {
        let mut solved = Vec::new();
        while let Some(&(run, kind)) = pieces.get(next.fetch_add(1, Ordering::Relaxed)) {
            solved.push(((run, kind), stretches[run].solve(kind)));
        }
        solved
    };
    let mut solved = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads.min(pieces.len())).map(|_| scope.spawn(take)).collect();
        let mut solved = take();
        for other in others {
            solved.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        solved
    });
    // The threads finish in any order. A stretch reads its starts in theirs.
    solved.sort_by_key(|&(piece, _)| piece);
    let mut solved = solved.into_iter().map(|(_, solved)| solved);
    stretches.iter().map(|stretch| stretch.best(solved.by_ref().take(starts).collect())).collect()
}

/// The frame already sent, and what moving away from it costs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    /// That frame's controls as fitted, before their 7-bit rounding.
    pub controls: [f64; CONTROLS],
    /// Cost of moving a band, per octave.
    pub band_cost: f64,
    /// Cost of moving a low-pass corner, per octave.
    pub corner_cost: f64,
}

/// One frame as fitted on its own.
#[derive(Clone, Debug)]
pub struct FrameFit {
    pub controls: [f64; CONTROLS],
    /// Weighted rms error of the frame, dB.
    pub error_db: f64,
    /// Half the summed squares the kept solve ended on, the motion cost included.
    pub cost: f64,
    /// Whether the kept solve started from the frame before.
    pub from_anchor: bool,
    /// The strongest harmonic the fit read, dB.
    pub peak_db: f64,
    pub work: Work,
}

/// The strongest of the harmonics a fit of this frame reads, dB; -200 when it has none.
pub fn frame_peak(harmonics_db: &[f64], f0: f64) -> f64 {
    let count = harmonic_count(f0);
    harmonics_db[..count].iter().copied().filter(|&level| level > -110.0).fold(-200.0, f64::max)
}

/// Fit one frame, with a cost on moving away from the frame before it.
///
/// `cold_starts` of the four starting points are tried, and the anchor's own controls when there
/// is an anchor. The solve with the lowest cost is kept, a cold start winning a tie.
pub fn fit_frame(
    laws: &Laws,
    harmonics_db: &[f64],
    f0: f64,
    formants: [f64; 3],
    anchor: Option<&Anchor>,
    cold_starts: usize,
    cfg: &Settings,
) -> FrameFit {
    let count = harmonic_count(f0);
    let frame = Frame::new(laws, harmonics_db, f0, count, cfg.floor_db);
    let (low, high) = bounds(laws, f0, cfg);
    let formants = [
        filled(&formants[..1], 220.0, 1100.0, 500.0)[0],
        filled(&formants[1..2], 750.0, 2800.0, 1500.0)[0],
        filled(&formants[2..], 1600.0, 3800.0, 2600.0)[0],
    ];
    let powers = Powers::new(laws);
    let mut chain = Chain::new(&powers, std::slice::from_ref(&frame), &[], 0.0, anchor);
    let limits = Limits { lower: &low, upper: &high, scale: &SCALE, max_nfev: MAX_NFEV };
    let mut solver = Solver::one_frame();
    let mut work = Work::default();
    let mut best: Option<([f64; CONTROLS], f64, bool)> = None;
    let cold = (0..cold_starts.min(STARTS)).map(|kind| (start(laws, kind, &frame, formants, &low, &high, cfg), false));
    let warm = anchor.map(|anchor| {
        (std::array::from_fn(|j| anchor.controls[j].clamp(low[j] + 1e-6, high[j] - 1e-6)), true)
    });
    for (from, from_anchor) in cold.chain(warm) {
        let found = solver.fit(&mut chain, &from, &limits).expect("a start inside its bounds");
        work.merge(&found.work());
        if best.as_ref().is_none_or(|(_, cost, _)| found.cost < *cost) {
            best = Some((std::array::from_fn(|j| solver.x()[j]), found.cost, from_anchor));
        }
    }
    let (controls, cost, from_anchor) = best.expect("a cold start or an anchor");
    let mut reading = Reading::new();
    frame.read::<false>(&powers, &controls, &mut reading);
    FrameFit { controls, error_db: frame.error(&reading.miss), cost, from_anchor, peak_db: frame.peak, work }
}

#[cfg(test)]
mod tests {
    use super::frame::tests::Dice;
    use super::*;

    /// Stretches of random voices, one of each length, as the analysis hands them over.
    fn made_up(lengths: &[usize]) -> Vec<(Table, Vec<f64>, Table)> {
        let mut dice = Dice(3);
        let mut out = Vec::new();
        for &length in lengths {
            let (mut harmonics, mut f0, mut formants) = (Vec::new(), Vec::new(), Vec::new());
            for i in 0..length {
                harmonics.extend((0..HARMONICS).map(|k| -30.0 - k as f64 + dice.between(-12.0, 12.0)));
                f0.push(120.0 + 2.0 * i as f64 + dice.between(-1.0, 1.0));
                formants.extend([500.0, 1500.0, 2500.0].map(|hz| hz + dice.between(-90.0, 90.0)));
            }
            out.push((Table::from_data(HARMONICS, harmonics), f0, Table::from_data(3, formants)));
        }
        out
    }

    #[test]
    fn stretches_come_out_the_same_on_any_number_of_threads() {
        let laws = Laws::measured();
        let cfg = Settings::default();
        // Not in order of length, so the order they are fitted in is not the order they are given.
        let made_up = made_up(&[5, 9, 4, 12, 7]);
        let runs: Vec<Run<'_>> =
            made_up.iter().map(|(harmonics_db, f0, formants)| Run { harmonics_db, f0, formants }).collect();
        let alone: Vec<RunFit> = runs
            .iter()
            .map(|run| fit_run(laws, run.harmonics_db, run.f0, run.formants, &cfg, &mut |_| Ok(())))
            .map(|fitted| fitted.expect("nobody stops it"))
            .collect();
        for threads in [0, 1, 2, 4, 40] {
            let together = fit_runs(laws, &runs, &cfg, threads);
            assert_eq!(together.len(), alone.len());
            for (r, (got, want)) in together.iter().zip(&alone).enumerate() {
                assert_eq!(got.controls.data, want.controls.data, "stretch {r} on {threads} threads");
                assert_eq!(got.costs, want.costs, "stretch {r} on {threads} threads");
                assert_eq!(got.error_db, want.error_db, "stretch {r} on {threads} threads");
                assert_eq!(got.work, want.work, "stretch {r} on {threads} threads");
            }
        }
        assert!(fit_runs(laws, &[], &cfg, 4).is_empty());
    }

    /// Two of LEFT's bands start on 500 Hz. The voice was made with one at 250 Hz and one at
    /// 1000 Hz, and the fit has to find that.
    #[test]
    fn bands_started_on_one_place_come_apart() {
        let laws = Laws::measured();
        let cfg = Settings::default();
        let [low, high, parked] = [250.0, 1000.0, 7000.0].map(|hz| laws.left_bank.knob(hz));
        let made_by = [low, high, parked, 0.42, 0.55, 0.7, -10.0, 10.0, 3.5, 3.4];
        let f0 = vec![110.0; 6];
        let levels: Vec<f64> = (1..=HARMONICS)
            .map(|harmonic| {
                let (center, left) = partial(laws, &made_by, harmonic as f64 * f0[0], harmonic);
                10.0 * (10f64.powf(center / 10.0) + 10f64.powf(left / 10.0)).log10()
            })
            .collect();
        let harmonics_db = Table::from_data(HARMONICS, levels.repeat(f0.len()));
        let formants = Table::from_data(3, [500.0, 1500.0, 2500.0].repeat(f0.len()));
        let stretch = Stretch::new(laws, &harmonics_db, &f0, &formants, &cfg);
        let solved = stretch.solve(1);
        for controls in solved.controls.chunks_exact(CONTROLS) {
            let apart = (controls[0] - controls[1]).abs();
            assert!(apart > 0.1, "bands {apart} of a knob apart, cost {}", solved.found.cost);
        }
    }

    /// With the lowest place of a LEFT band above the first formant, two bands start on that bound.
    #[test]
    fn bands_held_at_one_bound_start_apart() {
        let laws = Laws::measured();
        let cfg = Settings { left_lo: 600.0, ..Settings::default() };
        let mut dice = Dice(9);
        let frame = super::frame::tests::voice(&mut dice, 140.0, 34);
        let (low, high) = bounds(laws, 140.0, &cfg);
        let from = start(laws, 2, &frame, [500.0, 1500.0, 2500.0], &low, &high, &cfg);
        assert!(from[0] < from[1] && from[1] < from[2], "{:?}", &from[..3]);
        assert!((0..CONTROLS).all(|j| from[j] > low[j] && from[j] < high[j]));
    }

    #[test]
    fn a_resonator_peaks_at_its_centre() {
        // At the centre the gain is 1 with no phase. An octave off it falls with Q.
        let (re, im) = band_pass(1000.0, 1000.0, 4.7);
        assert!((re - 1.0).abs() < 1e-12 && im.abs() < 1e-12);
        let (re, im) = band_pass(2000.0, 1000.0, 4.7);
        let gain = re.hypot(im);
        // |jw/q / (1 - w^2 + jw/q)| at w = 2: (2/4.7) / sqrt(9 + (2/4.7)^2)
        let want = (2.0 / 4.7) / (9.0_f64 + (2.0 / 4.7) * (2.0 / 4.7)).sqrt();
        assert!((gain - want).abs() < 1e-12);
    }

    #[test]
    fn a_filled_track_draws_gaps_straight_and_keeps_its_limits() {
        let track = [f64::NAN, 400.0, f64::NAN, 600.0, f64::NAN];
        assert_eq!(filled(&track, 220.0, 1100.0, 500.0), vec![400.0, 400.0, 500.0, 600.0, 600.0]);
        assert_eq!(filled(&[f64::NAN, f64::NAN], 220.0, 1100.0, 500.0), vec![500.0, 500.0]);
        assert_eq!(filled(&[100.0, 5000.0], 220.0, 1100.0, 500.0), vec![220.0, 1100.0]);
    }

    #[test]
    fn the_fit_reads_harmonics_up_to_its_top_frequency() {
        assert_eq!(harmonic_count(80.0), 60);
        assert_eq!(harmonic_count(110.0), 50);
        assert_eq!(harmonic_count(200.0), 27);
    }
}
