//! The pitch of one held note, read from all its harmonics at once, and how far it wobbles.
//!
//! A talkbox or Voice run holds a key while the resonators follow the singer's formants: the
//! harmonics swap places as the loudest, and a track of the strongest partial jumps from one to
//! the next and reads the vowel as pitch. Here every frame seeds its pitch from its first ten
//! harmonics together, finds each harmonic's own peak near its multiple of the seed, and takes the
//! median of their pitches. A resonator that lifts one harmonic and lowers another changes which
//! is loudest, not the median; a mains hum near the fundamental adds to one harmonic of ten.
//! Frames more than 15 dB under the span's loud ones, the gaps between words, are left out.
//!
//! The wobble is the median, over 0.3 s windows stepped by 0.1 s, of each window's peak to peak,
//! the measure the repo's synth vibrato checks use. The 80 ms frame averages the pitch over its
//! length, so a vibrato reads a little shallow: `HeldPitch` gives the figure as read, and the
//! test below states the under-read at 5.5 Hz. On Voice replays of GTSinger with C3 held on a
//! bright patch (2026-12-18, after FINE stopped taking breathy singing), plain phrases read 9 to
//! 17 cents and vibrato phrases 28 to 76; the strongest partial from 300 to 1200 Hz read 76 to
//! 105 on plain talkbox phrases.

use std::f32::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

/// Frame length, s: five periods of a 65 Hz C2, so harmonics 65 Hz apart stand clear of the
/// Hann window's main lobe (2 bins, 25 Hz, each way).
pub const HELD_FRAME_S: f32 = 0.08;
/// Hop between frames, s.
pub const HELD_HOP_S: f32 = 0.01;
/// The window a wobble is read over, s, and its step.
pub const WOBBLE_WINDOW_S: f32 = 0.3;
pub const WOBBLE_STEP_S: f32 = 0.1;
/// The pitch is searched this far, cents, either side of the expected note.
const FIRST_SEARCH_CENTS: f32 = 150.0;
/// The seed weighs this many harmonics.
const SEED_HARMONICS: usize = 10;
/// A harmonic's peak counts when it lies within this many cents of its multiple of the seed.
const KEEP_CENTS: f32 = 40.0;
/// A higher harmonic is searched this share of the frame's pitch either side of its multiple.
const HARMONIC_SEARCH: f32 = 0.3;
/// Harmonics read, at most, and the highest frequency read, Hz.
const MAX_HARMONICS: usize = 40;
const TOP_HZ: f32 = 5000.0;
/// A harmonic counts only within this many dB of the frame's strongest.
const RANGE_DB: f32 = 40.0;
/// A frame counts only when its strongest harmonic stands this far over the frame's median bin.
const SNR_DB: f32 = 20.0;
/// The FFT is zero-padded to at least this many times the frame, for the peak's parabola.
const PAD: usize = 8;
/// A frame counts only within this many dB of the span's 90th-percentile frame level. Between
/// a talkbox run's phrases the synth falls silent and the track reads the mains hum: on a Voice
/// replay of GTSinger's EN-Alto-1 plain phrase (2026-12-18), frames under -50 dBFS read 64 to
/// 127 cents flat of C2 (60 Hz hum is 149 under), frames within 30 dB of the phrase's loud part
/// within about 10 cents.
const LEVEL_RANGE_DB: f32 = 15.0;

/// One held note's pitch over a span of a take.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HeldPitch {
    /// Frames read, and frames with a clear harmonic series.
    pub frames: usize,
    pub voiced_frames: usize,
    /// The median pitch, cents from the expected note.
    pub median_cents: Option<f32>,
    /// The median over 0.3 s windows of each window's peak to peak, cents. None under three
    /// windows with 20 voiced frames each.
    pub wobble_cents: Option<f32>,
}

/// The pitch of the held note at `expected_hz` in `x` at `sr`, from `from_s` to `to_s`: one
/// (time s, cents from `expected_hz`) per frame where a harmonic series stands clear, within
/// `LEVEL_RANGE_DB` of the span's loud frames.
pub fn track(x: &[f32], sr: u32, expected_hz: f32, from_s: f32, to_s: f32) -> Vec<(f32, f32)> {
    let raw = track_with_level(x, sr, expected_hz, from_s, to_s);
    let mut levels: Vec<f32> = raw.iter().map(|&(_, _, l)| l).collect();
    if levels.is_empty() {
        return Vec::new();
    }
    levels.sort_by(f32::total_cmp);
    let gate = levels[(levels.len() * 9 / 10).min(levels.len() - 1)] - LEVEL_RANGE_DB;
    raw.into_iter().filter(|&(_, _, l)| l >= gate).map(|(t, c, _)| (t, c)).collect()
}

/// `track` before the level gate: (time s, cents, the frame's windowed RMS dB).
fn track_with_level(x: &[f32], sr: u32, expected_hz: f32, from_s: f32, to_s: f32) -> Vec<(f32, f32, f32)> {
    let srf = sr as f32;
    let frame = (HELD_FRAME_S * srf).round() as usize;
    let fft_len = (frame * PAD).next_power_of_two();
    let fft = FftPlanner::new().plan_fft_forward(fft_len);
    let window: Vec<f32> = (0..frame).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (frame - 1) as f32).cos()).collect();
    let bin = srf / fft_len as f32;
    let mut buf = vec![Complex::new(0.0f32, 0.0); fft_len];
    let mut mag = vec![0.0f32; fft_len / 2 + 1];
    let mut out = Vec::new();
    let mut t = from_s.max(0.0);
    while t + HELD_FRAME_S <= to_s {
        let start = (t * srf) as usize;
        if start + frame > x.len() {
            break;
        }
        buf.fill(Complex::new(0.0, 0.0));
        for (slot, (s, w)) in buf.iter_mut().zip(x[start..start + frame].iter().zip(&window)) {
            *slot = Complex::new(s * w, 0.0);
        }
        fft.process(&mut buf);
        for (m, c) in mag.iter_mut().zip(&buf) {
            *m = c.norm();
        }
        if let Some(c) = frame_cents(&mag, bin, expected_hz, srf) {
            let power = x[start..start + frame].iter().zip(&window).map(|(s, w)| (s * w).powi(2)).sum::<f32>() / frame as f32;
            out.push((t + HELD_FRAME_S / 2.0, c, 10.0 * power.max(1e-20).log10()));
        }
        t += HELD_HOP_S;
    }
    out
}

/// One frame's pitch, cents from `expected_hz`. A seed first: the pitch within
/// `FIRST_SEARCH_CENTS` of the note, every 2 cents, whose first `SEED_HARMONICS` multiples carry
/// the most magnitude, so a hum near the fundamental, which adds to one of them, cannot take it.
/// Then each harmonic's own peak near its multiple of the seed, kept when it lies within
/// `KEEP_CENTS` of it, averaged by magnitude.
fn frame_cents(mag: &[f32], bin: f32, expected_hz: f32, sr: f32) -> Option<f32> {
    let top = TOP_HZ.min(0.45 * sr);
    let at = |f: f32| mag.get((f / bin).round() as usize).copied().unwrap_or(0.0);
    let steps = (FIRST_SEARCH_CENTS / 2.0) as i32;
    let seed = (-steps..=steps)
        .map(|s| expected_hz * 2f32.powf(2.0 * s as f32 / 1200.0))
        .map(|f| (f, (1..=SEED_HARMONICS).map(|k| f * k as f32).filter(|&fk| fk < top).map(at).sum::<f32>()))
        .max_by(|a, b| a.1.total_cmp(&b.1))?
        .0;
    let mut median: Vec<f32> = mag.to_vec();
    let mid = median.len() / 2;
    let floor = *median.select_nth_unstable_by(mid, f32::total_cmp).1;
    let keep_ratio = 2f32.powf(KEEP_CENTS / 1200.0);
    let mut found = Vec::new();
    for k in 1..=MAX_HARMONICS {
        let centre = seed * k as f32;
        if centre > top {
            break;
        }
        let w = HARMONIC_SEARCH * seed;
        if let Some((f, m)) = peak(mag, bin, centre - w, centre + w)
            && f / centre < keep_ratio
            && centre / f < keep_ratio
        {
            found.push((f, m, k));
        }
    }
    let strongest = found.iter().map(|&(_, m, _)| m).fold(0.0, f32::max);
    if strongest <= floor.max(1e-12) * 10f32.powf(SNR_DB / 20.0) {
        return None;
    }
    let keep = strongest * 10f32.powf(-RANGE_DB / 20.0);
    let mut each: Vec<f32> = found.iter().filter(|&&(_, m, _)| m >= keep).map(|&(f, _, k)| 1200.0 * (f / k as f32 / expected_hz).log2()).collect();
    if each.is_empty() {
        return None;
    }
    each.sort_by(f32::total_cmp);
    let n = each.len();
    Some(if n % 2 == 1 { each[n / 2] } else { 0.5 * (each[n / 2 - 1] + each[n / 2]) })
}

/// The strongest bin from `lo` to `hi` Hz, refined by a parabola on log magnitude: (Hz, magnitude).
fn peak(mag: &[f32], bin: f32, lo: f32, hi: f32) -> Option<(f32, f32)> {
    let a = ((lo / bin).floor() as usize).max(1);
    let z = ((hi / bin).ceil() as usize).min(mag.len().saturating_sub(2));
    if a >= z {
        return None;
    }
    let i = (a..=z).max_by(|&p, &q| mag[p].total_cmp(&mag[q]))?;
    if i == a || i == z {
        // A slope into the edge of the search, not a peak inside it.
        return None;
    }
    let (l, c, r) = (mag[i - 1].max(1e-12).ln(), mag[i].max(1e-12).ln(), mag[i + 1].max(1e-12).ln());
    let den = l - 2.0 * c + r;
    let p = if den.abs() > 1e-12 { (0.5 * (l - r) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Some(((i as f32 + p) * bin, mag[i]))
}

/// `track` summed up over `from_s` to `to_s`.
pub fn held_pitch(x: &[f32], sr: u32, expected_hz: f32, from_s: f32, to_s: f32) -> HeldPitch {
    let frames = ((to_s.min(x.len() as f32 / sr as f32) - from_s - HELD_FRAME_S) / HELD_HOP_S).max(0.0) as usize + 1;
    let tr = track(x, sr, expected_hz, from_s, to_s);
    let mut cents: Vec<f32> = tr.iter().map(|&(_, c)| c).collect();
    cents.sort_by(f32::total_cmp);
    let median_cents = (!cents.is_empty()).then(|| cents[cents.len() / 2]);
    let mut swings = Vec::new();
    let mut a = from_s;
    while a + WOBBLE_WINDOW_S <= to_s {
        let w: Vec<f32> = tr.iter().filter(|&&(t, _)| t >= a && t < a + WOBBLE_WINDOW_S).map(|&(_, c)| c).collect();
        if w.len() >= 20 {
            let (lo, hi) = w.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &c| (lo.min(c), hi.max(c)));
            swings.push(hi - lo);
        }
        a += WOBBLE_STEP_S;
    }
    swings.sort_by(f32::total_cmp);
    let wobble_cents = (swings.len() >= 3).then(|| swings[swings.len() / 2]);
    HeldPitch { frames, voiced_frames: tr.len(), median_cents, wobble_cents }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// A sawtooth at `hz` with a `vib` (rate Hz, +/- cents) vibrato, its harmonics shaped by a
    /// resonance whose centre sweeps from 300 to 1200 Hz and back at `sweep_hz`, for `len` s.
    fn talkbox_saw(hz: f32, vib: (f32, f32), sweep_hz: f32, len: f32) -> Vec<f32> {
        let sr = SR as f32;
        let mut phase = vec![0.0f64; 60];
        (0..(len * sr) as usize)
            .map(|i| {
                let t = i as f32 / sr;
                let f = hz * 2f32.powf(vib.1 * (2.0 * PI * vib.0 * t).sin() / 1200.0);
                let centre = 750.0 - 450.0 * (2.0 * PI * sweep_hz * t).cos();
                let mut s = 0.0;
                for (k, p) in phase.iter_mut().enumerate() {
                    let fk = f * (k + 1) as f32;
                    if fk > 0.45 * sr {
                        break;
                    }
                    *p += std::f64::consts::TAU * f64::from(fk) / f64::from(sr);
                    let gain = 1.0 / (k + 1) as f32 * (1.0 + 12.0 * (-((fk - centre) / 120.0).powi(2)).exp());
                    s += gain * (*p as f32).sin();
                }
                0.05 * s
            })
            .collect()
    }

    /// A held C2 that falls silent for 0.25 s in every 0.6 s, as a talkbox run does between
    /// words, over a 60 Hz hum 50 dB under it, reads straight: the hum in the gaps is left out.
    /// Seen failing with the seed taken from the first harmonic alone and every peak kept: 74.9
    /// cents of wobble, the frames on the ramps reading the hum 149 cents under C2.
    #[test]
    fn the_hum_between_phrases_is_not_read_as_the_note() {
        let hz = 65.406;
        let sr = SR as f32;
        let note = talkbox_saw(hz, (5.5, 0.0), 3.0, 3.0);
        let x: Vec<f32> = note
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let t = i as f32 / sr;
                // On for 0.35 s of every 0.6 s, with 30 ms ramps either side.
                let p = t % 0.6;
                let on = (p / 0.03).min((0.35 - p) / 0.03).clamp(0.0, 1.0);
                on * s + 0.004 * (2.0 * PI * 60.0 * t).sin()
            })
            .collect();
        let h = held_pitch(&x, SR, hz, 0.2, 2.8);
        assert!(h.wobble_cents.unwrap() < 5.0, "{h:?}");
    }

    /// A held C2 (65.4 Hz) through a resonance sweeping 300 to 1200 Hz at 3 Hz reads straight
    /// (wobble under 5 cents, median within 2 cents of the note) on nearly every frame, and with a
    /// +/-50 cent vibrato at 5.5 Hz it reads 85 to 100 cents: the 80 ms frame under-reads the
    /// 100 cent swing.
    #[test]
    fn a_held_note_reads_its_own_pitch_whatever_the_resonance_does() {
        let hz = 65.406;
        let s = held_pitch(&talkbox_saw(hz, (5.5, 0.0), 3.0, 3.0), SR, hz, 0.2, 2.8);
        assert!(s.wobble_cents.unwrap() < 5.0, "{s:?}");
        assert!(s.median_cents.unwrap().abs() < 2.0, "{s:?}");
        assert!(s.voiced_frames + 2 >= s.frames, "{s:?}");
        let vib = held_pitch(&talkbox_saw(hz, (5.5, 50.0), 3.0, 3.0), SR, hz, 0.2, 2.8);
        let w = vib.wobble_cents.unwrap();
        assert!((85.0..=100.0).contains(&w), "{vib:?}");
    }
}
