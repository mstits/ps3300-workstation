//! Run by hand over recorded voices. Nothing is played and nothing is written.
//!
//! `PS3300_TAKES` is a text file with one WAV's path on each line; at most `MOST_S` of each is read.
//!
//! - `bands_over_recorded_takes`: where the voices put the three bands of Match's figure, and where
//!   Match puts the synth for them. The live reader reads every take and the runner follows it as a
//!   run would, 100 ticks a second with no key held. `PS3300_DARKER` tilts every voice's envelope
//!   down by that many dB an octave, for a microphone darker than the takes' own.
//! - `the_lopsided_window_brings_match_nearer_in_time`: how long after the voice Match's answer fits
//!   it best, and how well it fits there, with the envelope read through each `EnvelopeWindow`; how
//!   many takes show it alone and how far the choice of takes moves it; and how much a resonator
//!   knob and the envelope move on held notes.
//! - `a_reading_at_192_khz_through_each_window`: what one reading costs. It needs no takes.
//!
//! ```text
//! PS3300_TAKES=takes.txt cargo test --release -p ps3300-mcp --test match_bands -- --ignored --nocapture
//! ```

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use ps3300_audio::voice::{self, EnvelopeWindow, LiveVoice, LiveVoiceFrame};
use ps3300_audio::wav;
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::policy::{Policy, PolicyInputs, Runner, STAGE_SENSITIVITY_DB, TICK_HZ, match_mode};
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::voice_match::{
    BAND_EDGES_HZ, BAND_MIDDLES_DB, BAND_TRAVEL_DB, ENVELOPE_POINTS, MatchLook, Matched, VoiceMatch, envelope_hz,
};

/// The most read of one take, seconds.
const MOST_S: usize = 12;

/// Every tick of `path` with a pitched voice.
fn looks(path: &Path, darker: f64) -> Vec<MatchLook> {
    let (x, sr) = wav::read_mono(path, None).unwrap();
    let x = &x[..x.len().min(MOST_S * sr as usize)];
    let policy = Policy::new(match_mode(STAGE_SENSITIVITY_DB)).unwrap();
    let mut live = SemanticPatch::default().applied(policy.spec().setup.as_ref().unwrap()).to_hardware(Default::default());
    let mut reader = LiveVoice::new(sr, policy.voice_gate_dbfs());
    let mut runner = Runner::new(policy);
    let n = reader.window_len();
    let mut out = Vec::new();
    for (tick, end) in (n..=x.len()).step_by(sr as usize / TICK_HZ as usize).enumerate() {
        reader.set_trim_db(runner.trim_db());
        let (f, bands) = reader.read_with_bands(&x[end - n..end], runner.policy().voice_bands());
        let envelope_db = f.envelope_db.map(|e| std::array::from_fn(|i| e[i] - (darker * (envelope_hz()[i] / 1000.0).log2()) as f32));
        let inputs = PolicyInputs {
            time_s: tick as f64 / TICK_HZ,
            level_dbfs: Some(f.level_dbfs),
            pitch_midi: f.midi,
            f1_hz: f.f1_hz,
            f2_hz: f.f2_hz,
            f3_hz: f.f3_hz,
            band_dbfs: bands,
            unvoiced: Some(if f.unvoiced { 1.0 } else { 0.0 }),
            hf_centroid_hz: f.hf_centroid_hz,
            consonant_dbfs: Some(f.consonant_dbfs),
            burst_dbfs: Some(f.burst_dbfs),
            hf_share: f.hf_share,
            air_db: f.air_db,
            cpp_db: f.cpp_db,
            tilt_db: f.tilt_db,
            h1_a1_db: f.h1_a1_db,
            pulse_ms: f.pulse_ms,
            envelope_db,
            under_gate_midi: f.under_gate_midi,
            ..Default::default()
        };
        let writes = runner.tick(inputs.time_s, &inputs, &live);
        runner.take_notes();
        out.extend(runner.match_look(&inputs.keys, &live, &writes).filter(|l| l.heard.is_some()));
        apply(&mut live, &writes);
    }
    out
}

fn apply(live: &mut HardwarePatch, writes: &[ps3300_core::policy::Write]) {
    writes.iter().for_each(|w| live.set(w.target, w.cc, w.value));
}

fn quantiles(mut x: Vec<f32>) -> String {
    x.sort_by(f32::total_cmp);
    [0.0, 0.01, 0.05, 0.5, 0.95, 0.99, 1.0].map(|q| format!("{:7.1}", x[((x.len() - 1) as f64 * q).round() as usize])).join("")
}

/// The paths in `PS3300_TAKES`.
fn takes() -> Vec<String> {
    let list = std::fs::read_to_string(std::env::var("PS3300_TAKES").unwrap()).unwrap();
    list.lines().filter(|l| !l.is_empty()).map(String::from).collect()
}

/// What `read` gives for each take, on four threads, in no order.
fn over<T: Send>(takes: &[String], read: impl Fn(&Path) -> T + Sync) -> Vec<T> {
    let (next, all) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some(take) = takes.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let found = read(Path::new(take));
                    all.lock().unwrap().push(found);
                }
            });
        }
    });
    all.into_inner().unwrap()
}

/// The rate every take is read at here, Hz, and the samples between two moments compared, 2.5 ms.
const RATE: u32 = 48_000;
const STEP: usize = 120;
/// Moments between Match's ticks, 10 ms, and from the end of the 40 ms Hann window back to its
/// middle, 20 ms.
const TICK: usize = 4;
const MIDDLE: usize = 8;
/// The delays tried: 0 to 60 ms in steps of 2.5.
const DELAYS: usize = 25;
/// The pitch groups the pass mark holds in, Hz.
const GROUPS: [(&str, f64, f64); 3] = [("under 160 Hz", 0.0, 160.0), ("160 to 300 Hz", 160.0, 300.0), ("over 300 Hz", 300.0, f64::MAX)];
/// The pass mark: the best delay falls by at least this, ms, and the error there rises by at most
/// this, dB.
const SOONER_MS: f64 = 8.0;
const WORSE_DB: f64 = 0.2;
/// A tick is on a held note when the pitch stood within this of it, semitones, at each of so many
/// ticks before, 200 ms.
const HELD_SEMITONES: f32 = 0.3;
const HELD_TICKS: usize = 20;
/// On held notes the lopsided window may move a resonator knob by at most this many CCs a tick more
/// than the Hann window does, and the envelope by at most this many times as far. The bounds were set
/// between the window as it is and the 26 and 4 ms read once that it was first. They hold in a pitch
/// group with this many held ticks; with fewer the figures are only shown.
const HELD_MORE_CC: f64 = 0.15;
const HELD_TIMES_DB: f64 = 1.5;
const HELD_LEAST: usize = 500;
/// A take is asked to pass alone in a pitch group from this many moments up, half a second.
const ALONE_LEAST: usize = 200;
/// Times the takes are drawn again, with some twice and some left out.
const DRAWS: usize = 200;

type Shape = [f64; ENVELOPE_POINTS];

/// An envelope as Match compares it (`shape` in ps3300-core's voice_match.rs).
fn shape(db: Shape) -> Shape {
    let peak = db.iter().copied().fold(f64::MIN, f64::max);
    let held = db.map(|v| (v - peak).max(-35.0));
    let mean = held.iter().sum::<f64>() / ENVELOPE_POINTS as f64;
    held.map(|v| v - mean)
}

fn rms(a: &Shape, b: &Shape) -> f64 {
    (a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f64>() / ENVELOPE_POINTS as f64).sqrt()
}

/// The shape the model gives for Match's settings. ps3300-core keeps its model private, so this is a
/// copy of `panel_power` there; `answers` checks it against `Matched::error_db` on every tick.
fn sounded(found: &Matched) -> Shape {
    const LOG_HZ: [f64; 3] = [1.8462, 1.8421, 1.8389];
    const LOG_Q: [f64; 3] = [1.504, 1.393, 1.4376];
    const LOG_GAIN: [f64; 3] = [0.0, -0.037124, 0.015306];
    let mut power = [1e-12; ENVELOPE_POINTS];
    for p in 0..3 {
        // C3, the key the model was fitted on.
        let c = found.cutoff_on(p, 48);
        let corner = 10f64.powf(0.81845 + 7.7626 * c - 8.4595 * c * c + 4.667 * c * c * c);
        for (power, hz) in power.iter_mut().zip(envelope_hz()) {
            let (mut re, mut im) = (0.17123, 0.0);
            for k in 0..3 {
                let r = found.reso[p][k];
                let log_hz = LOG_HZ[k] + 2.2044 * r - 0.029968 * r * r;
                let damp = (-(LOG_Q[k] - 0.017315 * (log_hz - 3.0))).exp();
                let w = hz / 10f64.powf(log_hz);
                let (x, y) = (1.0 - w * w, w * damp);
                let gain = -1.8588 * LOG_GAIN[k].exp() / (x * x + y * y);
                re += gain * y * y;
                im += gain * y * x;
            }
            let x = hz / corner;
            let low = (1.0 - x * x).powi(2) + (x * (-0.052165f64).exp()).powi(2);
            *power += 10f64.powf(found.under_db[p] / 10.0) * (200.0 / hz).powi(2) * (re * re + im * im) / low;
        }
    }
    shape(power.map(|v| 10.0 * v.log10()))
}

/// The pitch group of a MIDI pitch.
fn group_of(midi: f32) -> Option<usize> {
    let hz = 440.0 * ((f64::from(midi) - 69.0) / 12.0).exp2();
    GROUPS.iter().position(|g| hz >= g.1 && hz < g.2)
}

/// How far things moved from one tick to the next through one window.
#[derive(Default)]
struct Moves {
    /// A resonator knob, CCs, for each tick: the mean of the nine.
    knob: Vec<f64>,
    /// For each pitch group, the same and the envelope's shape, dB rms, for each tick on a held note.
    held: [Vec<(f64, f64)>; 3],
}

/// The shape Match's settings sound at each moment of `heard`, 2.5 ms apart. They are found again
/// every `TICK` moments and stand between. With them, how far the settings and the voice moved.
fn answers(heard: &[Option<LiveVoiceFrame>]) -> (Vec<Option<Shape>>, Moves) {
    let mut search = VoiceMatch::default();
    let (mut now, mut moves) = (None, Moves::default());
    // The pitch of every tick so far, and the shape of the last when it had one.
    let (mut pitches, mut last): (Vec<Option<f32>>, Option<Shape>) = (Vec::new(), None);
    let sounds = heard
        .iter()
        .enumerate()
        .map(|(i, f)| {
            if i % TICK != 0 {
                return now;
            }
            let f = f.as_ref().expect("every tick is read");
            pitches.push(f.midi);
            let before = last.take();
            let (Some(e), Some(midi)) = (f.envelope_db, f.midi) else { return now };
            let was = search.found().copied();
            search.follow(&e);
            let found = search.found().unwrap();
            let voice = shape(e.map(f64::from));
            if let Some(was) = was {
                let knobs = found.reso.iter().flatten().zip(was.reso.iter().flatten());
                let knob = knobs.map(|(a, b)| 127.0 * (a - b).abs()).sum::<f64>() / 9.0;
                moves.knob.push(knob);
                let held = pitches.len() > HELD_TICKS
                    && pitches[pitches.len() - 1 - HELD_TICKS..].iter().all(|p| p.is_some_and(|p| (p - midi).abs() < HELD_SEMITONES));
                if let (true, Some(before), Some(group)) = (held, before, group_of(midi)) {
                    moves.held[group].push((knob, rms(&before, &voice)));
                }
            }
            last = Some(voice);
            let sound = sounded(found);
            let error = rms(&sound, &voice);
            assert!((error - found.error_db).abs() < 1e-3, "the copy of the model reads {error} dB where Match reads {}", found.error_db);
            now = Some(sound);
            now
        })
        .collect();
    (sounds, moves)
}

/// For the Hann window and then the lopsided one, for each pitch group, for each delay: how far
/// Match's answer stood from the voice that long before, dB, at every pitched moment. The voice at a
/// moment is its envelope through the Hann window centred there.
type Misses = [[Vec<Vec<f64>>; 3]; 2];

/// One take's `Misses`, and the moves of `answers` through each window.
fn misses(path: &Path) -> (Misses, [Moves; 2]) {
    let (x, from) = wav::read_mono(path, None).unwrap();
    let mut x = voice::resample(&x[..x.len().min(MOST_S * from as usize)], from, RATE);
    // Quiet takes are lifted to a -6 dBFS peak, so one gate serves all.
    let peak = x.iter().fold(1e-9f32, |a, v| a.max(v.abs()));
    x.iter_mut().for_each(|v| *v *= 0.5 / peak);
    let reader = |w| LiveVoice::with_envelope_window(RATE, -45.0, w);
    let (hann, lopsided) = (reader(EnvelopeWindow::Hann), reader(EnvelopeWindow::Lopsided));
    let n = hann.window_len();
    let ends: Vec<usize> = (n..=x.len()).step_by(STEP).collect();
    let before: Vec<_> = ends.iter().map(|&e| Some(hann.read(&x[e - n..e]))).collect();
    let after: Vec<_> = ends.iter().enumerate().map(|(i, &e)| (i % TICK == 0).then(|| lopsided.read(&x[e - n..e]))).collect();
    // Of the voice centred on each moment: its pitch group and its shape.
    let truth: Vec<Option<(usize, Shape)>> = (0..ends.len())
        .map(|i| {
            let f = before.get(i + MIDDLE)?.as_ref()?;
            Some((group_of(f.midi?)?, shape(f.envelope_db?.map(f64::from))))
        })
        .collect();
    let mut out: Misses = std::array::from_fn(|_| std::array::from_fn(|_| vec![Vec::new(); DELAYS]));
    let [(hann_sounds, hann_moves), (lopsided_sounds, lopsided_moves)] = [&before, &after].map(|heard| answers(heard));
    for (out, sounds) in out.iter_mut().zip([hann_sounds, lopsided_sounds]) {
        // The moments every delay can be read at, so one delay is not scored on more than another.
        for i in DELAYS - 1..ends.len() {
            if before[i].is_none_or(|f| f.midi.is_none()) {
                continue;
            }
            let Some(sound) = &sounds[i] else { continue };
            for d in 0..DELAYS {
                if let Some((group, voice)) = &truth[i - d] {
                    out[*group][d].push(rms(sound, voice));
                }
            }
        }
    }
    (out, [hann_moves, lopsided_moves])
}

/// The delay with the least median error, ms, that error, dB, and the medians at every delay.
fn best(misses: Vec<Vec<f64>>) -> (f64, f64, Vec<f64>) {
    let medians: Vec<f64> = misses
        .into_iter()
        .map(|mut m| {
            let half = m.len() / 2;
            *m.select_nth_unstable_by(half, f64::total_cmp).1
        })
        .collect();
    let d = (0..DELAYS).min_by(|&a, &b| medians[a].total_cmp(&medians[b])).unwrap();
    (d as f64 * 2.5, medians[d], medians)
}

/// How much sooner the lopsided window's best delay is over `takes` in one pitch group, ms, and how
/// much worse the error there, dB, from one moment in every `step`.
fn gain(takes: &[&Misses], group: usize, step: usize) -> (f64, f64) {
    let [hann, lopsided] = [0, 1].map(|w| best((0..DELAYS).map(|d| takes.iter().flat_map(|m| m[w][group][d].iter().step_by(step).copied()).collect()).collect()));
    (hann.0 - lopsided.0, lopsided.1 - hann.1)
}

fn passes((sooner, worse): (f64, f64)) -> bool {
    sooner >= SOONER_MS && worse <= WORSE_DB
}

fn mean(x: impl Iterator<Item = f64> + Clone) -> f64 {
    x.clone().sum::<f64>() / x.count() as f64
}

/// The lopsided window passes its mark in every pitch group, all takes together, and keeps the
/// settings about as still on held notes. Seen failing with both readers on the Hann window (the
/// delay fell by 0 ms), and with the lopsided window at 26 and 4 ms and read once (on held notes
/// under 160 Hz of 21 takes the envelope moved 2.0 times as far).
///
/// All takes together is all the mark is good for. Under 160 Hz it is passed narrowly and most takes
/// do not pass alone, which the lines on takes and draws show. A pair of takes on the synth can pass
/// or fail by which two they are: name more than two before the run, and judge them together. The
/// search keeps its place from tick to tick, so rounding alone moves a figure: 20 takes read at 11
/// levels within 1 dB gave errors up to 0.09 dB apart.
#[test]
#[ignore]
fn the_lopsided_window_brings_match_nearer_in_time() {
    let takes = takes();
    let (found, moves): (Vec<Misses>, Vec<[Moves; 2]>) = over(&takes, misses).into_iter().unzip();
    let pooled = |w: usize, groups: &[usize]| -> Vec<Vec<f64>> {
        let of = |d: usize| found.iter().flat_map(|m| groups.iter().flat_map(move |&g| m[w][g][d].iter().copied())).collect();
        (0..DELAYS).map(of).collect()
    };
    eprintln!("{} takes, moments 2.5 ms apart, Match's ticks 10 ms apart", takes.len());
    let mut failed = Vec::new();
    let [hann, lopsided] = [0, 1].map(|w| mean(moves.iter().flat_map(|m| m[w].knob.iter().copied())));
    eprintln!("a resonator knob moves {hann:.2} CCs a tick through the Hann window, {lopsided:.2} through the lopsided one");
    for (g, (name, ..)) in GROUPS.iter().enumerate() {
        let ticks = moves.iter().map(|m| m[0].held[g].len()).sum::<usize>();
        if moves.iter().all(|m| m.iter().any(|m| m.held[g].is_empty())) {
            eprintln!("held notes {name}: none");
            continue;
        }
        let [hann, lopsided] = [0, 1].map(|w| {
            let held = moves.iter().flat_map(|m| m[w].held[g].iter());
            (mean(held.clone().map(|h| h.0)), mean(held.map(|h| h.1)))
        });
        eprintln!(
            "held notes {name}: {ticks} ticks; a knob moves {:.2} CCs a tick, then {:.2}; the envelope {:.2} dB, then {:.2}",
            hann.0, lopsided.0, hann.1, lopsided.1
        );
        if ticks >= HELD_LEAST && (lopsided.0 - hann.0 > HELD_MORE_CC || lopsided.1 > HELD_TIMES_DB * hann.1) {
            failed.push(format!("held notes {name}: {:+.2} CCs a tick, the envelope {:.1} times as far", lopsided.0 - hann.0, lopsided.1 / hann.1));
        }
    }
    for (name, groups) in [("all pitches", vec![0, 1, 2])].into_iter().chain(GROUPS.iter().enumerate().map(|(g, n)| (n.0, vec![g]))) {
        let (before, after) = (pooled(0, &groups), pooled(1, &groups));
        let from = found.iter().filter(|m| groups.iter().any(|&g| !m[0][g][0].is_empty())).count();
        assert!(from > 0, "no take has a voice at {name}");
        eprintln!("{name}: {} moments of {from} takes", before[0].len());
        let ((ms0, db0, all0), (ms1, db1, all1)) = (best(before), best(after));
        for (window, ms, db, all) in [("Hann", ms0, db0, all0), ("lopsided", ms1, db1, all1)] {
            let at: String = all.iter().step_by(2).map(|v| format!(" {v:.2}")).collect();
            eprintln!("  {window:9}{db:.2} dB at {ms:4.1} ms; every 5 ms from 0:{at}");
        }
        if ms0 - ms1 < SOONER_MS || db1 - db0 > WORSE_DB {
            failed.push(format!("{name}: {:.1} ms sooner, {:+.2} dB", ms0 - ms1, db1 - db0));
        }
    }
    let mut seed = 7u64;
    for (g, (name, ..)) in GROUPS.iter().enumerate() {
        let long = found.iter().filter(|m| m[0][g][0].len() >= ALONE_LEAST);
        let alone = long.clone().filter(|m| passes(gain(&[m], g, 1))).count();
        // How far the choice of takes moves the result. One moment in four, one a tick, is enough.
        let have: Vec<&Misses> = found.iter().filter(|m| !m[0][g][0].is_empty()).collect();
        let draws: Vec<(f64, f64)> = (0..DRAWS)
            .map(|_| {
                let drawn: Vec<&Misses> = (0..have.len())
                    .map(|_| {
                        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                        have[(seed >> 33) as usize % have.len()]
                    })
                    .collect();
                gain(&drawn, g, TICK)
            })
            .collect();
        let missed = draws.iter().filter(|&&d| !passes(d)).count();
        let [ms, db] = [draws.iter().map(|d| d.0).collect(), draws.iter().map(|d| d.1).collect()].map(|mut x: Vec<f64>| {
            x.sort_by(f64::total_cmp);
            [x[DRAWS / 20], x[DRAWS - 1 - DRAWS / 20]]
        });
        eprintln!(
            "{name}: {alone} of the {} takes with {ALONE_LEAST} moments pass alone; of {DRAWS} draws of the takes {missed} miss the mark, and nine in ten lie {:.1} to {:.1} ms sooner, {:+.2} to {:+.2} dB",
            long.count(),
            ms[0],
            ms[1],
            db[0],
            db[1]
        );
    }
    assert!(failed.is_empty(), "past the mark, {SOONER_MS} ms sooner and at most {WORSE_DB} dB worse, or a bound on held notes: {failed:?}");
}

/// What one pitched reading at 192 kHz costs through each window, the two read in turn so that they
/// meet the same load.
#[test]
#[ignore]
fn a_reading_at_192_khz_through_each_window() {
    let sr = 192_000;
    let x = voice::synthetic::vowel(sr, 3.0, 57.0, &voice::synthetic::AH);
    let readers = [EnvelopeWindow::Hann, EnvelopeWindow::Lopsided].map(|w| LiveVoice::with_envelope_window(sr, -50.0, w));
    let n = readers[0].window_len();
    let mut ms = [Vec::new(), Vec::new()];
    for round in 0..5 {
        for end in (n..=x.len()).step_by(sr as usize / 100) {
            for (reader, ms) in readers.iter().zip(&mut ms) {
                let from = Instant::now();
                let f = std::hint::black_box(reader.read(&x[end - n..end]));
                let took = from.elapsed().as_secs_f64() * 1e3;
                // The first round warms both up.
                if f.envelope_db.is_some() && round > 0 {
                    ms.push(took);
                }
            }
        }
    }
    for (window, mut ms) in ["Hann", "lopsided"].into_iter().zip(ms) {
        ms.sort_by(f64::total_cmp);
        let at = |q: f64| ms[((ms.len() - 1) as f64 * q) as usize];
        eprintln!("{window:9}{} readings, ms: least {:.3}, median {:.3}, 99% {:.3}", ms.len(), at(0.0), at(0.5), at(0.99));
    }
}

#[test]
#[ignore]
fn bands_over_recorded_takes() {
    let darker = std::env::var("PS3300_DARKER").map_or(0.0, |d| d.parse().unwrap());
    let takes = takes();
    let all: Vec<MatchLook> = over(&takes, |take| looks(take, darker)).into_iter().flatten().collect();
    let points = |from: f64, to: f64| envelope_hz().iter().filter(|hz| (from..to).contains(*hz)).count();
    let [low, high] = BAND_EDGES_HZ;
    eprintln!("{} takes, {} ticks with a voice, {darker} dB an octave darker", takes.len(), all.len());
    eprintln!("edges {low} and {high} Hz: {}, {} and {} points", points(0.0, low), points(low, high), points(high, f64::MAX));
    eprintln!("                    least      1%     5%    50%    95%    99%   most   inside the travel");
    for (b, name) in ["LOW", "MIDDLE", "HIGH"].into_iter().enumerate() {
        let voice: Vec<f32> = all.iter().map(|l| l.heard.unwrap().voice[b]).collect();
        let answer: Vec<f32> = all.iter().map(|l| l.heard.unwrap().answer[b]).collect();
        // The voice and the synth of the ticks where a panel sounds.
        let pairs: Vec<(f32, f32)> = all.iter().filter(|l| l.sent.sounds).filter_map(|l| Some((l.heard?.voice[b], l.sent.bands?[b]))).collect();
        let sent: Vec<f32> = pairs.iter().map(|p| p.1).collect();
        let gap: Vec<f32> = pairs.iter().map(|p| (p.1 - p.0).abs()).collect();
        let inside = |x: &[f32]| 100.0 * x.iter().filter(|v| (*v - BAND_MIDDLES_DB[b]).abs() <= BAND_TRAVEL_DB / 2.0).count() as f32 / x.len() as f32;
        for (what, x) in [("voice", voice), ("answer", answer), ("sent", sent)] {
            eprintln!("{name:7}{what:8}{}   {:.2}%", quantiles(x.clone()), inside(&x));
        }
        eprintln!("{name:7}{:8}{}", "gap", quantiles(gap));
    }
    eprintln!("{:15}{}", "error, dB", quantiles(all.iter().map(|l| l.heard.unwrap().error_db).collect()));
}
