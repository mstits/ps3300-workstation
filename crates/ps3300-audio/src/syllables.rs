//! A recording read every 10 ms as pitch, level, brightness and buzz, and cut into syllables:
//! what a character is learned from (`ps3300_core::character::learn`).
//!
//! Each frame is a 23 ms Hann window, padded to the next power of two over four times its length.
//! - Pitch: the strongest peak from 200 Hz to 6 kHz, moved down to a half or a third of it when a
//!   peak there holds at least 0.3 of its amplitude and that lower pitch shows its own series (a
//!   peak at 3 times it for a half, at 2 times it for a third, of at least 0.1 of the amplitude),
//!   so a loud overtone is not read as the pitch. A third is tried before a half.
//! - Level: the frame's mean square in dB, under the take's loudest frame.
//! - Brightness: octaves from the pitch up to the spectrum's centre, 100 Hz to 12 kHz.
//! - Buzz: the share of that band's power not within 4% of a harmonic of the pitch, or within
//!   65 Hz of it where 4% is less (the window's own width).
//! - Brightness and buzz count only what lies from the pitch up: the bins at or over the pitch less
//!   that same reach (4% of it, or 65 Hz). Power under the tone made a frame read dark and buzzy,
//!   and a character's voice can play neither. What it leaves out can be real: a line that
//!   modulation puts under the pitch is not counted either.
//! - Sounding: within 26 dB of the loudest frame. A rest of one frame inside the take is closed,
//!   then a sounding run of one frame is dropped.
//!
//! A syllable is a stretch of unbroken pitch: sounding frames, split where the pitch steps more
//! than 2.5 semitones between two frames.
//!
//! Checked by hand on 2026-12-22 against a separate script that reads the same way, on one 12.5 s
//! take of the synth that is not kept in the repo: 1248 frames, 939 sounding and 238
//! syllables from both, every sounding flag and syllable span the same, and pitch,
//! brightness and buzz the same to the 4 decimals compared.
//! Both then counted brightness and buzz from 100 Hz up, where this counts them from the pitch up.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;

/// One frame every this many seconds.
pub const HOP_S: f64 = 0.010;
/// The window each frame reads, s.
pub const WINDOW_S: f64 = 0.023;
/// The pitch is looked for between these, Hz.
pub const PITCH_HZ: [f64; 2] = [200.0, 6000.0];
/// Brightness and buzz are read inside this band, from the pitch up, Hz.
pub const BAND_HZ: [f64; 2] = [100.0, 12_000.0];
/// A frame sounds when its level is within this of the loudest frame's, dB.
pub const SOUNDING_DB: f64 = 26.0;
/// A step in pitch over this between two frames begins a new syllable, semitones.
pub const JUMP_ST: f32 = 2.5;
/// The lowest sample rate read: the pitch band's top has to lie under half of it. Under 24 kHz
/// brightness and buzz are read only up to half the rate.
pub const MIN_SAMPLE_RATE: u32 = 12_001;

/// A recording as frames, one every `HOP_S`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    /// Pitch, semitones from 1 kHz.
    pub st: Vec<f32>,
    /// Level, dB under the loudest frame.
    pub db: Vec<f32>,
    /// Brightness: octaves from the pitch up to the spectrum's centre.
    pub bright: Vec<f32>,
    /// Buzz: the share of the power from the pitch up that is not on a harmonic of it, 0 to 1.
    pub buzz: Vec<f32>,
    /// Whether the frame sounds.
    pub on: Vec<bool>,
}

/// The (start, end) spans where `on` holds.
fn runs(on: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, &v) in on.iter().enumerate() {
        match (v, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    out.extend(start.map(|s| (s, on.len())));
    out
}

/// The first bin of `p[lo..hi]` that holds its largest value, with that value. The span is cut
/// to the spectrum; `None` when nothing of it is left.
fn peak(p: &[f64], lo: usize, hi: usize) -> Option<(usize, f64)> {
    let hi = hi.min(p.len());
    (lo < hi).then(|| (lo..hi).fold((lo, p[lo]), |best, k| if p[k] > best.1 { (k, p[k]) } else { best }))
}

/// Read `x` at `sr` Hz. Refused under `MIN_SAMPLE_RATE` or when `x` is shorter than two windows.
pub fn track(x: &[f32], sr: u32) -> Result<Track, String> {
    if sr < MIN_SAMPLE_RATE {
        return Err(format!("the sample rate is {sr} Hz; pitch is read up to 6 kHz, which needs over 12000 Hz"));
    }
    let srf = f64::from(sr);
    let n = (srf * WINDOW_S) as usize;
    let hop = (srf * HOP_S) as usize;
    if x.len() < 2 * n {
        return Err(format!("{} samples at {sr} Hz is under two 23 ms windows", x.len()));
    }
    let len = (4 * n).next_power_of_two();
    // The bin width as the script's arithmetic gives it, so a bin on the very edge of a harmonic's
    // reach falls on the same side here as there.
    let df = 1.0 / (len as f64 * (1.0 / srf));
    let half = len / 2 + 1;
    let hz = |k: usize| k as f64 * df;
    // The first bin at or over a frequency, and the last at or under one.
    let from = |f: f64| (f / df).ceil() as usize;
    let to = |f: f64| ((f / df).floor() as usize).min(half - 1);
    let (band_lo, band_hi) = (from(BAND_HZ[0]), to(BAND_HZ[1]));
    let (pitch_lo, pitch_hi) = (from(PITCH_HZ[0]), to(PITCH_HZ[1]));
    let window: Vec<f64> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos()).collect();
    let fft = FftPlanner::<f64>::new().plan_fft_forward(len);
    let mut buf = vec![Complex::new(0.0f64, 0.0); len];
    let mut p = vec![0.0f64; half];
    let mut harmonic = vec![false; half];
    let mut t = Track::default();
    let mut level = Vec::new();
    let mut i = 0;
    while i + n < x.len() {
        let s = &x[i..i + n];
        buf.fill(Complex::new(0.0, 0.0));
        for (slot, (&v, w)) in buf.iter_mut().zip(s.iter().zip(&window)) {
            *slot = Complex::new(f64::from(v) * w, 0.0);
        }
        fft.process(&mut buf);
        for (m, c) in p.iter_mut().zip(&buf) {
            *m = c.norm_sqr();
        }
        let (k, a) = peak(&p, pitch_lo, pitch_hi + 1).unwrap_or((pitch_lo, 0.0));
        let mut f = hz(k);
        for div in [3.0, 2.0] {
            let g = f / div;
            if g < PITCH_HZ[0] {
                continue;
            }
            let near = |c: f64| peak(&p, (c * 0.96 / df) as usize, (c * 1.04 / df) as usize + 1);
            // The lower pitch counts only when its own series shows: 3g for a half, 2g for a third.
            let own = g * if div == 2.0 { 3.0 } else { 2.0 };
            if let (Some((j, at)), Some((_, series))) = (near(g), near(own))
                && at >= 0.09 * a
                && series >= 0.01 * a
            {
                f = hz(j);
                break;
            }
        }
        // Both are read from the pitch up: from the first bin inside the pitch's own reach.
        let own_reach = (0.04 * f).max(65.0);
        let read_lo = (band_lo..=band_hi).find(|&k| hz(k) >= f - own_reach).unwrap_or(band_hi);
        let total = p[read_lo..=band_hi].iter().sum::<f64>() + 1e-20;
        harmonic.fill(false);
        for q in 1..=(BAND_HZ[1] / f) as usize {
            let centre = q as f64 * f;
            let reach = (0.04 * q as f64 * f).max(65.0);
            let lo = (((centre - reach) / df).floor().max(0.0) as usize).max(band_lo);
            let hi = (((centre + reach) / df).ceil() as usize).min(band_hi);
            for (k, h) in harmonic.iter_mut().enumerate().take(hi + 1).skip(lo) {
                *h |= (hz(k) - centre).abs() < reach;
            }
        }
        let on_harmonics: f64 = (read_lo..=band_hi).filter(|&k| harmonic[k]).map(|k| p[k]).sum();
        let centre: f64 = (read_lo..=band_hi).map(|k| p[k] * hz(k)).sum::<f64>() / total;
        let mean_square = s.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / n as f64;
        t.st.push((12.0 * (f / 1000.0).log2()) as f32);
        level.push(10.0 * (mean_square + 1e-12).log10());
        t.bright.push((centre / f).log2() as f32);
        t.buzz.push((1.0 - on_harmonics / total) as f32);
        i += hop;
    }
    let top = level.iter().copied().fold(f64::MIN, f64::max);
    t.db = level.iter().map(|l| (l - top) as f32).collect();
    t.on = level.iter().map(|l| l - top > -SOUNDING_DB).collect();
    let frames = t.on.len();
    let rests: Vec<bool> = t.on.iter().map(|v| !v).collect();
    for (s, e) in runs(&rests) {
        if e - s < 2 && s > 0 && e < frames {
            t.on[s..e].fill(true);
        }
    }
    for (s, e) in runs(&t.on.clone()) {
        if e - s < 2 {
            t.on[s..e].fill(false);
        }
    }
    Ok(t)
}

/// The syllables of `t` as (start, end) frames: each sounding run, split where the pitch steps
/// more than `JUMP_ST` between two frames.
pub fn syllables(t: &Track) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (s, e) in runs(&t.on) {
        let mut from = s;
        for i in s + 1..e {
            if (t.st[i] - t.st[i - 1]).abs() > JUMP_ST {
                out.push((from, i));
                from = i;
            }
        }
        out.push((from, e));
    }
    out
}

/// A line of tones for tests of this reader and of what is learned from it. Each part is
/// (from Hz, to Hz, seconds): the pitch glides evenly in semitones from one to the other, and a
/// part from 0 Hz is a rest. Every part sounds the same `partials`, each (ratio to the pitch,
/// amplitude), with a 3 ms fade at both ends; the whole peaks under 0.5.
pub fn line(parts: &[(f64, f64, f64)], partials: &[(f64, f64)], sr: u32) -> Vec<f32> {
    let srf = f64::from(sr);
    let scale = 0.45 / partials.iter().map(|p| p.1.abs()).sum::<f64>().max(1e-9);
    let fade = (0.003 * srf) as usize;
    let mut out = Vec::new();
    for &(from, to, seconds) in parts {
        let len = (seconds * srf) as usize;
        if from <= 0.0 {
            out.extend(std::iter::repeat_n(0.0f32, len));
            continue;
        }
        let mut phase = 0.0f64;
        for i in 0..len {
            let hz = from * (to / from).powf(i as f64 / len.max(1) as f64);
            phase += hz / srf;
            let edge = i.min(len - 1 - i);
            let gain = if edge < fade { 0.5 - 0.5 * (std::f64::consts::PI * edge as f64 / fade as f64).cos() } else { 1.0 };
            let v: f64 = partials.iter().map(|&(ratio, amp)| amp * (2.0 * std::f64::consts::PI * phase * ratio).sin()).sum();
            out.push((v * scale * gain) as f32);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;
    const SINE: [(f64, f64); 1] = [(1.0, 1.0)];
    /// A held tone, a rising glide, two tones with a jump and no rest between them, and a fall.
    const PARTS: [(f64, f64, f64); 10] = [
        (0.0, 0.0, 0.05),
        (1000.0, 1000.0, 0.20),
        (0.0, 0.0, 0.12),
        (500.0, 1000.0, 0.30),
        (0.0, 0.0, 0.12),
        (2000.0, 2000.0, 0.10),
        (700.0, 700.0, 0.10),
        (0.0, 0.0, 0.12),
        (3000.0, 2000.0, 0.10),
        (0.0, 0.0, 0.10),
    ];

    /// The pitch `PARTS` was built to hold at `t` s, semitones from 1 kHz; `None` in a rest or
    /// within one window of a part's edge.
    fn built(t: f64) -> Option<f64> {
        let mut start = 0.0;
        for &(from, to, seconds) in &PARTS {
            if t >= start + WINDOW_S && t < start + seconds - WINDOW_S && from > 0.0 {
                return Some(12.0 * (from * (to / from).powf((t - start) / seconds) / 1000.0).log2());
            }
            start += seconds;
        }
        None
    }

    /// The time of frame `i`'s middle, s.
    fn middle(i: usize) -> f64 {
        i as f64 * HOP_S + WINDOW_S / 2.0
    }

    /// Every frame inside a part reads the pitch the part was built from. Seen failing with the
    /// pitch counted from 440 Hz instead of 1 kHz: frame 7 read 14.2 for 0.
    #[test]
    fn a_built_line_reads_to_the_pitches_it_was_built_from() {
        let t = track(&line(&PARTS, &SINE, SR), SR).unwrap();
        let mut checked = 0;
        for i in 0..t.st.len() {
            if let Some(want) = built(middle(i)) {
                assert!(t.on[i], "frame {i} is inside a part and does not sound");
                assert!((f64::from(t.st[i]) - want).abs() < 0.35, "frame {i}: read {} for {want}", t.st[i]);
                // A sine: its centre is its pitch, and all its power is on that harmonic.
                assert!(t.bright[i].abs() < 0.1 && t.buzz[i] < 0.05, "frame {i}: brightness {} buzz {}", t.bright[i], t.buzz[i]);
                checked += 1;
            }
        }
        assert!(checked >= 45, "{checked} frames checked");
        assert_eq!(t.db.iter().copied().fold(f32::MIN, f32::max), 0.0);
    }

    /// Rests split the line, and so does the jump from 2 kHz to 700 Hz with no rest. Seen failing
    /// with the jump split taken out: 4 syllables.
    #[test]
    fn syllables_split_at_rests_and_at_a_jump_in_pitch() {
        let t = track(&line(&PARTS, &SINE, SR), SR).unwrap();
        // The frame a tone fades in on can read far from the tone and stand as a syllable of one
        // frame, here as in the script; the parts themselves are the longer ones.
        let s: Vec<(usize, usize)> = syllables(&t).into_iter().filter(|(a, b)| b - a > 1).collect();
        let frames: Vec<usize> = s.iter().map(|(a, b)| b - a).collect();
        assert_eq!(s.len(), 5, "{s:?}");
        // Each part's length in frames, give or take the window at its two ends.
        for (got, want) in frames.iter().zip([20usize, 30, 10, 10, 10]) {
            assert!(got.abs_diff(want) <= 3, "syllables of {frames:?} frames");
        }
        assert_eq!(s[2].1, s[3].0, "no rest stands between the two tones");
        assert!(s[1].0 - s[0].1 >= 9 && s[1].0 - s[0].1 <= 13, "the 120 ms rest reads as {} frames", s[1].0 - s[0].1);
    }

    /// A loud second harmonic is not read as the pitch when the third shows the lower series, and
    /// is when nothing does. Seen failing with the move to a half taken out (the first tone did not
    /// read 600 Hz), and with the series check taken out (the second did not read 1.2 kHz).
    #[test]
    fn a_loud_overtone_moves_the_pitch_down_only_when_the_lower_series_shows() {
        let held = [(0.0, 0.0, 0.05), (600.0, 600.0, 0.3), (0.0, 0.0, 0.05)];
        let read = |partials: &[(f64, f64)]| track(&line(&held, partials, SR), SR).unwrap().st[15];
        let (at_600, at_1200) = ((12.0 * 0.6f32.log2()), (12.0 * 1.2f32.log2()));
        assert!((read(&[(1.0, 0.4), (2.0, 1.0), (3.0, 0.3)]) - at_600).abs() < 0.2);
        assert!((read(&[(1.0, 0.4), (2.0, 1.0)]) - at_1200).abs() < 0.2);
        // Under 0.3 of the peak's amplitude the lower one is not the pitch.
        assert!((read(&[(1.0, 0.2), (2.0, 1.0), (3.0, 0.3)]) - at_1200).abs() < 0.2);
    }

    /// Brightness and buzz are the numbers their definitions give on tones built to them. Seen
    /// failing with the harmonic reach at 1% and no 65 Hz floor: the first tone read buzz 0.545.
    #[test]
    fn brightness_and_buzz_read_what_was_built() {
        let held = [(0.0, 0.0, 0.05), (800.0, 800.0, 0.3), (0.0, 0.0, 0.05)];
        let read = |partials: &[(f64, f64)]| {
            let t = track(&line(&held, partials, SR), SR).unwrap();
            (t.bright[15], t.buzz[15])
        };
        // Power 1 at the pitch and 0.64 at 4 times it: the centre is 3.56 / 1.64 times the pitch.
        let (bright, buzz) = read(&[(1.0, 1.0), (4.0, 0.8)]);
        assert!((bright - (3.56f32 / 1.64).log2()).abs() < 0.03 && buzz < 0.02, "brightness {bright} buzz {buzz}");
        // Power 1 at the pitch and 0.81 at 2.5 times it, which no harmonic is near: 0.81 of 1.81.
        let (_, buzz) = read(&[(1.0, 1.0), (2.5, 0.9)]);
        assert!((buzz - 0.81 / 1.81).abs() < 0.03, "buzz {buzz}");
    }

    /// Power under the pitch is not read: it neither darkens a tone nor buzzes in it, and what
    /// lies over the pitch still does. Seen failing with both read from 100 Hz up: the tone over
    /// a 300 Hz line read brightness -0.545 and buzz 0.450.
    #[test]
    fn a_line_under_the_pitch_neither_darkens_nor_buzzes() {
        let held = [(0.0, 0.0, 0.05), (1000.0, 1000.0, 0.3), (0.0, 0.0, 0.05)];
        let read = |partials: &[(f64, f64)]| {
            let t = track(&line(&held, partials, SR), SR).unwrap();
            assert!(t.st[15].abs() < 0.2, "the pitch reads {} semitones from 1 kHz", t.st[15]);
            (t.bright[15], t.buzz[15])
        };
        // A 300 Hz line at 0.9 of the 1 kHz tone.
        let (bright, buzz) = read(&[(1.0, 1.0), (0.3, 0.9)]);
        assert!(bright.abs() < 0.05 && buzz < 0.02, "brightness {bright} buzz {buzz}");
        // With a line at 2.5 times the pitch as well, that one alone is the buzz: 0.81 of 1.81.
        let (_, buzz) = read(&[(1.0, 1.0), (0.3, 0.9), (2.5, 0.9)]);
        assert!((buzz - 0.81 / 1.81).abs() < 0.03, "buzz {buzz}");
    }

    /// Seen failing with the rate check taken out: the 8 kHz take was read.
    #[test]
    fn a_take_too_short_or_too_slow_is_refused() {
        assert!(track(&[0.1; 2000], SR).unwrap_err().contains("under two 23 ms windows"));
        assert!(track(&[0.1; 20_000], 8000).unwrap_err().contains("8000 Hz"));
        // A 16 kHz take reads: its band ends at half the rate.
        let slow = track(&line(&[(1000.0, 1000.0, 0.3)], &SINE, 16_000), 16_000).unwrap();
        assert!(slow.st[10].abs() < 0.2 && slow.on[10]);
    }
}
