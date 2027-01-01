//! Pitch and level paths of gestures (sweeps, steps, blips, swoops), read every 5 ms the same
//! way from a reference span and from a take, then compared from aligned onsets.
//!
//! The held-note analysis wants at least 0.3 s within 60 cents of one note; a gesture has
//! neither. This tracker follows f0 frame by frame with the normalized square difference
//! function (McLeod's NSDF) over a window just long enough for two periods of the lowest pitch
//! searched, so a 100 ms blip or a two-octave sweep reads as a path, not as a wrong note.
//!
//! The level is also read per band (`LEVEL_BANDS_HZ`) when a path is tracked with
//! `PitchTracker::track_with_level_bands`: the full-band level cannot tell a take that fills the
//! reference's quiet stretches with low thumps from one that fills them, as the reference does,
//! with mid-band reverb (the recorded blip takes of 2026-12-14).

use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use serde::Serialize;

use crate::analysis::{hz_to_midi, midi_to_hz};

/// Path step, seconds.
pub const PATH_HOP_S: f32 = 0.005;
/// Shortest pitch window, seconds; widened to two periods of the lowest pitch searched.
const MIN_WINDOW_S: f32 = 0.012;
/// Level window, seconds, centred on each frame.
const LEVEL_WINDOW_S: f32 = 0.01;
/// NSDF peak needed to call a frame voiced.
const CLARITY: f32 = 0.6;
/// The first NSDF peak within this ratio of the highest one is the period (avoids octave-down picks).
const KEY_MAX_RATIO: f32 = 0.9;
/// Frames more than this many dB under a path's loudest frame are not part of the gesture.
pub const GATE_DB: f32 = -30.0;
/// Levels are floored here, relative to each path's loudest frame, before they are compared.
const LEVEL_CLAMP_DB: f32 = -50.0;
/// Bands the level is also read in.
pub const LEVEL_BANDS: usize = 2;
/// Their edges, Hz, both included: low (mixer-step thumps, hum) and mid (where a voice, a
/// whistle or a blip and its reverb sit). The upper edge is clipped to Nyquist.
pub const LEVEL_BANDS_HZ: [(f32, f32); LEVEL_BANDS] = [(20.0, 200.0), (400.0, 8_000.0)];
/// The band filter is a brick wall applied by FFT in blocks; each block reads this much audio
/// either side of the part it keeps, seconds. One FFT over the whole span would hold its
/// spectrum in memory, and a session replay scores up to 300 s. The blocks lose only the brick
/// wall's ringing from audio further away than this: on a 5 s test pair the band figures
/// compare_paths reports matched one FFT's (the test
/// `band_levels_read_each_band_alone_and_match_one_fft_over_the_whole_take`), and on four
/// blip takes of 2026-12-14 they were within 0.07 dB of band_level.py's
/// (one FFT per file). Where a band holds little sound the ringing sets its floor and the figure
/// moves with the filter's edges: another take's low band read 9.05 dB with band_level.py's FFT,
/// which wraps the file's end onto its start, 9.83 with the file zero-padded to twice its length,
/// and 10.2 here.
const BAND_MARGIN_S: f32 = 1.0;
/// A pitch step is a jump of at least this many semitones within 15 ms ...
const STEP_SEMITONES: f32 = 1.0;
/// ... with the path moving less than this over 10 ms either side of it (a sweep is not a step).
const FLAT_SEMITONES: f32 = 0.3;
/// Pitch band searched when none is given, Hz, before it is narrowed around the reference's path.
pub const DEFAULT_BAND_HZ: (f32, f32) = (50.0, 2500.0);
/// The narrowed band runs this many semitones past the reference's 5th and 95th percentile pitch.
const BAND_PAD_SEMITONES: f32 = 7.0;
/// Rows in the returned path table, at most.
const MAX_PATH_ROWS: usize = 250;
/// An onset starts a sound that lasts: of the frames from it, this many (40 ms) ...
const SUSTAIN_FRAMES: usize = 8;
/// ... at least this many are inside the gate and voiced. A click or a 50 ms thump under the
/// pitch band is not a start.
const SUSTAIN_VOICED: usize = 6;
/// Unvoiced frames inside the gate just before a sustained start (the tracker's window filling)
/// still belong to it, up to this many.
const LEAD_FRAMES: usize = 3;
/// A sound already playing at the span's first frame that falls out of the gate before the
/// loudest frame, and stays this many dB under it, is the tail of an earlier sound.
const LEFTOVER_DB: f32 = 12.0;

fn db(x: f32) -> f32 {
    20.0 * x.max(1e-12).log10()
}

fn r2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

fn r1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

fn r3(x: f32) -> f32 {
    (x * 1000.0).round() / 1000.0
}

/// One 5 ms step of a path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathFrame {
    /// Seconds into the recording.
    pub t_s: f32,
    /// Pitch as a fractional MIDI note, or None where no clear period was found.
    pub midi: Option<f32>,
    /// 10 ms RMS around the frame, dBFS.
    pub level_dbfs: f32,
    /// The same 10 ms RMS of the audio band-limited to each of `LEVEL_BANDS_HZ`, dBFS. Read by
    /// `PitchTracker::track_with_level_bands`; None from `PitchTracker::track`.
    pub band_dbfs: Option<[f32; LEVEL_BANDS]>,
}

pub struct PitchTracker {
    sr: f32,
    win: usize,
    level_win: usize,
    fft_len: usize,
    fwd: Arc<dyn Fft<f32>>,
    inv: Arc<dyn Fft<f32>>,
    min_lag: usize,
    max_lag: usize,
    band: (f32, f32),
}

impl PitchTracker {
    /// Track pitches between `min_hz` and `max_hz`. The band is clamped to 20 Hz up to a quarter
    /// of the sample rate.
    pub fn new(sample_rate: u32, min_hz: f32, max_hz: f32) -> Self {
        let sr = sample_rate as f32;
        let lo = min_hz.clamp(20.0, sr / 8.0);
        let hi = max_hz.clamp(lo * 1.06, sr / 4.0);
        let win = ((MIN_WINDOW_S * sr).max(2.0 * sr / lo).ceil() as usize).max(16);
        let fft_len = (2 * win).next_power_of_two();
        let mut planner = FftPlanner::new();
        Self {
            sr,
            win,
            level_win: ((LEVEL_WINDOW_S * sr) as usize).max(1),
            fft_len,
            fwd: planner.plan_fft_forward(fft_len),
            inv: planner.plan_fft_inverse(fft_len),
            min_lag: ((sr / hi).floor() as usize).max(2),
            max_lag: ((sr / lo).ceil() as usize).min(win - 2),
            band: (lo, hi),
        }
    }

    /// The band actually searched, Hz.
    pub fn band_hz(&self) -> (f32, f32) {
        self.band
    }

    /// Samples in one pitch window, centred on its frame.
    pub fn window_samples(&self) -> usize {
        self.win
    }

    /// f0 of one window, Hz. A live odd window may omit its final padding
    /// zero from the slice. Include it in both the mean and the centred data.
    fn f0(&self, seg: &[f32]) -> Option<f32> {
        let n = self.win;
        debug_assert!(seg.len() == n || seg.len() + 1 == n);
        let mean = seg.iter().sum::<f32>() / n as f32;
        let mut x = Vec::with_capacity(n);
        x.extend(seg.iter().map(|v| v - mean));
        x.resize(n, 0.0 - mean);
        let energy: f32 = x.iter().map(|v| v * v).sum();
        if energy < 1e-12 {
            return None;
        }
        let mut buf = Vec::with_capacity(self.fft_len);
        buf.extend(x.iter().map(|&v| Complex::new(v, 0.0)));
        buf.resize(self.fft_len, Complex::new(0.0, 0.0));
        self.fwd.process(&mut buf);
        for c in &mut buf {
            *c = Complex::new(c.norm_sqr(), 0.0);
        }
        self.inv.process(&mut buf);
        let scale = 1.0 / self.fft_len as f32;
        let top = (self.max_lag + 1).min(n - 1);
        // NSDF: n(tau) = 2 r(tau) / m(tau), m(tau) = sum of x[j]^2 + x[j + tau]^2 over the overlap.
        let mut nsdf = vec![0.0f32; top + 1];
        let mut m = 2.0 * energy;
        for (tau, slot) in nsdf.iter_mut().enumerate() {
            if tau > 0 {
                m -= x[tau - 1] * x[tau - 1] + x[n - tau] * x[n - tau];
            }
            *slot = if m > 1e-12 { 2.0 * buf[tau].re * scale / m } else { 0.0 };
        }
        // Key maxima: the highest point of each positive lobe after the first negative one.
        let mut keys: Vec<(usize, f32)> = Vec::new();
        let mut started = false;
        let mut lobe: Option<(usize, f32)> = None;
        for (tau, &v) in nsdf.iter().enumerate().take(top).skip(1) {
            if !started {
                started = v < 0.0;
                continue;
            }
            if v > 0.0 {
                if tau >= self.min_lag && tau <= self.max_lag && lobe.is_none_or(|(_, b)| v > b) {
                    lobe = Some((tau, v));
                }
            } else if let Some(k) = lobe.take() {
                keys.push(k);
            }
        }
        keys.extend(lobe);
        let highest = keys.iter().map(|k| k.1).fold(0.0, f32::max);
        let &(tau, v) = keys.iter().find(|k| k.1 >= KEY_MAX_RATIO * highest)?;
        if v < CLARITY {
            return None;
        }
        let (a, b, c) = (nsdf[tau - 1], nsdf[tau], nsdf[tau + 1]);
        let den = a - 2.0 * b + c;
        let d = if den.abs() > 1e-12 { (0.5 * (a - c) / den).clamp(-0.5, 0.5) } else { 0.0 };
        Some(self.sr / (tau as f32 + d))
    }

    /// Same pitch as a single frame of `track`, without allocating a path,
    /// copying a complete input window or measuring the level a second time.
    /// Keep the rounded centre. An odd window can need one trailing zero.
    pub(crate) fn midi_at(&self, x: &[f32], t: f32) -> Option<f32> {
        let centre = (t * self.sr).round() as isize;
        if let Ok(start) = usize::try_from(centre - (self.win / 2) as isize)
            && let Some(tail) = x.get(start..)
            && tail.len() >= self.win - 1
        {
            return self.f0(&tail[..self.win.min(tail.len())]).map(hz_to_midi);
        }
        self.track(x, t, t).first().and_then(|p| p.midi)
    }

    /// Frames every 5 ms from `from_s` to `to_s`, each window centred on its frame time.
    pub fn track(&self, x: &[f32], from_s: f32, to_s: f32) -> Vec<PathFrame> {
        let window = |centre: isize, len: usize| -> Vec<f32> {
            let start = centre - len as isize / 2;
            (0..len).map(|i| usize::try_from(start + i as isize).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0)).collect()
        };
        let steps = ((to_s - from_s) / PATH_HOP_S).floor().max(0.0) as usize;
        (0..=steps)
            .map(|i| {
                let t_s = from_s + i as f32 * PATH_HOP_S;
                let c = (t_s * self.sr).round() as isize;
                let lv = window(c, self.level_win);
                let rms = (lv.iter().map(|v| v * v).sum::<f32>() / lv.len() as f32).sqrt();
                let midi = self.f0(&window(c, self.win)).map(hz_to_midi);
                PathFrame { t_s, midi, level_dbfs: db(rms), band_dbfs: None }
            })
            .collect()
    }

    /// `track`, with each frame's level also read in `LEVEL_BANDS_HZ` (`PathFrame::band_dbfs`):
    /// the same 10 ms window on the audio band-limited by `band_square_sums`. Only the gesture
    /// comparison asks for it; the voice readers call `track`, which does no filtering.
    pub fn track_with_level_bands(&self, x: &[f32], from_s: f32, to_s: f32) -> Vec<PathFrame> {
        let mut frames = self.track(x, from_s, to_s);
        let w = self.level_win;
        // Each frame's level window as `track` places it: its first sample in `x`.
        let starts: Vec<isize> = frames.iter().map(|f| (f.t_s * self.sr).round() as isize - w as isize / 2).collect();
        for (f, sums) in frames.iter_mut().zip(band_square_sums(x, self.sr, &starts, w)) {
            f.band_dbfs = Some(sums.map(|s| db((s / w as f64).sqrt() as f32)));
        }
        frames
    }
}

/// Per window (`starts`, ascending, each `w` samples), the sum of squares of `x` band-limited to
/// each of `LEVEL_BANDS_HZ`; samples outside `x` read as zero, as in `track`. The filter is a
/// brick wall (every FFT bin outside the band zeroed), the way band_level.py read the blip takes,
/// applied to blocks of the audio the windows cover; each block's FFT also reads `BAND_MARGIN_S`
/// either side of the part it keeps.
fn band_square_sums(x: &[f32], sr: f32, starts: &[isize], w: usize) -> Vec<[f64; LEVEL_BANDS]> {
    let mut sums = vec![[0.0f64; LEVEL_BANDS]; starts.len()];
    let (Some(&a), Some(&last)) = (starts.first(), starts.last()) else { return sums };
    let end = last + w as isize;
    let margin = (BAND_MARGIN_S * sr).ceil() as usize;
    let fft_len = (4 * margin).next_power_of_two();
    let keep = fft_len - 2 * margin;
    let bin_hz = sr / fft_len as f32;
    let passes = |bin: usize, (lo, hi): (f32, f32)| {
        let f = bin.min(fft_len - bin) as f32 * bin_hz;
        f >= lo && f <= hi.min(sr / 2.0)
    };
    let mut planner = FftPlanner::new();
    let (fwd, inv) = (planner.plan_fft_forward(fft_len), planner.plan_fft_inverse(fft_len));
    let sample = |i: isize| usize::try_from(i).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0);
    let scale = 1.0 / fft_len as f32;
    let mut spectrum = vec![Complex::new(0.0f32, 0.0); fft_len];
    let mut y = spectrum.clone();
    // The first window not yet wholly read.
    let mut first = 0;
    let mut s = a;
    while s < end {
        let e = (s + keep as isize).min(end);
        let origin = s - margin as isize;
        for (j, c) in spectrum.iter_mut().enumerate() {
            *c = Complex::new(sample(origin + j as isize), 0.0);
        }
        fwd.process(&mut spectrum);
        for (k, &band) in LEVEL_BANDS_HZ.iter().enumerate() {
            for (bin, (out, v)) in y.iter_mut().zip(&spectrum).enumerate() {
                *out = if passes(bin, band) { *v } else { Complex::new(0.0, 0.0) };
            }
            inv.process(&mut y);
            for (sum, &st) in sums.iter_mut().zip(starts).skip(first).take_while(|&(_, &st)| st < e) {
                let (lo, hi) = (st.max(s), (st + w as isize).min(e));
                sum[k] += (lo..hi).map(|t| f64::from(y[(t - origin) as usize].re * scale).powi(2)).sum::<f64>();
            }
        }
        while first < starts.len() && starts[first] + w as isize <= e {
            first += 1;
        }
        s = e;
    }
    sums
}

/// A tracked span with its loudest level and its onset.
#[derive(Debug, Clone, PartialEq)]
pub struct GesturePath {
    pub frames: Vec<PathFrame>,
    pub peak_dbfs: f32,
    /// Where the gesture starts: see [`onset_of`].
    pub onset: Option<usize>,
}

/// The first frame of a sustained start. A frame inside the gate (30 dB under the loudest frame)
/// counts as voiced when it has a pitch. The start is the first voiced frame with at least
/// `SUSTAIN_VOICED` of the `SUSTAIN_FRAMES` frames from it voiced, moved back over the gated
/// frames that lead straight into it (voiced ones, and up to `LEAD_FRAMES` unvoiced). A sound
/// that already plays at frame 0, leaves the gate before the loudest frame and never comes within
/// `LEFTOVER_DB` of it is a leftover tail, and the search starts after it. So a click or a
/// low thump inside the gate is not taken for the start, and neither is a release tail at the
/// head of a take. With no voiced start (an unpitched gesture), the first frame of 40 ms mostly
/// inside the gate; failing that, the first frame inside the gate.
fn onset_of(frames: &[PathFrame], peak_dbfs: f32) -> Option<usize> {
    if peak_dbfs <= -150.0 {
        return None;
    }
    let gate = peak_dbfs + GATE_DB;
    let in_gate = |i: usize| frames[i].level_dbfs >= gate;
    let voiced = |i: usize| in_gate(i) && frames[i].midi.is_some();
    let n = frames.len();
    let loudest = frames.iter().position(|f| f.level_dbfs >= peak_dbfs).unwrap_or(0);
    let mut from = 0;
    if n > 0 && in_gate(0) {
        let end = (0..n).find(|&i| !in_gate(i)).unwrap_or(n);
        let top = frames[..end].iter().map(|f| f.level_dbfs).fold(f32::MIN, f32::max);
        if end <= loudest && top < peak_dbfs - LEFTOVER_DB {
            from = end;
        }
    }
    let held = |i: usize, ok: &dyn Fn(usize) -> bool| (i..(i + SUSTAIN_FRAMES).min(n)).filter(|&k| ok(k)).count() >= SUSTAIN_VOICED;
    if let Some(j) = (from..n).find(|&i| voiced(i) && held(i, &voiced)) {
        let (mut on, mut first_voiced) = (j, j);
        while on > from && in_gate(on - 1) && (voiced(on - 1) || first_voiced - (on - 1) <= LEAD_FRAMES) {
            on -= 1;
            if voiced(on) {
                first_voiced = on;
            }
        }
        return Some(on);
    }
    (from..n).find(|&i| in_gate(i) && held(i, &in_gate)).or_else(|| (from..n).find(|&i| in_gate(i))).or_else(|| (0..n).find(|&i| in_gate(i)))
}

impl GesturePath {
    pub fn new(frames: Vec<PathFrame>) -> Self {
        let peak_dbfs = frames.iter().map(|f| f.level_dbfs).fold(f32::MIN, f32::max);
        let onset = onset_of(&frames, peak_dbfs);
        Self { frames, peak_dbfs, onset }
    }

    /// The pitch of frame `i` when it is voiced and inside the gate.
    fn pitch(&self, i: usize) -> Option<f32> {
        self.frames.get(i).filter(|f| f.level_dbfs >= self.peak_dbfs + GATE_DB).and_then(|f| f.midi)
    }

    /// From the onset to the last frame inside the gate, ms.
    fn duration_ms(&self) -> f32 {
        let Some(on) = self.onset else { return 0.0 };
        let last = self.frames.iter().rposition(|f| f.level_dbfs >= self.peak_dbfs + GATE_DB).unwrap_or(on);
        (last.saturating_sub(on)) as f32 * PATH_HOP_S * 1000.0
    }
}

/// A pitch band around the path's own pitches: the 5th to 95th percentile, padded by a fifth
/// each way. None when fewer than five frames are voiced.
pub fn band_around(path: &GesturePath) -> Option<(f32, f32)> {
    let mut p: Vec<f32> = (0..path.frames.len()).filter_map(|i| path.pitch(i)).collect();
    if p.len() < 5 {
        return None;
    }
    p.sort_by(f32::total_cmp);
    let at = |q: f32| p[((p.len() - 1) as f32 * q).round() as usize];
    Some((midi_to_hz(at(0.05) - BAND_PAD_SEMITONES), midi_to_hz(at(0.95) + BAND_PAD_SEMITONES)))
}

/// Times of pitch steps, ms after `onset`, over `n` frames. The frames that straddle a step are
/// often unvoiced (the window holds both pitches), so the walk is over voiced frames: a step is a
/// change of at least `STEP_SEMITONES` within 20 ms, flat for 10 ms before and after.
fn steps(path: &GesturePath, onset: usize, n: usize) -> Vec<f32> {
    let v: Vec<(usize, f32)> = (0..n).filter_map(|i| path.pitch(onset + i).map(|p| (i, p))).collect();
    let flat = |a: usize, b: usize| a != b && v[a].0.abs_diff(v[b].0) <= 2 && (v[a].1 - v[b].1).abs() < FLAT_SEMITONES;
    let mut out = Vec::new();
    let mut j = 1;
    while j + 1 < v.len() {
        let jump = (j + 1..v.len())
            .take_while(|&k| v[k].0 - v[j].0 <= 4)
            .find(|&k| (v[k].1 - v[j].1).abs() >= STEP_SEMITONES);
        let Some(k) = jump else {
            j += 1;
            continue;
        };
        if flat(j - 1, j) && k + 1 < v.len() && flat(k, k + 1) {
            let mid = 0.5 * (v[j].1 + v[k].1);
            let cross = (j..k)
                .find(|&a| (v[a].1 - mid).signum() != (v[a + 1].1 - mid).signum())
                .map(|a| {
                    let ((ia, pa), (ib, pb)) = (v[a], v[a + 1]);
                    ia as f32 + (mid - pa) / (pb - pa) * (ib - ia) as f32
                })
                .unwrap_or(v[k].0 as f32);
            out.push(r1(cross * PATH_HOP_S * 1000.0));
            j = k + 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Every few frames of the compared span, for reading the shape by eye.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PathTable {
    pub every_ms: f32,
    /// Time after the aligned onsets, ms.
    pub t_ms: Vec<f32>,
    pub reference_midi: Vec<Option<f32>>,
    pub take_midi: Vec<Option<f32>>,
    /// Level relative to the path's loudest frame, dB.
    pub reference_db: Vec<f32>,
    pub take_db: Vec<f32>,
}

/// Take minus reference along a gesture, from aligned onsets.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GestureComparison {
    /// Onset of the gesture in the reference WAV, seconds.
    pub reference_onset_s: f32,
    /// Onset in the take, seconds into the recording.
    pub take_onset_s: f32,
    /// Length compared from the aligned onsets, seconds.
    pub compared_s: f32,
    pub hop_ms: f32,
    /// Pitch band searched on both sides, Hz.
    pub pitch_band_hz: [f32; 2],
    /// Loudest 10 ms of each side, dBFS. The take's is the take level.
    pub reference_peak_dbfs: f32,
    pub take_peak_dbfs: f32,
    /// Frames voiced on both sides (each within 30 dB of its own loudest frame).
    pub voiced_frames: usize,
    /// Frames voiced on one side only, percent of the frames voiced on either.
    pub voicing_mismatch_pct: Option<f32>,
    /// RMS of take minus reference pitch over the frames voiced on both sides, semitones.
    pub pitch_rms_semitones: Option<f32>,
    /// Mean of take minus reference pitch, semitones: a constant tuning offset, not a shape error.
    pub pitch_mean_diff_semitones: Option<f32>,
    /// Frames voiced on both sides with the pitches within half a semitone, percent.
    pub within_half_semitone_pct: Option<f32>,
    /// RMS level difference over every compared frame, dB; each side relative to its own loudest
    /// frame and floored at -50 dB.
    pub level_rms_db: Option<f32>,
    /// The bands `band_level_rms_db` reads, Hz: low and mid. The upper edge is clipped to each
    /// side's Nyquist.
    pub level_bands_hz: [[f32; 2]; LEVEL_BANDS],
    /// Per band, `level_rms_db` read on the audio band-limited to it, dB: the same frames, onsets
    /// and 10 ms windows, each side still relative to its own loudest full-band frame and floored
    /// at -50 dB. A take that fills the reference's quiet stretches with sound in another band
    /// (low thumps where the reference holds mid-band reverb) can score well on `level_rms_db`
    /// and scores badly here. None when a side was tracked without band levels.
    pub band_level_rms_db: [Option<f32>; LEVEL_BANDS],
    /// From the onset until the level stays more than 30 dB under the loudest frame, ms.
    pub reference_duration_ms: f32,
    pub take_duration_ms: f32,
    /// Pitch steps (a jump of a semitone or more between flat stretches), ms after the onset.
    pub reference_steps_ms: Vec<f32>,
    pub take_steps_ms: Vec<f32>,
    /// Take minus reference for each pair of steps in order, ms.
    pub step_timing_diff_ms: Vec<f32>,
    pub path: PathTable,
}

/// Compare `take` to `reference` from their onsets, over the reference's length after its onset.
pub fn compare_paths(reference: &GesturePath, take: &GesturePath, band: (f32, f32)) -> Result<GestureComparison, String> {
    let ro = reference.onset.ok_or("no onset in the reference span: it is silent")?;
    let to = take.onset.ok_or("no onset in the take: nothing sounded")?;
    let n = (reference.frames.len() - ro).min(take.frames.len() - to);
    if n < 2 {
        return Err("less than 10 ms to compare after the onsets".into());
    }
    let (mut diffs, mut one_side, mut level_sq) = (Vec::new(), 0usize, 0.0f32);
    // Band levels relative to the side's full-band loudest frame, floored as the full band is.
    let bands_at = |p: &GesturePath, i: usize| p.frames[i].band_dbfs.map(|b| b.map(|v| (v - p.peak_dbfs).max(LEVEL_CLAMP_DB)));
    let mut band_sq = Some([0.0f32; LEVEL_BANDS]);
    for i in 0..n {
        match (reference.pitch(ro + i), take.pitch(to + i)) {
            (Some(r), Some(s)) => diffs.push(s - r),
            (None, None) => {}
            _ => one_side += 1,
        }
        let lr = (reference.frames[ro + i].level_dbfs - reference.peak_dbfs).max(LEVEL_CLAMP_DB);
        let ls = (take.frames[to + i].level_dbfs - take.peak_dbfs).max(LEVEL_CLAMP_DB);
        level_sq += (ls - lr).powi(2);
        band_sq = match (band_sq, bands_at(reference, ro + i), bands_at(take, to + i)) {
            (Some(mut sq), Some(r), Some(s)) => {
                for k in 0..LEVEL_BANDS {
                    sq[k] += (s[k] - r[k]).powi(2);
                }
                Some(sq)
            }
            _ => None,
        };
    }
    let voiced = diffs.len();
    let any = (voiced > 0).then_some(voiced as f32);
    let (rs, ts) = (steps(reference, ro, n), steps(take, to, n));
    let stride = n.div_ceil(MAX_PATH_ROWS).max(4);
    let rows: Vec<usize> = (0..n).step_by(stride).collect();
    let rel = |p: &GesturePath, i: usize| r1((p.frames[i].level_dbfs - p.peak_dbfs).max(LEVEL_CLAMP_DB));
    Ok(GestureComparison {
        reference_onset_s: r3(reference.frames[ro].t_s),
        take_onset_s: r3(take.frames[to].t_s),
        compared_s: r2(n as f32 * PATH_HOP_S),
        hop_ms: PATH_HOP_S * 1000.0,
        pitch_band_hz: [r1(band.0), r1(band.1)],
        reference_peak_dbfs: r1(reference.peak_dbfs),
        take_peak_dbfs: r1(take.peak_dbfs),
        voiced_frames: voiced,
        voicing_mismatch_pct: (voiced + one_side > 0).then(|| r1(100.0 * one_side as f32 / (voiced + one_side) as f32)),
        pitch_rms_semitones: any.map(|v| r2((diffs.iter().map(|d| d * d).sum::<f32>() / v).sqrt())),
        pitch_mean_diff_semitones: any.map(|v| r2(diffs.iter().sum::<f32>() / v)),
        within_half_semitone_pct: any.map(|v| r1(100.0 * diffs.iter().filter(|d| d.abs() <= 0.5).count() as f32 / v)),
        level_rms_db: Some(r1((level_sq / n as f32).sqrt())),
        level_bands_hz: LEVEL_BANDS_HZ.map(|(lo, hi)| [lo, hi]),
        band_level_rms_db: band_sq.map_or([None; LEVEL_BANDS], |sq| sq.map(|v| Some(r1((v / n as f32).sqrt())))),
        reference_duration_ms: reference.duration_ms(),
        take_duration_ms: take.duration_ms(),
        step_timing_diff_ms: rs.iter().zip(&ts).map(|(r, s)| r1(s - r)).collect(),
        reference_steps_ms: rs,
        take_steps_ms: ts,
        path: PathTable {
            every_ms: stride as f32 * PATH_HOP_S * 1000.0,
            t_ms: rows.iter().map(|&i| r1(i as f32 * PATH_HOP_S * 1000.0)).collect(),
            reference_midi: rows.iter().map(|&i| reference.pitch(ro + i).map(r2)).collect(),
            take_midi: rows.iter().map(|&i| take.pitch(to + i).map(r2)).collect(),
            reference_db: rows.iter().map(|&i| rel(reference, ro + i)).collect(),
            take_db: rows.iter().map(|&i| rel(take, to + i)).collect(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    const SR: u32 = 48_000;

    #[test]
    fn live_pitch_matches_the_full_path_at_odd_even_and_padded_windows() {
        let mut parities = [false; 2];
        for sr in [16_000, 22_050, 44_100, 48_000, 96_000, 192_000] {
            let tracker = PitchTracker::new(sr, 65.0, 1100.0);
            let win = tracker.window_samples();
            parities[win % 2] = true;
            let x: Vec<_> = (0..win * 3).map(|i| {
                let t = i as f32 / sr as f32;
                (t * (1360.0 + t * 3700.0)).sin()
            }).collect();
            let mut voiced = 0;
            for c in [0, win / 2, win + 1, x.len() - win / 2, x.len()] {
                let t = c as f32 / sr as f32;
                let expected = tracker.track(&x, t, t)[0].midi;
                voiced += usize::from(expected.is_some());
                assert_eq!(tracker.midi_at(&x, t), expected, "rate {sr}, centre {c}");
            }
            assert!(voiced >= 2);
            assert!(tracker.midi_at(&vec![0.; win], 0.0).is_none());
        }
        assert_eq!(parities, [true, true]);
    }

    /// A tone whose pitch (MIDI) and amplitude follow `midi(t)` and `amp(t)` from `start` s;
    /// silence before. `parts`: (harmonic number, amplitude).
    fn gesture(midi: impl Fn(f32) -> f32, amp: impl Fn(f32) -> f32, parts: &[(f32, f32)], start: f32, len: f32, sr: u32) -> Vec<f32> {
        let mut phase = 0.0f64;
        (0..(len * sr as f32) as usize)
            .map(|i| {
                let t = i as f32 / sr as f32;
                if t < start {
                    return 0.0;
                }
                let tt = t - start;
                phase += 2.0 * PI * f64::from(midi_to_hz(midi(tt))) / f64::from(sr);
                let s: f32 = parts.iter().map(|(k, a)| a * (phase * f64::from(*k)).sin() as f32).sum();
                0.3 * amp(tt) * s
            })
            .collect()
    }

    fn path(x: &[f32], sr: u32, band: (f32, f32), from: f32, to: f32) -> GesturePath {
        GesturePath::new(PitchTracker::new(sr, band.0, band.1).track(x, from, to))
    }

    fn on(t: f32) -> f32 {
        if t < 0.0 { 0.0 } else { 1.0 }
    }

    #[test]
    fn steady_tones_read_within_a_few_cents_at_48k_and_192k() {
        for (sr, midi) in [(48_000, 69.0), (48_000, 45.0), (192_000, 57.0), (48_000, 84.0)] {
            let x = gesture(|_| midi, on, &[(1.0, 1.0), (2.0, 0.5), (3.0, 0.3)], 0.0, 0.5, sr);
            let p = path(&x, sr, DEFAULT_BAND_HZ, 0.1, 0.4);
            for f in &p.frames {
                let m = f.midi.unwrap_or(0.0);
                assert!((m - midi).abs() < 0.05, "{sr} Hz, note {midi}: frame reads {m}");
            }
        }
    }

    #[test]
    fn a_strong_second_harmonic_is_not_taken_for_the_pitch() {
        let x = gesture(|_| 57.0, on, &[(1.0, 0.5), (2.0, 1.0)], 0.0, 0.5, SR);
        let p = path(&x, SR, DEFAULT_BAND_HZ, 0.1, 0.4);
        assert!(p.frames.iter().all(|f| (f.midi.unwrap() - 57.0).abs() < 0.05), "{:?}", p.frames[0]);
    }

    #[test]
    fn an_octave_sweep_and_a_short_blip_are_tracked_not_rejected() {
        // 880 to 440 Hz in 300 ms: 1200 cents, far past the held-note analysis's 60.
        let sweep = |t: f32| 81.0 - 12.0 * (t / 0.3).min(1.0);
        let x = gesture(sweep, on, &[(1.0, 1.0), (3.0, 0.2)], 0.1, 0.6, SR);
        let p = path(&x, SR, DEFAULT_BAND_HZ, 0.0, 0.5);
        let on_i = p.onset.unwrap();
        assert!((p.frames[on_i].t_s - 0.1).abs() <= 0.006, "onset {:?}", p.frames[on_i]);
        let mut worst = 0.0f32;
        for f in &p.frames[on_i + 3..on_i + 60] {
            worst = worst.max((f.midi.unwrap() - sweep(f.t_s - 0.1)).abs());
        }
        assert!(worst < 0.25, "sweep tracked within a quarter tone: worst {worst}");
        assert!(compare_paths(&p, &p, DEFAULT_BAND_HZ).unwrap().reference_steps_ms.is_empty(), "a sweep is not a step");
        // A fast arcade down sweep: 880 to 220 Hz in 100 ms, 1.2 semitones per frame, still no step.
        let fast = |t: f32| 81.0 - 24.0 * (t / 0.1).min(1.0);
        let x = gesture(fast, on, &[(1.0, 1.0)], 0.1, 0.4, SR);
        let p = path(&x, SR, (150.0, 1400.0), 0.05, 0.35);
        let c = compare_paths(&p, &p, (150.0, 1400.0)).unwrap();
        assert!(c.reference_steps_ms.is_empty(), "{:?}", c.reference_steps_ms);
        assert!(c.voiced_frames > 40, "{c:?}");

        // The menu blip: 60 ms of C6 then 90 ms of G6, 150 ms in all.
        let blip = |t: f32| if t < 0.06 { 84.0 } else { 91.0 };
        let env = |t: f32| if t < 0.15 { 1.0 } else { 0.0 };
        let x = gesture(blip, env, &[(1.0, 1.0), (2.0, 0.6), (3.0, 0.3)], 0.2, 0.6, SR);
        let p = path(&x, SR, (600.0, 2600.0), 0.15, 0.5);
        let c = compare_paths(&p, &p, (600.0, 2600.0)).unwrap();
        assert_eq!(c.reference_steps_ms.len(), 1, "{c:?}");
        assert!((c.reference_steps_ms[0] - 60.0).abs() <= 6.0, "{c:?}");
        assert!((c.reference_duration_ms - 150.0).abs() <= 15.0, "{c:?}");
        assert_eq!(c.pitch_rms_semitones, Some(0.0));
        assert_eq!(c.within_half_semitone_pct, Some(100.0));
    }

    #[test]
    fn onsets_are_aligned_and_pitch_level_and_step_errors_are_reported() {
        let blip = |step_s: f32, hi: f32| move |t: f32| if t < step_s { 84.0 } else { hi };
        let env = |t: f32| if t < 0.2 { 1.0 } else { 0.0 };
        let parts = [(1.0, 1.0), (2.0, 0.5)];
        let reference = gesture(blip(0.06, 91.0), env, &parts, 0.1, 0.5, SR);
        // The take starts 0.3 s later, steps 10 ms late and to a semitone sharp, and fades.
        let fade = |t: f32| if t < 0.2 { 1.0 - 2.5 * t } else { 0.0 };
        let take = gesture(blip(0.07, 92.0), fade, &parts, 0.4, 0.8, SR);
        let band = (600.0, 2600.0);
        let rp = path(&reference, SR, band, 0.05, 0.35);
        let tp = path(&take, SR, band, 0.3, 0.8);
        let c = compare_paths(&rp, &tp, band).unwrap();
        assert!((c.reference_onset_s - 0.1).abs() < 0.01 && (c.take_onset_s - 0.4).abs() < 0.01, "{c:?}");
        assert_eq!(c.take_steps_ms.len(), 1, "{c:?}");
        assert!((c.step_timing_diff_ms[0] - 10.0).abs() <= 6.0, "{c:?}");
        // The first 60 ms match; after the step the take is a semitone sharp, and in the 10 ms
        // between the two steps it is 7 semitones flat.
        let rms = c.pitch_rms_semitones.unwrap();
        assert!(rms > 0.7 && rms < 2.0, "{c:?}");
        assert!(c.within_half_semitone_pct.unwrap() < 40.0, "{c:?}");
        assert!(c.pitch_mean_diff_semitones.unwrap() > 0.3, "{c:?}");
        assert!(c.level_rms_db.unwrap() > 1.5, "the 6 dB fade shows as a level error: {c:?}");
        assert!(!c.path.t_ms.is_empty() && c.path.t_ms.len() == c.path.take_midi.len());
    }

    /// The 2026-12-10 replays: a preset-apply click 11 dB louder than the original's passed the
    /// 30 dB gate, and the score aligned the click with the original's first note. Here the
    /// original's click sits under the gate and the take's, 11 dB up, inside it; the click rings at
    /// 1 kHz, inside the pitch band, so a frame or two of it may read as voiced.
    #[test]
    fn a_click_inside_the_gate_does_not_move_the_onset() {
        let blip = |t: f32| if t < 0.06 { 84.0 } else { 91.0 };
        let env = |t: f32| if t < 0.2 { 1.0 } else { 0.0 };
        let clean = gesture(blip, env, &[(1.0, 1.0), (2.0, 0.5)], 0.3, 0.7, SR);
        let clicked = |amp: f32| -> Vec<f32> {
            let mut x = clean.clone();
            let (at, len) = ((0.1 * SR as f32) as usize, (0.004 * SR as f32) as usize);
            for i in 0..len {
                let w = (std::f32::consts::PI * i as f32 / len as f32).sin();
                x[at + i] += amp * w * (std::f32::consts::TAU * 1000.0 * i as f32 / SR as f32).sin();
            }
            x
        };
        let quiet = 0.02f32;
        let (reference, take) = (clicked(quiet), clicked(quiet * 10f32.powf(11.0 / 20.0)));
        let band = (600.0, 2600.0);
        let (rp, tp, cp) = (path(&reference, SR, band, 0.0, 0.65), path(&take, SR, band, 0.0, 0.65), path(&clean, SR, band, 0.0, 0.65));
        // The shapes this test is about: the original's click under the gate, the take's inside it.
        let click_db = |p: &GesturePath| p.frames.iter().filter(|f| f.t_s < 0.2).map(|f| f.level_dbfs).fold(f32::MIN, f32::max);
        assert!(click_db(&rp) < rp.peak_dbfs + GATE_DB, "{} against {}", click_db(&rp), rp.peak_dbfs);
        assert!(click_db(&tp) > tp.peak_dbfs + GATE_DB + 3.0, "{} against {}", click_db(&tp), tp.peak_dbfs);
        let with_click = compare_paths(&rp, &tp, band).unwrap();
        let without = compare_paths(&rp, &cp, band).unwrap();
        assert!((with_click.take_onset_s - 0.3).abs() < 0.01, "{with_click:?}");
        assert_eq!(with_click.take_onset_s, without.take_onset_s);
        assert_eq!(with_click.within_half_semitone_pct, Some(100.0), "{with_click:?}");
        assert_eq!(with_click.pitch_rms_semitones, without.pitch_rms_semitones);
        assert_eq!(with_click.level_rms_db, without.level_rms_db);
    }

    /// A sound already playing when the span starts, falling away before the gesture, is a tail;
    /// a sound already playing that the gesture grows from is the gesture.
    #[test]
    fn a_tail_at_the_head_of_a_span_is_skipped_and_a_held_start_is_not() {
        let note = |t: f32| if t < 0.15 { 57.0 } else { 59.0 };
        let env = |t: f32| if t < 0.3 { 1.0 } else { 0.0 };
        let mut x = gesture(note, env, &[(1.0, 1.0), (2.0, 0.5)], 0.4, 0.9, SR);
        // A release tail of B4 from 26 dB under the note, falling 20 dB in 0.6 s.
        let mut phase = 0.0f64;
        for (i, v) in x.iter_mut().enumerate().take((0.6 * SR as f32) as usize) {
            let t = i as f32 / SR as f32;
            phase += 2.0 * PI * f64::from(midi_to_hz(71.0)) / f64::from(SR);
            *v += 0.3 * 10f32.powf((-26.0 - 20.0 * t / 0.6) / 20.0) * phase.sin() as f32;
        }
        let p = path(&x, SR, (100.0, 1000.0), 0.01, 0.85);
        let tail = &p.frames[..10];
        assert!(tail.iter().all(|f| f.level_dbfs > p.peak_dbfs + GATE_DB && f.midi.is_some()), "the tail is in the gate and pitched: {tail:?}");
        assert!((p.frames[p.onset.unwrap()].t_s - 0.4).abs() < 0.01, "onset {:?}", p.frames[p.onset.unwrap()]);
        // A span that starts inside a held note keeps its first frame.
        let held = gesture(|_| 57.0, on, &[(1.0, 1.0)], 0.0, 0.5, SR);
        assert_eq!(path(&held, SR, (100.0, 1000.0), 0.1, 0.4).onset, Some(0));
    }

    #[test]
    fn the_band_is_narrowed_around_the_reference_path() {
        let sweep = |t: f32| 57.0 + 12.0 * (t / 0.4).min(1.0);
        let x = gesture(sweep, on, &[(1.0, 1.0)], 0.0, 0.5, SR);
        let (lo, hi) = band_around(&path(&x, SR, DEFAULT_BAND_HZ, 0.02, 0.45)).unwrap();
        assert!(lo < midi_to_hz(57.0) && lo > midi_to_hz(57.0 - 8.0), "{lo}");
        assert!(hi > midi_to_hz(69.0) && hi < midi_to_hz(69.0 + 8.0), "{hi}");
        assert!(band_around(&path(&vec![0.0; SR as usize], SR, DEFAULT_BAND_HZ, 0.0, 0.5)).is_none());
    }

    /// Four 100 ms blips (C6 up to D#6) 100 ms apart from 0.1 s, and in each gap a sine of `gap_hz`
    /// 24 dB under them: the recorded blip takes' shape, where the clip's gaps hold mid-band reverb and a
    /// take's gaps held mixer-step thumps under 200 Hz.
    fn blips_with_gaps(gap_hz: f32, sr: u32) -> Vec<f32> {
        let gap_amp = 10f32.powf(-24.0 / 20.0);
        (0..(1.0 * sr as f32) as usize)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let k = ((t - 0.1) / 0.2).floor();
                if !(0.0..4.0).contains(&k) {
                    return 0.0;
                }
                let in_blip = t - 0.1 - 0.2 * k < 0.1;
                let (hz, amp) = if in_blip { (midi_to_hz(84.0 + k), 1.0) } else { (gap_hz, gap_amp) };
                0.3 * amp * (std::f32::consts::TAU * hz * t).sin()
            })
            .collect()
    }

    fn banded(x: &[f32], sr: u32, band: (f32, f32), from: f32, to: f32) -> GesturePath {
        GesturePath::new(PitchTracker::new(sr, band.0, band.1).track_with_level_bands(x, from, to))
    }

    /// The full-band level cannot tell 2.5 kHz in the gaps from 100 Hz at the
    /// same level; the level per band can.
    #[test]
    fn a_take_that_fills_the_gaps_in_another_band_is_caught_per_band() {
        let band = (600.0, 2600.0);
        let (reference, take) = (blips_with_gaps(2500.0, SR), blips_with_gaps(100.0, SR));
        let (rp, tp) = (banded(&reference, SR, band, 0.05, 0.95), banded(&take, SR, band, 0.05, 0.95));
        let c = compare_paths(&rp, &tp, band).unwrap();
        assert!((c.reference_onset_s - 0.1).abs() < 0.01 && (c.take_onset_s - 0.1).abs() < 0.01, "{c:?}");
        assert!(c.level_rms_db.unwrap() < 1.0, "the full band reads the two the same: {c:?}");
        assert_eq!(c.level_bands_hz, [[20.0, 200.0], [400.0, 8000.0]]);
        let [low, mid] = c.band_level_rms_db.map(Option::unwrap);
        assert!(low > 10.0 && mid > 10.0, "low {low} dB, mid {mid} dB, full band {:?}", c.level_rms_db);
        assert_eq!(compare_paths(&rp, &rp, band).unwrap().band_level_rms_db, [Some(0.0), Some(0.0)]);
        // A side tracked without band levels has none to compare.
        let plain = path(&take, SR, band, 0.05, 0.95);
        assert_eq!(compare_paths(&rp, &plain, band).unwrap().band_level_rms_db, [None, None]);
        assert_eq!(compare_paths(&rp, &plain, band).unwrap().level_rms_db, c.level_rms_db);
    }

    /// The method band_level.py used: one brick-wall FFT over the whole take. Here the take is
    /// zero-padded to twice its length first, so its end does not wrap onto its start (in
    /// band_level.py it does, which moves the frames within the filter's ringing of either end).
    /// Test only.
    fn whole_take_band(x: &[f32], sr: u32, (lo, hi): (f32, f32)) -> Vec<f32> {
        let n = 2 * x.len();
        let mut buf: Vec<Complex<f64>> = x.iter().map(|&v| Complex::new(f64::from(v), 0.0)).collect();
        buf.resize(n, Complex::new(0.0, 0.0));
        let mut planner = FftPlanner::<f64>::new();
        planner.plan_fft_forward(n).process(&mut buf);
        for (k, c) in buf.iter_mut().enumerate() {
            let f = k.min(n - k) as f32 * sr as f32 / n as f32;
            if f < lo || f > hi.min(sr as f32 / 2.0) {
                *c = Complex::new(0.0, 0.0);
            }
        }
        planner.plan_fft_inverse(n).process(&mut buf);
        buf.iter().map(|c| (c.re / n as f64) as f32).collect()
    }

    #[test]
    fn band_levels_read_each_band_alone_and_match_one_fft_over_the_whole_take() {
        for sr in [44_100u32, 48_000, 192_000] {
            // A steady mix: 100 Hz at 0.1 and 2 kHz at 0.2. Every frame reads each tone alone,
            // the frames that straddle the filter's block edge included (4 s is two blocks).
            let x: Vec<f32> = (0..5 * sr as usize)
                .map(|i| {
                    let t = i as f32 / sr as f32;
                    0.1 * (std::f32::consts::TAU * 100.0 * t).sin() + 0.2 * (std::f32::consts::TAU * 2000.0 * t).sin()
                })
                .collect();
            let frames = PitchTracker::new(sr, 600.0, 2600.0).track_with_level_bands(&x, 0.5, 4.5);
            let want = [db(0.1 / 2f32.sqrt()), db(0.2 / 2f32.sqrt())];
            for f in &frames {
                let got = f.band_dbfs.unwrap();
                assert!((got[0] - want[0]).abs() < 0.1 && (got[1] - want[1]).abs() < 0.1, "{sr} Hz at {} s: {got:?}, want {want:?}", f.t_s);
            }
        }
        // The figure compare_paths reports, read through the blocks and through one FFT, for a
        // reference and a take 5 s long (two blocks at 48 kHz) with blips at uneven times. After
        // each blip the reference rings on at 2.5 kHz, 20 dB down and falling 60 dB a second; the
        // take is silent there and has a 60 Hz thump 10 dB down from 150 to 200 ms.
        use std::f32::consts::TAU;
        let starts = [0.1f32, 0.43, 0.81, 1.37, 1.6, 2.2, 2.77, 3.1, 3.9, 4.4];
        let side = |thumps: bool| -> Vec<f32> {
            (0..5 * SR as usize)
                .map(|i| {
                    let t = i as f32 / SR as f32;
                    let mut v = 0.0;
                    for (k, &at) in starts.iter().enumerate() {
                        let u = t - at;
                        if u < 0.0 {
                            continue;
                        }
                        if u < 0.1 {
                            v += 0.3 * (TAU * midi_to_hz(84.0 + (k % 5) as f32) * t).sin();
                        } else if !thumps {
                            v += 0.03 * 10f32.powf(-3.0 * (u - 0.1)) * (TAU * 2500.0 * t).sin();
                        } else if (0.15..0.2).contains(&u) {
                            v += 0.1 * (1.0 - (u - 0.15) / 0.05) * (TAU * 60.0 * (u - 0.15)).sin();
                        }
                    }
                    v
                })
                .collect()
        };
        let band = (600.0, 2600.0);
        let tracker = PitchTracker::new(SR, band.0, band.1);
        let one_fft = |x: &[f32]| -> GesturePath {
            let mut frames = tracker.track(x, 0.0, 4.99);
            let ys = LEVEL_BANDS_HZ.map(|b| whole_take_band(x, SR, b));
            let w = tracker.level_win;
            for f in &mut frames {
                let start = (f.t_s * SR as f32).round() as isize - w as isize / 2;
                f.band_dbfs = Some(std::array::from_fn(|k| {
                    let sq: f32 = (start..start + w as isize).map(|i| usize::try_from(i).ok().and_then(|j| ys[k].get(j)).map_or(0.0, |v| v * v)).sum();
                    db((sq / w as f32).sqrt())
                }));
            }
            GesturePath::new(frames)
        };
        let (reference, take) = (side(false), side(true));
        let blocks = compare_paths(&banded(&reference, SR, band, 0.0, 4.99), &banded(&take, SR, band, 0.0, 4.99), band).unwrap();
        let whole = compare_paths(&one_fft(&reference), &one_fft(&take), band).unwrap();
        let (b, o) = (blocks.band_level_rms_db.map(Option::unwrap), whole.band_level_rms_db.map(Option::unwrap));
        assert!(
            (0..LEVEL_BANDS).all(|k| b[k] > 3.0 && (b[k] - o[k]).abs() <= 0.2),
            "low and mid: {b:?} dB through the blocks, {o:?} dB through one FFT"
        );
    }

    #[test]
    fn silence_has_no_onset() {
        let silent = path(&vec![0.0; SR as usize], SR, DEFAULT_BAND_HZ, 0.0, 0.5);
        assert!(silent.onset.is_none());
        let x = gesture(|_| 69.0, on, &[(1.0, 1.0)], 0.0, 0.5, SR);
        let tone = path(&x, SR, DEFAULT_BAND_HZ, 0.0, 0.4);
        assert!(compare_paths(&tone, &silent, DEFAULT_BAND_HZ).unwrap_err().contains("nothing sounded"));
        assert!(compare_paths(&silent, &tone, DEFAULT_BAND_HZ).unwrap_err().contains("reference"));
    }
}
