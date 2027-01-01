//! Speed of the analysis paths: the timing harness. The sameness of the new
//! routines to the old ones is tested beside them, against test-only copies of the old ones
//! (`analysis.rs`, `voice.rs`).
//!
//! `time_paths` is ignored in the normal run. It times each path once per process after one
//! untimed warm-up and prints one line per path to stderr:
//! `speed path=<name> sr=<rate> ms=<milliseconds>`. A comparison builds the harness at the old
//! code and at the new, runs the two binaries alternately, at least 30 times each, and reads the
//! paired differences: `cargo test --release -p ps3300-audio --test analysis_speed -- --ignored
//! time_paths`. `SPEED_PATHS` (comma separated names) and `SPEED_RATES` (comma separated rates)
//! narrow it. The paths, each on a seeded 30 s take at 48 and 192 kHz unless named otherwise:
//! `note30` one note held 30 s; `notes15` 15 notes of 1.5 s, as measure reads them;
//! `centroid30`; `voice30` a sung line through `voice::analyze`; `resample30` its resampling to
//! 10 kHz alone; `live_per_read` one `LiveVoice` reading, of 200 taken 10 ms apart; `beat30`
//! `beat::estimate` over the take; `beatwin_estimate` one reading of a 10 s beat window, as the
//! beat servo takes once per window; `spawn16` starting and joining 16 scoped threads.
//!
//! The run of 2026-12-14 (32 rounds, each running the old build, the new build with one frame
//! thread, and the new build, in turn; 16 cores; load average 3.3 at the start and 5.6 at the end,
//! with other worktrees' `cargo test --workspace` running) gave these medians, old to new, ms:
//!
//! | path | 48 kHz | 192 kHz |
//! | :--- | ---: | ---: |
//! | note30 | 209 to 27 | 776 to 70 |
//! | notes15 | 151 to 24 | 564 to 72 |
//! | centroid30 | 88 to 8.8 | 373 to 35 |
//! | voice30 | 578 to 206 | 2319 to 818 |
//! | resample30 | 206 to 7.2 | 839 to 39 |
//! | live_per_read | 0.307 to 0.041 | 1.246 to 0.164 |
//!
//! The same run's paired differences, old minus new, mean and 95 % interval (t at 30 df), ms:
//!
//! | path | 48 kHz | 192 kHz |
//! | :--- | ---: | ---: |
//! | note30 | 181.7 (179.2 to 184.2) | 706.1 (699.2 to 713.1) |
//! | notes15 | 124.2 (117.5 to 130.9) | 486.5 (479.8 to 493.1) |
//! | centroid30 | 78.3 (75.9 to 80.8) | 337.3 (334.1 to 340.6) |
//! | voice30 | 370.0 (363.0 to 377.1) | 1495.6 (1481.4 to 1509.7) |
//! | resample30 | 201.3 (198.1 to 204.5) | 802.8 (795.5 to 810.2) |
//! | live_per_read | 0.266 (0.264 to 0.267) | 1.081 (1.069 to 1.092) |
//!
//! Spread of the new build, 10th to 90th percentile: note30 23.6 to 33.4 ms at 48 kHz and 63.2
//! to 82.6 ms at 192 kHz; voice30 784.5 to 869.6 ms at 192 kHz.
//!
//! What a tool call gains: in `measure` (then `measure_notes`) the analysis (`notes15`) was about 0.5 % of a call
//! at 48 kHz and 1.8 % at 192 kHz, since the call spends at least 30 s playing and recording. The
//! file-based paths (the reference `measure` reads from `reference_wav`, a voice read from a file) are all analysis and gain
//! the whole figure.
//!
//! Left out on the profile: an FFT autocorrelation in `beat.rs` (one 10 s servo window reads in
//! about 2.5 ms) and reusing the live spectrum's buffer (about 2 % of a live reading in the
//! profile, not timed alone; it would need `&mut self` or a lock).
//!
//! Reused buffers alone (one thread) took 15 to 21 % off the frame loops; the rest is the
//! threads. The beat paths, which the change does not touch, moved under 2 %. `spawn16`, the
//! same code in every build, read 0.017 to 0.025 ms faster in the new build (95 % intervals just
//! clear of zero): differences that small on a path that short are layout and load, not the
//! change. What is left of `voice30` and of a live reading is mostly `gesture::PitchTracker::f0`.

use std::time::Instant;

use ps3300_audio::analysis::NoteWindow;
use ps3300_audio::beat::{self, BeatEstimator, BeatOptions};
use ps3300_audio::voice::{self, LiveVoice, synthetic};
use ps3300_audio::Analyzer;

/// Length of the long take every whole-take path reads, seconds.
const TAKE_S: f32 = 30.0;

/// White noise, deterministic (the generator `analysis.rs`'s tests use), RMS `rms`.
fn noise(len: usize, rms: f32, mut seed: u32) -> Vec<f32> {
    (0..len)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            rms * 1.732 * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
        })
        .collect()
}

/// A tone of `partials` harmonics at 1/n whose pitch at time t is `hz(t)` and whose gain is
/// `gain(t)`, plus noise 60 dB under it.
fn tone(sr: u32, seconds: f32, partials: u32, hz: impl Fn(f64) -> f64, gain: impl Fn(f64) -> f64, seed: u32) -> Vec<f32> {
    let n = (seconds * sr as f32) as usize;
    let fs = f64::from(sr);
    let mut phase = 0.0f64;
    let hiss = noise(n, 0.3e-3, seed);
    (0..n)
        .map(|i| {
            let t = i as f64 / fs;
            let f = hz(t);
            let s: f64 = (1..=partials).map(|k| (std::f64::consts::TAU * f64::from(k) * phase).sin() / f64::from(k)).sum();
            phase = (phase + f / fs).fract();
            (0.3 * gain(t) * s) as f32 + hiss[i]
        })
        .collect()
}

/// One note held for the whole take: A3 with a 5.5 Hz, 20 cent vibrato.
fn held_take(sr: u32) -> Vec<f32> {
    tone(sr, TAKE_S, 12, |t| 220.0 * 2f64.powf(20.0 * (std::f64::consts::TAU * 5.5 * t).sin() / 1200.0), |_| 1.0, 11)
}

/// What measure reads: 15 notes of 1.5 s, each followed by 0.5 s of silence, rising by a
/// semitone from A2.
fn note_take(sr: u32) -> (Vec<f32>, Vec<NoteWindow>) {
    let x = tone(
        sr,
        TAKE_S,
        12,
        |t| 110.0 * 2f64.powf((t / 2.0).floor() / 12.0),
        |t| if t % 2.0 < 1.5 { 1.0 } else { 0.0 },
        13,
    );
    let windows = (0..15)
        .map(|i| {
            let start_s = 2.0 * i as f32;
            NoteWindow { expected_midi: 45.0 + i as f32, start_s, off_s: start_s + 1.5, end_s: start_s + 2.0 }
        })
        .collect();
    (x, windows)
}

/// A sung line for the voice paths: "ah" on a slow rise and fall, a 5 Hz vibrato, a breath every
/// 3 s.
fn voice_take(sr: u32, seconds: f32) -> Vec<f32> {
    let x = synthetic::voice(
        sr,
        seconds,
        |t| (t % 3.0 < 2.6).then(|| 50.0 + 4.0 * ((t / 3.0).floor() % 4.0) + 0.3 * (std::f32::consts::TAU * 5.0 * t).sin()),
        |_| 0.5,
        |_| synthetic::AH.to_vec(),
        None,
    );
    let hiss = noise(x.len(), 0.3e-3, 17);
    x.iter().zip(&hiss).map(|(a, b)| a + b).collect()
}

/// Two partials 2.5 Hz apart around 440 Hz, the upper at half the lower.
fn beat_take(sr: u32, seconds: f32) -> Vec<f32> {
    let n = (seconds * sr as f32) as usize;
    let fs = f64::from(sr);
    let hiss = noise(n, 0.3e-3, 19);
    (0..n)
        .map(|i| {
            let t = i as f64 / fs;
            let s = (std::f64::consts::TAU * 440.0 * t).sin() + 0.5 * (std::f64::consts::TAU * 442.5 * t).sin();
            (0.3 * s) as f32 + hiss[i]
        })
        .collect()
}

/// Milliseconds `f` takes, after one untimed run.
fn timed<R>(mut f: impl FnMut() -> R) -> f64 {
    std::hint::black_box(f());
    let t = Instant::now();
    std::hint::black_box(f());
    t.elapsed().as_secs_f64() * 1000.0
}

fn listed(var: &str, name: &str) -> bool {
    std::env::var(var).map_or(true, |v| v.split(',').any(|s| s.trim() == name))
}

#[test]
#[ignore]
fn time_paths() {
    for sr in [48_000u32, 192_000] {
        if !listed("SPEED_RATES", &sr.to_string()) {
            continue;
        }
        let report = |path: &str, ms: f64| eprintln!("speed path={path} sr={sr} ms={ms:.3}");
        let an = Analyzer::new(sr);
        if listed("SPEED_PATHS", "note30") {
            let x = held_take(sr);
            let w = NoteWindow { expected_midi: 57.0, start_s: 0.2, off_s: TAKE_S - 0.2, end_s: TAKE_S };
            report("note30", timed(|| an.analyze_note(&x, &w)));
        }
        if listed("SPEED_PATHS", "notes15") {
            let (x, windows) = note_take(sr);
            report("notes15", timed(|| windows.iter().map(|w| an.analyze_note(&x, w)).collect::<Vec<_>>()));
        }
        if listed("SPEED_PATHS", "centroid30") {
            let x = held_take(sr);
            report("centroid30", timed(|| an.centroid_track(&x, 0.0, TAKE_S)));
        }
        if listed("SPEED_PATHS", "voice30") || listed("SPEED_PATHS", "resample30") {
            let x = voice_take(sr, TAKE_S);
            if listed("SPEED_PATHS", "voice30") {
                report("voice30", timed(|| voice::analyze(&x, sr)));
            }
            if listed("SPEED_PATHS", "resample30") {
                report("resample30", timed(|| voice::resample(&x, sr, voice::LPC_RATE)));
            }
        }
        if listed("SPEED_PATHS", "live") {
            // 200 readings 10 ms apart, as the policy runner takes them; reported per reading.
            let x = voice_take(sr, 2.5);
            let live = LiveVoice::new(sr, -50.0);
            let n = live.window_len();
            let bands = [[100.0, 300.0], [300.0, 1000.0], [1000.0, 3000.0], [3000.0, 8000.0]];
            let ends: Vec<usize> = (0..200).map(|i| n + i * sr as usize / 100).collect();
            let ms = timed(|| ends.iter().map(|&e| live.read_with_bands(&x[e - n..e], &bands)).collect::<Vec<_>>());
            report("live_per_read", ms / ends.len() as f64);
        }
        if listed("SPEED_PATHS", "beat30") {
            let x = beat_take(sr, TAKE_S);
            report("beat30", timed(|| beat::estimate(&x, sr, 441.0, BeatOptions::default())));
        }
        if listed("SPEED_PATHS", "spawn16") {
            // What starting and joining 16 scoped threads costs, beside the frames they share.
            report("spawn16", timed(|| std::thread::scope(|s| (0..16).for_each(|_| drop(s.spawn(|| ()))))));
        }
        if listed("SPEED_PATHS", "beatwin") {
            // The servo's longest window, 10 s, read once per window: the reading alone.
            let mut e = BeatEstimator::new(sr, 441.0, BeatOptions { window_s: 10.0, ..BeatOptions::default() });
            e.push(&beat_take(sr, 10.5));
            assert!(e.ready());
            report("beatwin_estimate", timed(|| e.estimate()));
        }
    }
}
