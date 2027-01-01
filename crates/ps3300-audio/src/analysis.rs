//! Held-note measurement, frame by frame.
//!
//! Every number comes from a pitch track: each 10 ms frame finds the
//! fundamental near the expected note, reads the harmonics at multiples of
//! that frame's own pitch, and reads what sits an octave and a fifth below.
//! Medians over the held frames are reported, never one averaged spectrum.
//! A take is rejected when it sounds more than 60 cents from the expected
//! note, or when its strongest partial is not a harmonic of the tracked pitch.
//!
//! Pitch movement is only called vibrato when the level stays put. Two layers
//! a few cents apart beat: the merged peak wobbles in pitch and the level
//! swings by many dB at the same rate. That case is flagged as
//! `beating_suspected` so it is not read as an LFO.
//!
//! Above h8 the partials are read as octave bands of power (`BANDS`), scored beside h2 to h8,
//! so two takes that differ only in how bright they are above the 8th harmonic do not score the
//! same. Below about 94 Hz a note's frame grows to hold 8 periods (`MIN_PERIODS`), and a reading
//! an octave or a fifth below that the window's own leakage from h1 could make is marked
//! unresolved. The FFT is sized for a fixed bin width in Hz, so a 44.1 kHz reference and a
//! 48 kHz take of one note are read on one frequency grid.
//!
//! A note's frames and the centroid track's are read on scoped threads (`map_in_order`), each
//! thread with its own FFT buffers, and gathered in time order: the answers are the serial loop's,
//! bit for bit. The threads end before the call returns. A live reading starts none.

use std::f32::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::Serialize;

/// Analysis frame length, seconds (4096 samples at 48 kHz), for a note at or above about 94 Hz
/// (`MIN_PERIODS / FRAME_S`); a lower note's frame is longer. Fixed in time, not in samples, so a
/// 192 kHz input resolves harmonics as finely as a 48 kHz one.
pub const FRAME_S: f32 = 4096.0 / 48_000.0;
/// A note's frame holds at least this many periods of its expected fundamental: `FRAME_S` or
/// `MIN_PERIODS / f0`, whichever is longer. At 8 the harmonics sit 8 frame bins apart and the
/// octave below 4 bins under h1, outside the Hann window's main lobe (2 bins each way). With the
/// 85 ms frame at MIDI 24 (32.7 Hz) the octave below was 1.4 bins from h1, inside that lobe: a
/// synthesized sub built at -12 dB read -2.3 dB, and the pitch 19 cents flat
/// (`low_notes_read_their_subs_pitch_and_harmonics_at_midi_24_31_and_36` with the frame held at
/// 85 ms).
pub const MIN_PERIODS: f32 = 8.0;
/// Longest frame, seconds: `MIN_PERIODS` periods at 8 Hz.
const MAX_FRAME_S: f32 = 1.0;
/// The FFT of the 85 ms frame is zero-padded to this many times its length; with parabolic peak
/// interpolation that resolves well under a cent. A longer frame's FFT is that length doubled
/// until it is again at least `PAD` times the frame.
const PAD: usize = 4;
/// The FFT bin width of the 85 ms frame, Hz, at every sample rate: 48,000 / 16,384, 2.93 Hz.
const BIN_HZ: f64 = 1.0 / (PAD as f64 * FRAME_S as f64);
/// How far, as a fraction, the FFT length may sit from `sr / BIN_HZ` so that it factors into
/// small primes (`fft_len_for`). The search width moves with it: at 0.05 %, by under 0.005 Hz.
const BIN_SLACK: f64 = 0.0005;
/// Pitch-track hop, seconds.
pub const HOP_S: f32 = 0.01;
/// Level-envelope step, seconds.
pub const ENV_S: f32 = 0.01;
/// Harmonics reported one by one: h2 to h8, each relative to h1. Above them, `BANDS`.
pub const HARMONICS: usize = 8;
/// The octave bands above h8, as (first, last) harmonic. Each reads the power of everything from
/// (first - 0.5) f0 to (last + 0.5) f0, so a partial spread by detuned layers or chorus counts
/// wherever it sits in the band; a band of clean harmonics reads their power sum.
pub const BANDS: [(u32, u32); 4] = [(9, 16), (17, 32), (33, 64), (65, 128)];
/// A band reaching above this, Hz, ends at its last harmonic under it (`band_spans`), and a band
/// whose first harmonic is above it is not measured. It sits under the line the harmonics stop
/// at, 0.475 x the sample rate (20.9 kHz at 44.1 kHz), for every rate from 44.1 kHz up, so a
/// reference and a take at different rates judge the same bands. Read whole or not at all, the
/// bands left every note from MIDI 83 up (f0 above 970 Hz) with none; cut, the first band reaches
/// up to MIDI 90, and from MIDI 91 up h9 itself can sit past the ceiling.
pub const BAND_CEILING_HZ: f32 = 16_000.0;
/// The dominant-partial search starts here, or at 0.75 x the expected f0 when that is lower. A
/// fixed 40 Hz edge cut the fundamental of keys 48 and 49 at 16' (32.7 and 34.6 Hz) out of the
/// search, and a plain sine there read as the wrong note. Above 53 Hz the edge stays at 40 Hz, so
/// a strong partial an octave under any note from 80 Hz up still reads as the wrong note.
const DOMINANT_FROM_HZ: f32 = 40.0;
/// The dominant-partial search ends here, Hz.
const DOMINANT_TO_HZ: f32 = 5000.0;
/// A take further than this from the expected pitch is the wrong note.
pub const WRONG_NOTE_CENTS: f32 = 60.0;
/// Pitch search band around the expected note, cents each way.
const SEARCH_CENTS: f32 = 150.0;
/// A harmonic is read as the largest of this many zero-padded bins either side of k f0.
const SEARCH_BINS: usize = 3;
/// Below this held level (dBFS) there is no signal to measure.
const SILENCE_DBFS: f32 = -90.0;
/// A held level closer than this to the median of the lead-in before the onset is noise, not a
/// note. A note held 10 dB over broadband noise still measures (`a_take_at_the_input_floor_is_marked_synth_floor`).
const HELD_ABOVE_LEAD_IN_DB: f32 = 6.0;
/// 10 ms frames of lead-in needed before the onset to judge the held level against it.
const MIN_LEAD_IN_FRAMES: usize = 3;
/// Shortest held span that gives a vibrato reading, frames.
const MIN_VIBRATO_FRAMES: usize = 60;
/// A harmonic reading within this many dB of its note's spectral floor is floor-bound: it says
/// only that the partial is at most that loud.
pub const FLOOR_MARGIN_DB: f32 = 6.0;
/// A reference harmonic above its floor but further than this under h1 is a null (a chip's duty
/// null, an absent even harmonic). It is too deep for an analog source to match and is not scored.
pub const NULL_DB: f32 = -60.0;
/// The floor is read between harmonics, at (k + j/8) f0 for these j. Halves and thirds are left
/// out so content an octave or a fifth below is not taken for the floor.
const FLOOR_EIGHTHS: [f32; 6] = [1.0, 2.0, 3.0, 5.0, 6.0, 7.0];
/// Which order statistic of the between-harmonic readings is the floor. Low, because positions
/// next to a strong partial read its skirt, not the floor.
const FLOOR_QUANTILE: f32 = 0.2;
/// Below this loudest level (dBFS) in the first note, a take is refused: the input gain is too
/// low and every reading would be bound by the input's noise floor.
pub const PREFLIGHT_MIN_DBFS: f32 = -70.0;
/// Below this margin (dB) between the first note's loudest 10 ms and the median 10 ms of the
/// silence recorded before it, a take is refused. A fixed level cannot catch a low input gain,
/// because the converter's noise stays put in dBFS while the signal drops toward it. 35 dB
/// broadband leaves about 60 dB per harmonic bin, enough to read h2 to h8 of a bright patch.
pub const PREFLIGHT_MIN_SNR_DB: f32 = 35.0;
/// A take with any sample at or above this level, dBFS, is refused as clipped. An overloaded input
/// flattens the waveform's peaks, which adds harmonics the synth does not make: the review's numpy
/// replica moved h2 to h8 by 2.3 dB at a 6 dB clip (a replica figure, not the hardware).
pub const CLIP_DBFS: f32 = -0.5;
/// Level window for the preflight, seconds.
const PREFLIGHT_WINDOW_S: f32 = 0.01;

pub fn midi_to_hz(midi: f32) -> f32 {
    440.0 * 2f32.powf((midi - 69.0) / 12.0)
}

pub fn hz_to_midi(hz: f32) -> f32 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-12).log10()
}

fn cents(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2()
}

fn r1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

fn r2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

/// The loudest 10 ms RMS of `x`, dBFS. The preflight reads the first note of a take with it,
/// so a pluck that decays to nothing still passes when its head is loud enough.
pub fn loudest_dbfs(x: &[f32], sample_rate: u32) -> f32 {
    let n = ((PREFLIGHT_WINDOW_S * sample_rate as f32) as usize).max(1);
    let loudest = x
        .chunks(n)
        .filter(|c| c.len() == n)
        .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt())
        .fold(0.0, f32::max);
    db(loudest)
}

/// The level `x` reaches for 0.1 s in all, dBFS: its tenth loudest 10 ms RMS. One click sets
/// [`loudest_dbfs`] and leaves this alone. Negative infinity for less than 0.1 s of sound.
pub fn reached_dbfs(x: &[f32], sample_rate: u32) -> f32 {
    const REACHED: usize = 10;
    let n = ((PREFLIGHT_WINDOW_S * sample_rate as f32) as usize).max(1);
    let mut levels: Vec<f32> =
        x.chunks(n).filter(|c| c.len() == n).map(|c| (c.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt()).collect();
    levels.sort_by(|a, b| b.total_cmp(a));
    levels.get(REACHED - 1).map_or(f32::NEG_INFINITY, |&l| db(l))
}

/// The median 10 ms RMS of `x`, dBFS: the input's own noise when `x` is recorded silence.
/// The median, not the quietest window, so a run of digital zeros at stream start is ignored.
pub fn median_window_dbfs(x: &[f32], sample_rate: u32) -> f32 {
    let n = ((PREFLIGHT_WINDOW_S * sample_rate as f32) as usize).max(1);
    let levels: Vec<f32> =
        x.chunks(n).filter(|c| c.len() == n).map(|c| db((c.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt())).collect();
    median(&levels).unwrap_or(f32::NEG_INFINITY)
}

/// Windows quieter than this, dBFS, are digital zeros (a stream starting, a dropped buffer), not
/// the input's noise.
const DIGITAL_ZERO_DBFS: f32 = -120.0;

/// The input's noise floor read from audio that also holds sound: the 5th percentile of its 10 ms
/// RMS windows, dBFS, leaving out digital zeros. None when no window is left.
pub fn floor_dbfs(x: &[f32], sample_rate: u32) -> Option<f32> {
    let n = ((PREFLIGHT_WINDOW_S * sample_rate as f32) as usize).max(1);
    let mut levels: Vec<f32> = x
        .chunks(n)
        .filter(|c| c.len() == n)
        .map(|c| db((c.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt()))
        .filter(|l| l.is_finite() && *l > DIGITAL_ZERO_DBFS)
        .collect();
    if levels.is_empty() {
        return None;
    }
    levels.sort_by(f32::total_cmp);
    Some(levels[(levels.len() - 1) / 20])
}

pub(crate) fn median(v: &[f32]) -> Option<f32> {
    let mut v: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) })
}

/// Where one note sits on the recording's timeline, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteWindow {
    /// The pitch expected to sound, as a MIDI note number (fractional allowed).
    pub expected_midi: f32,
    /// When the note was started; the onset is searched from 100 ms before.
    pub start_s: f32,
    /// When the note was released. For a reference clip, the end of the held part.
    pub off_s: f32,
    /// End of the window; the release is read between `off_s` and here.
    pub end_s: f32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Vibrato {
    /// Strongest pitch-modulation rate between 1.5 and 12 Hz.
    pub rate_hz: f32,
    /// Sine-equivalent depth, +/- cents (standard deviation times root 2). Each frame averages
    /// the pitch over its length, so a fast vibrato reads shallower: 44 cents for a 6 Hz, 50 cent
    /// one with the 85 ms frame (`tests/golden.rs`), and less again on a note under about 94 Hz,
    /// whose frame is longer (`MIN_PERIODS`).
    pub depth_cents: f32,
    pub peak_to_peak_cents: f32,
    /// The fundamental's level swing over the held part, +/- dB.
    pub level_swing_db: f32,
    /// The level swings with the pitch at the same rate: detuned layers beating, not an LFO.
    pub beating_suspected: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NoteAnalysis {
    pub expected_midi: f32,
    pub expected_hz: f32,
    /// "ok", "no_signal", "too_short", "wrong_note" or, for a chord tone, "shared_fundamental".
    /// Only "ok" notes count in a comparison.
    pub verdict: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict_detail: Option<String>,
    pub measured_hz: Option<f32>,
    /// Cents from the expected pitch, rounded to 0.1 cent for display.
    pub cents_off: Option<f32>,
    /// `cents_off` before the rounding, for anything that plans from it (calibrate_tuning's
    /// offsets and proposals, pot gains, the drift log). The rounding put each key read up to 0.05
    /// cents off, and the 2026-12-10 wide-table JI run's offsets moved in whole 0.1-cent steps.
    /// Not serialized.
    #[serde(skip)]
    pub cents_off_exact: Option<f32>,
    pub onset_s: Option<f32>,
    /// Held level, dBFS.
    pub level_dbfs: Option<f32>,
    /// h2 to h8 relative to h1, dB; median over the held frames. None above Nyquist.
    pub harmonics_db: Vec<Option<f32>>,
    /// The power above h8 in each of `BANDS` (h9-h16, h17-h32, h33-h64, h65-h128), relative to
    /// h1, dB: the level one sinusoid carrying the band's power would read at. Median over the
    /// held frames. A band is read over `band_harmonics`; None where that is empty.
    pub bands_db: Vec<Option<f32>>,
    /// The harmonics each band read, first and last: the band's own, ended at the last harmonic
    /// under `BAND_CEILING_HZ` (or the rate's harmonic line, when lower). None where not even the
    /// first fits. `compare` scores a band only where both sides read the same harmonics.
    pub band_harmonics: Vec<Option<(u32, u32)>>,
    /// What each band would read with only the noise in it, relative to h1, dB: the band's quiet
    /// bins (20th percentile) scaled to the mean of noise and summed over the band. A band within
    /// `FLOOR_MARGIN_DB` of it is floor-bound.
    pub band_floors_db: Vec<Option<f32>>,
    /// Level an octave below the fundamental, relative to h1.
    pub octave_below_db: Option<f32>,
    /// Level a fifth below the fundamental (2/3 f0), relative to h1.
    pub fifth_below_db: Option<f32>,
    /// The lowest octave-below reading that shows content, relative to h1, dB: the larger of
    /// `noise_floor_db` and what h1 alone leaks to that position through this note's window.
    pub octave_below_floor_db: Option<f32>,
    /// The same for the fifth below.
    pub fifth_below_floor_db: Option<f32>,
    /// False when `octave_below_db` is within `FLOOR_MARGIN_DB` of `octave_below_floor_db`: the
    /// reading is unresolved and says only that the octave below is at most that loud. For a low
    /// note with nothing below it, that floor is h1's own leakage.
    pub octave_below_resolved: Option<bool>,
    /// The same for the fifth below.
    pub fifth_below_resolved: Option<bool>,
    /// Spectral floor relative to h1, dB: the same reading as a harmonic taken between the
    /// harmonics (20th percentile of (k + j/8) f0), median over the held frames. A harmonic within
    /// `FLOOR_MARGIN_DB` of it is floor-bound.
    pub noise_floor_db: Option<f32>,
    /// `harmonics_db` before the rounding to 0.1 dB, for a score that averages many takes
    /// (`exact_cells`). Not serialized.
    #[serde(skip)]
    pub harmonics_exact_db: Vec<Option<f32>>,
    /// `bands_db` before the rounding to 0.1 dB. Not serialized.
    #[serde(skip)]
    pub bands_exact_db: Vec<Option<f32>>,
    /// `band_floors_db` before the rounding to 0.1 dB. Not serialized.
    #[serde(skip)]
    pub band_floors_exact_db: Vec<Option<f32>>,
    /// `noise_floor_db` before the rounding to 0.1 dB. Not serialized.
    #[serde(skip)]
    pub noise_floor_exact_db: Option<f32>,
    /// Each harmonic is read as the largest magnitude within +/- this many Hz of k f0: 0.75 of a
    /// bin of the note's frame, 8.79 Hz for the 85 ms frame and narrower for a longer one.
    pub harmonic_search_hz: f32,
    /// Analysis frame length for this note, seconds: `FRAME_S`, or `MIN_PERIODS` periods of a
    /// note under about 94 Hz.
    pub frame_s: f32,
    pub vibrato: Option<Vibrato>,
    /// 10 % to 90 % of the held level.
    pub attack_ms: Option<f32>,
    /// Held level against the loudest point of the note, dB (0 = no decay).
    pub sustain_db: Option<f32>,
    /// From note-off until the level falls `release_depth_db` under the held level.
    pub release_ms: Option<f32>,
    /// How far the release was followed: -40 dB, or less when the noise floor is higher than that.
    pub release_depth_db: Option<f32>,
    pub held_frames: usize,
}

impl NoteAnalysis {
    fn empty(w: &NoteWindow) -> Self {
        Self {
            expected_midi: w.expected_midi,
            expected_hz: r1(midi_to_hz(w.expected_midi)),
            verdict: "ok",
            verdict_detail: None,
            measured_hz: None,
            cents_off: None,
            cents_off_exact: None,
            onset_s: None,
            level_dbfs: None,
            harmonics_db: vec![None; HARMONICS - 1],
            bands_db: vec![None; BANDS.len()],
            band_harmonics: vec![None; BANDS.len()],
            band_floors_db: vec![None; BANDS.len()],
            octave_below_db: None,
            fifth_below_db: None,
            octave_below_floor_db: None,
            fifth_below_floor_db: None,
            octave_below_resolved: None,
            fifth_below_resolved: None,
            noise_floor_db: None,
            harmonics_exact_db: vec![None; HARMONICS - 1],
            bands_exact_db: vec![None; BANDS.len()],
            band_floors_exact_db: vec![None; BANDS.len()],
            noise_floor_exact_db: None,
            harmonic_search_hz: 0.0,
            frame_s: FRAME_S,
            vibrato: None,
            attack_ms: None,
            sustain_db: None,
            release_ms: None,
            release_depth_db: None,
            held_frames: 0,
        }
    }

    fn reject(mut self, verdict: &'static str, detail: String) -> Self {
        self.verdict = verdict;
        self.verdict_detail = Some(detail);
        self
    }

    pub fn is_ok(&self) -> bool {
        self.verdict == "ok"
    }
}

/// One frame of the pitch track.
#[cfg_attr(test, derive(Debug))]
struct Frame {
    f0: f32,
    h1_db: f32,
    harmonics: [Option<f32>; HARMONICS - 1],
    octave_below: f32,
    fifth_below: f32,
    /// Between-harmonic floor relative to h1, dB.
    floor: f32,
    /// Each of `BANDS` as (level, floor) relative to h1, dB, over `band_spans`; None where that is
    /// empty.
    bands: [Option<(f32, f32)>; BANDS.len()],
    dominant_is_harmonic: bool,
    /// The strongest partial of the frame, Hz: a chord tone's frame may be led by another tone.
    dominant_hz: f32,
}

/// Two partials closer than this many FFT bins of a note's frame cannot be told apart: the Hann
/// window's main lobe is 2 bins either side of a line.
const SHARED_BINS: f32 = 2.0;

/// Whether `f` lies within `width` Hz of a harmonic (1 to `HARMONICS * 16`) of any of `others`.
fn on_a_harmonic_of(f: f32, others: &[f32], width: f32) -> bool {
    others.iter().any(|&o| {
        let j = (f / o).round();
        j >= 1.0 && j <= (HARMONICS * 16) as f32 && (f - j * o).abs() < width
    })
}

/// Whether `dominant` is a harmonic (within 40 cents) of `f0` or of any of `others`.
fn dominant_is_a_chord_harmonic(dominant: f32, f0: f32, others: &[f32]) -> bool {
    std::iter::once(f0).chain(others.iter().copied()).any(|f| {
        let ratio = dominant / f;
        ratio > 0.75 && cents(ratio, ratio.round().max(1.0)).abs() <= 40.0
    })
}

/// The frame length for a note expected at `expected_hz`, seconds: `FRAME_S`, or `MIN_PERIODS`
/// periods when that is longer, at most `MAX_FRAME_S`.
fn frame_s_for(expected_hz: f32) -> f32 {
    if expected_hz.is_finite() && expected_hz > 0.0 { (MIN_PERIODS / expected_hz).clamp(FRAME_S, MAX_FRAME_S) } else { FRAME_S }
}

/// The harmonics each of `BANDS` reads for a note expected at `expected_hz`, under `ceiling` Hz:
/// the band's own, ended at the last harmonic k whose upper edge, (k + 0.5) f0, stays under the
/// ceiling for every f0 the pitch search can return (up to `SEARCH_CENTS` above the expected
/// pitch). One span for the whole note, so its frames all read the same harmonics. None where not
/// even the band's first harmonic fits.
fn band_spans(expected_hz: f32, ceiling: f32) -> [Option<(u32, u32)>; BANDS.len()] {
    let top = expected_hz * 2f32.powf(SEARCH_CENTS / 1200.0);
    let fits = (ceiling / top - 0.5).floor();
    BANDS.map(|(first, last)| (fits.is_finite() && fits >= first as f32).then(|| (first, last.min(fits as u32))))
}

/// The largest prime factor of `n` (1 for 1).
fn largest_prime_factor(mut n: usize) -> usize {
    let (mut largest, mut p) = (1, 2);
    while p * p <= n {
        while n.is_multiple_of(p) {
            largest = p;
            n /= p;
        }
        p += 1;
    }
    largest.max(n)
}

/// The 85 ms frame's FFT length at `sr`: of the lengths within `BIN_SLACK` of `sr / BIN_HZ`, the
/// one whose largest prime factor is smallest, nearest that ideal on a tie. A power of two at
/// 24, 48, 96 and 192 kHz. At 44.1 kHz the ideal, 15,052.8, rounds to 15,053, a prime, which
/// rustfft runs by Bluestein's algorithm; 15,048 (2^3 x 3^2 x 11 x 19) is 0.03 % off and runs on
/// its butterflies. A release build on 2026-12-13 took 31 us for 16,384 points, 155 us for
/// 15,053 and 58 us for 15,048, on a machine other builds were loading.
fn fft_len_for(sr: f32) -> usize {
    let ideal = f64::from(sr) / BIN_HZ;
    let slack = (ideal * BIN_SLACK).max(0.5);
    let (lo, hi) = (((ideal - slack).ceil() as usize).max(PAD * 64), ((ideal + slack).floor() as usize).max(PAD * 64));
    let off = |n: usize| (n as f64 - ideal).abs();
    (lo..=hi.max(lo)).min_by(|&a, &b| largest_prime_factor(a).cmp(&largest_prime_factor(b)).then(off(a).total_cmp(&off(b)))).unwrap_or(lo)
}

/// One frame length's window and FFT. The FFT length follows the sample rate so its bin width is
/// the same in Hz at every rate, to within `BIN_SLACK`: `BIN_HZ`, 2.93 Hz, for the 85 ms frame,
/// halved for each doubling a longer frame needs (`fft_len_for`). Rounded up to a power of two,
/// the length was 16,384 at both 44.1 and 48 kHz, so a 44.1 kHz reference was searched over
/// +/-8.07 Hz against a 48 kHz take's +/-8.79 Hz.
struct Spectrum {
    sr: f32,
    frame: usize,
    fft_len: usize,
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// Harmonic search half-width, FFT bins: 0.75 of a bin of the unpadded frame.
    search_bins: usize,
    /// A sinusoid's power summed over its bins, over its peak magnitude squared:
    /// `fft_len * sum(w^2) / sum(w)^2`. Turns a band's summed power into the peak level one
    /// sinusoid of that power would read.
    power_per_peak: f64,
}

impl Spectrum {
    fn new(sr: f32, frame_s: f32) -> Self {
        let frame = ((frame_s * sr).round() as usize).max(64);
        // Doublings of the 85 ms frame's FFT, from the frame length in seconds, so every rate
        // takes the same number.
        let doublings = if frame_s > FRAME_S { (frame_s / FRAME_S).log2().ceil() as u32 } else { 0 };
        let fft_len = fft_len_for(sr) << doublings;
        let fft = FftPlanner::new().plan_fft_forward(fft_len);
        let window: Vec<f32> = (0..frame).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (frame - 1) as f32).cos()).collect();
        let search_bins = (SEARCH_BINS as f32 * (1u32 << doublings) as f32 * FRAME_S / frame_s.max(FRAME_S)).round().max(1.0) as usize;
        let (sum, sum_sq) = window.iter().fold((0.0f64, 0.0f64), |(a, b), w| (a + f64::from(*w), b + f64::from(*w) * f64::from(*w)));
        let power_per_peak = fft_len as f64 * sum_sq / (sum * sum);
        Self { sr, frame, fft_len, fft, window, search_bins, power_per_peak }
    }

    fn bin_hz(&self) -> f32 {
        self.sr / self.fft_len as f32
    }

    fn search_hz(&self) -> f32 {
        self.search_bins as f32 * self.bin_hz()
    }

    /// Buffers for this spectrum's frames, for one thread.
    fn work(&self) -> Work {
        let zero = Complex::new(0.0f32, 0.0);
        Work {
            buf: vec![zero; self.fft_len],
            scratch: vec![zero; self.fft.get_inplace_scratch_len()],
            mag: vec![0.0; self.fft_len / 2 + 1],
        }
    }

    /// What one `work` takes, bytes.
    fn work_bytes(&self) -> usize {
        let complex = std::mem::size_of::<Complex<f32>>();
        (self.fft_len + self.fft.get_inplace_scratch_len()) * complex + (self.fft_len / 2 + 1) * std::mem::size_of::<f32>()
    }

    /// The magnitude spectrum of the windowed frame of `x` from `start`, zero-padded to `fft_len`
    /// (and zero past the end of `x`), up to Nyquist: `fft_len / 2 + 1` bins, written into
    /// `work.mag`. Every bin is the one a fresh zeroed buffer and `Fft::process` give, bit for bit
    /// (`magnitude_into_matches_the_fresh_buffer_it_replaced`).
    fn magnitude_into<'w>(&self, x: &[f32], start: usize, work: &'w mut Work) -> &'w [f32] {
        let (head, pad) = work.buf.split_at_mut(self.frame);
        for (i, (slot, w)) in head.iter_mut().zip(&self.window).enumerate() {
            *slot = Complex::new(x.get(start + i).map_or(0.0, |s| s * w), 0.0);
        }
        // The previous frame's transform fills the whole buffer: the padding is zeroed again.
        pad.fill(Complex::new(0.0, 0.0));
        self.fft.process_with_scratch(&mut work.buf, &mut work.scratch);
        for (m, c) in work.mag.iter_mut().zip(&work.buf) {
            *m = c.norm();
        }
        &work.mag
    }

    /// Strongest bin between `lo` and `hi` Hz, refined by a parabola on log magnitude.
    fn peak(&self, mag: &[f32], lo: f32, hi: f32) -> Option<f32> {
        let b = self.bin_hz();
        let a = ((lo / b).floor() as usize).max(1);
        let z = ((hi / b).ceil() as usize).min(mag.len().saturating_sub(2));
        if a >= z {
            return None;
        }
        let i = (a..=z).max_by(|&p, &q| mag[p].total_cmp(&mag[q]))?;
        let (l, c, r) = (mag[i - 1].max(1e-12).ln(), mag[i].max(1e-12).ln(), mag[i + 1].max(1e-12).ln());
        let den = l - 2.0 * c + r;
        let p = if den.abs() > 1e-12 { (0.5 * (l - r) / den).clamp(-0.5, 0.5) } else { 0.0 };
        Some((i as f32 + p) * b)
    }

    /// Largest magnitude within `search_bins` of `f`: +/-0.75 of an unpadded bin, about +/-8.8 Hz
    /// for the 85 ms frame. That covers the error of `f0 * k` for a clean partial, which then reads
    /// its true peak whatever the width. A partial spread by detuned layers, chorus or reverb has no
    /// single peak, and its reading rises with the width: on a recorded brass lead, h5 to h8
    /// read 2 to 4 dB higher here than with +/-2.2 Hz (`lead.py`), and 1 to 3 dB higher again at
    /// +/-20 Hz. A comparison against such a reference carries that spread on h5 to h8.
    fn level_at(&self, mag: &[f32], f: f32) -> f32 {
        let k = (f / self.bin_hz()).round() as isize;
        let w = self.search_bins as isize;
        (k - w..=k + w).filter(|&j| j >= 0 && (j as usize) < mag.len()).map(|j| mag[j as usize]).fold(0.0, f32::max)
    }

    /// One band of harmonics `first` to `last` (a `band_spans` entry) for a frame at `f0`:
    /// (level, floor), each the peak level in dB (as `db` of a magnitude) one sinusoid carrying
    /// that power would read at. The level sums the power of every bin from (first - 0.5) f0 to
    /// (last + 0.5) f0. The floor is the band's 20th-percentile bin, scaled from that quantile of
    /// noise's exponential power to its mean and summed over the band: a band holding only noise
    /// reads about its floor.
    fn band(&self, mag: &[f32], f0: f32, (first, last): (u32, u32)) -> Option<(f32, f32)> {
        let (lo, hi) = ((first as f32 - 0.5) * f0, (last as f32 + 0.5) * f0);
        if !hi.is_finite() {
            return None;
        }
        let b = self.bin_hz();
        let (a, z) = ((lo / b).ceil() as usize, ((hi / b).floor() as usize).min(mag.len().saturating_sub(1)));
        if a > z {
            return None;
        }
        let mut power: Vec<f64> = mag[a..=z].iter().map(|m| f64::from(*m) * f64::from(*m)).collect();
        let total: f64 = power.iter().sum();
        let n = power.len();
        let i = ((n as f32 * FLOOR_QUANTILE) as usize).min(n - 1);
        let quiet = *power.select_nth_unstable_by(i, f64::total_cmp).1;
        let noise_mean = quiet / -(1.0 - f64::from(FLOOR_QUANTILE)).ln();
        let to_db = |p: f64| (10.0 * (p / self.power_per_peak).max(1e-24).log10()) as f32;
        Some((to_db(total), to_db(noise_mean * n as f64)))
    }

    /// What a pure sinusoid at `f0` reads at each of `ratios` times f0 through this window,
    /// relative to its own h1 reading, dB: the leakage under which a reading there cannot tell
    /// content from h1.
    fn leakage_db(&self, f0: f32, ratios: [f32; 2]) -> [f32; 2] {
        let x: Vec<f32> = (0..self.frame).map(|i| (2.0 * PI * f0 * i as f32 / self.sr).sin()).collect();
        let mut work = self.work();
        let mag = self.magnitude_into(&x, 0, &mut work);
        let h1 = db(self.level_at(mag, f0));
        ratios.map(|r| db(self.level_at(mag, f0 * r)) - h1)
    }
}

/// One thread's buffers for one `Spectrum`: the FFT buffer, its scratch and the magnitudes, kept
/// across that thread's frames so a frame allocates nothing.
struct Work {
    buf: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    mag: Vec<f32>,
}

/// A thread is started for no fewer frames than this, so its start stays small beside its work.
/// The release harness (`tests/analysis_speed.rs`, 2026-12-14) read an 85 ms frame at 48 kHz in
/// about 58 us on one thread (`note30`: 173 ms for 3,000 frames) and started and joined 16 scoped
/// threads in 0.15 ms (`spawn16`), about 9 us a thread: eight frames are about 460 us.
const MIN_FRAMES_PER_THREAD: usize = 8;
/// The per-thread buffers of one frame loop take at most this together, bytes. The 85 ms frame
/// takes 295 kB a thread at 48 kHz and 1.2 MB at 192 kHz; the longest (`MAX_FRAME_S`) at 192 kHz,
/// a 2^20-point FFT, 18.9 MB, so it runs on 3 threads (`a_frame_loops_buffers_stay_under_the_cap`).
const MAX_WORK_BYTES: usize = 64 << 20;

/// How a whole-take frame loop runs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Frames {
    /// On this many scoped threads, or on as many as `frame_threads` gives.
    Threads(Option<usize>),
    /// The loop as it was before it ran on threads: one frame after another on the caller's thread,
    /// each FFT on a freshly zeroed buffer through `Fft::process`. The sameness tests hold the
    /// threaded loop to it.
    #[cfg(test)]
    Reference,
}

impl Frames {
    /// The thread count for `frames` frames whose buffers take `work_bytes` each.
    pub(crate) fn threads(self, frames: usize, work_bytes: usize) -> usize {
        match self {
            Frames::Threads(Some(n)) => n.max(1),
            _ => frame_threads(frames, work_bytes),
        }
    }
}

/// Threads for a whole-take loop over `frames` frames whose buffers take `work_bytes` each: no
/// more than `std::thread::available_parallelism` (every core of the machine, 16 here, whatever
/// else is running on it), one per `MIN_FRAMES_PER_THREAD` frames, and as many as
/// `MAX_WORK_BYTES` holds; at least one. Only whole-take paths call this: a live reading runs every
/// few milliseconds and starts no threads.
pub(crate) fn frame_threads(frames: usize, work_bytes: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    cores.min(frames / MIN_FRAMES_PER_THREAD).min(MAX_WORK_BYTES / work_bytes.max(1)).max(1)
}

/// `f` over `items` on `threads` scoped threads, the results in item order. Each thread takes one
/// contiguous run of the items, makes its own buffers with `init`, and builds the results for its
/// run alone; nothing is shared but what `f` reads, so no lock is needed. The runs are joined in
/// order, so the output is what the serial loop gives, bit for bit. With one thread, or one item,
/// it runs on the caller's thread. Every thread is joined before this returns; a panic in any of
/// them is raised again here after that, with its own payload.
pub(crate) fn map_in_order<T: Sync, W, R: Send>(
    items: &[T],
    threads: usize,
    init: impl Fn() -> W + Sync,
    f: impl Fn(&mut W, &T) -> R + Sync,
) -> Vec<R> {
    if threads <= 1 || items.len() < 2 {
        let mut work = init();
        return items.iter().map(|item| f(&mut work, item)).collect();
    }
    let run = items.len().div_ceil(threads);
    let (init, f) = (&init, &f);
    let joined: Vec<std::thread::Result<Vec<R>>> = std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(run)
            .map(|part| {
                s.spawn(move || {
                    let mut work = init();
                    part.iter().map(|item| f(&mut work, item)).collect::<Vec<R>>()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join()).collect()
    });
    let mut out = Vec::with_capacity(items.len());
    for part in joined {
        match part {
            Ok(part) => out.extend(part),
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }
    out
}

pub struct Analyzer {
    sr: f32,
    /// The `FRAME_S` spectrum: every note from about 94 Hz up, and the centroid track.
    base: Spectrum,
}

impl Analyzer {
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate as f32;
        Self { sr, base: Spectrum::new(sr, FRAME_S) }
    }

    /// Half-width of the harmonic search for a note from about 94 Hz up, Hz (8.79 Hz, the same at
    /// every sample rate). A lower note's longer frame searches narrower: `NoteAnalysis::harmonic_search_hz`.
    pub fn harmonic_search_hz(&self) -> f32 {
        self.base.search_hz()
    }

    /// The highest frequency a band reads up to, Hz: `BAND_CEILING_HZ`, or the line the harmonics
    /// stop at (0.475 x the rate) when that is lower.
    fn band_ceiling(&self) -> f32 {
        (self.sr * 0.475).min(BAND_CEILING_HZ)
    }

    /// RMS every `ENV_S` from `from_s` to `to_s`; returns the time of the first value.
    fn envelope(&self, x: &[f32], from_s: f32, to_s: f32) -> (f32, Vec<f32>) {
        let n = ((ENV_S * self.sr) as usize).max(1);
        let start = ((from_s.max(0.0) * self.sr) as usize).min(x.len());
        let stop = ((to_s.max(0.0) * self.sr) as usize).min(x.len());
        let env = x[start..stop.max(start)]
            .chunks(n)
            .filter(|c| c.len() == n)
            .map(|c| (c.iter().map(|v| v * v).sum::<f32>() / n as f32).sqrt())
            .collect();
        (start as f32 / self.sr, env)
    }

    fn frame(&self, sp: &Spectrum, x: &[f32], start: usize, expected_hz: f32, work: &mut Work) -> Option<Frame> {
        let mag = sp.magnitude_into(x, start, work);
        self.frame_of(sp, mag, expected_hz)
    }

    /// One frame of the pitch track from its magnitude spectrum.
    fn frame_of(&self, sp: &Spectrum, mag: &[f32], expected_hz: f32) -> Option<Frame> {
        let span = 2f32.powf(SEARCH_CENTS / 1200.0);
        let f0 = sp.peak(mag, expected_hz / span, expected_hz * span)?;
        let h1 = sp.level_at(mag, f0);
        let h1_db = db(h1);
        let nyquist = self.sr * 0.475;
        let mut harmonics = [None; HARMONICS - 1];
        for (k, slot) in (2..=HARMONICS).zip(harmonics.iter_mut()) {
            let f = f0 * k as f32;
            if f < nyquist {
                *slot = Some(db(sp.level_at(mag, f)) - h1_db);
            }
        }
        let dominant = sp.peak(mag, DOMINANT_FROM_HZ.min(0.75 * expected_hz), DOMINANT_TO_HZ)?;
        let ratio = dominant / f0;
        let k = ratio.round().max(1.0);
        let mut between: Vec<f32> = (1..=HARMONICS)
            .flat_map(|k| FLOOR_EIGHTHS.iter().map(move |j| f0 * (k as f32 + j / 8.0)))
            .filter(|&f| f < nyquist)
            .map(|f| db(sp.level_at(mag, f)) - h1_db)
            .collect();
        between.sort_by(f32::total_cmp);
        let floor = between.get((between.len() as f32 * FLOOR_QUANTILE) as usize).copied().unwrap_or(f32::NEG_INFINITY);
        let bands = band_spans(expected_hz, self.band_ceiling())
            .map(|span| span.and_then(|s| sp.band(mag, f0, s)).map(|(level, floor)| (level - h1_db, floor - h1_db)));
        Some(Frame {
            f0,
            h1_db,
            harmonics,
            octave_below: db(sp.level_at(mag, f0 / 2.0)) - h1_db,
            fifth_below: db(sp.level_at(mag, f0 * 2.0 / 3.0)) - h1_db,
            floor,
            bands,
            dominant_is_harmonic: ratio > 0.75 && cents(ratio, k).abs() <= 40.0,
            dominant_hz: dominant,
        })
    }

    /// The power-weighted spectral centroid of `x` from 50 Hz to 12 kHz (or Nyquist), Hz, one frame every 20 ms whose whole
    /// window lies between `from_s` and `to_s`. A frame with nothing in that band is left out.
    pub fn centroid_track(&self, x: &[f32], from_s: f32, to_s: f32) -> Vec<f32> {
        self.centroid_track_by(x, from_s, to_s, Frames::Threads(None))
    }

    /// `centroid_track` with its frames run as `how` says: the frames are read on scoped threads
    /// (`map_in_order`), each with its own buffers, and come back in time order.
    fn centroid_track_by(&self, x: &[f32], from_s: f32, to_s: f32, how: Frames) -> Vec<f32> {
        let sp = &self.base;
        let b = sp.bin_hz();
        let (lo, hi) = ((50.0 / b).ceil() as usize, ((12_000.0f32.min(self.sr / 2.0) / b) as usize).min(sp.fft_len / 2));
        let frame_s = sp.frame as f32 / self.sr;
        let centroid = |mag: &[f32]| {
            let (mut num, mut den) = (0.0f64, 0.0f64);
            for (k, m) in mag.iter().enumerate().take(hi + 1).skip(lo) {
                // Thousands of weak noise bins can dominate a quiet note with amplitude weighting.
                let power = f64::from(*m).powi(2);
                num += power * k as f64 * f64::from(b);
                den += power;
            }
            (den > 0.0).then(|| (num / den) as f32)
        };
        #[cfg(test)]
        if let Frames::Reference = how {
            let mut out = Vec::new();
            let mut t = from_s.max(0.0);
            while t + frame_s <= to_s {
                let start = (t * self.sr) as usize;
                if start + sp.frame > x.len() {
                    break;
                }
                let mag = sp.magnitude_reference(x, start);
                let (mut num, mut den) = (0.0f64, 0.0f64);
                for (k, m) in mag.iter().enumerate().take(hi + 1).skip(lo) {
                    let power = f64::from(*m) * f64::from(*m);
                    num += power * k as f64 * f64::from(b);
                    den += power;
                }
                if den > 0.0 {
                    out.push((num / den) as f32);
                }
                t += 2.0 * HOP_S;
            }
            return out;
        }
        let mut starts = Vec::new();
        let mut t = from_s.max(0.0);
        while t + frame_s <= to_s {
            let start = (t * self.sr) as usize;
            if start + sp.frame > x.len() {
                break;
            }
            starts.push(start);
            t += 2.0 * HOP_S;
        }
        let threads = how.threads(starts.len(), sp.work_bytes());
        map_in_order(&starts, threads, || sp.work(), |work, &start| centroid(sp.magnitude_into(x, start, work))).into_iter().flatten().collect()
    }

    /// Measure one held note of mono `x`.
    pub fn analyze_note(&self, x: &[f32], w: &NoteWindow) -> NoteAnalysis {
        self.analyze_note_by(x, w, Frames::Threads(None), &[])
    }

    /// Measure one tone of a held chord: the note of `w`, sounding with tones expected at the MIDI
    /// pitches `others`. The other tones' partials are not this tone's, so:
    /// - a frame led by a harmonic of any chord tone still counts as this tone's (not a wrong note);
    /// - a harmonic h2 to h8 within `SHARED_BINS` bins of a harmonic of another tone is not read
    ///   (None), since the frame cannot say whose it is;
    /// - the bands above h8 and the readings below the fundamental are not read, since other
    ///   tones fill them;
    /// - a fundamental that falls on another tone's harmonic (an octave, a twelfth) is refused as
    ///   "shared_fundamental": every level of this tone is read against it.
    ///
    /// The other tones are placed at their expected pitch moved by this tone's measured offset, so a
    /// chord played sharp or flat as a whole still lines up. Their own drift from each other is not
    /// in that, so a tone more than a bin apart from where it is placed can leave a shared harmonic
    /// read as this tone's.
    pub fn analyze_chord_tone(&self, x: &[f32], w: &NoteWindow, others: &[f32]) -> NoteAnalysis {
        self.analyze_note_by(x, w, Frames::Threads(None), others)
    }

    /// `analyze_note` with its pitch-track frames run as `how` says: the frames are read on scoped
    /// threads (`map_in_order`), each with its own buffers, and come back in time order. `others`
    /// as in `analyze_chord_tone`; empty for a single note.
    fn analyze_note_by(&self, x: &[f32], w: &NoteWindow, how: Frames, others: &[f32]) -> NoteAnalysis {
        let mut out = NoteAnalysis::empty(w);
        let expected_hz = midi_to_hz(w.expected_midi);
        let longer;
        let sp = match frame_s_for(expected_hz) {
            s if s > FRAME_S => {
                longer = Spectrum::new(self.sr, s);
                &longer
            }
            _ => &self.base,
        };
        out.harmonic_search_hz = r2(sp.search_hz());
        let frame_s = sp.frame as f32 / self.sr;
        out.frame_s = (frame_s * 1000.0).round() / 1000.0;
        let (e0, env) = self.envelope(x, w.start_s - 0.1, w.end_s.max(w.off_s));
        let t_of = |i: usize| e0 + i as f32 * ENV_S;
        let off_i = (((w.off_s - e0) / ENV_S).max(0.0) as usize).min(env.len());
        let peak = env[..off_i].iter().copied().fold(0.0, f32::max);
        if db(peak) < SILENCE_DBFS {
            return out.reject("no_signal", format!("loudest point {:.0} dBFS before note-off", db(peak)));
        }
        let Some(onset_i) = env[..off_i].iter().position(|&v| v >= peak * 0.0316) else {
            return out.reject("no_signal", "no onset found".into());
        };
        out.onset_s = Some(r1(t_of(onset_i) * 100.0) / 100.0);
        let half = onset_i + (off_i - onset_i) / 2;
        let plateau = median(&env[half..off_i]).unwrap_or(peak);
        out.level_dbfs = Some(r1(db(plateau)));
        out.sustain_db = Some(r1(db(plateau) - db(peak)));
        // A note that has decayed into the input noise leaves a held level no louder than the
        // lead-in before its onset, and its pitch frames are noise. Takes with no lead-in skip this.
        if let Some(lead_in) = (onset_i >= MIN_LEAD_IN_FRAMES).then(|| median(&env[..onset_i])).flatten()
            && db(plateau) - db(lead_in) < HELD_ABOVE_LEAD_IN_DB
        {
            // A short effect can be audible well before the held pitch window.
            // Keep the rejection for tuning and report the envelope separately.
            if db(peak) - db(lead_in) >= 20.0 {
                let frames = &env[onset_i..off_i];
                let above = |v: &f32| *v >= peak * 0.1;
                if let (Some(first), Some(last)) = (frames.iter().position(above), frames.iter().rposition(above)) {
                    let span_ms = (last + 1 - first) as f32 * ENV_S * 1000.0;
                    return out.reject("no_signal", format!(
                        "Transient detected. Envelope peak {:.1} dBFS, span within 20 dB of peak {span_ms:.0} ms before note-off. No sustained pitch above the noise floor.",
                        db(peak)
                    ));
                }
            }
            return out.reject(
                "no_signal",
                format!(
                    "held level {:.0} dBFS is {:.0} dB above the lead-in before the note: the note decayed into the noise; \
                     raise sustain or shorten the hold",
                    db(plateau),
                    db(plateau) - db(lead_in)
                ),
            );
        }
        let held_env = &env[onset_i..off_i];
        if let (Some(a), Some(b)) =
            (held_env.iter().position(|&v| v >= 0.1 * plateau), held_env.iter().position(|&v| v >= 0.9 * plateau))
            && b >= a
        {
            out.attack_ms = Some(((b - a) as f32 * ENV_S * 1000.0).round());
        }
        // Release: to -40 dB, or to 6 dB above the quietest point after note-off when the
        // noise floor sits higher than that. Needs at least 20 dB of fall to mean anything.
        if off_i < env.len() {
            let floor = env[off_i..].iter().copied().fold(f32::MAX, f32::min);
            let target = (plateau * 0.01).max(floor * 2.0);
            let depth = db(target) - db(plateau);
            if depth <= -20.0
                && let Some(j) = env[off_i..].iter().position(|&v| v <= target)
            {
                out.release_ms = Some(((t_of(off_i + j) - w.off_s).max(0.0) * 1000.0).round());
                out.release_depth_db = Some(r1(depth));
            }
        }

        // Pitch track over the held part: from the onset to the last frame that ends before note-off,
        // keeping frames within 6 dB of the held level. The times are found first, one after
        // another as before; the frames at them are then read in parallel and kept in time order.
        let mut times = Vec::new();
        let mut t = t_of(onset_i);
        while t + frame_s <= w.off_s {
            let centre = (((t + frame_s / 2.0 - e0) / ENV_S) as usize).min(env.len().saturating_sub(1));
            if env.get(centre).is_some_and(|&v| v >= 0.5 * plateau) {
                times.push(t);
            }
            t += HOP_S;
        }
        let threads = how.threads(times.len(), sp.work_bytes());
        let frames: Vec<(f32, Frame)> = match how {
            #[cfg(test)]
            Frames::Reference => {
                let mut frames = Vec::new();
                let mut t = t_of(onset_i);
                while t + frame_s <= w.off_s {
                    let centre = (((t + frame_s / 2.0 - e0) / ENV_S) as usize).min(env.len().saturating_sub(1));
                    if env.get(centre).is_some_and(|&v| v >= 0.5 * plateau)
                        && let Some(f) = self.frame_of(sp, &sp.magnitude_reference(x, (t * self.sr) as usize), expected_hz)
                    {
                        frames.push((t, f));
                    }
                    t += HOP_S;
                }
                frames
            }
            Frames::Threads(_) => map_in_order(&times, threads, || sp.work(), |work, &t| {
                self.frame(sp, x, (t * self.sr) as usize, expected_hz, work).map(|f| (t, f))
            })
            .into_iter()
            .flatten()
            .collect(),
        };
        out.held_frames = frames.len();
        if frames.len() < 10 {
            // 0.3 s for the 85 ms frame; a low note's longer frame needs that much more.
            let hold_s = 0.3 + frame_s - FRAME_S;
            return out.reject("too_short", format!("{} held frames; hold the note for at least {hold_s:.1} s", frames.len()));
        }

        let f0s: Vec<f32> = frames.iter().map(|(_, f)| f.f0).collect();
        let f0 = median(&f0s).unwrap_or(expected_hz);
        out.measured_hz = Some(r1(f0));
        let off_cents = cents(f0, expected_hz);
        out.cents_off = Some(r1(off_cents));
        out.cents_off_exact = Some(off_cents);
        for k in 0..HARMONICS - 1 {
            let v: Vec<f32> = frames.iter().filter_map(|(_, f)| f.harmonics[k]).collect();
            out.harmonics_exact_db[k] = median(&v);
            out.harmonics_db[k] = median(&v).map(r1);
        }
        out.band_harmonics = band_spans(expected_hz, self.band_ceiling()).to_vec();
        for (b, _) in BANDS.iter().enumerate() {
            let level: Vec<f32> = frames.iter().filter_map(|(_, f)| f.bands[b].map(|(l, _)| l)).collect();
            let floor: Vec<f32> = frames.iter().filter_map(|(_, f)| f.bands[b].map(|(_, n)| n)).collect();
            out.bands_exact_db[b] = median(&level);
            out.bands_db[b] = median(&level).map(r1);
            out.band_floors_exact_db[b] = median(&floor);
            out.band_floors_db[b] = median(&floor).map(r1);
        }
        let ob: Vec<f32> = frames.iter().map(|(_, f)| f.octave_below).collect();
        let fb: Vec<f32> = frames.iter().map(|(_, f)| f.fifth_below).collect();
        out.octave_below_db = median(&ob).map(r1);
        out.fifth_below_db = median(&fb).map(r1);
        let floors: Vec<f32> = frames.iter().map(|(_, f)| f.floor).collect();
        out.noise_floor_exact_db = median(&floors);
        out.noise_floor_db = median(&floors).map(r1);
        // A reading below the fundamental is resolved only above both the noise floor and what h1
        // leaks there through this note's window; rounded as the readings are, so `compare`'s cells
        // agree with these flags.
        let [octave_leak, fifth_leak] = sp.leakage_db(f0, [0.5, 2.0 / 3.0]);
        let noise = out.noise_floor_exact_db.unwrap_or(f32::NEG_INFINITY);
        out.octave_below_floor_db = Some(r1(octave_leak.max(noise)));
        out.fifth_below_floor_db = Some(r1(fifth_leak.max(noise)));
        let resolved = |v: Option<f32>, floor: Option<f32>| v.zip(floor).map(|(v, floor)| v >= floor + FLOOR_MARGIN_DB);
        out.octave_below_resolved = resolved(out.octave_below_db, out.octave_below_floor_db);
        out.fifth_below_resolved = resolved(out.fifth_below_db, out.fifth_below_floor_db);

        if frames.len() >= MIN_VIBRATO_FRAMES {
            let ts: Vec<f32> = frames.iter().map(|(t, _)| *t).collect();
            let pitch: Vec<f32> = frames.iter().map(|(_, f)| cents(f.f0, f0)).collect();
            let level: Vec<f32> = frames.iter().map(|(_, f)| f.h1_db).collect();
            let (rate, depth, p2p) = modulation(&ts, &pitch);
            let (am_rate, am_depth, _) = modulation(&ts, &level);
            out.vibrato = Some(Vibrato {
                rate_hz: r1(rate),
                depth_cents: r1(depth),
                peak_to_peak_cents: p2p.round(),
                level_swing_db: r1(am_depth),
                beating_suspected: am_depth >= 1.5 && (am_rate - rate).abs() <= 0.6,
            });
        }

        // A chord tone: the other tones, moved by this tone's measured offset.
        let others_hz: Vec<f32> = others.iter().map(|&m| midi_to_hz(m) * f0 / expected_hz).collect();
        // The frame's own bin, not the zero-padded FFT's: the main lobe is set by the frame length.
        let shared_width = SHARED_BINS / frame_s;
        if !others_hz.is_empty() {
            let width = shared_width;
            for k in 2..=HARMONICS {
                if on_a_harmonic_of(k as f32 * f0, &others_hz, width) {
                    out.harmonics_db[k - 2] = None;
                    out.harmonics_exact_db[k - 2] = None;
                }
            }
            for b in 0..BANDS.len() {
                out.bands_db[b] = None;
                out.bands_exact_db[b] = None;
                out.band_floors_db[b] = None;
                out.band_floors_exact_db[b] = None;
                out.band_harmonics[b] = None;
            }
            out.octave_below_db = None;
            out.fifth_below_db = None;
            out.octave_below_floor_db = None;
            out.fifth_below_floor_db = None;
            out.octave_below_resolved = None;
            out.fifth_below_resolved = None;
        }

        if off_cents.abs() > WRONG_NOTE_CENTS {
            return out.reject(
                "wrong_note",
                format!("sounds at {f0:.1} Hz, {off_cents:+.0} cents from the expected {expected_hz:.1} Hz"),
            );
        }
        if on_a_harmonic_of(f0, &others_hz, shared_width) {
            return out.reject(
                "shared_fundamental",
                format!("{f0:.1} Hz falls on a harmonic of another tone of the chord, so its levels cannot be read apart"),
            );
        }
        let stray = frames
            .iter()
            .filter(|(_, f)| if others_hz.is_empty() { !f.dominant_is_harmonic } else { !dominant_is_a_chord_harmonic(f.dominant_hz, f.f0, &others_hz) })
            .count();
        if stray * 2 > frames.len() {
            return out.reject(
                "wrong_note",
                format!(
                    "in {stray} of {} frames the strongest partial is not a harmonic of {f0:.1} Hz",
                    frames.len()
                ),
            );
        }
        out
    }
}

/// Linear-detrended modulation of `v` over times `t`: (rate Hz, sine depth, peak to peak).
/// The rate is searched from 1.5 to 12 Hz. The voice reader uses it for sung vibrato.
pub(crate) fn modulation(t: &[f32], v: &[f32]) -> (f32, f32, f32) {
    let n = t.len() as f32;
    let (mt, mv) = (t.iter().sum::<f32>() / n, v.iter().sum::<f32>() / n);
    let cov: f32 = t.iter().zip(v).map(|(a, b)| (a - mt) * (b - mv)).sum();
    let var: f32 = t.iter().map(|a| (a - mt).powi(2)).sum();
    let slope = if var > 0.0 { cov / var } else { 0.0 };
    let r: Vec<f32> = t.iter().zip(v).map(|(a, b)| b - mv - slope * (a - mt)).collect();
    let std = (r.iter().map(|x| x * x).sum::<f32>() / n).sqrt();
    let p2p = r.iter().copied().fold(f32::MIN, f32::max) - r.iter().copied().fold(f32::MAX, f32::min);
    let mut best = (0.0f32, 0.0f32);
    for step in 0..=210 {
        let rate = 1.5 + step as f32 * 0.05;
        let (mut re, mut im) = (0.0f32, 0.0f32);
        for (a, x) in t.iter().zip(&r) {
            let ph = 2.0 * PI * rate * a;
            re += x * ph.cos();
            im -= x * ph.sin();
        }
        let amp = re.hypot(im);
        if amp > best.1 {
            best = (rate, amp);
        }
    }
    (best.0, std * std::f32::consts::SQRT_2, p2p)
}

/// How one harmonic cell of a comparison counts.
pub mod cell {
    /// Both sides above their floors: scored.
    pub const PRESENT: &str = "present";
    /// The reference has the harmonic above its floor but more than 60 dB under h1: a null. Not scored.
    pub const REFERENCE_NULL: &str = "reference_null";
    /// The reference reads within 6 dB of its own floor: nothing to match. Not scored.
    pub const BELOW_FLOOR: &str = "below_floor";
    /// The reference has the harmonic at least 6 dB above the take's floor, and the synth reads
    /// within 6 dB of that floor: the take could have shown it and the synth does not make it.
    /// Scored with the measured difference, which is a lower bound on the shortfall.
    pub const SYNTH_MISSING: &str = "synth_missing";
    /// The synth reads within 6 dB of the take's floor and so would the reference harmonic: the
    /// take's floor is too high to show whether the synth matches. Not scored; a louder take can
    /// judge it.
    pub const SYNTH_FLOOR: &str = "synth_floor";
    /// The reference has a null or reads at its floor there, and the synth makes the harmonic
    /// at least 6 dB above where the reference could have shown one: a partial the original
    /// lacks. Scored with that excess, a lower bound on how much too loud the synth is.
    pub const SYNTH_EXTRA: &str = "synth_extra";
    /// Above Nyquist, or one side was not measured cleanly.
    pub const NOT_MEASURED: &str = "not_measured";

    /// Whether a cell counts in `harmonic_err_db`.
    pub fn is_scored(kind: &str) -> bool {
        kind == PRESENT || kind == SYNTH_MISSING || kind == SYNTH_EXTRA
    }
}

/// Synth minus reference, for one note.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NoteComparison {
    /// Both notes measured cleanly; otherwise the differences are left out.
    pub usable: bool,
    /// h2 to h8, synth minus reference, dB. Positive: the synth is brighter there.
    pub harmonic_diff_db: Vec<Option<f32>>,
    /// h2 to h8: present, synth_missing, synth_extra, reference_null, below_floor, synth_floor
    /// or not_measured.
    pub harmonic_cells: Vec<&'static str>,
    /// h2 to h8: what each cell adds to the score, absolute dB; None where it is not scored.
    /// A synth_extra cell counts its excess over where the reference could have shown a partial.
    pub harmonic_score_db: Vec<Option<f32>>,
    /// Each of `BANDS` above h8, synth minus reference, dB. Positive: the synth is brighter there.
    pub band_diff_db: Vec<Option<f32>>,
    /// Each band's cell, by the rule h2 to h8 use, against each side's band floor; not_measured
    /// where the two notes read the band over different harmonics (`band_harmonics`).
    pub band_cells: Vec<&'static str>,
    /// What each band adds to the score, absolute dB; None where it is not scored.
    pub band_score_db: Vec<Option<f32>>,
    /// The score: mean of `harmonic_score_db` and `band_score_db` over the present,
    /// synth_missing and synth_extra cells, every harmonic and band above h8 the take can judge
    /// on both sides.
    pub harmonic_err_db: Option<f32>,
    /// How many h2 to h8 cells the score covers.
    pub scored_harmonics: usize,
    /// How many band cells the score covers.
    pub scored_bands: usize,
    /// How many of the scored h2 to h8 cells are synth_missing: their differences are lower bounds.
    pub synth_missing_harmonics: usize,
    /// Mean absolute difference over every measured cell, nulls and floors included. This is the
    /// figure named mean_abs_harmonic_err_db until 2026-12-08, kept for continuity; against a
    /// reference with nulls, or a take at the floor, it misleads.
    pub mean_abs_harmonic_err_db_all_cells: Option<f32>,
    /// Held level of the reference note, dBFS.
    pub reference_level_dbfs: Option<f32>,
    /// Held level of the synth note (the take level), dBFS.
    pub synth_level_dbfs: Option<f32>,
    /// The reference note's spectral floor relative to its h1, dB.
    pub reference_floor_db: Option<f32>,
    /// The synth note's spectral floor relative to its h1, dB.
    pub synth_floor_db: Option<f32>,
    /// Harmonic search half-width, Hz, the same on both sides.
    pub harmonic_search_hz: f32,
    /// Synth minus reference an octave below, dB; None unless `octave_below_cell` is present,
    /// synth_missing or synth_extra: a difference between two unresolved readings is two leakage
    /// or floor levels, not a sub that matches.
    pub octave_below_diff_db: Option<f32>,
    /// The octave-below reading's cell, by the harmonic rule against each side's
    /// `octave_below_floor_db`.
    pub octave_below_cell: &'static str,
    /// The same as `octave_below_diff_db`, a fifth below.
    pub fifth_below_diff_db: Option<f32>,
    /// The same as `octave_below_cell`, a fifth below.
    pub fifth_below_cell: &'static str,
    pub vibrato_rate_diff_hz: Option<f32>,
    pub vibrato_peak_to_peak_diff_cents: Option<f32>,
    pub attack_diff_ms: Option<f32>,
}

/// Classify one harmonic: `r` and `s` are the reference and synth readings relative to h1.
/// How far the synth rises above the level at which the reference would have shown a
/// harmonic it lacks (its floor plus margin, or the null line, whichever is higher).
fn excess_over_absent(s: f32, r_floor: f32) -> f32 {
    s - (r_floor + FLOOR_MARGIN_DB).max(NULL_DB)
}

fn classify(r: Option<f32>, s: Option<f32>, r_floor: f32, s_floor: f32) -> &'static str {
    let (Some(r), Some(s)) = (r, s) else { return cell::NOT_MEASURED };
    let absent = r < r_floor + FLOOR_MARGIN_DB || r < NULL_DB;
    if absent && s >= s_floor + FLOOR_MARGIN_DB && excess_over_absent(s, r_floor) >= FLOOR_MARGIN_DB {
        cell::SYNTH_EXTRA
    } else if r < r_floor + FLOOR_MARGIN_DB {
        cell::BELOW_FLOOR
    } else if r < NULL_DB {
        cell::REFERENCE_NULL
    } else if s < s_floor + FLOOR_MARGIN_DB {
        // The synth reads at the take's floor. If the reference harmonic would clear that floor,
        // the take could show it, so the synth lacks it; otherwise the floor hides the answer.
        if r >= s_floor + FLOOR_MARGIN_DB { cell::SYNTH_MISSING } else { cell::SYNTH_FLOOR }
    } else {
        cell::PRESENT
    }
}

fn mean_abs(v: &[f32]) -> Option<f32> {
    (!v.is_empty()).then(|| r1(v.iter().map(|d| d.abs()).sum::<f32>() / v.len() as f32))
}

/// One reading of each side against its floor, both relative to h1: (synth minus reference, the
/// cell, what it adds to the score). A synth_extra cell scores its excess over where the
/// reference could have shown the partial, not the raw difference to a -100 dB null, which would
/// swamp the mean.
fn cell_of(usable: bool, r: Option<f32>, s: Option<f32>, r_floor: f32, s_floor: f32) -> (Option<f32>, &'static str, Option<f32>) {
    if !usable {
        return (None, cell::NOT_MEASURED, None);
    }
    let d = r.zip(s).map(|(r, s)| r1(s - r));
    let kind = classify(r, s, r_floor, s_floor);
    let score = match kind {
        cell::SYNTH_EXTRA => s.map(|s| r1(excess_over_absent(s, r_floor).abs())),
        k if cell::is_scored(k) => d.map(f32::abs),
        _ => None,
    };
    (d, kind, score)
}

/// Each band as (reference, synth, reference floor, synth floor), from `levels` and `floors`
/// (rounded or exact) of the two notes. A band the two notes read over different harmonics (a
/// note near `BAND_CEILING_HZ` against one a little higher, or a take at a low sample rate) is
/// None on both sides: a different span is a different quantity.
fn band_pairs<'a>(
    reference: &'a NoteAnalysis,
    synth: &'a NoteAnalysis,
    r_levels: &'a [Option<f32>],
    s_levels: &'a [Option<f32>],
    r_floors: &'a [Option<f32>],
    s_floors: &'a [Option<f32>],
) -> impl Iterator<Item = (Option<f32>, Option<f32>, Option<f32>, Option<f32>)> + 'a {
    (0..BANDS.len()).map(move |b| {
        let same = reference.band_harmonics.get(b) == synth.band_harmonics.get(b);
        let at = |v: &[Option<f32>]| v.get(b).copied().flatten().filter(|_| same);
        (at(r_levels), at(s_levels), at(r_floors), at(s_floors))
    })
}

/// `cell_of` over parallel readings and floors, split into its three columns.
type Columns = (Vec<Option<f32>>, Vec<&'static str>, Vec<Option<f32>>);
fn columns(cells: impl Iterator<Item = (Option<f32>, &'static str, Option<f32>)>) -> Columns {
    let mut out: Columns = (Vec::new(), Vec::new(), Vec::new());
    for (d, c, s) in cells {
        out.0.push(d);
        out.1.push(c);
        out.2.push(s);
    }
    out
}

pub fn compare(reference: &NoteAnalysis, synth: &NoteAnalysis) -> NoteComparison {
    let usable = reference.is_ok() && synth.is_ok();
    let diff = |a: Option<f32>, b: Option<f32>| if usable { a.zip(b).map(|(s, r)| r1(s - r)) } else { None };
    let floor = |f: Option<f32>| f.unwrap_or(f32::NEG_INFINITY);
    let (r_floor, s_floor) = (floor(reference.noise_floor_db), floor(synth.noise_floor_db));
    let (harmonic_diff_db, harmonic_cells, harmonic_score_db) = columns(
        reference.harmonics_db.iter().zip(&synth.harmonics_db).map(|(r, s)| cell_of(usable, *r, *s, r_floor, s_floor)),
    );
    let (band_diff_db, band_cells, band_score_db) = columns(
        band_pairs(reference, synth, &reference.bands_db, &synth.bands_db, &reference.band_floors_db, &synth.band_floors_db)
            .map(|(r, s, rf, sf)| cell_of(usable, r, s, floor(rf), floor(sf))),
    );
    let all: Vec<f32> = harmonic_diff_db.iter().flatten().copied().collect();
    let scored: Vec<f32> = harmonic_score_db.iter().chain(&band_score_db).flatten().copied().collect();
    let synth_missing_harmonics = harmonic_cells.iter().filter(|c| **c == cell::SYNTH_MISSING).count();
    // Below the fundamental: a difference only where at least one side shows content.
    let sub = |r: Option<f32>, s: Option<f32>, rf: Option<f32>, sf: Option<f32>| {
        let (d, kind, _) = cell_of(usable, r, s, floor(rf), floor(sf));
        (d.filter(|_| cell::is_scored(kind)), kind)
    };
    let (octave_below_diff_db, octave_below_cell) =
        sub(reference.octave_below_db, synth.octave_below_db, reference.octave_below_floor_db, synth.octave_below_floor_db);
    let (fifth_below_diff_db, fifth_below_cell) =
        sub(reference.fifth_below_db, synth.fifth_below_db, reference.fifth_below_floor_db, synth.fifth_below_floor_db);
    let vib = |f: fn(&Vibrato) -> f32| diff(synth.vibrato.as_ref().map(f), reference.vibrato.as_ref().map(f));
    NoteComparison {
        usable,
        harmonic_err_db: mean_abs(&scored),
        scored_harmonics: harmonic_score_db.iter().flatten().count(),
        scored_bands: band_score_db.iter().flatten().count(),
        synth_missing_harmonics,
        mean_abs_harmonic_err_db_all_cells: mean_abs(&all),
        reference_level_dbfs: reference.level_dbfs,
        synth_level_dbfs: synth.level_dbfs,
        reference_floor_db: reference.noise_floor_db,
        synth_floor_db: synth.noise_floor_db,
        harmonic_search_hz: reference.harmonic_search_hz.max(synth.harmonic_search_hz),
        octave_below_diff_db,
        octave_below_cell,
        fifth_below_diff_db,
        fifth_below_cell,
        vibrato_rate_diff_hz: vib(|v| v.rate_hz),
        vibrato_peak_to_peak_diff_cents: vib(|v| v.peak_to_peak_cents),
        attack_diff_ms: diff(synth.attack_ms, reference.attack_ms),
        harmonic_cells,
        harmonic_score_db,
        harmonic_diff_db,
        band_diff_db,
        band_cells,
        band_score_db,
    }
}

/// One cell of a comparison, a harmonic or a band above h8, read from the unrounded levels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExactCell {
    /// `compare`'s rule scores this cell (present, synth_missing or synth_extra), applied to the
    /// unrounded levels.
    pub scored: bool,
    /// What the cell adds to a score that counts it, whether or not this take's rule scores it:
    /// |synth - reference| where the reference has the harmonic (a lower bound when the synth
    /// reads at its floor), and where it does not, the synth's excess over where the reference
    /// could have shown one, at least 0. None when a side is not measured or the note is not usable.
    pub value: Option<f32>,
    /// One of `BANDS` above h8, not one of h2 to h8.
    pub band: bool,
}

/// h2 to h8, then each of `BANDS`, as `compare` scores them, from the unrounded levels. `compare`
/// rounds every cell to 0.1 dB, so a score averaged over takes from its cells moves in steps a
/// small gain hides in; these do not. A cell the rule does not score still has a value, so a
/// score over a fixed set of cells can count a harmonic a take lost to its floor.
pub fn exact_cells(reference: &NoteAnalysis, synth: &NoteAnalysis) -> Vec<ExactCell> {
    let usable = reference.is_ok() && synth.is_ok();
    let floor = |f: Option<f32>| f.unwrap_or(f32::NEG_INFINITY);
    let one = |r: Option<f32>, s: Option<f32>, r_floor: f32, s_floor: f32, band: bool| {
        if !usable {
            return ExactCell { scored: false, value: None, band };
        }
        let kind = classify(r, s, r_floor, s_floor);
        let value = r.zip(s).map(|(r, s)| {
            let absent = r < r_floor + FLOOR_MARGIN_DB || r < NULL_DB;
            if absent { excess_over_absent(s, r_floor).max(0.0) } else { (s - r).abs() }
        });
        ExactCell { scored: cell::is_scored(kind), value, band }
    };
    let (r_floor, s_floor) = (floor(reference.noise_floor_exact_db), floor(synth.noise_floor_exact_db));
    let harmonics =
        reference.harmonics_exact_db.iter().zip(&synth.harmonics_exact_db).map(|(r, s)| one(*r, *s, r_floor, s_floor, false));
    let bands = band_pairs(
        reference,
        synth,
        &reference.bands_exact_db,
        &synth.bands_exact_db,
        &reference.band_floors_exact_db,
        &synth.band_floors_exact_db,
    )
    .map(|(r, s, rf, sf)| one(r, s, floor(rf), floor(sf), true));
    harmonics.chain(bands).collect()
}

#[cfg(test)]
impl Spectrum {
    /// The magnitude spectrum as it was read before its buffers were kept: a fresh zeroed buffer and
    /// `Fft::process`, which takes its own scratch, for every frame. The reference
    /// `magnitude_into` is held to.
    fn magnitude_reference(&self, x: &[f32], start: usize) -> Vec<f32> {
        let mut buf = vec![Complex::new(0.0f32, 0.0); self.fft_len];
        for (i, w) in self.window.iter().enumerate() {
            if let Some(s) = x.get(start + i) {
                buf[i].re = s * w;
            }
        }
        self.fft.process(&mut buf);
        buf[..self.fft_len / 2 + 1].iter().map(|c| c.norm()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// `partials`: (frequency ratio, amplitude). `vib`: (rate Hz, +/- cents). `env(t)` is the
    /// amplitude at time t after the start. Silence before `start`, total length `len` s.
    fn tone(f: f32, partials: &[(f32, f32)], vib: (f32, f32), env: impl Fn(f32) -> f32, start: f32, len: f32) -> Vec<f32> {
        tone_at(SR, f, partials, vib, env, start, len)
    }

    /// `tone` at sample rate `rate`.
    fn tone_at(rate: u32, f: f32, partials: &[(f32, f32)], vib: (f32, f32), env: impl Fn(f32) -> f32, start: f32, len: f32) -> Vec<f32> {
        let sr = rate as f32;
        let mut phase = vec![0.0f64; partials.len()];
        (0..(len * sr) as usize)
            .map(|i| {
                let t = i as f32 / sr;
                if t < start {
                    return 0.0;
                }
                let tt = t - start;
                let fi = f * 2f32.powf(vib.1 * (2.0 * PI * vib.0 * tt).sin() / 1200.0);
                let mut s = 0.0f32;
                for (p, (ratio, amp)) in phase.iter_mut().zip(partials) {
                    *p += 2.0 * std::f64::consts::PI * f64::from(fi * ratio) / f64::from(sr);
                    s += amp * (*p as f32).sin();
                }
                0.3 * env(tt) * s
            })
            .collect()
    }

    fn held(_: f32) -> f32 {
        1.0
    }

    fn window(midi: f32) -> NoteWindow {
        NoteWindow { expected_midi: midi, start_s: 0.2, off_s: 2.7, end_s: 3.0 }
    }

    fn amp(d: f32) -> f32 {
        10f32.powf(d / 20.0)
    }

    /// A sawtooth's first 16 partials, each `gain` times 1/k.
    fn saw16(gain: f32) -> Vec<(f32, f32)> {
        (1..=16).map(|k| (k as f32, gain / k as f32)).collect()
    }

    /// D3 under a G3 twice as loud, both sawtooths, held from 0.2 s.
    fn d3_under_g3() -> Vec<f32> {
        let d3 = tone(midi_to_hz(50.0), &saw16(0.5), (0.0, 0.0), held, 0.2, 3.0);
        let g3 = tone(midi_to_hz(55.0), &saw16(1.0), (0.0, 0.0), held, 0.2, 3.0);
        d3.iter().zip(&g3).map(|(a, b)| a + b).collect()
    }

    #[test]
    fn a_chord_tone_is_read_apart_from_the_louder_tone_beside_it() {
        let an = Analyzer::new(SR);
        let x = d3_under_g3();
        // Read as a lone note, the louder G3 leads most frames and D3 is refused. Seen as the
        // failure this mode answers: every chord tone of the glass pad read wrong_note.
        assert_eq!(an.analyze_note(&x, &window(50.0)).verdict, "wrong_note");
        let a = an.analyze_chord_tone(&x, &window(50.0), &[55.0]);
        assert_eq!(a.verdict, "ok", "{a:?}");
        assert!(a.cents_off.unwrap().abs() < 5.0, "{a:?}");
        // h4 (587 Hz) lies on G3's h3 (587.3 Hz) and h8 on G3's h6: not read. The rest read the
        // sawtooth's own 1/k within 1.5 dB.
        for k in 2..=HARMONICS {
            let v = a.harmonics_db[k - 2];
            if k == 4 || k == 8 {
                assert_eq!(v, None, "h{k} is shared with G3: {a:?}");
            } else {
                let want = -20.0 * (k as f32).log10();
                assert!(v.is_some_and(|v| (v - want).abs() < 1.5), "h{k} {v:?}, want {want:.1}: {a:?}");
            }
        }
        // Other tones fill the bands above h8 and the readings below h1.
        assert!(a.bands_db.iter().all(Option::is_none) && a.band_harmonics.iter().all(Option::is_none), "{a:?}");
        assert_eq!((a.octave_below_db, a.fifth_below_db), (None, None));
    }

    #[test]
    fn a_chord_tone_on_another_tones_harmonic_is_refused() {
        let an = Analyzer::new(SR);
        // D4 over D3: D4's fundamental is D3's h2, so none of D4's levels can be read apart.
        let d3 = tone(midi_to_hz(50.0), &saw16(1.0), (0.0, 0.0), held, 0.2, 3.0);
        let d4 = tone(midi_to_hz(62.0), &saw16(0.5), (0.0, 0.0), held, 0.2, 3.0);
        let x: Vec<f32> = d3.iter().zip(&d4).map(|(a, b)| a + b).collect();
        let a = an.analyze_chord_tone(&x, &window(62.0), &[50.0]);
        assert_eq!(a.verdict, "shared_fundamental", "{a:?}");
        // Read as a lone note, D3 leads and D4 is a wrong note: the refusal names the real cause.
        assert_eq!(an.analyze_note(&x, &window(62.0)).verdict, "wrong_note");
    }

    #[test]
    fn a_quieter_note_over_the_same_noise_keeps_its_brightness() {
        let an = Analyzer::new(SR);
        let floor = noise(SR as usize, 0.0001, 83);
        let read = |level_db: f32, harmonic: f32| {
            let rms = 10.0_f32.powf(level_db / 20.0);
            let scale = rms * (2.0 / (1.0 + harmonic * harmonic)).sqrt();
            let mut take = floor.clone();
            for (i, sample) in take.iter_mut().enumerate().skip(SR as usize / 4) {
                let phase = 2.0 * PI * 262.0 * i as f32 / SR as f32;
                *sample += scale * (phase.sin() + harmonic * (phase * 8.0).sin());
            }
            median(&an.centroid_track(&take, 0.35, 0.95)).unwrap()
        };
        let loud = read(-20.0, 0.5);
        let soft = read(-45.0, 0.5);
        let dark = read(-45.0, 0.0);
        // The eighth harmonic has a quarter of the fundamental's power.
        let expected = 262.0 * (1.0 + 0.25 * 8.0) / 1.25;
        assert!((loud - expected).abs() < 2.0, "loud {loud}");
        assert!((soft - loud).abs() < 10.0, "loud {loud}, soft {soft}");
        assert!((dark - 262.0).abs() < 10.0 && soft - dark > 300.0, "dark {dark}, soft {soft}");
    }

    #[test]
    fn the_centroid_track_follows_the_brightness_frame_by_frame() {
        // A sine's centroid is its frequency; two equal partials at 1 and 3 kHz sit at 2 kHz.
        let an = Analyzer::new(SR);
        let sine = tone(1000.0, &[(1.0, 1.0)], (0.0, 0.0), held, 0.0, 1.0);
        let track = an.centroid_track(&sine, 0.1, 0.9);
        assert!(track.len() >= 30 && track.iter().all(|c| (c - 1000.0).abs() < 15.0), "{track:?}");
        let pair = tone(1000.0, &[(1.0, 1.0), (3.0, 1.0)], (0.0, 0.0), held, 0.0, 1.0);
        let track = an.centroid_track(&pair, 0.1, 0.9);
        assert!(track.iter().all(|c| (c - 2000.0).abs() < 30.0), "{track:?}");
        // The window stays inside the span asked for, and silence gives no frames.
        assert!(an.centroid_track(&sine, 0.5, 0.55).is_empty());
        assert!(an.centroid_track(&vec![0.0; SR as usize], 0.1, 0.9).is_empty());
    }

    #[test]
    fn reads_harmonics_and_the_octave_below() {
        let parts = [(1.0, 1.0), (2.0, amp(-12.0)), (3.0, amp(-20.0)), (4.0, amp(-30.0)), (0.5, amp(-17.0))];
        let x = tone(440.0, &parts, (0.0, 0.0), held, 0.2, 3.0);
        let a = Analyzer::new(SR).analyze_note(&x, &window(69.0));
        assert!(a.is_ok(), "{a:?}");
        for (got, want) in a.harmonics_db[..3].iter().zip([-12.0, -20.0, -30.0]) {
            assert!((got.unwrap() - want).abs() < 0.6, "{:?}", a.harmonics_db);
        }
        assert!((a.octave_below_db.unwrap() + 17.0).abs() < 0.8, "{a:?}");
        assert!(a.cents_off.unwrap().abs() <= 1.0);
    }

    #[test]
    fn a_192k_input_resolves_harmonics_like_48k() {
        // The microAUDIO opens at 192 kHz. Upsample a 48 kHz tone 4x by holding, then smooth lightly.
        let parts = [(1.0, 1.0), (2.0, amp(-12.0)), (3.0, amp(-20.0)), (4.0, amp(-30.0))];
        let x48 = tone(245.0, &parts, (0.0, 0.0), held, 0.2, 3.0);
        let mut x: Vec<f32> = x48.iter().flat_map(|v| [*v; 4]).collect();
        for _ in 0..2 {
            x = x.windows(4).map(|w| w.iter().sum::<f32>() / 4.0).collect();
        }
        let w = NoteWindow { expected_midi: hz_to_midi(245.0), start_s: 0.2, off_s: 2.7, end_s: 3.0 };
        let a = Analyzer::new(192_000).analyze_note(&x, &w);
        for (got, want) in a.harmonics_db[..3].iter().zip([-12.0, -20.0, -30.0]) {
            assert!((got.unwrap() - want).abs() < 1.0, "{:?}", a.harmonics_db);
        }
        assert!(a.harmonics_db[4].unwrap() < -60.0, "no leakage floor at h6: {:?}", a.harmonics_db);
    }

    #[test]
    fn reads_vibrato_rate_and_depth() {
        let x = tone(440.0, &[(1.0, 1.0), (2.0, 0.2)], (5.0, 10.0), held, 0.2, 3.0);
        let v = Analyzer::new(SR).analyze_note(&x, &window(69.0)).vibrato.unwrap();
        assert!((v.rate_hz - 5.0).abs() <= 0.15, "{v:?}");
        assert!((v.depth_cents - 10.0).abs() <= 1.5, "{v:?}");
        assert!(!v.beating_suspected, "{v:?}");
    }

    #[test]
    fn detuned_layers_beat_and_are_not_called_vibrato() {
        // Two layers 10 cents apart and no LFO: the preset 09 trap.
        let x = tone(440.0, &[(1.0, 1.0), (2f32.powf(10.0 / 1200.0), 0.8)], (0.0, 0.0), held, 0.2, 3.0);
        let v = Analyzer::new(SR).analyze_note(&x, &window(69.0)).vibrato.unwrap();
        assert!(v.beating_suspected, "{v:?}");
        assert!(v.level_swing_db > 3.0, "{v:?}");
    }

    #[test]
    fn a_semitone_off_is_the_wrong_note() {
        let x = tone(466.16, &[(1.0, 1.0), (2.0, 0.2)], (0.0, 0.0), held, 0.2, 3.0);
        let a = Analyzer::new(SR).analyze_note(&x, &window(69.0));
        assert_eq!(a.verdict, "wrong_note", "{a:?}");
    }

    #[test]
    fn an_octave_down_is_the_wrong_note() {
        let x = tone(220.0, &[(1.0, 1.0)], (0.0, 0.0), held, 0.2, 3.0);
        let a = Analyzer::new(SR).analyze_note(&x, &window(69.0));
        assert_eq!(a.verdict, "wrong_note", "{a:?}");
    }

    #[test]
    fn reads_attack_and_release() {
        // Linear 0.5 s swell, held, then an exponential release reaching -40 dB 300 ms after note-off.
        let tau = 0.3 / 100f32.ln();
        let env = move |t: f32| {
            if t < 0.5 {
                t / 0.5
            } else if t < 2.5 {
                1.0
            } else {
                (-(t - 2.5) / tau).exp()
            }
        };
        let x = tone(440.0, &[(1.0, 1.0)], (0.0, 0.0), env, 0.2, 3.4);
        let a = Analyzer::new(SR).analyze_note(&x, &NoteWindow { expected_midi: 69.0, start_s: 0.2, off_s: 2.7, end_s: 3.4 });
        assert!((a.attack_ms.unwrap() - 400.0).abs() <= 30.0, "{a:?}");
        assert!((a.release_ms.unwrap() - 300.0).abs() <= 30.0, "{a:?}");
        assert_eq!(a.release_depth_db, Some(-40.0));
        assert!(a.sustain_db.unwrap().abs() < 0.5);
    }

    #[test]
    fn a_noisy_release_is_followed_to_the_floor_and_says_so() {
        let tau = 0.3 / 100f32.ln();
        let env = move |t: f32| if t < 2.5 { 1.0 } else { (-(t - 2.5) / tau).exp() };
        let mut x = tone(440.0, &[(1.0, 1.0)], (0.0, 0.0), env, 0.2, 3.4);
        // Noise 30 dB under the held level.
        let mut seed = 1u32;
        for v in &mut x {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *v += 0.3 * 0.707 * amp(-30.0) * 1.73 * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0);
        }
        let a = Analyzer::new(SR).analyze_note(&x, &NoteWindow { expected_midi: 69.0, start_s: 0.2, off_s: 2.7, end_s: 3.4 });
        let depth = a.release_depth_db.unwrap();
        assert!(depth > -30.0 && depth <= -20.0, "{a:?}");
        assert!(a.release_ms.unwrap() < 300.0, "{a:?}");
    }

    /// calibrate_tuning builds its proposal from cents_off; whole cents added up to 0.5 cent to
    /// every input before the 1.6 cent pot step (2026-12-09 check).
    #[test]
    fn cents_off_keeps_a_tenth_of_a_cent() {
        let f = 440.0 * 2f32.powf(0.4 / 1200.0);
        let a = Analyzer::new(SR).analyze_note(&tone(f, &[(1.0, 1.0), (2.0, 0.5), (3.0, 0.3)], (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        let c = a.cents_off.unwrap();
        assert!((c - 0.4).abs() <= 0.15, "{c}");
    }

    /// Preset 18 on 2026-12-09: a sustain-0 note had decayed into the input noise before the held
    /// window, and its noise read as an "ok" note at -79.7 dBFS.
    #[test]
    fn a_note_decayed_into_the_noise_is_no_signal() {
        let decay = |t: f32| (-t / 0.08).exp();
        let len = 3.0;
        let x = plus(&tone(440.0, &[(1.0, 1.0), (2.0, 0.5)], (0.0, 0.0), decay, 0.2, len), &noise((len * SR as f32) as usize, amp(-71.0), 7));
        let a = Analyzer::new(SR).analyze_note(&x, &window(69.0));
        assert_eq!(a.verdict, "no_signal", "{a:?}");
        assert!(a.verdict_detail.as_deref().is_some_and(|d| d.starts_with("Transient detected.")));
        assert!(a.measured_hz.is_none());
        let held = plus(&tone(440.0, &[(1.0, 1.0), (2.0, 0.5)], (0.0, 0.0), held, 0.2, len), &noise((len * SR as f32) as usize, amp(-71.0), 7));
        assert_eq!(Analyzer::new(SR).analyze_note(&held, &window(69.0)).verdict, "ok", "the same noise under a held note");
    }

    #[test]
    fn silence_is_no_signal() {
        let a = Analyzer::new(SR).analyze_note(&vec![0.0; 3 * SR as usize], &window(69.0));
        assert_eq!(a.verdict, "no_signal");
    }

    #[test]
    fn comparison_is_synth_minus_reference() {
        let an = Analyzer::new(SR);
        let r = an.analyze_note(&tone(440.0, &[(1.0, 1.0), (2.0, amp(-12.0))], (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        let s = an.analyze_note(&tone(440.0, &[(1.0, 1.0), (2.0, amp(-6.0))], (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        let c = compare(&r, &s);
        assert!(c.usable);
        assert!((c.harmonic_diff_db[0].unwrap() - 6.0).abs() < 0.6, "{c:?}");
        let bad = an.analyze_note(&vec![0.0; 3 * SR as usize], &window(69.0));
        assert!(!compare(&r, &bad).usable);
        assert!(compare(&r, &bad).harmonic_err_db.is_none());
        assert!(compare(&r, &bad).mean_abs_harmonic_err_db_all_cells.is_none());
        assert!(compare(&r, &bad).harmonic_cells.iter().all(|c| *c == cell::NOT_MEASURED));
    }

    /// White noise, deterministic, RMS `rms`.
    fn noise(len: usize, rms: f32, mut seed: u32) -> Vec<f32> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                rms * 1.732 * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    fn plus(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| x + y).collect()
    }

    /// Pulse of duty `d`: harmonic k at |sin(pi k d)| / k, relative to h1.
    fn pulse(d: f32) -> Vec<(f32, f32)> {
        let h1 = (PI * d).sin();
        (1..=8).map(|k| (k as f32, ((PI * k as f32 * d).sin() / k as f32 / h1).abs())).collect()
    }

    #[test]
    fn the_search_width_is_stated_in_hz_at_every_rate() {
        for sr in [48_000, 96_000, 192_000] {
            let w = Analyzer::new(sr).harmonic_search_hz();
            assert!((w - 8.79).abs() < 0.05, "{sr} Hz: +/-{w} Hz");
        }
        let a = Analyzer::new(SR).analyze_note(&tone(440.0, &[(1.0, 1.0)], (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        assert_eq!(a.harmonic_search_hz, 8.79, "{a:?}");
    }

    #[test]
    fn the_noise_floor_follows_the_noise_and_ignores_the_octave_below() {
        let parts = [(1.0, 1.0), (2.0, amp(-12.0)), (3.0, amp(-20.0)), (0.5, amp(-17.0))];
        let x = tone(220.0, &parts, (0.0, 0.0), held, 0.2, 3.0);
        let an = Analyzer::new(SR);
        let quiet = an.analyze_note(&plus(&x, &noise(x.len(), 0.3 * amp(-80.0), 7)), &window(57.0));
        let loud = an.analyze_note(&plus(&x, &noise(x.len(), 0.3 * amp(-60.0), 7)), &window(57.0));
        let (q, l) = (quiet.noise_floor_db.unwrap(), loud.noise_floor_db.unwrap());
        assert!((l - q - 20.0).abs() < 3.0, "20 dB more noise, floor {q} -> {l}");
        assert!(l < -30.0, "the octave below at -17 is not the floor: {l}");
    }

    #[test]
    fn duty_nulls_are_scored_by_excess_not_raw_distance() {
        // A sound chip's 25% pulse: the chip's h4 and h8 are nulls; the synth has them at -40 dB and
        // matches every other harmonic. The old mean took the raw 70 dB distance to the null and
        // was dominated by it; now each such cell counts only the 20 dB the synth rises above the
        // -60 dB null line, so a real but quiet residual still shows in the score.
        let an = Analyzer::new(SR);
        let reference = pulse(0.25);
        let synth: Vec<(f32, f32)> =
            reference.iter().map(|&(k, a)| (k, if k == 4.0 || k == 8.0 { amp(-40.0) } else { a })).collect();
        let r = an.analyze_note(&tone(440.0, &reference, (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        let s = an.analyze_note(&tone(440.0, &synth, (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        let c = compare(&r, &s);
        for i in [2, 6] {
            assert_eq!(c.harmonic_cells[i], cell::SYNTH_EXTRA, "h{}: {c:?}", i + 2);
        }
        assert_eq!(c.harmonic_cells.iter().filter(|x| **x == cell::PRESENT).count(), 5, "{c:?}");
        assert_eq!(c.scored_harmonics, 7);
        // Five exact cells plus two at 20 dB excess: about 40 / 7.
        assert!((5.0..6.5).contains(&c.harmonic_err_db.unwrap()), "{c:?}");
        assert!(c.mean_abs_harmonic_err_db_all_cells.unwrap() > 10.0, "{c:?}");
        assert_eq!(c.harmonic_search_hz, 8.79);
        assert!(c.reference_level_dbfs.is_some() && c.synth_level_dbfs.is_some() && c.reference_floor_db.is_some());
    }

    #[test]
    fn a_quiet_reference_harmonic_above_its_floor_is_a_null() {
        // Clean render: h4 at -70 dB is above the floor but under NULL_DB.
        let an = Analyzer::new(SR);
        let parts = [(1.0, 1.0), (2.0, amp(-12.0)), (3.0, amp(-20.0)), (4.0, amp(-70.0)), (5.0, amp(-26.0))];
        let r = an.analyze_note(&tone(440.0, &parts, (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        assert!(r.noise_floor_db.unwrap() < -70.0 - FLOOR_MARGIN_DB, "{r:?}");
        let c = compare(&r, &r.clone());
        assert_eq!(c.harmonic_cells[2], cell::REFERENCE_NULL, "{c:?}");
        assert_eq!(c.harmonic_cells[0], cell::PRESENT, "{c:?}");
    }

    #[test]
    fn a_take_at_the_input_floor_is_marked_synth_floor() {
        // As with the soft arcade voice: the take sits near the floor, so its quiet harmonics read the floor.
        let an = Analyzer::new(SR);
        let parts = [(1.0, 1.0), (2.0, amp(-12.0)), (3.0, amp(-20.0)), (4.0, amp(-45.0)), (5.0, amp(-50.0))];
        let clean = tone(440.0, &parts, (0.0, 0.0), held, 0.2, 3.0);
        let r = an.analyze_note(&clean, &window(69.0));
        let quiet: Vec<f32> = clean.iter().map(|v| v * amp(-40.0)).collect();
        // Broadband noise 10 dB under the take reads about 30 dB lower in one harmonic's band.
        let s = an.analyze_note(&plus(&quiet, &noise(quiet.len(), 0.3 * amp(-50.0), 3)), &window(69.0));
        let c = compare(&r, &s);
        assert!(c.synth_floor_db.unwrap() > -50.0, "{c:?}");
        assert_eq!(c.harmonic_cells[0], cell::PRESENT, "{c:?}");
        assert_eq!(c.harmonic_cells[2], cell::SYNTH_FLOOR, "{c:?}");
        assert_eq!(c.harmonic_cells[3], cell::SYNTH_FLOOR, "{c:?}");
        assert!(c.synth_level_dbfs.unwrap() < -45.0, "the take level is reported: {c:?}");
        assert!(c.harmonic_err_db.unwrap() < 1.0, "only present cells are scored: {c:?}");
        // The exact cells keep a value there, so a score over a fixed set still counts them.
        let e = exact_cells(&r, &s);
        for i in [2, 3] {
            assert!(!e[i].scored && e[i].value.is_some_and(|v| v > 0.0), "h{}: {e:?}", i + 2);
        }
        assert!(e[0].scored, "{e:?}");
    }

    #[test]
    fn exact_cells_resolve_a_move_the_rounded_cells_hide() {
        // A tilted spectrum like the synth's, and two takes whose h2 sits 0.04 dB apart. compare
        // rounds each level and each cell to 0.1 dB, so that move reads 0.0 or 0.1 there.
        let an = Analyzer::new(SR);
        let tilt = |h2: f32| [(1.0, 1.0), (2.0, amp(h2)), (3.0, amp(-20.0)), (4.0, amp(-31.0)), (5.0, amp(-38.0))];
        let take = |h2: f32| an.analyze_note(&tone(220.0, &tilt(h2), (0.0, 0.0), held, 0.2, 3.0), &window(57.0));
        let r = take(-12.0);
        let (a, b) = (take(-13.02), take(-12.98));
        let (ea, eb) = (exact_cells(&r, &a), exact_cells(&r, &b));
        assert!(ea[0].scored && eb[0].scored, "{ea:?}");
        let moved = ea[0].value.unwrap() - eb[0].value.unwrap();
        assert!((moved - 0.04).abs() < 0.005, "h2 moved {moved} dB");
        let rounded = compare(&r, &a).harmonic_score_db[0].unwrap() - compare(&r, &b).harmonic_score_db[0].unwrap();
        assert!(rounded.abs() < 1e-6 || (rounded.abs() - 0.1).abs() < 1e-4, "the reported cells move in 0.1 dB steps: {rounded}");
        // The same note against itself reads 0 on every cell it scores.
        assert!(exact_cells(&r, &r).iter().filter(|c| c.scored).all(|c| c.value == Some(0.0)));
    }

    #[test]
    fn a_harmonic_the_synth_does_not_make_is_scored() {
        // A bright sawtooth reference against a clean take that has only h1 and h2: h3 to h8 read
        // at the take's floor, far under the reference, so the synth lacks them and the score says so.
        let an = Analyzer::new(SR);
        let saw: Vec<(f32, f32)> = (1..=8).map(|k| (k as f32, 1.0 / k as f32)).collect();
        let r_clean = tone(220.0, &saw, (0.0, 0.0), held, 0.2, 3.0);
        let r = an.analyze_note(&plus(&r_clean, &noise(r_clean.len(), 0.3 * amp(-90.0), 5)), &window(57.0));
        let s_clean = tone(220.0, &saw[..2], (0.0, 0.0), held, 0.2, 3.0);
        let s = an.analyze_note(&plus(&s_clean, &noise(s_clean.len(), 0.3 * amp(-65.0), 9)), &window(57.0));
        let c = compare(&r, &s);
        assert_eq!(c.harmonic_cells[0], cell::PRESENT, "{c:?}");
        assert!(c.harmonic_cells[1..].iter().all(|x| *x == cell::SYNTH_MISSING), "{c:?}");
        assert_eq!(c.scored_harmonics, 7, "{c:?}");
        // Each missing cell reads at least 40 dB short, so the mean over 7 cells is far above 30.
        assert!(c.harmonic_err_db.unwrap() > 30.0, "{c:?}");
    }

    #[test]
    fn a_partial_the_reference_lacks_is_scored() {
        // A square reference has no even harmonics; a sawtooth take has them at -6 to -18 dB.
        // Those cells are partials the original lacks and must count against the synth.
        let an = Analyzer::new(SR);
        let square: Vec<(f32, f32)> = [1, 3, 5, 7].iter().map(|&k| (k as f32, 1.0 / k as f32)).collect();
        let saw: Vec<(f32, f32)> = (1..=8).map(|k| (k as f32, 1.0 / k as f32)).collect();
        let r_clean = tone(220.0, &square, (0.0, 0.0), held, 0.2, 3.0);
        let r = an.analyze_note(&plus(&r_clean, &noise(r_clean.len(), 0.3 * amp(-90.0), 5)), &window(57.0));
        let s_clean = tone(220.0, &saw, (0.0, 0.0), held, 0.2, 3.0);
        let s = an.analyze_note(&plus(&s_clean, &noise(s_clean.len(), 0.3 * amp(-90.0), 9)), &window(57.0));
        let c = compare(&r, &s);
        for i in [0, 2, 4, 6] {
            assert_eq!(c.harmonic_cells[i], cell::SYNTH_EXTRA, "h{} {c:?}", i + 2);
        }
        for i in [1, 3, 5] {
            assert_eq!(c.harmonic_cells[i], cell::PRESENT, "h{} {c:?}", i + 2);
        }
        // The extras sit 40 dB or more above the -60 dB null line; the mean has to show it.
        assert!(c.harmonic_err_db.unwrap() > 20.0, "{c:?}");
        // The excess is scored, not the raw distance to the reference's floor.
        assert!(c.harmonic_err_db.unwrap() < 60.0, "{c:?}");
    }

    #[test]
    fn the_preflight_reads_the_loudest_10_ms() {
        let x = tone(440.0, &[(1.0, 1.0)], (0.0, 0.0), held, 0.0, 1.0);
        assert!((loudest_dbfs(&x, SR) - 20.0 * (0.3f32 / 2f32.sqrt()).log10()).abs() < 0.2);
        let quiet: Vec<f32> = x.iter().map(|v| v * amp(-60.0)).collect();
        assert!(loudest_dbfs(&quiet, SR) < PREFLIGHT_MIN_DBFS);
        // A pluck: loud for 50 ms, then near silence. Its head passes.
        let pluck: Vec<f32> = x.iter().enumerate().map(|(i, v)| if i < 2400 { *v } else { v * 1e-5 }).collect();
        assert!(loudest_dbfs(&pluck, SR) > -20.0);
        assert!(loudest_dbfs(&[], SR) < -200.0);
    }

    /// Seen failing with the loudest window in place of the tenth: the click reads as the tone.
    #[test]
    fn a_level_is_reached_for_a_tenth_of_a_second_or_not_at_all() {
        let x = tone(440.0, &[(1.0, 1.0)], (0.0, 0.0), held, 0.0, 1.0);
        let for_s = |s: f32| -> Vec<f32> { x.iter().enumerate().map(|(i, v)| if (i as f32) < s * SR as f32 { *v } else { v * 1e-4 }).collect() };
        assert!((reached_dbfs(&for_s(0.12), SR) - loudest_dbfs(&x, SR)).abs() < 0.2);
        assert!(reached_dbfs(&for_s(0.03), SR) < loudest_dbfs(&x, SR) - 70.0);
        assert_eq!(reached_dbfs(&x[..SR as usize / 20], SR), f32::NEG_INFINITY);
    }

    /// The floor under a recording that is mostly sound: the quiet tenth reads it, and a run of
    /// digital zeros at the start does not drag it down.
    #[test]
    fn the_floor_is_read_under_sound_and_past_digital_zeros() {
        let x = tone(440.0, &[(1.0, 1.0)], (0.0, 0.0), held, 0.0, 1.0);
        let hiss = |i: usize| 1e-4 * if i.is_multiple_of(2) { 1.0 } else { -1.0 };
        let mut y: Vec<f32> = vec![0.0; SR as usize / 10];
        y.extend(x.iter().enumerate().map(|(i, v)| if i < SR as usize * 85 / 100 { v + hiss(i) } else { hiss(i) }));
        let floor = floor_dbfs(&y, SR).unwrap();
        assert!((floor + 80.0).abs() < 0.5, "{floor}");
        assert_eq!(floor_dbfs(&vec![0.0; SR as usize], SR), None);
    }

    /// A sawtooth to `top` harmonics under 16 kHz at `f`, held from 0.2 to `len - 0.1` s, over
    /// white noise 90 dB under it.
    fn low_take(f: f32, extra: &[(f32, f32)], top: u32, len: f32) -> Vec<f32> {
        let mut parts: Vec<(f32, f32)> = (1..=top).map(|k| (k as f32, 1.0 / k as f32)).filter(|(k, _)| k * f < 16_000.0).collect();
        parts.extend_from_slice(extra);
        plus(&tone(f, &parts, (0.0, 0.0), held, 0.2, len), &noise((len * SR as f32) as usize, 0.3 * amp(-90.0), 3))
    }

    fn held_window(midi: f32, len: f32) -> NoteWindow {
        NoteWindow { expected_midi: midi, start_s: 0.2, off_s: len - 0.1, end_s: len }
    }

    /// Keys 48 and 49 at 16' sound MIDI 24 and 25 (32.7 and 34.6 Hz). The dominant-partial search
    /// started at 40 Hz, past the fundamental, so a plain sine there read as the wrong note (the
    /// replica `scripts/replicas/frame_sim.py` showed it first). It starts at 0.75 f0 now.
    #[test]
    fn a_plain_sine_at_the_bottom_of_16_foot_is_the_note_played() {
        for midi in [24.0, 25.0] {
            let x = low_take(midi_to_hz(midi), &[], 1, 1.4);
            let a = Analyzer::new(SR).analyze_note(&x, &held_window(midi, 1.4));
            assert_eq!(a.verdict, "ok", "MIDI {midi}: {a:?}");
            assert!(a.cents_off.unwrap().abs() <= 1.0, "MIDI {midi}: {a:?}");
        }
    }

    /// Above 53 Hz the dominant search still starts at 40 Hz. A sawtooth an octave under the
    /// expected A4 puts its h2 on the expected pitch, and only the dominant check sees the h1 under
    /// it; a search from 0.75 f0 would let it through as an ok note.
    #[test]
    fn a_sawtooth_an_octave_down_is_still_the_wrong_note() {
        let saw: Vec<(f32, f32)> = (1..=8).map(|k| (k as f32, 1.0 / k as f32)).collect();
        let a = Analyzer::new(SR).analyze_note(&tone(220.0, &saw, (0.0, 0.0), held, 0.2, 3.0), &window(69.0));
        assert_eq!(a.verdict, "wrong_note", "{a:?}");
        assert!(a.verdict_detail.as_deref().is_some_and(|d| d.contains("strongest partial")), "{a:?}");
    }

    /// MIDI 24, 31 and 36: a sawtooth with a partial at -12 dB an octave or a fifth below. The 85 ms
    /// frame put the octave below of MIDI 24 inside h1's window lobe, where it read h1 itself; a
    /// frame of 8 periods reads the sub as built, then the pitch and h2 to h8.
    #[test]
    fn low_notes_read_their_subs_pitch_and_harmonics_at_midi_24_31_and_36() {
        let an = Analyzer::new(SR);
        for midi in [24.0, 31.0, 36.0] {
            let f = midi_to_hz(midi);
            for ratio in [0.5, 2.0 / 3.0] {
                let a = an.analyze_note(&low_take(f, &[(ratio, amp(-12.0))], 8, 1.4), &held_window(midi, 1.4));
                assert_eq!(a.verdict, "ok", "MIDI {midi}: {a:?}");
                let (sub, resolved) =
                    if ratio == 0.5 { (a.octave_below_db, a.octave_below_resolved) } else { (a.fifth_below_db, a.fifth_below_resolved) };
                assert!(sub.is_some_and(|v| (v + 12.0).abs() <= 1.0) && resolved == Some(true), "MIDI {midi}, {ratio} f0: {a:?}");
                assert!(a.cents_off.unwrap().abs() <= 1.0, "MIDI {midi}: {a:?}");
                for (k, got) in (2..=HARMONICS).zip(&a.harmonics_db) {
                    let want = -20.0 * (k as f32).log10();
                    assert!(got.is_some_and(|g| (g - want).abs() <= 0.5), "MIDI {midi} h{k}: {:?}", a.harmonics_db);
                }
                assert!(a.frame_s >= 8.0 / f - 0.001, "MIDI {midi}: frame {} s", a.frame_s);
            }
        }
    }

    /// A low note with nothing below it: what reads an octave or a fifth below is h1's own window
    /// leakage. It is marked unresolved, and compare reports no sub difference between two such
    /// notes, where it reported the difference of two leakage readings.
    #[test]
    fn a_sub_reading_that_is_h1_leakage_is_marked_unresolved() {
        let an = Analyzer::new(SR);
        for midi in [24.0, 31.0, 36.0] {
            for top in [1, 8] {
                let a = an.analyze_note(&low_take(midi_to_hz(midi), &[], top, 1.4), &held_window(midi, 1.4));
                assert_eq!(a.verdict, "ok", "MIDI {midi}: {a:?}");
                assert_eq!((a.octave_below_resolved, a.fifth_below_resolved), (Some(false), Some(false)), "MIDI {midi}, {top} partials: {a:?}");
                let c = compare(&a, &a);
                assert!(!cell::is_scored(c.octave_below_cell) && !cell::is_scored(c.fifth_below_cell), "{c:?}");
                assert_eq!((c.octave_below_diff_db, c.fifth_below_diff_db), (None, None), "{c:?}");
            }
        }
    }

    /// Two takes that match h2 to h8 and differ only above h8, as two cutoffs above the 8th
    /// harmonic do. The score read h2 to h8 alone and called them equal; the bands above h8 score
    /// the difference now.
    #[test]
    fn brightness_above_the_8th_harmonic_is_scored() {
        let an = Analyzer::new(SR);
        let f = 220.0;
        let bright = low_take(f, &[], 72, 1.4);
        let dull: Vec<(f32, f32)> =
            (1..=72).map(|k| (k as f32, if k > 8 { amp(-20.0) } else { 1.0 } / k as f32)).filter(|(k, _)| k * f < 16_000.0).collect();
        let dull = plus(&tone(f, &dull, (0.0, 0.0), held, 0.2, 1.4), &noise((1.4 * SR as f32) as usize, 0.3 * amp(-90.0), 3));
        let (r, s) = (an.analyze_note(&bright, &held_window(57.0, 1.4)), an.analyze_note(&dull, &held_window(57.0, 1.4)));
        // Each band reads the sawtooth's power there: 10 log10 of the sum of 1/k^2. h65 to h128 of
        // 220 Hz reach past 16 kHz, so that band ends at h66.
        assert_eq!(r.band_harmonics, [Some((9, 16)), Some((17, 32)), Some((33, 64)), Some((65, 66))]);
        for (b, &(first, last)) in r.band_harmonics.iter().flatten().enumerate() {
            let want = 10.0 * (first..=last).map(|k| 1.0 / (k * k) as f32).sum::<f32>().log10();
            assert!(r.bands_db[b].is_some_and(|v| (v - want).abs() <= 0.5), "band {b}: {:?} against {want}", r.bands_db);
        }
        let c = compare(&r, &s);
        assert!(c.harmonic_diff_db.iter().all(|d| d.is_some_and(|d| d.abs() <= 0.2)), "h2 to h8 match: {c:?}");
        for b in 0..BANDS.len() {
            assert_eq!(c.band_cells[b], cell::PRESENT, "{c:?}");
            assert!(c.band_diff_db[b].is_some_and(|d| (d + 20.0).abs() <= 1.0), "{c:?}");
        }
        assert_eq!((c.scored_harmonics, c.scored_bands), (7, 4), "{c:?}");
        // Seven cells near 0 and four at 20 dB: about 7 dB.
        assert!(c.harmonic_err_db.is_some_and(|e| e > 5.0), "{c:?}");
        let e = exact_cells(&r, &s);
        assert_eq!(e.len(), HARMONICS - 1 + BANDS.len());
        assert!(e[HARMONICS - 1..].iter().all(|c| c.band && c.scored && c.value.is_some_and(|v| (v - 20.0).abs() <= 1.0)), "{e:?}");
    }

    /// A note from MIDI 83 up (f0 above 970 Hz) had no band: the first, h9 to h16, reaches past
    /// 16 kHz there, and a band was read whole or not at all. Each band now ends at its last
    /// harmonic under the ceiling, so MIDI 83 to 90 are scored above h8 too. A band the two sides
    /// read over different harmonics is not compared.
    #[test]
    fn a_high_note_is_scored_above_the_8th_harmonic() {
        let an = Analyzer::new(SR);
        assert!(band_spans(midi_to_hz(91.0), BAND_CEILING_HZ).iter().all(Option::is_none), "h9 of MIDI 91 can sit past the ceiling");
        for (midi, span) in [(83.0, (9, 14)), (90.0, (9, 9))] {
            let f = midi_to_hz(midi);
            let len = 1.0;
            let saw = |above_h8: f32| -> Vec<f32> {
                let parts: Vec<(f32, f32)> = (1..=18)
                    .map(|k| (k as f32, if k > 8 { amp(above_h8) } else { 1.0 } / k as f32))
                    .filter(|(k, _)| k * f < 20_000.0)
                    .collect();
                plus(&tone(f, &parts, (0.0, 0.0), held, 0.2, len), &noise((len * SR as f32) as usize, 0.3 * amp(-90.0), 3))
            };
            let (r, s) = (an.analyze_note(&saw(0.0), &held_window(midi, len)), an.analyze_note(&saw(-20.0), &held_window(midi, len)));
            assert!(r.is_ok() && s.is_ok(), "MIDI {midi}: {r:?}");
            assert_eq!(r.band_harmonics[0], Some(span), "MIDI {midi}: {r:?}");
            assert!(r.band_harmonics[1..].iter().all(Option::is_none), "MIDI {midi}: {r:?}");
            let c = compare(&r, &s);
            assert_eq!(c.band_cells[0], cell::PRESENT, "MIDI {midi}: {c:?}");
            assert!(c.band_diff_db[0].is_some_and(|d| (d + 20.0).abs() <= 1.0), "MIDI {midi}: {c:?}");
            assert_eq!(c.scored_bands, 1, "MIDI {midi}: {c:?}");
            // The same note read over a different span is a different quantity.
            let mut other = s.clone();
            other.band_harmonics[0] = Some((9, 13));
            assert_eq!((compare(&r, &other).band_cells[0], compare(&r, &other).scored_bands), (cell::NOT_MEASURED, 0));
            assert!(exact_cells(&r, &other)[HARMONICS - 1].value.is_none());
        }
    }

    /// A 44.1 kHz reference and a 48 kHz take are read the same way: the same search width in Hz,
    /// and no difference on average between the two rates. The tone has a second layer whose
    /// partials drift off k f0 (by 9.5 Hz plus a quarter of that per harmonic), so the reading
    /// rides the skirt at the search window's edge and moves with where the bins fall: at 48 kHz
    /// alone, moving f0 by 0.5 cent moved h6 by 0.6 dB. So the readings are averaged over 16 f0
    /// steps of 0.25 cent. With the FFT a power of two, 44.1 kHz searched +/-8.07 Hz against
    /// +/-8.79 Hz, and h6 to h8 read 0.5 to 0.9 dB low on that average; 15,048 points (0.03 % off
    /// the 48 kHz bin) read within 0.2 dB, and the exact 15,053 within 0.06 dB.
    #[test]
    fn a_44k_reference_and_a_48k_take_are_read_on_one_grid() {
        let layers = |f0: f32| -> Vec<(f32, f32)> {
            (1..=8).flat_map(|k| [(k as f32, 1.0 / k as f32), (k as f32 + 9.5 * (k as f32 / 4.0 + 1.0) / f0, 0.5 / k as f32)]).collect()
        };
        let read = |sr: u32, f0: f32| {
            let a = Analyzer::new(sr).analyze_note(&tone_at(sr, f0, &layers(f0), (0.0, 0.0), held, 0.2, 0.8), &held_window(hz_to_midi(f0), 0.8));
            assert_eq!(a.verdict, "ok", "{sr} Hz, {f0} Hz: {a:?}");
            a
        };
        let steps = 16;
        let mut mean = [0.0f32; HARMONICS - 1];
        for i in 0..steps {
            let f0 = 440.0 * 2f32.powf(i as f32 * 0.25 / 1200.0);
            let (a, b) = (read(44_100, f0), read(48_000, f0));
            for (m, (x, y)) in mean.iter_mut().zip(a.harmonics_exact_db.iter().zip(&b.harmonics_exact_db)) {
                *m += (x.unwrap() - y.unwrap()) / steps as f32;
            }
        }
        let pooled = mean.iter().sum::<f32>() / mean.len() as f32;
        assert!(mean.iter().all(|d| d.abs() <= 0.3) && pooled.abs() <= 0.1, "44.1 minus 48 kHz, h2 to h8, mean over f0: {mean:?}");
        let widths = [44_100, 48_000, 88_200, 96_000, 192_000].map(|sr| Analyzer::new(sr).harmonic_search_hz());
        assert!(widths.iter().all(|w| (w - widths[1]).abs() < 0.005), "{widths:?}");
        assert_eq!(r2(widths[1]), 8.79);
    }

    /// Every common rate gets an FFT within `BIN_SLACK` of the 48 kHz bin whose prime factors are
    /// all ones rustfft has butterflies for (up to 31). The exact length at 44.1 kHz, 15,053, is a
    /// prime and ran by Bluestein's algorithm at about 5 times the time of 16,384 points.
    #[test]
    fn the_fft_length_keeps_the_bin_and_factors_into_small_primes() {
        for sr in [44_100u32, 8_000, 11_025, 16_000, 22_050, 24_000, 32_000, 48_000, 88_200, 96_000, 176_400, 192_000] {
            let n = fft_len_for(sr as f32);
            let off = (f64::from(sr) / n as f64 / BIN_HZ - 1.0).abs();
            assert!(off <= BIN_SLACK && largest_prime_factor(n) <= 31, "{sr} Hz: {n} points, bin {off:.6} off, prime factor {}", largest_prime_factor(n));
        }
        assert_eq!((fft_len_for(48_000.0), fft_len_for(44_100.0)), (16_384, 15_048));
        assert_eq!([1, 2, 15_053, 15_048, 16_384].map(largest_prime_factor), [1, 2, 15_053, 19, 2]);
    }

    /// A golden fixture as the checked-in file holds it, at 16 kHz.
    fn fixture(file: &str) -> Vec<f32> {
        let (x, sr) = crate::wav::read_mono(&crate::fixtures::path(file), None).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(sr, crate::fixtures::SAMPLE_RATE);
        x
    }

    /// Where two texts first differ, with some of each around it.
    fn first_difference(a: &str, b: &str) -> String {
        let i = a.bytes().zip(b.bytes()).position(|(p, q)| p != q).unwrap_or(a.len().min(b.len()));
        let at = |s: &str| s.get(i.saturating_sub(80)..(i + 80).min(s.len())).unwrap_or("").to_string();
        format!("at byte {i}:\n  reference {}\n  new       {}", at(a), at(b))
    }

    /// One set of buffers kept across a thread's frames gives every bin a
    /// fresh zeroed buffer and `Fft::process` gave, bit for bit. The buffers are reused across
    /// frames in turn, so a frame whose padding still held the last transform would differ; the
    /// lengths cover a power of two, 44.1 kHz's mixed-radix 15,048 points, a longer frame's FFT and
    /// a window running past the end of the take.
    #[test]
    fn magnitude_into_matches_the_fresh_buffer_it_replaced() {
        let saw = fixture("saw_c3.wav");
        let cases = [(16_000u32, FRAME_S, saw.clone()), (44_100, FRAME_S, Vec::new()), (48_000, FRAME_S, Vec::new()), (48_000, 0.245, Vec::new()), (192_000, FRAME_S, Vec::new())];
        for (sr, frame_s, given) in cases {
            let x = if given.is_empty() {
                plus(&tone_at(sr, 220.0, &pulse(0.3), (5.0, 30.0), held, 0.0, 0.8), &noise((0.8 * sr as f32) as usize, 0.3 * amp(-40.0), 21))
            } else {
                given
            };
            let sp = Spectrum::new(sr as f32, frame_s);
            let mut work = sp.work();
            for start in [0, x.len() / 3, x.len() / 2 + 7, x.len().saturating_sub(sp.frame / 2), x.len() + 5] {
                let new: Vec<u32> = sp.magnitude_into(&x, start, &mut work).iter().map(|v| v.to_bits()).collect();
                let old: Vec<u32> = sp.magnitude_reference(&x, start).iter().map(|v| v.to_bits()).collect();
                let differ = new.iter().zip(&old).filter(|(a, b)| a != b).count();
                assert!(new.len() == old.len() && differ == 0, "{sr} Hz, {frame_s} s frame, start {start}: {differ} of {} bins differ", old.len());
            }
        }
    }

    /// The pitch track and the centroid track read on scoped threads give
    /// what the serial loop with fresh buffers gave, bit for bit: the whole `NoteAnalysis` as Debug
    /// prints it (every f32 in its shortest round-trip form, the unserialized exact fields
    /// included) and every centroid. On the golden fixtures as the files hold them, a vibrato
    /// tone under noise, a low note with its longer frame, and 192 kHz; at 1, 2, 3 and 7 threads,
    /// so runs of unequal length meet, and at the count `frame_threads` picks.
    #[test]
    fn the_threaded_frame_loops_give_the_serial_loops_answers_bit_for_bit() {
        let mut takes: Vec<(u32, Vec<f32>, NoteWindow)> = Vec::new();
        for (file, midi) in [("saw_c3.wav", 48.0), ("swell_a3.wav", 57.0), ("vibrato_a3.wav", 57.0), ("beating_a3.wav", 57.0), ("vowel_ah.wav", 48.0)] {
            let x = fixture(file);
            let len = x.len() as f32 / crate::fixtures::SAMPLE_RATE as f32;
            takes.push((crate::fixtures::SAMPLE_RATE, x, NoteWindow { expected_midi: midi, start_s: 0.0, off_s: len - 0.01, end_s: len }));
        }
        let vib = tone(220.0, &pulse(0.3), (5.5, 20.0), held, 0.2, 1.6);
        takes.push((SR, plus(&vib, &noise(vib.len(), 0.3 * amp(-60.0), 23)), NoteWindow { expected_midi: 57.0, start_s: 0.2, off_s: 1.5, end_s: 1.6 }));
        takes.push((SR, low_take(midi_to_hz(31.0), &[(0.5, amp(-12.0))], 8, 1.4), held_window(31.0, 1.4)));
        takes.push((192_000, tone_at(192_000, 440.0, &pulse(0.25), (0.0, 0.0), held, 0.1, 0.6), NoteWindow { expected_midi: 69.0, start_s: 0.1, off_s: 0.55, end_s: 0.6 }));
        for (sr, x, w) in &takes {
            let an = Analyzer::new(*sr);
            let reference = an.analyze_note_by(x, w, Frames::Reference, &[]);
            assert!(reference.held_frames >= 30, "{sr} Hz {w:?}: {} frames, too few to split", reference.held_frames);
            let reference = format!("{reference:?}");
            let len = x.len() as f32 / *sr as f32;
            let centroids = |how| an.centroid_track_by(x, 0.0, len, how).iter().map(|c| c.to_bits()).collect::<Vec<u32>>();
            let reference_centroids = centroids(Frames::Reference);
            assert!(reference_centroids.len() >= 15, "{sr} Hz: {} centroid frames", reference_centroids.len());
            // The longer FFTs (192 kHz, the low note's longer frame) at two counts, to keep the
            // debug build quick.
            let long_fft = *sr > SR || w.expected_midi < 40.0;
            let counts: &[Option<usize>] = if long_fft { &[Some(3), None] } else { &[Some(1), Some(2), Some(3), Some(7), None] };
            for &n in counts {
                let new = format!("{:?}", an.analyze_note_by(x, w, Frames::Threads(n), &[]));
                assert!(new == reference, "{sr} Hz {w:?}, {n:?} threads: {}", first_difference(&reference, &new));
                assert!(centroids(Frames::Threads(n)) == reference_centroids, "{sr} Hz, {n:?} threads: the centroid track differs");
            }
        }
    }

    /// The threads of a frame loop hold at most `MAX_WORK_BYTES` of buffers together, however long
    /// the frame: the longest frame at 192 kHz gets fewer threads than there are cores. A loop of
    /// fewer than `MIN_FRAMES_PER_THREAD` frames per thread starts fewer threads.
    #[test]
    fn a_frame_loops_buffers_stay_under_the_cap() {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        for (sr, frame_s) in [(48_000.0, FRAME_S), (192_000.0, FRAME_S), (192_000.0, MAX_FRAME_S)] {
            let sp = Spectrum::new(sr, frame_s);
            let (bytes, threads) = (sp.work_bytes(), frame_threads(10_000, sp.work_bytes()));
            eprintln!("{sr} Hz, {frame_s} s frame: {} point FFT, {bytes} bytes a thread, {threads} of {cores} cores", sp.fft_len);
            assert!(threads >= 1 && threads * bytes <= MAX_WORK_BYTES.max(bytes), "{sr} Hz, {frame_s} s: {threads} threads of {bytes} bytes");
        }
        assert_eq!(frame_threads(10_000, 1), cores);
        assert_eq!(frame_threads(MIN_FRAMES_PER_THREAD - 1, 1), 1);
        assert_eq!(frame_threads(3 * MIN_FRAMES_PER_THREAD, 1), cores.min(3));
    }

    /// `map_in_order` keeps the item order whatever the thread count, and each thread's buffers
    /// are its own: a counter in them restarts at every run.
    #[test]
    fn map_in_order_keeps_the_order_and_gives_each_thread_its_own_buffers() {
        let items: Vec<usize> = (0..200).collect();
        for threads in [1, 2, 3, 7, 16, 200, 999] {
            let out = map_in_order(&items, threads, || 0usize, |seen: &mut usize, &i| {
                *seen += 1;
                (i, *seen)
            });
            assert!(out.iter().map(|(i, _)| *i).eq(0..200), "{threads} threads: out of order");
            // Runs of 200 / threads items, rounded up: 3 threads take 67, 67 and 66.
            let runs = if threads == 1 { 1 } else { 200usize.div_ceil(200usize.div_ceil(threads)) };
            assert_eq!(out.iter().filter(|(_, seen)| *seen == 1).count(), runs, "{threads} threads");
        }
    }

    /// A panic in one thread comes out of `map_in_order` with its own message, after every other
    /// thread has ended: the slower threads mark their end after a pause, and all of them have.
    #[test]
    fn a_panic_in_one_frame_comes_out_after_every_thread_has_ended() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let ended = AtomicUsize::new(0);
        let items: Vec<usize> = (0..400).collect();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            map_in_order(&items, 4, || (), |_, &i| {
                if i == 150 {
                    panic!("frame 150 could not be read");
                }
                if i % 100 == 99 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    ended.fetch_add(1, Ordering::SeqCst);
                }
                i
            })
        }));
        let payload = caught.expect_err("the panic came out");
        let message = payload.downcast_ref::<&str>().copied().or_else(|| payload.downcast_ref::<String>().map(String::as_str));
        assert_eq!(message, Some("frame 150 could not be read"));
        assert_eq!(ended.load(Ordering::SeqCst), 3, "the three threads that did not panic had all ended");
    }
}
