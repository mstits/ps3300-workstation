//! The voiced fit on every clip a Python reference run was saved for: how close it lands and how
//! long it takes.
//!
//!     cargo run --release -p ps3300-plan --example voiced_parity -- stretches DIR [OPTIONS]
//!     cargo run --release -p ps3300-plan --example voiced_parity -- frames DIR [OPTIONS]
//!
//! DIR holds the archives `tests/reference/stage_dump.py` wrote, one a clip. `stretches` fits each
//! voiced stretch as a whole, from Python's own harmonics, pitch and formants, and compares it with
//! Python's fit. `frames` fits the same stretches one frame at a time, as a live run would.
//!
//!     --clips A,B      only these clips
//!     --jobs N         clips fitted side by side (1)
//!     --threads N      threads inside one clip, for `stretches` (1); times are then a clip's only
//!     --repeat N       fits of each stretch or frame; the shortest time counts (1). A frame over the
//!                      goal is fitted up to 40 times as often, so what stays over it is the fit's
//!                      own time and not that of other work on the machine
//!     --cold N         cold starts of a frame that has a frame before it, for `frames` (4)
//!     --out FILE       a table with one row a stretch, or a frame
//!
//! A clip kept back for a listening test is never opened. All output goes to stderr.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use ps3300_plan::laws::Laws;
use ps3300_plan::npy::Npz;
use ps3300_plan::table::{Table, runs};
use ps3300_plan::voiced::{self, Anchor, CONTROLS, Run, Settings};

/// Clips whose names start like this are kept unheard for a listening test.
const KEPT_BACK: [&str; 3] = ["held-", "h2-", "h3-"];
const NAMES: [&str; CONTROLS] = ["L1", "L2", "L3", "C1", "C2", "C3", "C level", "L level", "C corner", "L corner"];
/// How far a control may lie from Python's: a knob, a level in dB, log10 of a corner.
const BARS: [f64; CONTROLS] = [0.02, 0.02, 0.02, 0.02, 0.02, 0.02, 0.5, 0.5, 0.02, 0.02];
/// How long a live run may take over one frame, seconds.
const GOAL: f64 = 3e-3;

struct Options {
    frames: bool,
    dir: PathBuf,
    clips: Vec<String>,
    jobs: usize,
    threads: usize,
    repeat: usize,
    cold: usize,
    out: Option<PathBuf>,
}

fn options() -> Options {
    let mut words = std::env::args().skip(1);
    let frames = match words.next().as_deref() {
        Some("stretches") => false,
        Some("frames") => true,
        _ => panic!("say stretches or frames, then the folder of archives"),
    };
    let dir = PathBuf::from(words.next().expect("the folder of archives"));
    let mut found = Options { frames, dir, clips: Vec::new(), jobs: 1, threads: 1, repeat: 1, cold: 4, out: None };
    while let Some(word) = words.next() {
        let value = words.next().unwrap_or_else(|| panic!("{word} needs a value"));
        let count = || value.parse::<usize>().unwrap_or_else(|_| panic!("{word} takes a number"));
        match word.as_str() {
            "--clips" => found.clips = value.split(',').map(str::to_string).collect(),
            "--jobs" => found.jobs = count().max(1),
            "--threads" => found.threads = count().max(1),
            "--repeat" => found.repeat = count().max(1),
            "--cold" => found.cold = count(),
            "--out" => found.out = Some(PathBuf::from(&value)),
            _ => panic!("no option {word}"),
        }
    }
    found
}

/// One voiced stretch and what Python made of it.
struct Stretch {
    from: usize,
    to: usize,
    controls: Table,
    error_db: Vec<f64>,
    /// The cost each start ended on.
    costs: Vec<f64>,
}

struct Clip {
    name: String,
    harmonics: Table,
    f0: Vec<f64>,
    formants: Table,
    stretches: Vec<Stretch>,
}

impl Clip {
    fn read(path: &Path) -> Clip {
        let name = path.file_stem().expect("a file name").to_string_lossy().into_owned();
        let bytes = std::fs::read(path).unwrap_or_else(|error| panic!("{name}: {error}"));
        let archive = Npz::parse(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        let table = |member: &str| {
            let array = archive.get(member).unwrap_or_else(|error| panic!("{name}: {error}"));
            Table::from_data(array.shape.get(1).copied().unwrap_or(1), array.data.clone())
        };
        let f0 = table("f0").data;
        let voiced: Vec<bool> = table("classes").data.iter().zip(&f0).map(|(class, hz)| *class == 1.0 && !hz.is_nan()).collect();
        let stretches: Vec<Stretch> = runs(&voiced)
            .into_iter()
            .enumerate()
            .map(|(r, (from, to))| Stretch {
                from,
                to,
                controls: table(&format!("run{r}_controls")),
                error_db: table(&format!("run{r}_error")).data,
                costs: table(&format!("run{r}_starts")).column(0),
            })
            .collect();
        assert!(archive.get(&format!("run{}_controls", stretches.len())).is_err(), "{name}: Python fitted more stretches");
        Clip { harmonics: table("harmonics"), formants: table("an_formants"), name, f0, stretches }
    }
}

fn clips(options: &Options) -> Vec<Clip> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&options.dir)
        .expect("a readable folder")
        .map(|entry| entry.expect("a readable entry").path())
        .filter(|path| path.extension().is_some_and(|end| end == "npz"))
        .filter(|path| {
            let name = path.file_stem().expect("a file name").to_string_lossy().into_owned();
            !KEPT_BACK.iter().any(|start| name.starts_with(start))
                && (options.clips.is_empty() || options.clips.contains(&name))
        })
        .collect();
    paths.sort();
    paths.iter().map(|path| Clip::read(path)).collect()
}

fn least(values: &[f64]) -> (usize, f64) {
    values.iter().copied().enumerate().fold((0, f64::INFINITY), |best, (at, value)| if value < best.1 { (at, value) } else { best })
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len().max(1) as f64
}

/// The value a share of `values` lies at or under.
fn at_share(values: &[f64], share: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted.get(((sorted.len() as f64 * share).ceil() as usize).saturating_sub(1)).copied().unwrap_or(f64::NAN)
}

/// Run `work` on each clip, `jobs` at a time, and hand the results back in the clips' order.
fn side_by_side<T: Send>(clips: &[Clip], jobs: usize, work: impl Fn(&Clip) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, T)> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..jobs)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(clip) = clips.get(at) else { return mine };
                        mine.push((at, work(clip)));
                    }
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().expect("a fit that ends")).collect()
    });
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, value)| value).collect()
}

/// How far a frame's controls lie from Python's. LEFT's three bands follow one law, so two fits
/// that differ only in which band is which are the same sound: they are compared in order of pitch.
fn gaps(ours: &[f64], theirs: &[f64]) -> [f64; CONTROLS] {
    let sorted = |controls: &[f64]| {
        let mut left = [controls[0], controls[1], controls[2]];
        left.sort_by(f64::total_cmp);
        left
    };
    let (a, b) = (sorted(ours), sorted(theirs));
    std::array::from_fn(|j| if j < 3 { (a[j] - b[j]).abs() } else { (ours[j] - theirs[j]).abs() })
}

struct FittedStretch {
    line: String,
    frames: usize,
    seconds: f64,
    cost: f64,
    python_cost: f64,
    all_costs: f64,
    all_python_costs: f64,
    same_start: bool,
    gaps: Vec<[f64; CONTROLS]>,
    error_db: Vec<f64>,
    python_error_db: Vec<f64>,
    nfev: usize,
    calls: usize,
}

fn stretches(options: &Options, clips: &[Clip], cfg: &Settings) -> String {
    let laws = Laws::measured();
    let fitted: Vec<(f64, Vec<FittedStretch>)> = side_by_side(clips, options.jobs, |clip| {
        let tables: Vec<(Table, &[f64], Table)> = clip
            .stretches
            .iter()
            .map(|&Stretch { from, to, .. }| {
                (clip.harmonics.slice(from, to), &clip.f0[from..to], clip.formants.slice(from, to))
            })
            .collect();
        let runs: Vec<Run<'_>> =
            tables.iter().map(|(harmonics_db, f0, formants)| Run { harmonics_db, f0, formants }).collect();
        let mut clip_seconds = f64::INFINITY;
        let mut seconds = vec![f64::INFINITY; runs.len()];
        let mut fits = Vec::new();
        for _ in 0..options.repeat {
            let began = Instant::now();
            fits = if options.threads == 1 {
                runs.iter()
                    .zip(&mut seconds)
                    .map(|(run, seconds)| {
                        let began = Instant::now();
                        let fit = voiced::fit_run(laws, run.harmonics_db, run.f0, run.formants, cfg, &mut |_| Ok(()));
                        let fit = fit.expect("nobody stops it");
                        *seconds = seconds.min(began.elapsed().as_secs_f64());
                        fit
                    })
                    .collect()
            } else {
                voiced::fit_runs(laws, &runs, cfg, options.threads)
            };
            clip_seconds = clip_seconds.min(began.elapsed().as_secs_f64());
        }
        let rows = clip
            .stretches
            .iter()
            .zip(&fits)
            .zip(&seconds)
            .enumerate()
            .map(|(r, ((python, fit), &seconds))| {
                let (start, cost) = least(&fit.costs);
                let (python_start, python_cost) = least(&python.costs);
                let frames = python.to - python.from;
                let gaps: Vec<[f64; CONTROLS]> =
                    (0..frames).map(|i| gaps(fit.controls.row(i), python.controls.row(i))).collect();
                let within = gaps.iter().filter(|gaps| (0..CONTROLS).all(|j| gaps[j] <= BARS[j])).count();
                // Threads work on several stretches at once, so a stretch then has no time of its own.
                let ms = if seconds.is_finite() { format!("{:.3}", seconds * 1e3) } else { String::new() };
                let line = format!(
                    "{}\t{r}\t{}\t{frames}\t{ms}\t{cost:.4}\t{python_cost:.4}\t{:.5}\t{start}\t{python_start}\t{}\t{}\t{:.3}\t{:.3}\t{within}",
                    clip.name,
                    python.from,
                    cost / python_cost,
                    fit.work.nfev,
                    fit.work.calls,
                    mean(&fit.error_db),
                    mean(&python.error_db),
                );
                FittedStretch {
                    line,
                    frames,
                    seconds,
                    cost,
                    python_cost,
                    all_costs: fit.costs.iter().sum(),
                    all_python_costs: python.costs.iter().sum(),
                    same_start: start == python_start,
                    gaps,
                    error_db: fit.error_db.clone(),
                    python_error_db: python.error_db.clone(),
                    nfev: fit.work.nfev,
                    calls: fit.work.calls,
                }
            })
            .collect();
        (clip_seconds, rows)
    });
    let clip_seconds: Vec<f64> = fitted.iter().map(|(seconds, _)| *seconds).collect();
    let all: Vec<&FittedStretch> = fitted.iter().flat_map(|(_, rows)| rows).collect();
    let sum = |value: fn(&FittedStretch) -> f64| all.iter().map(|row| value(row)).sum::<f64>();
    let ratios: Vec<f64> = all.iter().map(|row| row.cost / row.python_cost).collect();
    let frames: usize = all.iter().map(|row| row.frames).sum();
    eprintln!("{} clips, {} stretches, {frames} voiced frames", clips.len(), all.len());
    eprintln!(
        "cost {:.1} against Python {:.1}: ratio {:.5}; over all four starts {:.5}",
        sum(|row| row.cost),
        sum(|row| row.python_cost),
        sum(|row| row.cost) / sum(|row| row.python_cost),
        sum(|row| row.all_costs) / sum(|row| row.all_python_costs)
    );
    eprintln!(
        "by stretch: mean ratio {:.5}, 5 % under {:.4}, half under {:.4}, 95 % under {:.4}, worst {:.4}; {} over 1.01, {} under 0.99",
        mean(&ratios),
        at_share(&ratios, 0.05),
        at_share(&ratios, 0.5),
        at_share(&ratios, 0.95),
        at_share(&ratios, 1.0),
        ratios.iter().filter(|&&ratio| ratio > 1.01).count(),
        ratios.iter().filter(|&&ratio| ratio < 0.99).count()
    );
    eprintln!("the same start wins in {} of {}", all.iter().filter(|row| row.same_start).count(), all.len());
    let errors: Vec<f64> = all.iter().flat_map(|row| row.error_db.iter().copied()).collect();
    let python_errors: Vec<f64> = all.iter().flat_map(|row| row.python_error_db.iter().copied()).collect();
    let error_gaps: Vec<f64> = errors.iter().zip(&python_errors).map(|(a, b)| (a - b).abs()).collect();
    eprintln!(
        "error of a frame: mean {:.4} dB against Python {:.4}; 95 % of frames within {:.3} dB of Python's",
        mean(&errors),
        mean(&python_errors),
        at_share(&error_gaps, 0.95)
    );
    let every: Vec<&[f64; CONTROLS]> = all.iter().flat_map(|row| &row.gaps).collect();
    let share = |holds: &dyn Fn(&[f64; CONTROLS]) -> bool| 100.0 * every.iter().filter(|gaps| holds(gaps)).count() as f64 / frames as f64;
    let mut line = String::from("frames within the bars, %:");
    for j in 0..CONTROLS {
        let _ = write!(line, " {} {:.1}", NAMES[j], share(&|gaps| gaps[j] <= BARS[j]));
    }
    eprintln!("{line}");
    eprintln!(
        "all six knobs at once {:.1} %, both levels {:.1} %, all ten {:.1} %",
        share(&|gaps| (0..6).all(|j| gaps[j] <= BARS[j])),
        share(&|gaps| (6..8).all(|j| gaps[j] <= BARS[j])),
        share(&|gaps| (0..CONTROLS).all(|j| gaps[j] <= BARS[j]))
    );
    eprintln!(
        "work: {} trial points, {} residual calls; {:.2} s over all clips on {} threads, longest clip {:.2} s",
        all.iter().map(|row| row.nfev).sum::<usize>(),
        all.iter().map(|row| row.calls).sum::<usize>(),
        clip_seconds.iter().sum::<f64>(),
        options.threads,
        clip_seconds.iter().copied().fold(0.0, f64::max)
    );
    if options.threads == 1 {
        eprintln!("longest stretch {:.2} s", all.iter().map(|row| row.seconds).fold(0.0, f64::max));
    }
    let mut table = String::from(
        "clip\tstretch\tfrom\tframes\tms\tcost\tpython_cost\tratio\tstart\tpython_start\tnfev\tcalls\terror_db\tpython_error_db\tframes_within_all_bars\n",
    );
    for row in &all {
        table.push_str(&row.line);
        table.push('\n');
    }
    table
}

struct FittedFrame {
    line: String,
    seconds: f64,
    cost: f64,
    error_db: f64,
    nfev: usize,
    calls: usize,
    solves: usize,
    from_anchor: bool,
}

fn frames(options: &Options, clips: &[Clip], cfg: &Settings) -> String {
    let laws = Laws::measured();
    let fitted: Vec<Vec<FittedFrame>> = side_by_side(clips, options.jobs, |clip| {
        let mut rows = Vec::new();
        for (r, stretch) in clip.stretches.iter().enumerate() {
            let mut anchor: Option<Anchor> = None;
            let mut top = -1e9_f64;
            let mut loud_before = 1.0_f64;
            for i in stretch.from..stretch.to {
                let level = voiced::frame_peak(clip.harmonics.row(i), clip.f0[i]);
                top = top.max(level);
                let loud = ((level - (top - 30.0)) / 30.0).clamp(0.25, 1.0);
                if let Some(anchor) = anchor.as_mut() {
                    anchor.band_cost = cfg.mu_band * (loud_before * loud).sqrt();
                    anchor.corner_cost = cfg.mu_corner;
                }
                loud_before = loud;
                let track = clip.formants.row(i);
                let track = [track[0], track[1], track[2]];
                let cold = if anchor.is_some() { options.cold } else { 4 };
                let mut seconds = f64::INFINITY;
                let mut kept = None;
                let mut tries = 0;
                while tries < options.repeat || (seconds > GOAL && tries < 40 * options.repeat) {
                    tries += 1;
                    let began = Instant::now();
                    let fit = voiced::fit_frame(laws, clip.harmonics.row(i), clip.f0[i], track, anchor.as_ref(), cold, cfg);
                    seconds = seconds.min(began.elapsed().as_secs_f64());
                    kept = Some(fit);
                }
                let fit = kept.expect("one repeat or more");
                rows.push(FittedFrame {
                    line: format!(
                        "{}\t{r}\t{i}\t{:.4}\t{:.4}\t{:.3}\t{}\t{}\t{}",
                        clip.name,
                        seconds * 1e3,
                        fit.cost,
                        fit.error_db,
                        fit.work.nfev,
                        fit.work.calls,
                        u8::from(fit.from_anchor)
                    ),
                    seconds,
                    cost: fit.cost,
                    error_db: fit.error_db,
                    nfev: fit.work.nfev,
                    calls: fit.work.calls,
                    solves: fit.work.solves,
                    from_anchor: fit.from_anchor,
                });
                anchor = Some(Anchor { controls: fit.controls, band_cost: 0.0, corner_cost: 0.0 });
            }
        }
        rows
    });
    let all: Vec<&FittedFrame> = fitted.iter().flatten().collect();
    let count = all.len() as f64;
    let ms: Vec<f64> = all.iter().map(|row| row.seconds * 1e3).collect();
    eprintln!("{} clips, {} frames, one at a time, {} cold starts beside the frame before", clips.len(), all.len(), options.cold);
    eprintln!(
        "summed cost {:.1}, mean error {:.4} dB; {} frames kept the solve from the frame before",
        all.iter().map(|row| row.cost).sum::<f64>(),
        all.iter().map(|row| row.error_db).sum::<f64>() / count,
        all.iter().filter(|row| row.from_anchor).count()
    );
    eprintln!(
        "a frame: mean {:.3} ms, half under {:.3}, 95 % under {:.3}, 99 % under {:.3}, worst {:.3}; {} frames over {} ms",
        mean(&ms),
        at_share(&ms, 0.5),
        at_share(&ms, 0.95),
        at_share(&ms, 0.99),
        at_share(&ms, 1.0),
        all.iter().filter(|row| row.seconds > GOAL).count(),
        GOAL * 1e3
    );
    eprintln!(
        "a frame: {:.1} solves, {:.0} trial points (most {}), {:.0} residual calls",
        all.iter().map(|row| row.solves).sum::<usize>() as f64 / count,
        all.iter().map(|row| row.nfev).sum::<usize>() as f64 / count,
        all.iter().map(|row| row.nfev).max().unwrap_or(0),
        all.iter().map(|row| row.calls).sum::<usize>() as f64 / count
    );
    let mut table = String::from("clip\tstretch\tframe\tms\tcost\terror_db\tnfev\tcalls\tfrom_anchor\n");
    for row in &all {
        table.push_str(&row.line);
        table.push('\n');
    }
    table
}

fn main() {
    let options = options();
    let cfg = Settings::default();
    let clips = clips(&options);
    let began = Instant::now();
    let table = if options.frames { frames(&options, &clips, &cfg) } else { stretches(&options, &clips, &cfg) };
    eprintln!("the whole run took {:.1} s with {} clips side by side", began.elapsed().as_secs_f64(), options.jobs);
    if let Some(path) = &options.out {
        std::fs::write(path, table).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
}
