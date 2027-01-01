//! Golden fixtures: five short synthetic WAVs whose content is known by construction, so the
//! analysers can be checked against numbers that do not come from the analysers themselves.
//!
//! The files live in `tests/fixtures/` of this crate, mono 16-bit PCM at 16 kHz, about 180 KB
//! together. `render` makes each one from the constants here; the golden test reads every
//! checked-in file back and compares it with a fresh render, so a change to a generator that
//! is not written out fails the test. To write them out again:
//! `cargo test -p ps3300-audio --test golden -- --ignored write_fixtures`.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};

use crate::voice::synthetic;

/// Every fixture's sample rate.
pub const SAMPLE_RATE: u32 = 16_000;
/// Partials stop below this, well under the 8 kHz Nyquist.
pub const PARTIAL_LIMIT_HZ: f64 = 7_000.0;
/// Peak level of every fixture after normalising, linear.
pub const PEAK: f64 = 0.5;
/// Raised-cosine fade at both ends of the steady fixtures, seconds.
pub const FADE_S: f64 = 0.01;

/// Sawtooth: MIDI note, length. Partial n has amplitude 1/n, so it sits 20 log10(n) dB under h1.
pub const SAW_MIDI: f32 = 48.0;
pub const SAW_S: f64 = 1.0;

/// Vowel "ah": a pulse train through Peterson and Barney's adult male formants for "ah"
/// (`synthetic::AH`: F1 730 Hz, F2 1090 Hz, F3 2440 Hz), at this note for this long.
pub const VOWEL_MIDI: f32 = 48.0;
pub const VOWEL_S: f32 = 1.2;

/// Swell: a sawtooth at this note, silent until `SWELL_START_S`, then rising linearly in dB from
/// `SWELL_FROM_DB` under its top level to the top at `SWELL_TOP_S`, held to the end.
pub const SWELL_MIDI: f32 = 57.0;
pub const SWELL_S: f64 = 1.0;
pub const SWELL_START_S: f64 = 0.05;
pub const SWELL_TOP_S: f64 = 0.55;
pub const SWELL_FROM_DB: f64 = -36.0;

/// Vibrato: a sawtooth at this note whose pitch swings sinusoidally by +/- `VIBRATO_CENTS` at
/// `VIBRATO_HZ`, at a constant level.
pub const VIBRATO_MIDI: f32 = 57.0;
pub const VIBRATO_S: f64 = 1.2;
pub const VIBRATO_HZ: f64 = 6.0;
pub const VIBRATO_CENTS: f64 = 50.0;

/// Beating pair: two sawtooths, `BEAT_LOW_HZ` and `BEAT_HIGH_HZ`, the upper at `BEAT_RATIO` of the
/// lower's amplitude. Their fundamentals beat at the difference, 3 Hz, and partial n at n times it.
pub const BEAT_LOW_HZ: f64 = 220.0;
pub const BEAT_HIGH_HZ: f64 = 223.0;
pub const BEAT_RATIO: f64 = 0.5;
pub const BEAT_S: f64 = 1.2;

/// One fixture: its file name, what it holds, and how to make it.
pub struct Fixture {
    pub file: &'static str,
    pub what: &'static str,
    pub render: fn() -> Vec<f32>,
}

pub const ALL: [Fixture; 5] = [
    Fixture { file: "saw_c3.wav", what: "sawtooth at C3 (MIDI 48), partial n at 1/n", render: saw },
    Fixture { file: "vowel_ah.wav", what: "vowel ah at C3: F1 730 Hz, F2 1090 Hz, F3 2440 Hz", render: vowel },
    Fixture { file: "swell_a3.wav", what: "sawtooth at A3 swelling 36 dB in 0.5 s", render: swell },
    Fixture { file: "vibrato_a3.wav", what: "sawtooth at A3 with 6 Hz vibrato, +/- 50 cents", render: vibrato },
    Fixture { file: "beating_a3.wav", what: "two sawtooths, 220 and 223 Hz, beating at 3 Hz", render: beating },
];

/// The directory the fixtures are checked in under.
pub fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures")
}

/// Path of a fixture by file name.
pub fn path(file: &str) -> PathBuf {
    dir().join(file)
}

pub fn midi_to_hz(midi: f64) -> f64 {
    440.0 * 2f64.powf((midi - 69.0) / 12.0)
}

/// Level of sawtooth partial n against the first, dB.
pub fn saw_partial_db(n: u32) -> f32 {
    (-20.0 * f64::from(n).log10()) as f32
}

fn samples(seconds: f64) -> usize {
    (seconds * f64::from(SAMPLE_RATE)).round() as usize
}

/// Sum of sawtooth partials over a running phase in cycles: sin(2 pi n phase) / n for every n whose
/// frequency at `f0` stays under `PARTIAL_LIMIT_HZ`.
fn saw_sample(phase: f64, f0: f64) -> f64 {
    let top = (PARTIAL_LIMIT_HZ / f0).floor().max(1.0) as u32;
    (1..=top).map(|n| (2.0 * PI * f64::from(n) * phase).sin() / f64::from(n)).sum()
}

/// A sawtooth whose fundamental at time t is `hz(t)`, phase integrated sample by sample.
fn saw_path(seconds: f64, hz: impl Fn(f64) -> f64) -> Vec<f64> {
    let sr = f64::from(SAMPLE_RATE);
    let mut phase = 0.0;
    (0..samples(seconds))
        .map(|i| {
            let f = hz(i as f64 / sr);
            let v = saw_sample(phase, f);
            phase = (phase + f / sr).fract();
            v
        })
        .collect()
}

/// Raised-cosine fades of `FADE_S` at both ends.
fn fade(x: &mut [f64]) {
    let n = samples(FADE_S).min(x.len() / 2);
    let len = x.len();
    for i in 0..n {
        let g = 0.5 - 0.5 * (PI * i as f64 / n as f64).cos();
        x[i] *= g;
        x[len - 1 - i] *= g;
    }
}

/// Scale to a peak of `PEAK` and narrow to f32.
fn normalise(x: Vec<f64>) -> Vec<f32> {
    let peak = x.iter().fold(0.0f64, |m, v| m.max(v.abs())).max(1e-12);
    x.into_iter().map(|v| (v * PEAK / peak) as f32).collect()
}

pub fn saw() -> Vec<f32> {
    let f0 = midi_to_hz(f64::from(SAW_MIDI));
    let mut x = saw_path(SAW_S, |_| f0);
    fade(&mut x);
    normalise(x)
}

pub fn vowel() -> Vec<f32> {
    synthetic::vowel(SAMPLE_RATE, VOWEL_S, VOWEL_MIDI, &synthetic::AH)
}

/// The swell's gain against its top level at time t, dB; None while silent.
pub fn swell_gain_db(t: f64) -> Option<f64> {
    if t < SWELL_START_S {
        return None;
    }
    let rise = ((t - SWELL_START_S) / (SWELL_TOP_S - SWELL_START_S)).min(1.0);
    Some(SWELL_FROM_DB * (1.0 - rise))
}

pub fn swell() -> Vec<f32> {
    let f0 = midi_to_hz(f64::from(SWELL_MIDI));
    let sr = f64::from(SAMPLE_RATE);
    let mut x = saw_path(SWELL_S, |_| f0);
    for (i, v) in x.iter_mut().enumerate() {
        *v *= swell_gain_db(i as f64 / sr).map_or(0.0, |db| 10f64.powf(db / 20.0));
    }
    // Only the tail is faded; the head is the swell itself.
    let n = samples(FADE_S);
    let len = x.len();
    for i in 0..n {
        x[len - 1 - i] *= 0.5 - 0.5 * (PI * i as f64 / n as f64).cos();
    }
    normalise(x)
}

/// The vibrato's pitch against its centre at time t, cents.
pub fn vibrato_cents(t: f64) -> f64 {
    VIBRATO_CENTS * (2.0 * PI * VIBRATO_HZ * t).sin()
}

pub fn vibrato() -> Vec<f32> {
    let f0 = midi_to_hz(f64::from(VIBRATO_MIDI));
    let mut x = saw_path(VIBRATO_S, |t| f0 * 2f64.powf(vibrato_cents(t) / 1200.0));
    fade(&mut x);
    normalise(x)
}

pub fn beating() -> Vec<f32> {
    let low = saw_path(BEAT_S, |_| BEAT_LOW_HZ);
    let high = saw_path(BEAT_S, |_| BEAT_HIGH_HZ);
    let mut x: Vec<f64> = low.iter().zip(&high).map(|(a, b)| a + BEAT_RATIO * b).collect();
    fade(&mut x);
    normalise(x)
}

/// Samples as the 16-bit PCM a fixture file holds.
pub fn to_pcm16(x: &[f32]) -> Vec<i16> {
    x.iter().map(|v| (f64::from(*v) * 32767.0).round().clamp(-32768.0, 32767.0) as i16).collect()
}

/// Write `x` as mono 16-bit PCM at `SAMPLE_RATE`.
pub fn write_pcm16(path: &Path, x: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec { channels: 1, sample_rate: SAMPLE_RATE, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
    let fail = |e: hound::Error| format!("{}: {e}", path.display());
    let mut w = hound::WavWriter::create(path, spec).map_err(fail)?;
    for s in to_pcm16(x) {
        w.write_sample(s).map_err(fail)?;
    }
    w.finalize().map_err(fail)
}
