//! Lays the noise fit and the hiss rules of any clip beside the Python package's, step by step.
//!
//!     cargo run --release -p ps3300-plan --example noise_parity -- [--solves] [--places] [--brief] \
//!         [--wavs WAV_DIR] STAGES_DIR SOLVES_DIR [NAME ...]
//!
//! STAGES_DIR holds what `tests/reference/stage_dump.py` wrote (NAME.npz) and SOLVES_DIR what
//! `tests/reference/noise_dump.py` wrote (NAME.noise.npz). With no NAME every clip in SOLVES_DIR
//! is read. `--wavs` also reads each clip's recording, NAME.wav, and compares the levels the fits
//! aim at. `--solves` lists every solve that took another path than Python's from the same start,
//! or ended at another cost. `--places` lists where in a clip the noise asks the synth for
//! something else than Python's.
//! `--brief` prints of each clip's rows only those over their bars. All output goes to stderr.

#[path = "../tests/support/noise_rows.rs"]
mod noise_rows;
#[path = "../tests/support/mod.rs"]
mod support;

use std::path::{Path, PathBuf};
use std::time::Instant;

use noise_rows::{FrameTally, SolveTally, Solves, StretchTally};
use ps3300_plan::analysis::HOP_S;
use ps3300_plan::npy::Npz;
use support::Reference;

/// What Python made of a clip, with its recording when there is a folder of them. The noise fit
/// itself reads no samples: every input of it is in the dump.
fn load(dir: &Path, name: &str, wavs: Option<&Path>) -> Reference {
    if let Some(wavs) = wavs {
        return Reference::load(dir, name, &wavs.join(format!("{name}.wav"))).unwrap_or_else(|error| panic!("{error}"));
    }
    let path = dir.join(format!("{name}.npz"));
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let stages = Npz::parse(&bytes).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    Reference { name: name.to_string(), samples: Vec::new(), sr: 48000, stages, dir: dir.to_path_buf() }
}

/// Whether a clip is one of those kept unheard for a listening test. None of them is read here.
fn is_reserved(name: &str) -> bool {
    ["held-", "h2-", "h3-"].iter().any(|start| name.starts_with(start))
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("a folder of solve dumps")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|file| file.strip_suffix(".noise.npz").map(str::to_string))
        .filter(|name| !is_reserved(name))
        .collect();
    names.sort();
    names
}

fn share(part: usize, whole: usize) -> f64 {
    100.0 * part as f64 / whole.max(1) as f64
}

fn frames_line(tally: &FrameTally) -> String {
    format!(
        "{} noise frames: other notes {}, other shape {}, knobs within 0.02 {:.1} % (all of them in {:.1} % of the frames), \
         levels within 0.5 dB {:.1} % (all in {:.1} %), sound within 1 dB {:.1} % (largest {:.2} dB), \
         mean error {:.4} dB against {:.4}, cost {:+.2} %",
        tally.frames,
        tally.other_notes,
        tally.other_shape,
        share(tally.knobs_near, tally.knobs),
        share(tally.knob_frames, tally.frames),
        share(tally.levels_near, tally.levels),
        share(tally.level_frames, tally.frames),
        share(tally.sounds_near, tally.frames),
        tally.sound_gap,
        tally.error / tally.frames.max(1) as f64,
        tally.python_error / tally.frames.max(1) as f64,
        100.0 * (tally.cost / tally.python_cost.max(1e-9) - 1.0),
    )
}

/// One run of frames that differ from Python's, by its time in the clip.
fn place_line(name: &str, (from, to, tally): &(usize, usize, FrameTally)) -> String {
    format!(
        "{name} {:.2} to {:.2} s: {} frames, other notes in {}, another shape in {}, a knob over 0.02 in {}, \
         a level over 0.5 dB in {}, sound at most {:.2} dB apart, error {:.4} dB against {:.4}",
        *from as f64 * HOP_S,
        *to as f64 * HOP_S,
        tally.frames,
        tally.other_notes,
        tally.other_shape,
        tally.frames - tally.knob_frames,
        tally.frames - tally.level_frames,
        tally.sound_gap,
        tally.error / tally.frames.max(1) as f64,
        tally.python_error / tally.frames.max(1) as f64,
    )
}

fn main() {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| {
        let had = arguments.len();
        arguments.retain(|argument| argument != name);
        arguments.len() < had
    };
    let (list_solves, list_places, brief) = (flag("--solves"), flag("--places"), flag("--brief"));
    let wavs = arguments.iter().position(|argument| argument == "--wavs").map(|at| {
        arguments.remove(at);
        assert!(at < arguments.len(), "--wavs takes a folder");
        PathBuf::from(arguments.remove(at))
    });
    assert!(arguments.len() >= 2, "give the folder of stage dumps and the folder of solve dumps");
    let (stages, solves) = (PathBuf::from(&arguments[0]), PathBuf::from(&arguments[1]));
    let names = if arguments.len() > 2 { arguments[2..].to_vec() } else { names_in(&solves) };
    assert!(!names.iter().any(|name| is_reserved(name)), "a reserved clip is not read");
    let (mut all_solves, mut all_fits) = (SolveTally::default(), StretchTally::default());
    let mut all_frames = [FrameTally::default(); 3];
    let (mut seconds, mut python_seconds) = (Vec::new(), 0.0);
    for name in &names {
        let reference = load(&stages, name, wavs.as_deref());
        let python = Solves::load(&solves.join(format!("{name}.noise.npz"))).unwrap_or_else(|error| panic!("{error}"));
        let mut rows = Vec::new();
        if wavs.is_some() {
            noise_rows::target_rows(&reference, &mut rows);
        }
        if list_solves {
            noise_rows::list_other_paths(&reference, &python);
        }
        let solve_tally = noise_rows::solve_rows(&reference, &python, &mut rows);
        let fit_tally = noise_rows::stretch_rows(&reference, &python, &mut rows);
        let began = Instant::now();
        let mut fitted = noise_rows::clip_fit(&reference);
        let fit_seconds = began.elapsed().as_secs_f64();
        let frame_tally = noise_rows::clip_rows(&reference, &fitted, &mut rows);
        let overlay_tally = noise_rows::hiss_rows(&reference, &mut rows);
        let began = Instant::now();
        noise_rows::lay_over(&reference, &mut fitted);
        let overlay_seconds = began.elapsed().as_secs_f64();
        let chain_tally = noise_rows::chain_rows(&reference, &fitted, &mut rows);
        eprintln!("{name}");
        for row in rows.iter().filter(|row| !brief || !row.holds()) {
            eprintln!("  {}", row.line());
        }
        eprintln!(
            "  {} solves from Python's start: {} by the same path, {} at the same cost, {} over by 1 %, {} under by 1 %",
            solve_tally.solves, solve_tally.same_path, solve_tally.same_cost, solve_tally.worse, solve_tally.better
        );
        eprintln!("  noise fit: {}", frames_line(&frame_tally));
        eprintln!("  overlay on Python's fit: {}", frames_line(&overlay_tally));
        eprintln!("  both: {}", frames_line(&chain_tally));
        if list_places {
            for place in noise_rows::places(&fitted, &noise_rows::python_fit(&reference, "n_")) {
                eprintln!("  place: {}", place_line(name, &place));
            }
        }
        eprintln!("  {fit_seconds:.2} s and {overlay_seconds:.2} s for the overlay, {:.1} s in Python for both", python.seconds);
        all_solves.add(&solve_tally);
        all_fits.add(&fit_tally);
        for (all, tally) in all_frames.iter_mut().zip([&frame_tally, &overlay_tally, &chain_tally]) {
            all.add(tally);
        }
        seconds.push(fit_seconds + overlay_seconds);
        python_seconds += python.seconds;
    }
    eprintln!("all {} clips", names.len());
    eprintln!(
        "  {} solves from Python's start: {:.1} % by the same path, {:.1} % at the same cost, {} over by 1 %, {} under by 1 %, \
         all costs together {:+.4} %",
        all_solves.solves,
        share(all_solves.same_path, all_solves.solves),
        share(all_solves.same_cost, all_solves.solves),
        all_solves.worse,
        all_solves.better,
        100.0 * (all_solves.cost / all_solves.python_cost - 1.0)
    );
    eprintln!(
        "  {} stretch fits: {} with another choice, error a frame together {:+.4} %; of {} stretches tried in two {} cut elsewhere",
        all_fits.fits,
        all_fits.other_choice,
        100.0 * (all_fits.error / all_fits.python_error - 1.0),
        all_fits.tried,
        all_fits.cut_elsewhere
    );
    for (what, tally) in ["noise fit", "overlay on Python's fit", "both"].into_iter().zip(&all_frames) {
        eprintln!("  {what}: {}", frames_line(tally));
    }
    let (all, longest) = (seconds.iter().sum::<f64>(), seconds.iter().copied().fold(0.0, f64::max));
    eprintln!("  {all:.1} s here on one thread, {longest:.2} s the longest clip, {python_seconds:.0} s in Python");
}
