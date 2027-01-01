//! The noise fit and the hiss rules laid beside Python's, step by step, for the parity tests and
//! the parity example.
//!
//! Every step is given what Python gave the same step, so a difference belongs to that step and
//! not to one before it. Only the rows of the stages `clip` and `chain` let differences add up.

#![allow(dead_code)]

use std::path::Path;

use ps3300_plan::analysis::Class;
use ps3300_plan::dsp::Spectra;
use ps3300_plan::hiss;
use ps3300_plan::laws::Laws;
use ps3300_plan::lsq::Status;
use ps3300_plan::noise::{self, Beside, CONTROLS, Choice, NoiseFit, Settings, Shape, Stretch, StretchFit, Voice};
use ps3300_plan::npy::Npz;
use ps3300_plan::table::{Table, runs};
use ps3300_plan::targets;
use ps3300_plan::voiced::HARMONICS;

use crate::support::{Reference, Row, compare, differing, gap, row};

/// The levels the fits aim at, read from the recording itself, against Python's.
pub fn target_rows(reference: &Reference, rows: &mut Vec<Row>) {
    let (stage, x, sr) = ("targets", &reference.samples[..], reference.sr);
    let target = targets::band_targets(x, sr, reference.frames());
    compare(rows, stage, "band levels, dB", &target.data, reference.numbers("target"), 1e-6);
    let voiced: Vec<bool> = reference.classes("classes").iter().map(|class| *class == Class::Voiced).collect();
    let harmonics = targets::harmonic_amps(x, sr, reference.numbers("f0"), &voiced, HARMONICS, 4.0, &mut Spectra::new());
    compare(rows, stage, "harmonic levels at Python's pitch, dB", &harmonics.data, reference.numbers("harmonics"), 1e-6);
}

/// One call of Python's `_solve`, as `noise_dump.py` wrote it.
pub struct PythonSolve {
    pub stretch: usize,
    pub choice: Choice,
    pub by_frame: bool,
    pub start: Table,
    pub controls: Table,
    pub cost: f64,
    pub nfev: usize,
    pub njev: usize,
    pub status: i64,
    pub error: f64,
}

/// One call of Python's `cost_of`.
pub struct PythonYardstick {
    /// How many stretch fits had been made: the pieces are the last one or two of them.
    pub fits: usize,
    pub pieces: usize,
    pub first_end: usize,
    pub cost: f64,
}

/// What `noise_dump.py` wrote for one clip.
pub struct Solves {
    pub solves: Vec<PythonSolve>,
    pub yardstick: Vec<PythonYardstick>,
    pub seconds: f64,
}

fn shape(code: f64) -> Shape {
    if code == 2.0 { Shape::Flat } else { Shape::Bank }
}

fn kind(code: f64) -> Option<usize> {
    (code >= 0.0).then_some(code as usize)
}

impl Solves {
    pub fn load(path: &Path) -> Result<Solves, String> {
        let bytes = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let file = Npz::parse(&bytes).map_err(|error| format!("{}: {error}", path.display()))?;
        let array = |name: &str| file.get(name).map_err(|error| format!("{}: {error}", path.display()));
        let table = |name: &str| array(name).map(|array| Table::from_data(CONTROLS, array.data.clone()));
        let (starts, controls) = (table("starts")?, table("controls")?);
        let solves = array("solves")?
            .data
            .chunks_exact(14)
            .map(|row| {
                let (from, to) = (row[1] as usize, (row[1] + row[2]) as usize);
                PythonSolve {
                    stretch: row[0] as usize,
                    choice: Choice { kind: kind(row[3]), shape: shape(row[4]), use_center: row[5] != 0.0 },
                    // Only a fit of the frames costs motion.
                    by_frame: row[6] > 0.0,
                    start: starts.slice(from, to),
                    controls: controls.slice(from, to),
                    cost: row[9],
                    nfev: row[10] as usize,
                    njev: row[11] as usize,
                    status: row[12] as i64,
                    error: row[13],
                }
            })
            .collect();
        let yardstick = array("yardstick")?
            .data
            .chunks_exact(4)
            .map(|row| PythonYardstick {
                fits: row[0] as usize,
                pieces: row[1] as usize,
                first_end: row[2] as usize,
                cost: row[3],
            })
            .collect();
        Ok(Solves { solves, yardstick, seconds: array("seconds")?.scalar().unwrap_or(f64::NAN) })
    }
}

/// One stretch fit as Python was asked for it and as it answered.
pub struct PythonStretch {
    pub target: Table,
    pub beside: Beside,
    pub fitted: StretchFit,
}

/// Every stretch fit of a stage dump, in the order Python made them.
pub fn stretches(reference: &Reference) -> Vec<PythonStretch> {
    let three = |name: &str| {
        let knobs = reference.numbers(name);
        knobs[0].is_finite().then(|| [knobs[0], knobs[1], knobs[2]])
    };
    (0..)
        .take_while(|k| reference.has(&format!("fs{k}_target")))
        .map(|k| {
            let name = |what: &str| format!("fs{k}_{what}");
            let (key, tops) = (reference.number(&name("key")), reference.numbers(&name("tops")));
            let choice = reference.numbers(&name("choice"));
            PythonStretch {
                target: reference.table(&name("target")),
                beside: Beside {
                    key: (key >= 0.0).then_some(key as u8),
                    before: three(&name("before")),
                    after: three(&name("after")),
                    right_top: tops[0],
                    center_top: tops[1],
                },
                fitted: StretchFit {
                    controls: reference.table(&name("controls")),
                    error: reference.number(&name("error")),
                    kind: kind(choice[0]),
                    shape: shape(choice[1]),
                    use_center: choice[2] != 0.0,
                    solves: Vec::new(),
                    work: Default::default(),
                },
            }
        })
        .collect()
}

pub fn status_code(status: Status) -> i64 {
    match status {
        Status::EvaluationLimit => 0,
        Status::Gradient => 1,
        Status::Cost => 2,
        Status::StepSize => 3,
        Status::CostAndStepSize => 4,
    }
}

/// The controls of a solve that a choice plays: a silent panel's stay where they started and
/// reach no synth, and so do RIGHT's knobs when it is bypassed.
fn played(choice: Choice, controls: &Table) -> Vec<f64> {
    let mut at: Vec<usize> = Vec::new();
    if choice.kind.is_some() {
        if choice.shape == Shape::Bank {
            at.extend([0, 1, 2]);
        }
        at.push(3);
    }
    if choice.use_center {
        at.extend([4, 5, 6, 7]);
    }
    (0..controls.rows()).flat_map(|i| at.iter().map(move |&j| (i, j))).map(|(i, j)| controls.row(i)[j]).collect()
}

/// How the solves of a clip compare, each given Python's own start.
#[derive(Clone, Copy, Debug, Default)]
pub struct SolveTally {
    pub solves: usize,
    /// Solves with the same trial points, Jacobians and reason to stop.
    pub same_path: usize,
    /// Solves whose cost is within a millionth of Python's.
    pub same_cost: usize,
    /// Solves that end more than 1 percent over and more than 1 percent under Python's cost.
    pub worse: usize,
    pub better: usize,
    /// All the costs added up, here and in Python.
    pub cost: f64,
    pub python_cost: f64,
}

impl SolveTally {
    pub fn add(&mut self, other: &SolveTally) {
        self.solves += other.solves;
        self.same_path += other.same_path;
        self.same_cost += other.same_cost;
        self.worse += other.worse;
        self.better += other.better;
        self.cost += other.cost;
        self.python_cost += other.python_cost;
    }
}

/// Every start and every solve of a clip against Python's, each from what Python gave that step.
pub fn solve_rows(reference: &Reference, python: &Solves, rows: &mut Vec<Row>) -> SolveTally {
    let laws = Laws::measured();
    let cfg = Settings::default();
    let asked = stretches(reference);
    let mut tally = SolveTally::default();
    let (mut start_gap, mut frame_start_gap, mut cost_gap, mut error_gap, mut control_gap) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    // Python's controls of the solves of this stretch on its average spectrum, by choice.
    let mut on_average: Vec<(Choice, Table)> = Vec::new();
    let mut last_stretch = usize::MAX;
    for want in &python.solves {
        if want.stretch != last_stretch {
            on_average.clear();
            last_stretch = want.stretch;
        }
        let asked = &asked[want.stretch];
        let stretch = Stretch::new(laws, &asked.target, &asked.beside, &cfg);
        let controls_of = |choice: Choice| on_average.iter().find(|(had, _)| *had == choice).map(|(_, controls)| controls.row(0));
        let got = if want.by_frame {
            let start = stretch.start_by_frame(want.choice, controls_of(want.choice).expect("fitted on the average first"));
            frame_start_gap = frame_start_gap.max(gap(&played(want.choice, &start), &played(want.choice, &want.start)).0);
            stretch.solve_by_frame(want.choice, &want.start, &mut || Ok(())).expect("nobody stops it")
        } else {
            // A layered fit starts with RIGHT as RIGHT alone was fitted.
            let right_from =
                if want.choice.use_center { controls_of(Choice { use_center: false, ..want.choice }) } else { None };
            let start = stretch.start(want.choice, right_from);
            start_gap = start_gap.max(gap(&start.data, &want.start.data).0);
            on_average.push((want.choice, want.controls.clone()));
            stretch.solve_average(want.choice, &want.start)
        };
        let ratio = got.cost / want.cost - 1.0;
        cost_gap = cost_gap.max(ratio.abs());
        error_gap = error_gap.max((got.error - want.error).abs());
        control_gap = control_gap.max(gap(&played(want.choice, &got.controls), &played(want.choice, &want.controls)).0);
        tally.solves += 1;
        tally.same_path +=
            usize::from(got.work.nfev == want.nfev && got.njev == want.njev && status_code(got.status) == want.status);
        tally.same_cost += usize::from(ratio.abs() <= 1e-6);
        tally.worse += usize::from(ratio > 0.01);
        tally.better += usize::from(ratio < -0.01);
        tally.cost += got.cost;
        tally.python_cost += want.cost;
    }
    let stage = "solve";
    rows.push(row(stage, "starts on the average spectrum, knob or dB", start_gap, 1e-9));
    rows.push(row(stage, "starts frame by frame, knob or dB", frame_start_gap, 1e-9));
    rows.push(row(stage, "cost from Python's start, share of it", cost_gap, 0.01));
    rows.push(row(stage, "error from Python's start, dB", error_gap, 0.05));
    rows.push(row(stage, "controls from Python's start, knob or dB", control_gap, f64::INFINITY));
    rows.push(row(stage, "all costs added up, share of Python's", (tally.cost / tally.python_cost - 1.0).abs(), 0.01));
    tally
}

/// Print every solve that, from Python's own start, stopped after other trial points, for another
/// reason or at another cost than Python's. Two solves can go apart and stop after as many points.
pub fn list_other_paths(reference: &Reference, python: &Solves) {
    let (laws, cfg, asked) = (Laws::measured(), Settings::default(), stretches(reference));
    for (at, want) in python.solves.iter().enumerate() {
        let asked = &asked[want.stretch];
        let stretch = Stretch::new(laws, &asked.target, &asked.beside, &cfg);
        let got = if want.by_frame {
            stretch.solve_by_frame(want.choice, &want.start, &mut || Ok(())).expect("nobody stops it")
        } else {
            stretch.solve_average(want.choice, &want.start)
        };
        let same_path = (got.work.nfev, got.njev, status_code(got.status)) == (want.nfev, want.njev, want.status);
        if same_path && (got.cost / want.cost - 1.0).abs() <= 1e-6 {
            continue;
        }
        let Choice { kind, shape, use_center } = want.choice;
        eprintln!(
            "{} solve {at} of stretch fit {}: {} frames, RIGHT {kind:?} {shape:?}, CENTER {use_center}, {} trial points \
             (Python {}), stopped for {} ({}), cost {:.6} ({:.6}, {:+.1e}), controls apart by {:.1e}",
            reference.name,
            want.stretch,
            want.start.rows(),
            got.work.nfev,
            want.nfev,
            status_code(got.status),
            want.status,
            got.cost,
            want.cost,
            got.cost / want.cost - 1.0,
            gap(&played(want.choice, &got.controls), &played(want.choice, &want.controls)).0
        );
    }
}

/// How whole stretch fits compare, each on Python's stretch.
#[derive(Clone, Copy, Debug, Default)]
pub struct StretchTally {
    pub fits: usize,
    /// Fits that chose another noise kind, another shape or other panels.
    pub other_choice: usize,
    /// Stretches tried in two, and those the same rule cuts elsewhere on the costs reached here.
    pub tried: usize,
    pub cut_elsewhere: usize,
    /// The errors added up, frame for frame, here and in Python.
    pub error: f64,
    pub python_error: f64,
}

impl StretchTally {
    pub fn add(&mut self, other: &StretchTally) {
        self.fits += other.fits;
        self.other_choice += other.other_choice;
        self.tried += other.tried;
        self.cut_elsewhere += other.cut_elsewhere;
        self.error += other.error;
        self.python_error += other.python_error;
    }
}

/// Where one side cuts a stretch in two: after how many frames, 0 for nowhere, at what cost, and
/// the cost a later cut has to beat.
#[derive(Clone, Copy)]
struct Cut {
    after: usize,
    cost: f64,
    to_beat: f64,
}

/// Every stretch fit of a clip, every yardstick and every cut against Python's.
pub fn stretch_rows(reference: &Reference, python: &Solves, rows: &mut Vec<Row>) -> StretchTally {
    let laws = Laws::measured();
    let cfg = Settings::default();
    let asked = stretches(reference);
    let fits: Vec<StretchFit> = asked
        .iter()
        .map(|want| noise::fit_stretch(laws, &want.target, &want.beside, &cfg, &mut |_| Ok(())).expect("nobody stops it"))
        .collect();
    let mut tally = StretchTally::default();
    let (mut error_over, mut knob_gap, mut level_gap) = (0.0f64, 0.0f64, 0.0f64);
    for (k, (got, want)) in fits.iter().zip(&asked).enumerate() {
        let same = (got.kind, got.shape, got.use_center) == (want.fitted.kind, want.fitted.shape, want.fitted.use_center);
        tally.fits += 1;
        tally.error += got.error * want.target.rows() as f64;
        tally.python_error += want.fitted.error * want.target.rows() as f64;
        error_over = error_over.max(got.error - want.fitted.error);
        if !same {
            tally.other_choice += 1;
            eprintln!(
                "{} stretch fit {k}: {} frames, chose {:?} {:?} CENTER {} at {:.4} dB, Python {:?} {:?} CENTER {} at {:.4} dB",
                reference.name,
                want.target.rows(),
                got.kind,
                got.shape,
                got.use_center,
                got.error,
                want.fitted.kind,
                want.fitted.shape,
                want.fitted.use_center,
                want.fitted.error
            );
            continue;
        }
        for i in 0..want.target.rows() {
            for j in 0..CONTROLS {
                let plays = if j < 4 { got.kind.is_some() && (j == 3 || got.shape == Shape::Bank) } else { got.use_center };
                if plays {
                    let apart = (got.controls.row(i)[j] - want.fitted.controls.row(i)[j]).abs();
                    let largest = if j % 4 == 3 { &mut level_gap } else { &mut knob_gap };
                    *largest = largest.max(apart);
                }
            }
        }
    }
    let stage = "stretch";
    rows.push(row(stage, "fits with another kind, shape or panel", tally.other_choice as f64, 0.0));
    // A solve that stops at its limit of trial points has not settled, and the last bits of its
    // start decide how far it got. So one fit may end lower than Python's by more than it may end
    // higher.
    rows.push(row(stage, "error over Python's, dB", error_over, 0.05));
    rows.push(row(stage, "all errors added up, share of Python's", (tally.error / tally.python_error - 1.0).abs(), 0.01));
    rows.push(row(stage, "knobs where the choice is the same", knob_gap, f64::INFINITY));
    rows.push(row(stage, "levels where the choice is the same, dB", level_gap, f64::INFINITY));
    let yardstick = |want: &PythonYardstick, fits: &[&StretchFit]| {
        let last = &asked[want.fits - 1];
        let key = last.beside.key.expect("only a stretch with CENTER is measured in pieces");
        if want.pieces == 1 {
            return noise::cost_of(laws, &last.target, &[(0, want.first_end, fits[want.fits - 1])], key, &cfg);
        }
        let mut whole = asked[want.fits - 2].target.clone();
        whole.data.extend_from_slice(&last.target.data);
        let pieces = [(0, want.first_end, fits[want.fits - 2]), (want.first_end, whole.rows(), fits[want.fits - 1])];
        noise::cost_of(laws, &whole, &pieces, key, &cfg)
    };
    let ours: Vec<&StretchFit> = fits.iter().collect();
    let theirs: Vec<&StretchFit> = asked.iter().map(|want| &want.fitted).collect();
    let mut yardstick_gap = 0.0f64;
    // Of each stretch its frames, and its cut here and in Python.
    let mut cuts: Vec<(usize, [Cut; 2])> = Vec::new();
    for want in &python.yardstick {
        yardstick_gap = yardstick_gap.max((yardstick(want, &theirs) / want.cost - 1.0).abs());
        let costs = [yardstick(want, &ours), want.cost];
        if want.pieces == 1 {
            cuts.push((want.first_end, costs.map(|cost| Cut { after: 0, cost, to_beat: cost * (1.0 - cfg.split_gain) })));
        } else if let Some((_, sides)) = cuts.last_mut() {
            for (side, cost) in sides.iter_mut().zip(costs).filter(|(side, cost)| *cost < side.to_beat) {
                *side = Cut { after: want.first_end, cost, to_beat: cost };
            }
        }
    }
    rows.push(row(stage, "yardstick on Python's pieces, share of it", yardstick_gap, 1e-9));
    let splits = reference.table("n0_splits");
    let python_cuts = (0..splits.rows()).map(|i| splits.row(i)).filter(|split| split[1] - split[0] >= 3.0);
    let ruled_otherwise = python_cuts.zip(&cuts).filter(|(split, (_, [_, python]))| split[2].max(0.0) as usize != python.after).count();
    rows.push(row(stage, "cuts by the rule here on Python's costs that differ", ruled_otherwise as f64, 0.0));
    tally.tried = cuts.len();
    for (frames, [here, python]) in cuts.iter().filter(|(_, [here, python])| here.after != python.after) {
        tally.cut_elsewhere += 1;
        eprintln!(
            "{} a stretch of {frames} frames is cut after {} here at a cost of {:.2}, after {} in Python at {:.2} ({:+.1} %)",
            reference.name,
            here.after,
            here.cost,
            python.after,
            python.cost,
            100.0 * (here.cost / python.cost - 1.0)
        );
    }
    tally
}

/// What a clip's noise asks of the synth, held against Python's frame by frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTally {
    /// Frames where either plan has a panel making noise.
    pub frames: usize,
    /// Frames where RIGHT or CENTER sounds in one plan only, or RIGHT plays another kind.
    pub other_notes: usize,
    /// Frames where RIGHT goes through its resonators in one plan and past them in the other.
    pub other_shape: usize,
    /// Knobs that both plans set, and those within 0.02 of Python's.
    pub knobs: usize,
    pub knobs_near: usize,
    /// Levels that both plans set, and those within 0.5 dB of Python's.
    pub levels: usize,
    pub levels_near: usize,
    /// Frames whose knobs, or whose levels, are all within those limits. A frame where only one of
    /// the plans sets one is not among them.
    pub knob_frames: usize,
    pub level_frames: usize,
    /// Weighted rms error over the noise frames, dB, added up, and its squares, which are what a
    /// fit lowers.
    pub error: f64,
    pub python_error: f64,
    pub cost: f64,
    pub python_cost: f64,
    /// Frames whose predicted sound is within 1 dB rms of Python's over the bands within 30 dB
    /// of the loudest, and the largest such difference.
    pub sounds_near: usize,
    pub sound_gap: f64,
}

impl FrameTally {
    pub fn add(&mut self, other: &FrameTally) {
        self.frames += other.frames;
        self.other_notes += other.other_notes;
        self.other_shape += other.other_shape;
        self.knobs += other.knobs;
        self.knobs_near += other.knobs_near;
        self.levels += other.levels;
        self.levels_near += other.levels_near;
        self.knob_frames += other.knob_frames;
        self.level_frames += other.level_frames;
        self.error += other.error;
        self.python_error += other.python_error;
        self.cost += other.cost;
        self.python_cost += other.python_cost;
        self.sounds_near += other.sounds_near;
        self.sound_gap = self.sound_gap.max(other.sound_gap);
    }
}

/// A noise fit read from a stage dump: `prefix` is `n0_` for the fit before the overlay and `n_`
/// for the fit after it.
pub fn python_fit(reference: &Reference, prefix: &str) -> NoiseFit {
    let name = |what: &str| format!("{prefix}{what}");
    let splits = reference.table("n0_splits");
    NoiseFit {
        right_knobs: reference.table(&name("right_knobs")),
        right_level_db: reference.numbers(&name("right_level_db")).to_vec(),
        center_knobs: reference.table(&name("center_knobs")),
        center_level_db: reference.numbers(&name("center_level_db")).to_vec(),
        center_key: reference.numbers(&name("center_key")).iter().map(|&key| key as u8).collect(),
        right_on: reference.flags(&name("right_on")),
        center_on: reference.flags(&name("center_on")),
        model_db: reference.table(&name("model_db")),
        right_model_db: reference.table(&name("right_model_db")),
        center_model_db: reference.table(&name("center_model_db")),
        target_db: reference.table("target"),
        error_db: reference.numbers(&name("error_db")).to_vec(),
        kind: reference.numbers(&name("kind")).iter().map(|&code| kind(code)).collect(),
        shape: reference.numbers(&name("shape")).iter().map(|&code| (code > 0.0).then(|| shape(code))).collect(),
        splits: (0..splits.rows())
            .map(|i| {
                let row = splits.row(i);
                (row[0] as usize, row[1] as usize, if row[2] >= 0.0 { vec![row[2] as usize] } else { Vec::new() })
            })
            .collect(),
        settings: Settings::default(),
        work: Default::default(),
    }
}

/// Rms difference of two predicted spectra over the bands within 30 dB of the louder's peak, dB.
fn sound_apart(got: &[f64], want: &[f64]) -> f64 {
    let floor = got.iter().chain(want).copied().fold(f64::NEG_INFINITY, f64::max) - 30.0;
    let squares: Vec<f64> = got
        .iter()
        .zip(want)
        .filter(|(a, b)| a.max(**b) > floor)
        .map(|(a, b)| (a.max(floor) - b.max(floor)).powi(2))
        .collect();
    (squares.iter().sum::<f64>() / squares.len().max(1) as f64).sqrt()
}

/// How two noise fits differ in what they ask of the synth in frame `i`. All zero in a frame where
/// neither has a panel making noise.
fn one_frame(got: &NoiseFit, want: &NoiseFit, i: usize) -> FrameTally {
    let mut tally = FrameTally::default();
    if !(got.right_on[i] || got.center_on[i] || want.right_on[i] || want.center_on[i]) {
        return tally;
    }
    tally.frames = 1;
    let same_notes = got.right_on[i] == want.right_on[i] && got.center_on[i] == want.center_on[i] && got.kind[i] == want.kind[i];
    tally.other_notes = usize::from(!same_notes);
    tally.other_shape = usize::from(got.shape[i] != want.shape[i]);
    // A panel that is silent, or bypassed, holds no number.
    let (mut all_knobs, mut all_levels) = (true, true);
    for (a, b) in [(&got.right_knobs, &want.right_knobs), (&got.center_knobs, &want.center_knobs)] {
        for (a, b) in a.row(i).iter().zip(b.row(i)) {
            let near = (a - b).abs() <= 0.02;
            all_knobs &= near || (a.is_nan() && b.is_nan());
            if a.is_finite() && b.is_finite() {
                tally.knobs += 1;
                tally.knobs_near += usize::from(near);
            }
        }
    }
    for (a, b) in [(got.right_level_db[i], want.right_level_db[i]), (got.center_level_db[i], want.center_level_db[i])] {
        let near = (a - b).abs() <= 0.5;
        all_levels &= near || (a.is_nan() && b.is_nan());
        if a.is_finite() && b.is_finite() {
            tally.levels += 1;
            tally.levels_near += usize::from(near);
        }
    }
    tally.knob_frames = usize::from(all_knobs);
    tally.level_frames = usize::from(all_levels);
    if got.error_db[i].is_finite() && want.error_db[i].is_finite() {
        (tally.error, tally.python_error) = (got.error_db[i], want.error_db[i]);
        (tally.cost, tally.python_cost) = (got.error_db[i].powi(2), want.error_db[i].powi(2));
    }
    tally.sound_gap = sound_apart(got.model_db.row(i), want.model_db.row(i));
    tally.sounds_near = usize::from(tally.sound_gap <= 1.0);
    tally
}

/// How two noise fits of a clip differ in what they ask of the synth, all its frames together.
pub fn frame_tally(got: &NoiseFit, want: &NoiseFit) -> FrameTally {
    let mut tally = FrameTally::default();
    for i in 0..want.right_on.len() {
        tally.add(&one_frame(got, want, i));
    }
    tally
}

/// Where two noise fits of a clip ask the synth for different things: each run of frames with
/// other notes, another shape, or a knob or level past its limit, as (first frame, one past the
/// last), and what differs in it.
pub fn places(got: &NoiseFit, want: &NoiseFit) -> Vec<(usize, usize, FrameTally)> {
    let frames: Vec<FrameTally> = (0..want.right_on.len()).map(|i| one_frame(got, want, i)).collect();
    let misses: Vec<bool> = frames
        .iter()
        .map(|frame| frame.other_notes + frame.other_shape > 0 || frame.knob_frames.min(frame.level_frames) < frame.frames)
        .collect();
    let together = |(from, to): (usize, usize)| {
        let mut tally = FrameTally::default();
        frames[from..to].iter().for_each(|frame| tally.add(frame));
        (from, to, tally)
    };
    runs(&misses).into_iter().map(together).collect()
}

/// The rows every comparison of two clip fits shares.
pub fn fit_rows(stage: &'static str, got: &NoiseFit, want: &NoiseFit, rows: &mut Vec<Row>) -> FrameTally {
    let tally = frame_tally(got, want);
    let count = |differ: usize| differ as f64;
    let unlike = |got: &[bool], want: &[bool]| got.iter().zip(want).filter(|(a, b)| a != b).count();
    rows.push(row(stage, "frames where RIGHT sounds in one only", count(unlike(&got.right_on, &want.right_on)), 0.0));
    rows.push(row(stage, "frames where CENTER's noise sounds in one only", count(unlike(&got.center_on, &want.center_on)), 0.0));
    rows.push(row(stage, "frames with other notes", count(tally.other_notes), 0.0));
    rows.push(row(stage, "frames with another shape", count(tally.other_shape), 0.0));
    compare(rows, stage, "RIGHT's knobs", &got.right_knobs.data, &want.right_knobs.data, 0.02);
    compare(rows, stage, "CENTER's knobs", &got.center_knobs.data, &want.center_knobs.data, 0.02);
    compare(rows, stage, "RIGHT's level, dB", &got.right_level_db, &want.right_level_db, 0.5);
    compare(rows, stage, "CENTER's level, dB", &got.center_level_db, &want.center_level_db, 0.5);
    compare(rows, stage, "error of the fit, dB", &got.error_db, &want.error_db, 0.05);
    rows.push(row(stage, "predicted sound, rms dB in a frame", tally.sound_gap, 1.0));
    // What a port has to hold over a whole clip. The frames that miss are counted, because 1 less
    // 19/20 comes out a hair over 0.05.
    let missing = |near: usize| (tally.frames - near) as f64 / tally.frames.max(1) as f64;
    rows.push(row(stage, "share of frames with a knob over 0.02 off", missing(tally.knob_frames), 0.05));
    rows.push(row(stage, "share of frames with a level over 0.5 dB off", missing(tally.level_frames), 0.05));
    rows.push(row(stage, "fit cost, share of Python's", (tally.cost / tally.python_cost.max(1e-9) - 1.0).abs(), 0.01));
    tally
}

/// The noise fit of a clip from Python's band levels, classes, voiced fit and gain.
pub fn clip_fit(reference: &Reference) -> NoiseFit {
    let keys: Vec<u8> = reference.numbers("v_keys").iter().map(|&key| key as u8).collect();
    let controls = reference.table("v_controls");
    let center_knobs = Table::from_data(3, (0..controls.rows()).flat_map(|i| controls.row(i)[3..6].to_vec()).collect());
    let voice = Voice { keys: &keys, center_knobs: &center_knobs };
    let (target, classes, gain_db) = (reference.table("target"), reference.classes("classes"), reference.number("gain_db"));
    noise::fit(Laws::measured(), &target, &classes, Some(voice), gain_db, 1, &Settings::default(), &mut |_| Ok(()))
        .expect("nobody stops it")
}

/// Lay RIGHT's noise over the voice of a clip in the frames Python marked.
pub fn lay_over(reference: &Reference, noise: &mut NoiseFit) {
    hiss::lay_over(
        Laws::measured(),
        noise,
        &reference.flags("noise_over"),
        &reference.table("target"),
        &reference.table("fit_power"),
        &reference.classes("classes"),
        reference.number("gain_db"),
        &hiss::Settings::default(),
        &mut |_| Ok(()),
    )
    .expect("nobody stops it");
}

/// The hiss rules, each from what Python gave it, against Python's.
pub fn hiss_rows(reference: &Reference, rows: &mut Vec<Row>) -> FrameTally {
    let (stage, cfg, target) = ("hiss", hiss::Settings::default(), reference.table("target"));
    let alone = hiss::noise_alone(
        &reference.classes("classes_first"),
        reference.numbers("an_low"),
        &target,
        reference.numbers("periodic_low"),
        reference.numbers("periodic_top"),
        &cfg,
    );
    rows.push(row(stage, "noise alone: frames that differ", differing(&alone, &reference.flags("noise_alone")) as f64, 0.0));
    let (classes, f0) = (reference.classes("classes"), reference.numbers("f0"));
    let keys: Vec<u8> = reference.numbers("v_keys").iter().map(|&key| key as u8).collect();
    let voiced_f0: Vec<f64> =
        classes.iter().zip(f0).map(|(class, &f0)| if *class == Class::Voiced { f0 } else { f64::NAN }).collect();
    let (center, left) = (reference.table("v_center_partials"), reference.table("v_left_partials"));
    let power = hiss::voiced_power(&keys, &center, &left, &voiced_f0, reference.number("sr") as usize);
    let want = reference.table("fit_power");
    let apart = |(got, want): (&f64, &f64)| if got == want { 0.0 } else { (got - want).abs() / got.max(*want) };
    rows.push(row(stage, "the voice's power in a band, share of it", power.data.iter().zip(&want.data).map(apart).fold(0.0, f64::max), 1e-12));
    let has_pitch: Vec<bool> = f0.iter().map(|hz| !hz.is_nan()).collect();
    let over = hiss::overlay_frames(&classes, &has_pitch, &target, &want, &reference.flags("n0_right_on"), &cfg);
    rows.push(row(stage, "overlay: frames that differ", differing(&over, &reference.flags("noise_over")) as f64, 0.0));
    let mut noise = python_fit(reference, "n0_");
    lay_over(reference, &mut noise);
    fit_rows(stage, &noise, &python_fit(reference, "n_"), rows)
}

/// The overlay on the noise fit made here, against Python's on its own.
pub fn chain_rows(reference: &Reference, laid: &NoiseFit, rows: &mut Vec<Row>) -> FrameTally {
    fit_rows("chain", laid, &python_fit(reference, "n_"), rows)
}

/// The whole noise fit of a clip, as [`clip_fit`] made it, against Python's before the overlay.
pub fn clip_rows(reference: &Reference, got: &NoiseFit, rows: &mut Vec<Row>) -> FrameTally {
    let want = python_fit(reference, "n0_");
    let cuts = got.splits.iter().zip(&want.splits).filter(|(a, b)| a != b).count() + got.splits.len().abs_diff(want.splits.len());
    rows.push(row("clip", "stretches cut elsewhere", cuts as f64, 0.0));
    fit_rows("clip", got, &want, rows)
}
