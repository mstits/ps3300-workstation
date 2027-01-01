//! Pure analysis for the hardware spikes: byte diffs of program images,
//! clicks and level dips in a held note, note onsets for latency, and pitch
//! and centroid of a span. Nothing here touches MIDI or audio devices, so all
//! of it is tested on synthetic signals.

use std::collections::BTreeMap;

use ps3300_audio::analysis::hz_to_midi;
use ps3300_core::hardware::CcTarget;
use ps3300_midi::sysex;
use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

/// Panel-block byte ranges the workstation does not map. Offsets are inside one 192-byte
/// PSU-3301 block. `sysex::byte_class` is the source; a test holds the two equal.
pub const UNMAPPED_PANEL_RANGES: [(usize, usize); 8] = [(4, 15), (24, 31), (42, 47), (60, 63), (74, 79), (88, 95), (102, 111), (136, 159)];
/// The two 16-byte text fields of a panel block.
pub const PANEL_TEXT_FIELDS: [usize; 2] = [160, 176];

const MIXER_BLOCK: usize = 64;
const PANEL_BLOCK: usize = 192;

/// One byte that differs between two 640-byte program images.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ByteDiff {
    /// Offset in the unpacked 640-byte image.
    pub offset: usize,
    /// "mixer", "RIGHT", "CENTER" or "LEFT".
    pub block: &'static str,
    pub offset_in_block: usize,
    /// Which known range the byte falls in.
    pub region: String,
    pub a: u8,
    pub b: u8,
}

/// Block name, offset inside it and region label for an image offset.
pub fn region_of(offset: usize) -> (&'static str, usize, String) {
    if offset < MIXER_BLOCK {
        let region = match sysex::mapped_field_at(offset) {
            Some((_, cc)) => format!("mapped CC {cc}"),
            None if offset < 4 => "MXER marker".into(),
            None if (16..48).contains(&offset) => "program name 16-47".into(),
            None => "mixer unmapped".into(),
        };
        return ("mixer", offset, region);
    }
    let rel = offset - MIXER_BLOCK;
    let block = ["RIGHT", "CENTER", "LEFT"].get(rel / PANEL_BLOCK).copied().unwrap_or("beyond");
    let o = rel % PANEL_BLOCK;
    let region = if let Some((CcTarget::Panel(_), cc)) = sysex::mapped_field_at(offset) {
        format!("mapped CC {cc}")
    } else if o < 4 {
        "PNEL marker".into()
    } else if let Some((lo, hi)) = UNMAPPED_PANEL_RANGES.iter().find(|(lo, hi)| (*lo..=*hi).contains(&o)) {
        format!("unmapped {lo}-{hi}")
    } else if let Some(at) = PANEL_TEXT_FIELDS.iter().find(|at| (**at..**at + 16).contains(&o)) {
        format!("text field at {at}")
    } else {
        "panel other unmapped".into()
    };
    (block, o, region)
}

/// Every byte that differs between `a` and `b`, compared over the shorter length.
pub fn image_diffs(a: &[u8], b: &[u8]) -> Vec<ByteDiff> {
    a.iter()
        .zip(b)
        .enumerate()
        .filter(|(_, (x, y))| x != y)
        .map(|(offset, (&x, &y))| {
            let (block, offset_in_block, region) = region_of(offset);
            ByteDiff { offset, block, offset_in_block, region, a: x, b: y }
        })
        .collect()
}

/// How many differing bytes fall in each region, keyed "block: region".
pub fn region_counts(diffs: &[ByteDiff]) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for d in diffs {
        *m.entry(format!("{}: {}", d.block, d.region)).or_insert(0) += 1;
    }
    m
}

/// Mean, extremes and spread of a list of numbers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stats {
    pub n: usize,
    pub mean: f32,
    pub min: f32,
    pub max: f32,
    /// max minus min.
    pub spread: f32,
    /// Standard deviation (population).
    pub sd: f32,
}

pub fn stats(v: &[f32]) -> Option<Stats> {
    if v.is_empty() {
        return None;
    }
    let n = v.len();
    let mean = v.iter().sum::<f32>() / n as f32;
    let min = v.iter().copied().fold(f32::INFINITY, f32::min);
    let max = v.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f32>() / n as f32).sqrt();
    Some(Stats { n, mean, min, max, spread: max - min, sd })
}

fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let m = v.len() / 2;
    Some(if v.len().is_multiple_of(2) { 0.5 * (v[m - 1] + v[m]) } else { v[m] })
}

fn span(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> &[f32] {
    let a = ((from_s.max(0.0) * sr as f32) as usize).min(x.len());
    let b = ((to_s.max(0.0) * sr as f32) as usize).clamp(a, x.len());
    &x[a..b]
}

fn db_power(p: f32) -> f32 {
    10.0 * p.max(1e-20).log10()
}

/// Second-order high-pass (RBJ cookbook), run twice for 24 dB per octave.
pub fn high_pass(x: &[f32], sr: u32, fc: f32) -> Vec<f32> {
    let w0 = std::f32::consts::TAU * fc / sr as f32;
    let alpha = w0.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
    let c = w0.cos();
    let a0 = 1.0 + alpha;
    let (b0, b1, b2) = ((1.0 + c) / 2.0 / a0, -(1.0 + c) / a0, (1.0 + c) / 2.0 / a0);
    let (a1, a2) = (-2.0 * c / a0, (1.0 - alpha) / a0);
    let pass = |x: &[f32]| -> Vec<f32> {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        x.iter()
            .map(|&v| {
                let y = b0 * v + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                (x2, x1, y2, y1) = (x1, v, y1, y);
                y
            })
            .collect()
    };
    pass(&pass(x))
}

/// Mean power per frame of `frame_s`, as dB, from `from_s` to `to_s`.
/// Returns (frame start seconds, dB) pairs.
fn frame_db(x: &[f32], sr: u32, from_s: f32, to_s: f32, frame_s: f32) -> Vec<(f32, f32)> {
    let n = ((frame_s * sr as f32) as usize).max(1);
    let a = ((from_s.max(0.0) * sr as f32) as usize).min(x.len());
    let b = ((to_s.max(0.0) * sr as f32) as usize).clamp(a, x.len());
    x[a..b]
        .chunks_exact(n)
        .enumerate()
        .map(|(i, c)| ((a + i * n) as f32 / sr as f32, db_power(c.iter().map(|v| v * v).sum::<f32>() / n as f32)))
        .collect()
}

/// Group frames that pass `hit` into events; a gap of one frame does not split one.
/// Returns (start seconds, peak dB) per event.
fn events(frames: &[(f32, f32)], hit: impl Fn(f32) -> bool, pick: impl Fn(f32, f32) -> f32) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    let mut last_hit: Option<usize> = None;
    for (i, &(t, d)) in frames.iter().enumerate() {
        if !hit(d) {
            continue;
        }
        match (last_hit, out.last_mut()) {
            (Some(j), Some(e)) if i - j <= 2 => e.1 = pick(e.1, d),
            _ => out.push((t, d)),
        }
        last_hit = Some(i);
    }
    out
}

fn near(t: f32, sends: &[f32], before_s: f32, after_s: f32) -> bool {
    sends.iter().any(|s| t >= s - before_s && t <= s + after_s)
}

/// High-pass corner for the click search, Hz.
pub const CLICK_HP_HZ: f32 = 4000.0;
/// Click frame length, seconds.
pub const CLICK_FRAME_S: f32 = 0.002;
/// A click frame stands this many dB over the span's median high-passed level.
pub const CLICK_OVER_DB: f32 = 12.0;
/// A click counts against a send when it starts 5 ms before to 50 ms after it.
pub const CLICK_WINDOW_S: (f32, f32) = (0.005, 0.05);

/// Clicks in one span: transients in the high-passed signal above its steady level.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClickReport {
    /// Median high-passed level over the span, dB re full scale power.
    pub steady_hp_db: f32,
    pub threshold_db: f32,
    /// Transient events in the span.
    pub clicks: usize,
    /// Events that start within the send window of a dump send.
    pub clicks_near_sends: usize,
    pub sends: usize,
    /// Highest event level over the steady level, dB.
    pub loudest_over_steady_db: Option<f32>,
    /// Event start times, seconds into the recording.
    pub click_times_s: Vec<f32>,
}

pub fn clicks(x: &[f32], sr: u32, from_s: f32, to_s: f32, sends_s: &[f32]) -> ClickReport {
    // Filter a little before the span so the filter has settled at its start.
    let pre = 0.02f32.min(from_s.max(0.0));
    let seg = span(x, sr, from_s - pre, to_s);
    let hp = high_pass(seg, sr, CLICK_HP_HZ);
    let frames: Vec<(f32, f32)> =
        frame_db(&hp, sr, pre, to_s - from_s + pre, CLICK_FRAME_S).into_iter().map(|(t, d)| (t + from_s - pre, d)).collect();
    let steady = median(frames.iter().map(|f| f.1).collect()).unwrap_or(-200.0);
    let threshold = steady + CLICK_OVER_DB;
    let ev = events(&frames, |d| d > threshold, f32::max);
    let in_span: Vec<f32> = sends_s.iter().copied().filter(|s| (from_s..to_s).contains(s)).collect();
    ClickReport {
        steady_hp_db: steady,
        threshold_db: threshold,
        clicks: ev.len(),
        clicks_near_sends: ev.iter().filter(|e| near(e.0, &in_span, CLICK_WINDOW_S.0, CLICK_WINDOW_S.1)).count(),
        sends: in_span.len(),
        loudest_over_steady_db: ev.iter().map(|e| e.1 - steady).reduce(f32::max),
        click_times_s: ev.iter().map(|e| e.0).collect(),
    }
}

/// Level frame for the dip search, seconds.
pub const DIP_FRAME_S: f32 = 0.005;
/// A dip is a frame this many dB under the span's median level.
pub const DIP_UNDER_DB: f32 = 6.0;
/// A dip counts against a send when it starts within 150 ms after it.
pub const DIP_WINDOW_S: f32 = 0.15;

/// Level dips in a held note (an envelope retrigger or a mute during a load).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DipReport {
    /// Median level over the span, dBFS (power).
    pub steady_dbfs: f32,
    pub dips: usize,
    pub dips_near_sends: usize,
    /// Deepest dip under the steady level, dB (negative).
    pub deepest_db: Option<f32>,
    pub dip_times_s: Vec<f32>,
}

pub fn dips(x: &[f32], sr: u32, from_s: f32, to_s: f32, sends_s: &[f32]) -> DipReport {
    let frames = frame_db(x, sr, from_s, to_s, DIP_FRAME_S);
    let steady = median(frames.iter().map(|f| f.1).collect()).unwrap_or(-200.0);
    let ev = events(&frames, |d| d < steady - DIP_UNDER_DB, f32::min);
    DipReport {
        steady_dbfs: steady,
        dips: ev.len(),
        dips_near_sends: ev.iter().filter(|e| near(e.0, sends_s, 0.0, DIP_WINDOW_S)).count(),
        deepest_db: ev.iter().map(|e| e.1 - steady).reduce(f32::min),
        dip_times_s: ev.iter().map(|e| e.0).collect(),
    }
}

/// The onset rule, stated in every latency result.
pub const ONSET_RULE: &str = "first sample after the send (searching from 20 ms before it) whose absolute value reaches the \
    larger of 10x the RMS of the 100 ms before the send (+20 dB over that floor) and 5% of the note's peak";
/// How far before the send the onset search starts, seconds (a negative latency means a clock problem).
pub const ONSET_LOOKBACK_S: f32 = 0.02;

/// One note's onset.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Onset {
    /// Seconds into the recording.
    pub t_s: f32,
    /// Onset minus send, ms.
    pub latency_ms: f32,
    /// The absolute sample level used as the threshold.
    pub threshold: f32,
    pub floor_rms: f32,
    pub peak: f32,
}

/// Find the onset of a note sent at `send_s`, searching up to `search_s` after it.
/// None when the peak is not 30 dB over the floor before the send.
pub fn onset(x: &[f32], sr: u32, send_s: f32, search_s: f32) -> Option<Onset> {
    let floor_seg = span(x, sr, send_s - 0.1 - ONSET_LOOKBACK_S, send_s - ONSET_LOOKBACK_S);
    if floor_seg.is_empty() {
        return None;
    }
    let floor_rms = (floor_seg.iter().map(|v| v * v).sum::<f32>() / floor_seg.len() as f32).sqrt().max(1e-7);
    let start = ((send_s - ONSET_LOOKBACK_S).max(0.0) * sr as f32) as usize;
    let seg = span(x, sr, send_s - ONSET_LOOKBACK_S, send_s + search_s);
    let peak = seg.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if peak < floor_rms * 31.6 {
        return None;
    }
    let threshold = (10.0 * floor_rms).max(0.05 * peak);
    let i = seg.iter().position(|v| v.abs() >= threshold)?;
    let t_s = (start + i) as f32 / sr as f32;
    Some(Onset { t_s, latency_ms: (t_s - send_s) * 1000.0, threshold, floor_rms, peak })
}

#[cfg(test)]
thread_local! {
    /// Spectra this thread has computed, for the tests that count FFTs.
    pub static SPECTRA: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Magnitude spectrum of a Hann-windowed span, zero-padded `pad` times; returns (bin width Hz, magnitudes).
fn spectrum(seg: &[f32], sr: u32, pad: usize) -> (f32, Vec<f32>) {
    #[cfg(test)]
    SPECTRA.with(|c| c.set(c.get() + 1));
    let n = seg.len();
    let len = (n * pad).next_power_of_two();
    let mut buf: Vec<Complex<f32>> = seg
        .iter()
        .enumerate()
        .map(|(i, v)| Complex::new(v * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / (n - 1) as f32).cos()), 0.0))
        .collect();
    buf.resize(len, Complex::new(0.0, 0.0));
    FftPlanner::new().plan_fft_forward(len).process(&mut buf);
    (sr as f32 / len as f32, buf[..len / 2].iter().map(|c| c.norm()).collect())
}

/// Highest bin between `lo_hz` and `hi_hz`, refined by a parabola through the log magnitudes. (Hz, magnitude)
fn peak_between(mag: &[f32], hz: f32, lo_hz: f32, hi_hz: f32) -> Option<(f32, f32)> {
    let a = ((lo_hz / hz).floor() as usize).max(1);
    let b = ((hi_hz / hz).ceil() as usize).min(mag.len().saturating_sub(2));
    let k = (a..=b).max_by(|i, j| mag[*i].total_cmp(&mag[*j]))?;
    let (l, c, r) = (mag[k - 1].max(1e-12).ln(), mag[k].max(1e-12).ln(), mag[k + 1].max(1e-12).ln());
    let den = l - 2.0 * c + r;
    let d = if den.abs() > 1e-12 { (0.5 * (l - r) / den).clamp(-0.5, 0.5) } else { 0.0 };
    Some(((k as f32 + d) * hz, mag[k]))
}

/// As [`peak_between`], but `None` when the highest bin is the first or last of the range: that
/// bin sits on the skirt of something outside the range, not on a peak inside it.
fn peak_inside(mag: &[f32], hz: f32, lo_hz: f32, hi_hz: f32) -> Option<(f32, f32)> {
    let a = ((lo_hz / hz).floor() as usize).max(1);
    let b = ((hi_hz / hz).ceil() as usize).min(mag.len().saturating_sub(2));
    let k = (a..=b).max_by(|i, j| mag[*i].total_cmp(&mag[*j]))?;
    if k == a || k == b {
        return None;
    }
    peak_between(mag, hz, lo_hz, hi_hz)
}

/// Harmonics read for a held pitch.
pub const PITCH_HARMONICS: usize = 10;

/// f0 of a steady span from its first harmonics: the fundamental's peak within a semitone of
/// `expected_hz`, then each harmonic's peak within 0.5% of k times that, averaged as f_k / k
/// weighted by level. Hz.
fn harmonic_f0(seg: &[f32], sr: u32, expected_hz: f32, search_cents: f32) -> Option<f32> {
    if seg.len() < 1024 {
        return None;
    }
    let (hz, mag) = spectrum(seg, sr, 8);
    let ratio = 2f32.powf(search_cents / 1200.0);
    let (f1, _) = peak_inside(&mag, hz, expected_hz / ratio, expected_hz * ratio)?;
    let (mut num, mut den) = (0.0f32, 0.0f32);
    for k in 1..=PITCH_HARMONICS {
        let want = f1 * k as f32;
        if want > sr as f32 * 0.45 {
            break;
        }
        if let Some((f, m)) = peak_between(&mag, hz, want * 0.995, want * 1.005) {
            num += m * f / k as f32;
            den += m;
        }
    }
    (den > 0.0).then(|| num / den)
}

/// Pitch of a held span, with how far its two halves disagree.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SpanPitch {
    /// Pitch over the whole span, fractional MIDI note.
    pub midi: f32,
    /// Half the difference between the first and second half's pitch, cents: the reading's noise.
    pub half_diff_cents: f32,
}

pub fn span_pitch(x: &[f32], sr: u32, from_s: f32, to_s: f32, expected_hz: f32) -> Option<SpanPitch> {
    let mid = (from_s + to_s) / 2.0;
    let midi = |a: f32, b: f32| harmonic_f0(span(x, sr, a, b), sr, expected_hz, 100.0).map(hz_to_midi);
    let whole = midi(from_s, to_s)?;
    let half_diff_cents = midi(from_s, mid).zip(midi(mid, to_s)).map_or(f32::NAN, |(a, b)| (a - b).abs() * 50.0);
    Some(SpanPitch { midi: whole, half_diff_cents })
}

/// Spectral centroid of a span from 50 Hz to 12 kHz, Hz (Hann window).
pub fn centroid_hz(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> Option<f32> {
    let seg = span(x, sr, from_s, to_s);
    if seg.len() < 256 {
        return None;
    }
    let (hz, mag) = spectrum(seg, sr, 1);
    let (mut num, mut den) = (0.0f64, 0.0f64);
    for (k, m) in mag.iter().enumerate() {
        let f = k as f32 * hz;
        if (50.0..=12_000.0).contains(&f) {
            num += f64::from(*m) * f64::from(f);
            den += f64::from(*m);
        }
    }
    (den > 0.0).then(|| (num / den) as f32)
}

/// Whether a set of readings moves with a control beyond its noise.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepVerdict {
    /// Highest minus lowest reading.
    pub span: f32,
    /// Pearson correlation of reading with control value.
    pub correlation: f32,
    /// The span needed to call it a change: 3x the noise, at least the floor.
    pub needed: f32,
    pub changes: bool,
}

/// `controls` and `readings` pair up; `noise` is the typical spread of one reading.
pub fn step_verdict(controls: &[f32], readings: &[f32], noise: f32, floor: f32) -> Option<StepVerdict> {
    let n = controls.len().min(readings.len());
    if n < 3 {
        return None;
    }
    let (xs, ys) = (&controls[..n], &readings[..n]);
    let mx = xs.iter().sum::<f32>() / n as f32;
    let my = ys.iter().sum::<f32>() / n as f32;
    let cov: f32 = xs.iter().zip(ys).map(|(x, y)| (x - mx) * (y - my)).sum();
    let vx: f32 = xs.iter().map(|x| (x - mx).powi(2)).sum();
    let vy: f32 = ys.iter().map(|y| (y - my).powi(2)).sum();
    let correlation = if vx > 0.0 && vy > 0.0 { cov / (vx * vy).sqrt() } else { 0.0 };
    let s = stats(ys)?;
    let needed = (3.0 * noise).max(floor);
    Some(StepVerdict { span: s.spread, correlation, needed, changes: s.spread > needed && correlation.abs() > 0.7 })
}

/// How far from its expected pitch the archaeology probe looks for one chord panel's
/// fundamental, cents: under the half of the semitone that can sit between two panels.
pub const CHORD_SEARCH_CENTS: f32 = 45.0;

/// Pitch of one voice in a chord, fractional MIDI: as [`span_pitch`], with the fundamental
/// searched only within `search_cents` of `expected_hz`, so a neighbour a semitone away is not
/// taken for it.
pub fn chord_pitch(x: &[f32], sr: u32, from_s: f32, to_s: f32, expected_hz: f32, search_cents: f32) -> Option<f32> {
    harmonic_f0(span(x, sr, from_s, to_s), sr, expected_hz, search_cents).map(hz_to_midi)
}

/// Amplitude of a sine that gives Hann-window spectrum magnitude `m` over `n` samples, as dBFS.
fn sine_dbfs(m: f32, n: usize) -> f32 {
    20.0 * (4.0 * m / n.max(1) as f32).max(1e-10).log10()
}

/// Level of harmonics 1 to `n` of `f0_hz` in a span, dBFS as a sine's peak amplitude: each the
/// strongest point within 0.5% of k times f0. `None` for a harmonic over 0.45 of the sample rate
/// or a span too short to read.
pub fn harmonic_levels_db(x: &[f32], sr: u32, from_s: f32, to_s: f32, f0_hz: f32, n: usize) -> Vec<Option<f32>> {
    let seg = span(x, sr, from_s, to_s);
    if seg.len() < 1024 || f0_hz <= 0.0 {
        return vec![None; n];
    }
    let (hz, mag) = spectrum(seg, sr, 4);
    levels_in(&mag, hz, seg.len(), sr, f0_hz, n)
}

/// [`harmonic_levels_db`] for each of `f0s` over one span, from one spectrum of it: entry `i` is
/// what `harmonic_levels_db(x, sr, from_s, to_s, f0s[i], n)` returns, bit for bit. A scan over
/// many trial pitches of one span pays for one FFT, not one per pitch.
pub fn harmonic_levels_db_many(x: &[f32], sr: u32, from_s: f32, to_s: f32, f0s: &[f32], n: usize) -> Vec<Vec<Option<f32>>> {
    let seg = span(x, sr, from_s, to_s);
    if seg.len() < 1024 {
        return vec![vec![None; n]; f0s.len()];
    }
    let (hz, mag) = spectrum(seg, sr, 4);
    f0s.iter().map(|&f0| if f0 <= 0.0 { vec![None; n] } else { levels_in(&mag, hz, seg.len(), sr, f0, n) }).collect()
}

/// Harmonics 1 to `n` of `f0_hz` read from the magnitudes of a span of `len` samples.
fn levels_in(mag: &[f32], hz: f32, len: usize, sr: u32, f0_hz: f32, n: usize) -> Vec<Option<f32>> {
    (1..=n)
        .map(|k| {
            let want = f0_hz * k as f32;
            if want > sr as f32 * 0.45 {
                return None;
            }
            peak_between(mag, hz, want * 0.995, want * 1.005).map(|(_, m)| sine_dbfs(m, len))
        })
        .collect()
}

/// RMS level of a span, dBFS. `None` for an empty span.
pub fn rms_db(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> Option<f32> {
    let seg = span(x, sr, from_s, to_s);
    (!seg.is_empty()).then(|| db_power(seg.iter().map(|v| v * v).sum::<f32>() / seg.len() as f32))
}

/// Largest absolute sample, as dBFS.
pub fn peak_dbfs(x: &[f32]) -> f32 {
    20.0 * x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-10).log10()
}

/// Envelope frame for attack and release times, seconds.
pub const ENVELOPE_FRAME_S: f32 = 0.005;

/// RMS amplitude per 5 ms frame from `from_s` to `to_s`, as (frame centre seconds, amplitude).
fn envelope(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> Vec<(f32, f32)> {
    frame_db(x, sr, from_s, to_s, ENVELOPE_FRAME_S).into_iter().map(|(t, d)| (t + ENVELOPE_FRAME_S / 2.0, 10f32.powf(d / 20.0))).collect()
}

/// Time from a note-on sent at `on_s` until the level first reaches 90% of its steady amplitude
/// (the median of the last 100 ms of `window_s`), ms. `None` when nothing sounds (a steady level
/// under -80 dBFS) or the span is too short.
pub fn attack_t90_ms(x: &[f32], sr: u32, on_s: f32, window_s: f32) -> Option<f32> {
    let env = envelope(x, sr, on_s, on_s + window_s);
    let steady = median(env.iter().filter(|(t, _)| *t >= on_s + window_s - 0.1).map(|e| e.1).collect())?;
    if steady < 1e-4 {
        return None;
    }
    env.iter().find(|(_, a)| *a >= 0.9 * steady).map(|(t, _)| (t - on_s) * 1000.0)
}

/// Time from a note-off sent at `off_s` until the level first falls to 20% of its amplitude over
/// the 100 ms before, ms. `None` when nothing sounded before or it never falls within `window_s`.
pub fn release_t20_ms(x: &[f32], sr: u32, off_s: f32, window_s: f32) -> Option<f32> {
    let before = median(envelope(x, sr, off_s - 0.1, off_s).into_iter().map(|e| e.1).collect())?;
    if before < 1e-4 {
        return None;
    }
    envelope(x, sr, off_s, off_s + window_s).into_iter().find(|(_, a)| *a <= 0.2 * before).map(|(t, _)| (t - off_s) * 1000.0)
}

/// Frame of the level and centroid tracks, seconds.
pub const TRACK_FRAME_S: f32 = 0.02;

/// How much the level and the centroid move inside a held span: the standard deviation of the
/// 20 ms level track, dB, and of the 20 ms centroid track, cents. A hidden LFO on the amplifier
/// or the filter shows here. `None` for a span under three frames.
pub fn track_std(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> Option<(f32, f32)> {
    let frames = frame_db(x, sr, from_s, to_s, TRACK_FRAME_S);
    if frames.len() < 3 {
        return None;
    }
    let level: Vec<f32> = frames.iter().map(|f| f.1).collect();
    let cents: Vec<f32> =
        frames.iter().filter_map(|(t, _)| centroid_hz(x, sr, *t, t + TRACK_FRAME_S)).map(|c| 1200.0 * c.max(1.0).log2()).collect();
    Some((stats(&level)?.sd, stats(&cents).map_or(0.0, |s| s.sd)))
}

/// Level of the strongest point within `cents` of each target frequency, dBFS as a sine's
/// amplitude: whether each of many keys held at once sounds, read at its fundamental.
pub fn levels_at(x: &[f32], sr: u32, from_s: f32, to_s: f32, targets_hz: &[f32], cents: f32) -> Vec<Option<f32>> {
    let seg = span(x, sr, from_s, to_s);
    if seg.len() < 1024 {
        return vec![None; targets_hz.len()];
    }
    let (hz, mag) = spectrum(seg, sr, 2);
    let r = 2f32.powf(cents / 1200.0);
    targets_hz.iter().map(|f| peak_between(&mag, hz, f / r, f * r).map(|(_, m)| sine_dbfs(m, seg.len()))).collect()
}

/// Time after `from_s` until the centroid track stays within 2% of its value over the last
/// 200 ms of the span, ms: how long the sound takes to settle on a final value. `None` when the
/// span has no steady end to read.
pub fn settle_ms(x: &[f32], sr: u32, from_s: f32, to_s: f32) -> Option<f32> {
    let frames = frame_db(x, sr, from_s, to_s, TRACK_FRAME_S);
    let track: Vec<(f32, f32)> = frames.iter().filter_map(|(t, _)| centroid_hz(x, sr, *t, t + TRACK_FRAME_S).map(|c| (*t, c))).collect();
    let end = median(track.iter().filter(|(t, _)| *t >= to_s - 0.2).map(|e| e.1).collect())?;
    let last_out = track.iter().rposition(|(_, c)| (c / end - 1.0).abs() > 0.02);
    Some(match last_out {
        None => 0.0,
        Some(i) => (track.get(i + 1).map_or(to_s, |e| e.0) - from_s) * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn sine(hz: f32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(secs * SR as f32) as usize).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / SR as f32).sin()).collect()
    }

    fn saw(hz: f32, secs: f32) -> Vec<f32> {
        (0..(secs * SR as f32) as usize).map(|i| 0.3 * (2.0 * (hz * i as f32 / SR as f32).fract() - 1.0)).collect()
    }

    /// Deterministic low-level noise, so tests do not depend on a random crate.
    fn noise(len: usize, amp: f32) -> Vec<f32> {
        let mut s = 0x1234_5678u32;
        (0..len)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                amp * ((s as f32 / u32::MAX as f32) * 2.0 - 1.0)
            })
            .collect()
    }

    #[test]
    fn diffs_are_placed_in_their_block_and_region() {
        let a = vec![0u8; 640];
        let mut b = a.clone();
        for at in [64 + 25, 448 + 48, 256 + 165, 20, 64 + 140, 448 + 180, 6] {
            b[at] = 1;
        }
        let d = image_diffs(&a, &b);
        let got: Vec<(usize, &str, usize, &str)> = d.iter().map(|d| (d.offset, d.block, d.offset_in_block, d.region.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (6, "mixer", 6, "mixer unmapped"),
                (20, "mixer", 20, "program name 16-47"),
                (89, "RIGHT", 25, "unmapped 24-31"),
                (204, "RIGHT", 140, "unmapped 136-159"),
                (421, "CENTER", 165, "text field at 160"),
                (496, "LEFT", 48, "mapped CC 39"),
                (628, "LEFT", 180, "text field at 176"),
            ]
        );
        let counts = region_counts(&d);
        assert_eq!(counts.get("RIGHT: unmapped 24-31"), Some(&1));
        assert_eq!(counts.values().sum::<usize>(), 7);
        assert!(image_diffs(&a, &a).is_empty());
    }

    #[test]
    fn stats_of_a_list() {
        let s = stats(&[1.0, 3.0, 2.0, 6.0]).unwrap();
        assert_eq!((s.n, s.mean, s.min, s.max, s.spread), (4, 3.0, 1.0, 6.0, 5.0));
        assert!((s.sd - 1.870_829).abs() < 1e-4);
        assert!(stats(&[]).is_none());
    }

    #[test]
    fn clicks_near_sends_are_counted_and_a_clean_tone_has_none() {
        let mut x = sine(220.0, 3.0, 0.3);
        for (v, n) in x.iter_mut().zip(noise(3 * SR as usize, 1e-4)) {
            *v += n;
        }
        let clean = clicks(&x, SR, 0.5, 2.9, &[1.0, 1.5, 2.0]);
        assert_eq!(clean.clicks, 0, "{clean:?}");

        let sends = [0.6, 1.0, 1.4, 1.8, 2.2];
        // A click 10 ms after three of the sends, and one far from any send.
        for t in [0.61, 1.41, 2.21, 2.6] {
            let i = (t * SR as f32) as usize;
            x[i] += 0.05;
            x[i + 1] -= 0.05;
        }
        let r = clicks(&x, SR, 0.5, 2.9, &sends);
        assert_eq!((r.clicks, r.clicks_near_sends, r.sends), (4, 3, 5), "{r:?}");
        assert!(r.loudest_over_steady_db.unwrap() > 20.0);
        assert!((r.click_times_s[0] - 0.61).abs() < 0.004);
    }

    #[test]
    fn a_level_dip_after_a_send_reads_as_a_retrigger() {
        let mut x = sine(220.0, 2.0, 0.3);
        let steady = dips(&x, SR, 0.2, 1.9, &[1.0]);
        assert_eq!(steady.dips, 0, "{steady:?}");
        let (a, b) = ((1.02 * SR as f32) as usize, (1.05 * SR as f32) as usize);
        for v in &mut x[a..b] {
            *v *= 0.1;
        }
        let r = dips(&x, SR, 0.2, 1.9, &[1.0]);
        assert_eq!((r.dips, r.dips_near_sends), (1, 1), "{r:?}");
        assert!(r.deepest_db.unwrap() < -15.0);
        assert!((r.dip_times_s[0] - 1.02).abs() < 0.006);
    }

    #[test]
    fn onset_is_found_after_the_send() {
        let mut x = noise(SR as usize, 2e-4);
        let send = 0.4f32;
        let start = ((send + 0.0125) * SR as f32) as usize;
        for (i, v) in x[start..].iter_mut().enumerate() {
            let env = (i as f32 / (0.001 * SR as f32)).min(1.0);
            *v += env * 0.3 * (std::f32::consts::TAU * 880.0 * i as f32 / SR as f32).sin();
        }
        let o = onset(&x, SR, send, 0.2).unwrap();
        assert!((o.latency_ms - 12.5).abs() < 0.6, "{o:?}");
        assert!(o.threshold >= 10.0 * o.floor_rms);
        // Nothing played: no onset.
        assert!(onset(&noise(SR as usize, 2e-4), SR, send, 0.2).is_none());
    }

    #[test]
    fn span_pitch_resolves_a_few_cents() {
        let a = saw(220.0, 0.6);
        let b = saw(220.0 * 2f32.powf(5.0 / 1200.0), 0.6);
        // The spike reads 0.21 s per step.
        let pa = span_pitch(&a, SR, 0.12, 0.33, 220.0).unwrap();
        let pb = span_pitch(&b, SR, 0.12, 0.33, 220.0).unwrap();
        assert!((pa.midi - 57.0).abs() < 0.002, "{pa:?}");
        assert!(((pb.midi - pa.midi) * 100.0 - 5.0).abs() < 0.2, "{pa:?} {pb:?}");
        assert!(pa.half_diff_cents < 0.2, "{pa:?}");
        // One tenth of a 7-bit COARSE step (about 1.1 cents) reads as such.
        let c = saw(220.0 * 2f32.powf(1.1 / 1200.0), 0.6);
        let pc = span_pitch(&c, SR, 0.12, 0.33, 220.0).unwrap();
        assert!(((pc.midi - pa.midi) * 100.0 - 1.1).abs() < 0.15, "{pc:?}");
        // A wrong expected pitch (far from any harmonic) finds nothing in the window.
        assert!(span_pitch(&a, SR, 0.12, 0.33, 300.0).is_none_or(|p| (p.midi - 57.0).abs() > 1.0));
    }

    #[test]
    fn centroid_of_a_sine_is_its_frequency() {
        let c = centroid_hz(&sine(1000.0, 0.5, 0.3), SR, 0.0, 0.5).unwrap();
        assert!((c - 1000.0).abs() < 30.0, "{c}");
        let bright = centroid_hz(&saw(220.0, 0.5), SR, 0.0, 0.5).unwrap();
        assert!(bright > 1000.0, "{bright}");
    }

    /// The ranges the region labels use are the unmapped bytes `sysex::byte_class` names, in
    /// every panel. Seen failing with 4 to 15 cut to 4 alone ("block 0 offset 5: Some(Unmapped)").
    #[test]
    fn unmapped_panel_ranges_are_the_byte_classes_unmapped_bytes() {
        for block in 0..3 {
            let base = MIXER_BLOCK + block * PANEL_BLOCK;
            for o in 0..PANEL_BLOCK {
                let listed = UNMAPPED_PANEL_RANGES.iter().any(|(lo, hi)| (*lo..=*hi).contains(&o));
                let class = sysex::byte_class(base + o);
                assert_eq!(listed, class == Some(sysex::ByteClass::Unmapped), "block {block} offset {o}: {class:?}");
            }
        }
    }

    fn chord(parts: &[(f32, f32)], secs: f32) -> Vec<f32> {
        (0..(secs * SR as f32) as usize)
            .map(|i| {
                let t = i as f32 / SR as f32;
                parts.iter().map(|(hz, amp)| (1..=8).map(|k| amp / k as f32 * (std::f32::consts::TAU * hz * k as f32 * t).sin()).sum::<f32>()).sum()
            })
            .collect()
    }

    /// Three voices a semitone and more apart are each read at their own pitch, and a 3 cent
    /// shift of one moves only that one. Seen failing with the search widened to a semitone: the
    /// lowest voice read as its neighbour ("110 Hz read 103.01 c").
    #[test]
    fn chord_pitch_reads_each_voice_alone() {
        let (a, b, c) = (110.0f32, 110.0 * 2f32.powf(1.0 / 12.0), 110.0 * 2f32.powf(11.0 / 12.0));
        let x = chord(&[(a, 0.1), (b * 2f32.powf(3.0 / 1200.0), 0.2), (c, 0.1)], 0.6);
        for (hz, want) in [(a, 0.0), (b, 3.0), (c, 0.0)] {
            let got = (chord_pitch(&x, SR, 0.05, 0.55, hz, CHORD_SEARCH_CENTS).unwrap() - hz_to_midi(hz)) * 100.0;
            assert!((got - want).abs() < 0.5, "{hz} Hz read {got:.2} c, want {want}");
        }
    }

    /// The chord the synth played on 2026-12-12 (archaeology-1797106008382): LEFT 96.44 Hz and
    /// CENTER 101.56 Hz, 5 Hz apart and each about 30 cents under where the probe looked (98.0
    /// and 103.83), CENTER 1.2 dB louder. LEFT's window then ends on CENTER's skirt; that edge bin
    /// is not a peak, so LEFT reads its own pitch or nothing, never CENTER's. Seen failing with
    /// the highest bin taken wherever it sat ("LEFT read +56.6 c": CENTER's pitch).
    #[test]
    fn a_window_edge_on_a_neighbours_skirt_is_not_a_pitch() {
        let (l, c) = (96.44f32, 101.56f32);
        let x = chord(&[(l, 0.087), (c, 0.1), (181.5, 0.1)], 0.6);
        let want = 98.0f32;
        if let Some(got) = chord_pitch(&x, SR, 0.05, 0.55, want, CHORD_SEARCH_CENTS) {
            let got_c = (got - hz_to_midi(want)) * 100.0;
            let own_c = (hz_to_midi(l) - hz_to_midi(want)) * 100.0;
            assert!((got_c - own_c).abs() < 3.0, "LEFT read {got_c:+.1} c, its own pitch is {own_c:+.1} c");
        }
    }

    /// `harmonic_levels_db_many` reads, from its one spectrum, what `harmonic_levels_db`
    /// reads from one spectrum per pitch, bit for bit: for pitches on and between the chord's
    /// voices, harmonics past the Nyquist guard, a pitch of 0 and a span too short to read.
    /// Seen failing with the shared spectrum zero-padded 8 times instead of 4: 110 Hz's second
    /// harmonic read -26.005 dB against -26.011.
    #[test]
    fn many_pitches_read_from_one_spectrum_what_each_reads_from_its_own() {
        let x = chord(&[(110.0, 0.1), (146.8, 0.2), (196.0, 0.1)], 0.3);
        let f0s = [110.0, 111.3, 146.8, 196.0, 0.0, -5.0, 9_000.0, 55.0];
        for (a, b) in [(0.05, 0.25), (0.05, 0.06)] {
            let many = harmonic_levels_db_many(&x, SR, a, b, &f0s, 4);
            assert_eq!(many.len(), f0s.len());
            for (f0, got) in f0s.iter().zip(&many) {
                let want = harmonic_levels_db(&x, SR, a, b, *f0, 4);
                let bits = |v: &[Option<f32>]| v.iter().map(|l| l.map(f32::to_bits)).collect::<Vec<_>>();
                assert_eq!(bits(got), bits(&want), "{f0} Hz over {a} to {b} s: {got:?} against {want:?}");
            }
        }
    }

    /// Harmonic levels read a sine's amplitude in dBFS, attack and release times read a ramp, and
    /// the level track sees a 6 Hz tremolo that a steady tone lacks. Seen failing with the
    /// release threshold at 50% ("t20 22.499979" against the 40 ms ramp's 32).
    #[test]
    fn levels_envelope_times_and_tracks_read_synthetic_signals() {
        let x = chord(&[(200.0, 0.4)], 0.5);
        let h = harmonic_levels_db(&x, SR, 0.0, 0.5, 200.0, 3);
        assert!((h[0].unwrap() - 20.0 * 0.4f32.log10()).abs() < 0.5, "{h:?}");
        assert!((h[1].unwrap() - 20.0 * 0.2f32.log10()).abs() < 0.5, "{h:?}");
        assert!((rms_db(&sine(200.0, 0.5, 1.0), SR, 0.0, 0.5).unwrap() + 3.01).abs() < 0.1);

        // 100 ms linear attack from 0.2 s, held, then a 40 ms linear release from 0.8 s.
        let env = |t: f32| if t < 0.2 { 0.0 } else if t < 0.3 { (t - 0.2) / 0.1 } else if t < 0.8 { 1.0 } else { (1.0 - (t - 0.8) / 0.04).max(0.0) };
        let y: Vec<f32> = (0..SR as usize).map(|i| { let t = i as f32 / SR as f32; 0.3 * env(t) * (std::f32::consts::TAU * 220.0 * t).sin() }).collect();
        let a = attack_t90_ms(&y, SR, 0.2, 0.5).unwrap();
        assert!((a - 90.0).abs() < 6.0, "t90 {a}");
        let r = release_t20_ms(&y, SR, 0.8, 0.2).unwrap();
        assert!((r - 32.0).abs() < 6.0, "t20 {r}");
        assert!(attack_t90_ms(&vec![0.0; SR as usize], SR, 0.2, 0.5).is_none(), "silence has no attack");

        let steady = track_std(&sine(440.0, 0.6, 0.3), SR, 0.05, 0.55).unwrap();
        let trem: Vec<f32> = sine(440.0, 0.6, 0.3).iter().enumerate().map(|(i, v)| v * (1.0 + 0.3 * (std::f32::consts::TAU * 6.0 * i as f32 / SR as f32).sin())).collect();
        let moving = track_std(&trem, SR, 0.05, 0.55).unwrap();
        assert!(steady.0 < 0.1 && moving.0 > 1.0, "steady {steady:?} tremolo {moving:?}");
    }

    #[test]
    fn step_verdict_tells_a_trend_from_noise() {
        let lsb: Vec<f32> = (0..16).map(|i| (i * 8) as f32).collect();
        let rising: Vec<f32> = lsb.iter().map(|l| (l / 16.0).floor() * 1.4).collect();
        let v = step_verdict(&lsb, &rising, 0.3, 0.5).unwrap();
        assert!(v.changes && v.correlation > 0.9, "{v:?}");
        let flat: Vec<f32> = (0..16).map(|i| if i % 2 == 0 { 0.2 } else { -0.2 }).collect();
        let v = step_verdict(&lsb, &flat, 0.3, 0.5).unwrap();
        assert!(!v.changes, "{v:?}");
        assert!(step_verdict(&[0.0], &[1.0], 0.1, 0.1).is_none());
    }
}
