//! Texture of sounds without one pitch (rain, a dense cluster, a hiss, a swell of noise), read the
//! same way from a reference and from a take, then compared.
//!
//! The held-note analysis (`analysis`) follows a fundamental and the gesture tracker (`gesture`) a
//! pitch path; a texture has neither. Here a 50 ms Hann frame is read every 10 ms in seven octave
//! bands from 125 Hz to 16 kHz (`BAND_EDGES_HZ`). Each frame gives every band's level relative to
//! the loudest band of that frame, and the spectral flatness inside the band: the geometric over
//! the arithmetic mean of its bin power, near 1 for a band filled evenly and near 0 for a band
//! holding a few lines. Over the whole take come the long-term median of both per band, the onsets
//! per second (peaks of spectral flux), and the level envelope's swing in three modulation bands
//! (`MOD_BANDS_HZ`: 0.25 to 2, 2 to 8 and 8 to 20 Hz).
//!
//! Two sides are compared in one of two modes (`TextureMode`). Steady compares the long-term
//! summaries with no alignment: rain against a cluster, a hiss against a hiss. Event finds each
//! side's onset, walks the band path frame by frame from there, as `gesture` does for pitch, and
//! adds the Steady summary.
//!
//! Both sides go through `analyze_texture`. The frame and hop are fixed in seconds and the
//! bands in Hz, so a 44.1 kHz reference and a 48 kHz take read the same 20 Hz bins over the same
//! spans. A rate whose usable top (0.475 x the rate, the line `analysis` stops its harmonics at)
//! does not reach 16 kHz is refused, rather than read with its top band cut short on one side only.

use std::f32::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

use crate::analysis::median;

/// Analysis frame length, seconds: 2,400 samples at 48 kHz and 2,205 at 44.1 kHz, so the FFT bin
/// is 20 Hz wide at both rates.
pub const FRAME_S: f32 = 0.05;
/// Frame step, seconds. The level envelope is sampled at its inverse, 100 Hz, which leaves the
/// 8 to 20 Hz modulation band under that envelope's Nyquist.
pub const HOP_S: f32 = 0.01;
/// Number of octave bands.
pub const BANDS: usize = 7;
/// Band edges, Hz. Band `b` holds the FFT bins from `BAND_EDGES_HZ[b]` up to, not including,
/// `BAND_EDGES_HZ[b + 1]`.
pub const BAND_EDGES_HZ: [f32; BANDS + 1] = [125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0];
/// Modulation bands of the level envelope, Hz, each from its first value up to, not including, its
/// second.
pub const MOD_BANDS_HZ: [(f32, f32); 3] = [(0.25, 2.0), (2.0, 8.0), (8.0, 20.0)];
/// Frames more than this many dB under the take's loudest frame are left out of the medians and of
/// the Event path: the band shape of a gap is the input's noise, not the texture.
pub const GATE_DB: f32 = -20.0;
/// Levels relative to a frame's loudest band, and frame levels relative to the take's loudest
/// frame, are floored here, dB, so a band or a frame of digital silence reads a finite level.
pub const LEVEL_FLOOR_DB: f32 = -60.0;
/// A take whose loudest frame is under this, dBFS, is silent and cannot be compared.
pub const SILENCE_DBFS: f32 = -120.0;
/// The top band edge must sit at or under this fraction of the sample rate.
const NYQUIST_MARGIN: f32 = 0.475;
/// The lowest rate read, Hz: the first whose 0.475 x rate reaches 16 kHz (the refusal reads that
/// product, and a test holds this constant to it). 32 kHz is refused.
pub const MIN_SAMPLE_RATE: u32 = 33_685;
/// A modulation band is read only when the envelope spans at least this many periods of its lowest
/// frequency: 8 s for the 0.25 to 2 Hz band, 1 s for 2 to 8 Hz, 0.25 s for 8 to 20 Hz.
const MOD_MIN_PERIODS: f32 = 2.0;
/// A flux peak is an onset when it exceeds this many times the median flux around it ...
const ONSET_RATIO: f32 = 1.5;
/// ... taken over this many frames either side (0.5 s) ...
const ONSET_MEDIAN_FRAMES: usize = 50;
/// ... and is the largest flux within this many frames either side (30 ms), so one transient,
/// whose rise through the 50 ms window spans about three frames, counts once. Two onsets closer
/// than 40 ms count as one: onsets per second read at most 25.
const ONSET_PEAK_FRAMES: usize = 3;
/// A flux peak under this fraction of the take's largest flux is not an onset, whatever the
/// median around it.
const ONSET_FLOOR: f32 = 0.01;
/// The Event onset is the first gated frame that starts a run of this many frames (40 ms) ...
const EVENT_RUN_FRAMES: usize = 4;
/// ... at least this many of them inside the gate.
const EVENT_RUN_IN_GATE: usize = 3;
/// Rows in the Event path table, at most ...
const MAX_PATH_ROWS: usize = 50;
/// ... and never closer than this many frames (50 ms, one frame length).
const MIN_PATH_STRIDE: usize = 5;

fn r1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

fn r2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

fn r3(x: f32) -> f32 {
    (x * 1000.0).round() / 1000.0
}

/// Power to dB, unclamped: zero power reads minus infinity.
fn pow_db(p: f64) -> f32 {
    (10.0 * p.log10()) as f32
}

/// Symmetric Hann window, the shape `analysis` frames with.
fn hann(n: usize) -> Vec<f32> {
    let d = n.saturating_sub(1).max(1) as f32;
    (0..n).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / d).cos()).collect()
}

/// How two sides are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextureMode {
    /// Long-term medians, onset rate and fluctuation only; no alignment. For a texture that goes
    /// on (rain, a held cluster, wind).
    Steady,
    /// The Steady summary plus the frame-by-frame band path from aligned onsets. For a texture
    /// with a shape in time (a burst, a crash, a swell that starts and ends).
    Event,
}

/// One side read by `analyze_texture`. The summaries are exact; `TextureComparison` rounds them
/// for display.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TextureProfile {
    /// Sample rate read, Hz.
    pub sample_rate: u32,
    /// Seconds from one frame to the next: `HOP_S` rounded to whole samples.
    pub hop_s: f32,
    /// FFT bin width, Hz: the inverse of the frame length in seconds, 20 Hz at 44.1 and 48 kHz.
    pub bin_hz: f32,
    /// Frames read; each 50 ms window lies wholly inside the audio.
    pub frames: usize,
    /// Span the frames cover, seconds: frames times `hop_s`.
    pub duration_s: f32,
    /// Loudest frame's level over 125 Hz to 16 kHz, dBFS (RMS, a full-scale sine reads -3).
    pub peak_dbfs: f32,
    /// Frames within 20 dB of the loudest (`GATE_DB`): the ones the medians read.
    pub gated_frames: usize,
    /// Per band, the median over the gated frames of the band's level relative to the loudest band
    /// of its frame, dB (0 for the band that is usually loudest, negative for the rest; floored
    /// at `LEVEL_FLOOR_DB`). White noise reads about 3 dB more per octave up, since each band is
    /// twice as wide as the one under it. None when no frame is gated (a silent take).
    pub band_level_db: [Option<f32>; BANDS],
    /// Per band, the median over the gated frames of the spectral flatness inside the band: the
    /// geometric mean of its bin power over the arithmetic mean, 0 to 1, no unit. None when no
    /// frame is gated.
    pub band_flatness: [Option<f32>; BANDS],
    /// Onsets per second over `duration_s`: peaks of spectral flux (`flux`) that are the largest
    /// within 30 ms either side, at least 1.5 times the median flux within 0.5 s either side, and
    /// at least 1 % of the take's largest flux; and the first frame, when it is within 20 dB of the
    /// loudest (`GATE_DB`) and no flux onset falls in its first 30 ms. A sound already playing at
    /// the first sample, a burst or a steady texture, counts its start once, as the same sound
    /// after a lead-in of quiet does.
    pub onsets_per_s: f32,
    /// Per modulation band (`MOD_BANDS_HZ`), the RMS swing of the frame-level envelope inside
    /// that band, dB: the square root of the envelope's power there, with each frame's level in dB
    /// relative to the loudest frame and floored at `LEVEL_FLOOR_DB`. A level that swings +/-6 dB
    /// as a sine at 1 Hz reads about 4.2 in the first band. Each frame's level is the power of a
    /// 50 ms Hann frame, so a fast swing reads lower than it is: both sides are read the same way.
    /// None where the take is shorter than two periods of the band's lowest frequency (8 s for
    /// the first band), or silent.
    pub fluctuation_db: [Option<f32>; 3],
    /// Where the Event onset falls, seconds: the centre of the first gated frame that starts a
    /// 40 ms run with at least three of its four frames gated. None for a silent take.
    pub event_onset_s: Option<f32>,
    /// Frame index of `event_onset_s`.
    #[serde(skip)]
    pub event_onset_frame: Option<usize>,
    /// Centres of the onset frames, seconds. Not serialized.
    #[serde(skip)]
    pub onset_times_s: Vec<f32>,
    /// Each frame's level over 125 Hz to 16 kHz, dBFS, unfloored (digital silence reads minus
    /// infinity). Not serialized.
    #[serde(skip)]
    pub frame_level_dbfs: Vec<f32>,
    /// Each frame's band levels relative to its loudest band, dB, floored at `LEVEL_FLOOR_DB`.
    /// Not serialized.
    #[serde(skip)]
    pub frame_band_db: Vec<[f32; BANDS]>,
    /// Each frame's flatness per band, 0 to 1; None for a band with no power. Not serialized.
    #[serde(skip)]
    pub frame_flatness: Vec<[Option<f32>; BANDS]>,
    /// Spectral flux per frame, 0 to 1: the summed rise of bin magnitudes (125 Hz to 16 kHz) from
    /// the frame before, over the summed magnitudes of both frames. Raw flux grows with level, so
    /// the loud half of a swell beat its own median and steady noise swelling +/-6 dB at 1 Hz read
    /// 3.1 onsets a second; over the frames' own magnitude a change of level alone reads small.
    /// 0 for the first frame and between frames of digital silence. Not serialized.
    #[serde(skip)]
    pub flux: Vec<f32>,
}

impl TextureProfile {
    /// Whether the take has any sound at all to read.
    fn silent(&self) -> bool {
        !self.peak_dbfs.is_finite() || self.peak_dbfs <= SILENCE_DBFS
    }

    /// Frame `i` sits within `GATE_DB` of the loudest frame.
    fn gated(&self, i: usize) -> bool {
        !self.silent() && self.frame_level_dbfs[i] >= self.peak_dbfs + GATE_DB
    }

    /// Frame `i`'s level relative to the loudest frame, dB, floored at `LEVEL_FLOOR_DB`.
    fn relative_level(&self, i: usize) -> f32 {
        (self.frame_level_dbfs[i] - self.peak_dbfs).max(LEVEL_FLOOR_DB)
    }

    /// Centre of frame `i`, seconds.
    fn frame_centre_s(&self, i: usize) -> f32 {
        i as f32 * self.hop_s + 0.5 * FRAME_S
    }
}

/// Read the texture of mono `x` at `sample_rate`. Refused when the rate is under
/// `MIN_SAMPLE_RATE` or `x` is shorter than one frame.
pub fn analyze_texture(x: &[f32], sample_rate: u32) -> Result<TextureProfile, String> {
    if (sample_rate as f32) * NYQUIST_MARGIN < BAND_EDGES_HZ[BANDS] {
        let e = format!(
            "sample rate {sample_rate} Hz is under {MIN_SAMPLE_RATE} Hz: the 8 to 16 kHz band needs 16 kHz at or under 0.475 x the rate"
        );
        tracing::warn!("texture analysis refused: {e}");
        return Err(e);
    }
    let sr = sample_rate as f32;
    let frame = (FRAME_S * sr).round() as usize;
    let hop = ((HOP_S * sr).round() as usize).max(1);
    if x.len() < frame {
        let e = format!("{} samples is shorter than one {:.0} ms frame ({frame} samples)", x.len(), FRAME_S * 1000.0);
        tracing::warn!("texture analysis refused: {e}");
        return Err(e);
    }
    let bin_hz = sr / frame as f32;
    let edges: [usize; BANDS + 1] = BAND_EDGES_HZ.map(|f| (f / bin_hz).ceil() as usize);
    let (lo_bin, hi_bin) = (edges[0], edges[BANDS]);
    let window = hann(frame);
    let window_power: f64 = window.iter().map(|w| f64::from(*w) * f64::from(*w)).sum();
    // Mean square of the band-limited signal from the one-sided bin power (Parseval).
    let to_mean_square = 2.0 / (frame as f64 * window_power);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(frame);
    let mut scratch = vec![Complex::new(0.0f32, 0.0); fft.get_inplace_scratch_len()];
    let mut buf = vec![Complex::new(0.0f32, 0.0); frame];
    let frames = (x.len() - frame) / hop + 1;
    let mut frame_level_dbfs = Vec::with_capacity(frames);
    let mut frame_band_db = Vec::with_capacity(frames);
    let mut frame_flatness = Vec::with_capacity(frames);
    let mut flux = Vec::with_capacity(frames);
    let mut prev_mag: Option<Vec<f32>> = None;
    for i in 0..frames {
        let seg = &x[i * hop..i * hop + frame];
        for ((b, s), w) in buf.iter_mut().zip(seg).zip(&window) {
            *b = Complex::new(s * w, 0.0);
        }
        fft.process_with_scratch(&mut buf, &mut scratch);
        let power: Vec<f64> = buf[lo_bin..hi_bin].iter().map(|c| f64::from(c.norm_sqr())).collect();
        let mut band_power = [0.0f64; BANDS];
        let mut flatness = [None; BANDS];
        for b in 0..BANDS {
            let p = &power[edges[b] - lo_bin..edges[b + 1] - lo_bin];
            let total: f64 = p.iter().sum();
            band_power[b] = total;
            if total > 0.0 && !p.is_empty() {
                let n = p.len() as f64;
                let log_mean = p.iter().map(|v| v.max(1e-300).ln()).sum::<f64>() / n;
                flatness[b] = Some((log_mean.exp() / (total / n)) as f32);
            }
        }
        let loudest_band = band_power.iter().copied().fold(0.0f64, f64::max);
        let band_db = band_power.map(|p| if loudest_band > 0.0 { pow_db(p / loudest_band).max(LEVEL_FLOOR_DB) } else { LEVEL_FLOOR_DB });
        frame_level_dbfs.push(pow_db(band_power.iter().sum::<f64>() * to_mean_square));
        frame_band_db.push(band_db);
        frame_flatness.push(flatness);
        let mag: Vec<f32> = power.iter().map(|p| p.sqrt() as f32).collect();
        flux.push(prev_mag.as_ref().map_or(0.0, |prev| {
            let rise: f32 = mag.iter().zip(prev).map(|(m, q)| (m - q).max(0.0)).sum();
            let both: f32 = mag.iter().sum::<f32>() + prev.iter().sum::<f32>();
            if both > 0.0 { rise / both } else { 0.0 }
        }));
        prev_mag = Some(mag);
    }
    let hop_s = hop as f32 / sr;
    let peak_dbfs = frame_level_dbfs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut profile = TextureProfile {
        sample_rate,
        hop_s,
        bin_hz,
        frames,
        duration_s: frames as f32 * hop_s,
        peak_dbfs,
        gated_frames: 0,
        band_level_db: [None; BANDS],
        band_flatness: [None; BANDS],
        onsets_per_s: 0.0,
        fluctuation_db: [None; 3],
        event_onset_s: None,
        event_onset_frame: None,
        onset_times_s: Vec::new(),
        frame_level_dbfs,
        frame_band_db,
        frame_flatness,
        flux,
    };
    let gated: Vec<usize> = (0..frames).filter(|&i| profile.gated(i)).collect();
    profile.gated_frames = gated.len();
    for b in 0..BANDS {
        profile.band_level_db[b] = median(&gated.iter().map(|&i| profile.frame_band_db[i][b]).collect::<Vec<_>>());
        profile.band_flatness[b] = median(&gated.iter().filter_map(|&i| profile.frame_flatness[i][b]).collect::<Vec<_>>());
    }
    let mut onsets = onset_frames(&profile.flux, &profile.frame_level_dbfs);
    // Frame 0 has no frame before it, so its flux is 0 and a sound that starts at the first sample
    // (a reference trimmed to its start) has no flux peak for its first event, while the same sound
    // after a lead-in has one. A first frame inside the gate is that event's onset, unless a flux
    // onset already falls within `ONSET_PEAK_FRAMES` of it, which is the same event.
    if profile.gated(0) && onsets.first().is_none_or(|&i| i > ONSET_PEAK_FRAMES) {
        onsets.insert(0, 0);
    }
    profile.onsets_per_s = onsets.len() as f32 / profile.duration_s;
    profile.onset_times_s = onsets.iter().map(|&i| profile.frame_centre_s(i)).collect();
    if !profile.silent() {
        let envelope: Vec<f32> = (0..frames).map(|i| profile.relative_level(i)).collect();
        profile.fluctuation_db = fluctuation(&envelope, hop_s);
        let onset = gated
            .iter()
            .copied()
            .find(|&i| (i..(i + EVENT_RUN_FRAMES).min(frames)).filter(|&k| profile.gated(k)).count() >= EVENT_RUN_IN_GATE)
            .or_else(|| gated.first().copied());
        profile.event_onset_frame = onset;
        profile.event_onset_s = onset.map(|i| profile.frame_centre_s(i));
    }
    Ok(profile)
}

/// Onset frames: flux peaks as `TextureProfile::onsets_per_s` describes. The median around a peak
/// reads only frames that hold sound (`levels` above `SILENCE_DBFS`): digital silence has a flux
/// of 0, and with a window mostly of it the median read 0 and every flicker of the noise burst
/// beside it passed (a burst ending a take read three onsets).
fn onset_frames(flux: &[f32], levels: &[f32]) -> Vec<usize> {
    let top = flux.iter().copied().fold(0.0f32, f32::max);
    if top <= 0.0 {
        return Vec::new();
    }
    let floor = ONSET_FLOOR * top;
    let n = flux.len();
    let sounding: Vec<f32> = flux.iter().zip(levels).map(|(&f, &l)| if l > SILENCE_DBFS { f } else { f32::NAN }).collect();
    (1..n)
        .filter(|&i| {
            let v = flux[i];
            if v <= floor {
                return false;
            }
            let rises = flux[i.saturating_sub(ONSET_PEAK_FRAMES)..i].iter().all(|&u| v > u);
            let holds = flux[i + 1..(i + 1 + ONSET_PEAK_FRAMES).min(n)].iter().all(|&u| v >= u);
            if !(rises && holds) {
                return false;
            }
            // `median` leaves out the NaN that marks a frame of digital silence.
            let around = &sounding[i.saturating_sub(ONSET_MEDIAN_FRAMES)..(i + ONSET_MEDIAN_FRAMES + 1).min(n)];
            median(around).is_some_and(|m| v > ONSET_RATIO * m)
        })
        .collect()
}

/// RMS of `envelope` (dB, one value per `hop_s`) inside each of `MOD_BANDS_HZ`, dB. The mean is
/// removed and a Hann window applied; the power in a band is the window-corrected sum of its
/// one-sided FFT bins, so a sine of amplitude A dB inside the band reads A / sqrt(2).
fn fluctuation(envelope: &[f32], hop_s: f32) -> [Option<f32>; 3] {
    let n = envelope.len();
    if n < 4 {
        return [None; 3];
    }
    let span_s = n as f32 * hop_s;
    let mean = envelope.iter().map(|v| f64::from(*v)).sum::<f64>() / n as f64;
    let window = hann(n);
    let window_power: f64 = window.iter().map(|w| f64::from(*w) * f64::from(*w)).sum();
    let mut buf: Vec<Complex<f64>> =
        envelope.iter().zip(&window).map(|(v, w)| Complex::new((f64::from(*v) - mean) * f64::from(*w), 0.0)).collect();
    FftPlanner::<f64>::new().plan_fft_forward(n).process(&mut buf);
    let df = 1.0 / (n as f64 * f64::from(hop_s));
    MOD_BANDS_HZ.map(|(lo, hi)| {
        if span_s < MOD_MIN_PERIODS / lo {
            return None;
        }
        let power: f64 = (1..n.div_ceil(2))
            .filter(|&k| {
                let f = k as f64 * df;
                f >= f64::from(lo) && f < f64::from(hi)
            })
            .map(|k| buf[k].norm_sqr())
            .sum();
        Some((2.0 * power / (n as f64 * window_power)).sqrt() as f32)
    })
}

/// The Event part of a comparison: the band path from aligned onsets.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EventComparison {
    /// The reference's onset, seconds into its audio (centre of the onset frame).
    pub reference_onset_s: f32,
    /// The take's onset, seconds into its audio.
    pub take_onset_s: f32,
    /// Length compared from the aligned onsets, seconds: the shorter side's frames from its onset.
    pub compared_s: f32,
    /// Step between compared frames, ms.
    pub hop_ms: f32,
    /// Compared frames gated on both sides, which the band path reads.
    pub gated_frames: usize,
    /// Compared frames gated on one side only, percent of the frames gated on either. A take that
    /// ends early or rings on shows here. None when no frame is gated on either side.
    pub gate_mismatch_pct: Option<f32>,
    /// Per band, the RMS over the frames gated on both sides of take minus reference band level,
    /// each relative to the loudest band of its own frame, dB. None when no frame is gated on
    /// both sides.
    pub band_level_rms_db: [Option<f32>; BANDS],
    /// Per band, the RMS over the same frames of take minus reference flatness, in flatness units
    /// (0 to 1).
    pub flatness_rms: [Option<f32>; BANDS],
    /// RMS over every compared frame of take minus reference frame level, each relative to its
    /// own loudest frame and floored at `LEVEL_FLOOR_DB`, dB: the envelope's shape, not its
    /// loudness.
    pub level_rms_db: f32,
    /// Every few frames of the compared span, for reading the shape by eye.
    pub path: EventPath,
}

/// Rows of the Event path, every `every_ms`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct EventPath {
    /// Step between rows, ms (at least 50).
    pub every_ms: f32,
    /// Time after the aligned onsets, ms.
    pub t_ms: Vec<f32>,
    /// The reference's band levels relative to its frame's loudest band, dB; None outside the gate.
    pub reference_band_db: Vec<Option<[f32; BANDS]>>,
    /// The take's band levels, the same way.
    pub take_band_db: Vec<Option<[f32; BANDS]>>,
}

/// Take minus reference, texture by texture. Every difference is take minus reference.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct TextureComparison {
    /// The mode compared in.
    pub mode: TextureMode,
    /// Each band's lower and upper edge, Hz.
    pub bands_hz: [[f32; 2]; BANDS],
    /// Each modulation band's lower and upper edge, Hz.
    pub modulation_bands_hz: [[f32; 2]; 3],
    /// The reference's loudest frame, dBFS.
    pub reference_peak_dbfs: f32,
    /// The take's loudest frame, dBFS: the take level, which no other field compares.
    pub take_peak_dbfs: f32,
    /// The reference's long-term median band levels, dB relative to the loudest band of each
    /// frame (`TextureProfile::band_level_db`).
    pub reference_band_level_db: [Option<f32>; BANDS],
    /// The take's, the same way, dB.
    pub take_band_level_db: [Option<f32>; BANDS],
    /// Take minus reference median band level, dB.
    pub band_level_diff_db: [Option<f32>; BANDS],
    /// The reference's long-term median flatness per band, 0 to 1.
    pub reference_flatness: [Option<f32>; BANDS],
    /// The take's, 0 to 1.
    pub take_flatness: [Option<f32>; BANDS],
    /// Take minus reference median flatness, flatness units.
    pub flatness_diff: [Option<f32>; BANDS],
    /// The reference's onsets per second.
    pub reference_onsets_per_s: f32,
    /// The take's onsets per second.
    pub take_onsets_per_s: f32,
    /// Take minus reference onsets per second.
    pub onsets_per_s_diff: f32,
    /// The reference's level-envelope swing per modulation band, dB RMS
    /// (`TextureProfile::fluctuation_db`).
    pub reference_fluctuation_db: [Option<f32>; 3],
    /// The take's, dB RMS.
    pub take_fluctuation_db: [Option<f32>; 3],
    /// Take minus reference swing per modulation band, dB.
    pub fluctuation_diff_db: [Option<f32>; 3],
    /// The band path from aligned onsets; Event mode only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<EventComparison>,
}

fn diff<const N: usize>(reference: &[Option<f32>; N], take: &[Option<f32>; N], round: fn(f32) -> f32) -> [Option<f32>; N] {
    std::array::from_fn(|i| reference[i].zip(take[i]).map(|(r, t)| round(t - r)))
}

/// Compare `take` to `reference`. Both must come from `analyze_texture`. Refused when either side
/// is silent, or in Event mode when less than two frames follow the aligned onsets.
pub fn compare_textures(reference: &TextureProfile, take: &TextureProfile, mode: TextureMode) -> Result<TextureComparison, String> {
    for (side, p) in [("reference", reference), ("take", take)] {
        if p.silent() {
            let e = format!("the {side} is silent: its loudest frame reads {:.0} dBFS", p.peak_dbfs);
            tracing::warn!("texture comparison refused: {e}");
            return Err(e);
        }
    }
    let event = match mode {
        TextureMode::Steady => None,
        TextureMode::Event => Some(compare_events(reference, take)?),
    };
    let round_all = |v: &[Option<f32>; BANDS], f: fn(f32) -> f32| v.map(|o| o.map(f));
    Ok(TextureComparison {
        mode,
        bands_hz: std::array::from_fn(|b| [BAND_EDGES_HZ[b], BAND_EDGES_HZ[b + 1]]),
        modulation_bands_hz: MOD_BANDS_HZ.map(|(lo, hi)| [lo, hi]),
        reference_peak_dbfs: r1(reference.peak_dbfs),
        take_peak_dbfs: r1(take.peak_dbfs),
        reference_band_level_db: round_all(&reference.band_level_db, r2),
        take_band_level_db: round_all(&take.band_level_db, r2),
        band_level_diff_db: diff(&reference.band_level_db, &take.band_level_db, r2),
        reference_flatness: round_all(&reference.band_flatness, r3),
        take_flatness: round_all(&take.band_flatness, r3),
        flatness_diff: diff(&reference.band_flatness, &take.band_flatness, r3),
        reference_onsets_per_s: r2(reference.onsets_per_s),
        take_onsets_per_s: r2(take.onsets_per_s),
        onsets_per_s_diff: r2(take.onsets_per_s - reference.onsets_per_s),
        reference_fluctuation_db: reference.fluctuation_db.map(|o| o.map(r2)),
        take_fluctuation_db: take.fluctuation_db.map(|o| o.map(r2)),
        fluctuation_diff_db: diff(&reference.fluctuation_db, &take.fluctuation_db, r2),
        event,
    })
}

/// The Event path: frames from each side's onset, in step.
fn compare_events(reference: &TextureProfile, take: &TextureProfile) -> Result<EventComparison, String> {
    let refuse = |e: String| {
        tracing::warn!("texture comparison refused: {e}");
        Err(e)
    };
    let (Some(ro), Some(to)) = (reference.event_onset_frame, take.event_onset_frame) else {
        return refuse("no onset on one side: nothing reaches within 20 dB of its loudest frame".into());
    };
    let n = (reference.frames - ro).min(take.frames - to);
    if n < 2 {
        return refuse(format!("{n} frame(s) after the aligned onsets; at least two are needed"));
    }
    let mut level_sq = [0.0f64; BANDS];
    let mut flat_sq = [0.0f64; BANDS];
    let mut flat_n = [0usize; BANDS];
    let (mut both, mut one_side, mut frame_sq) = (0usize, 0usize, 0.0f64);
    for i in 0..n {
        let (a, b) = (ro + i, to + i);
        frame_sq += f64::from(take.relative_level(b) - reference.relative_level(a)).powi(2);
        match (reference.gated(a), take.gated(b)) {
            (true, true) => {
                both += 1;
                for k in 0..BANDS {
                    level_sq[k] += f64::from(take.frame_band_db[b][k] - reference.frame_band_db[a][k]).powi(2);
                    if let (Some(r), Some(t)) = (reference.frame_flatness[a][k], take.frame_flatness[b][k]) {
                        flat_sq[k] += f64::from(t - r).powi(2);
                        flat_n[k] += 1;
                    }
                }
            }
            (false, false) => {}
            _ => one_side += 1,
        }
    }
    let rms = |sum: f64, count: usize| (count > 0).then(|| (sum / count as f64).sqrt() as f32);
    let stride = n.div_ceil(MAX_PATH_ROWS).max(MIN_PATH_STRIDE);
    let rows: Vec<usize> = (0..n).step_by(stride).collect();
    let bands_at = |p: &TextureProfile, i: usize| p.gated(i).then(|| p.frame_band_db[i].map(r1));
    let hop_s = reference.hop_s;
    Ok(EventComparison {
        reference_onset_s: r3(reference.frame_centre_s(ro)),
        take_onset_s: r3(take.frame_centre_s(to)),
        compared_s: r2(n as f32 * hop_s),
        hop_ms: r2(hop_s * 1000.0),
        gated_frames: both,
        gate_mismatch_pct: (both + one_side > 0).then(|| r1(100.0 * one_side as f32 / (both + one_side) as f32)),
        band_level_rms_db: std::array::from_fn(|k| rms(level_sq[k], both).map(r2)),
        flatness_rms: std::array::from_fn(|k| rms(flat_sq[k], flat_n[k]).map(r3)),
        level_rms_db: r2((frame_sq / n as f64).sqrt() as f32),
        path: EventPath {
            every_ms: r1(stride as f32 * hop_s * 1000.0),
            t_ms: rows.iter().map(|&i| r1(i as f32 * hop_s * 1000.0)).collect(),
            reference_band_db: rows.iter().map(|&i| bands_at(reference, ro + i)).collect(),
            take_band_db: rows.iter().map(|&i| bands_at(take, to + i)).collect(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI as PI64;

    const SR: u32 = 48_000;

    /// A seeded 64-bit LCG, uniform in [0, 1).
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Uniform white noise of peak `amp`.
    fn noise(len: usize, amp: f32, seed: u64) -> Vec<f32> {
        let mut r = Lcg(seed);
        (0..len).map(|_| amp * (r.next() * 2.0 - 1.0) as f32).collect()
    }

    /// `x` scaled so its largest sample is `peak`.
    fn normalize(mut x: Vec<f32>, peak: f32) -> Vec<f32> {
        let top = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        if top > 0.0 {
            x.iter_mut().for_each(|v| *v *= peak / top);
        }
        x
    }

    /// Sum of cosines `(hz, amplitude)`, each on the nearest bin of a `len`-point inverse FFT at
    /// `sr`, with seeded phases: `len / sr` seconds, periodic over that length.
    fn partials(parts: &[(f64, f64)], len: usize, sr: u32, seed: u64) -> Vec<f32> {
        let mut spec = vec![Complex::new(0.0f64, 0.0); len];
        let df = f64::from(sr) / len as f64;
        let mut r = Lcg(seed);
        for &(hz, a) in parts {
            let k = (hz / df).round() as usize;
            if k > 0 && k < len / 2 {
                spec[k] += Complex::from_polar(a, 2.0 * PI64 * r.next());
            }
        }
        FftPlanner::<f64>::new().plan_fft_inverse(len).process(&mut spec);
        spec.iter().map(|c| c.re as f32).collect()
    }

    /// 49 keys in semitones from 130.81 Hz (C3), each three sawtooths detuned by `-cents`, 0 and
    /// `+cents`, partial n at 1/n up to 20 kHz: 147 sawtooths, peak 0.5, 2.73 s at 48 kHz.
    fn cluster(seed: u64, cents: f64) -> Vec<f32> {
        let mut parts = Vec::new();
        for key in 0..49 {
            for detune in [-cents, 0.0, cents] {
                let f0 = 130.81 * 2f64.powf((f64::from(key) + detune / 100.0) / 12.0);
                let mut n = 1.0;
                while n * f0 < 20_000.0 {
                    parts.push((n * f0, 1.0 / n));
                    n += 1.0;
                }
            }
        }
        normalize(partials(&parts, 1 << 17, SR, seed), 0.5)
    }

    /// Every field of a comparison that holds a difference, by name.
    fn differences(c: &TextureComparison) -> Vec<(String, Option<f32>)> {
        let mut out = Vec::new();
        let mut put = |name: &str, v: &[Option<f32>]| out.extend(v.iter().enumerate().map(|(i, x)| (format!("{name}[{i}]"), *x)));
        put("band_level_diff_db", &c.band_level_diff_db);
        put("flatness_diff", &c.flatness_diff);
        put("fluctuation_diff_db", &c.fluctuation_diff_db);
        put("onsets_per_s_diff", &[Some(c.onsets_per_s_diff)]);
        if let Some(e) = &c.event {
            put("event.band_level_rms_db", &e.band_level_rms_db);
            put("event.flatness_rms", &e.flatness_rms);
            put("event.level_rms_db", &[Some(e.level_rms_db)]);
            put("event.gate_mismatch_pct", &[e.gate_mismatch_pct]);
        }
        out
    }

    /// Noise bursts with a 5 ms attack and a 0.15 s decay, one every second from 0.3 s, separated
    /// by digital silence, 8.5 s at 48 kHz: long enough for all three modulation bands.
    fn bursts_with_silence() -> Vec<f32> {
        let len = (8.5 * SR as f32) as usize;
        let n = noise(len, 0.4, 21);
        (0..len)
            .map(|i| {
                let t = i as f32 / SR as f32 - 0.3;
                if t < 0.0 {
                    return 0.0;
                }
                let u = t.rem_euclid(1.0);
                if u > 0.6 {
                    return 0.0;
                }
                n[i] * (u / 0.005).min(1.0) * (-u / 0.15).exp()
            })
            .collect()
    }

    #[test]
    fn a_signal_compared_with_itself_scores_zero_on_every_field() {
        let x = bursts_with_silence();
        let p = analyze_texture(&x, SR).unwrap();
        assert!(p.frame_level_dbfs.iter().any(|l| l.is_infinite()), "the signal must hold frames of digital silence");
        for mode in [TextureMode::Steady, TextureMode::Event] {
            let c = compare_textures(&p, &p, mode).unwrap();
            let d = differences(&c);
            assert_eq!(d.len(), if mode == TextureMode::Event { 34 } else { 18 });
            for (name, v) in d {
                assert_eq!(v, Some(0.0), "{mode:?}: {name} reads {v:?} for a signal against itself");
            }
            assert_eq!(c.reference_band_level_db, c.take_band_level_db);
            assert_eq!(c.reference_flatness, c.take_flatness);
            assert_eq!(c.reference_fluctuation_db, c.take_fluctuation_db);
            assert_eq!(c.reference_onsets_per_s, c.take_onsets_per_s);
        }
    }

    #[test]
    fn white_noise_and_a_detuned_cluster_agree_in_flatness_under_2_khz_and_not_above() {
        // At +/-6 cents the three copies of a key sit inside one 20 Hz bin, and the 1 to 2 kHz
        // band read a semitone comb: 0.29 against the noise's 0.56 when this test was built. At
        // +/-20 cents the copies fill the gaps between semitones there. Above 2 kHz only
        // harmonics sound, at 1/n, and a few strong ones stand over the rest.
        let noise = analyze_texture(&noise(1 << 17, 0.5, 11), SR).unwrap();
        let cluster = analyze_texture(&cluster(7, 20.0), SR).unwrap();
        let c = compare_textures(&noise, &cluster, TextureMode::Steady).unwrap();
        let flat = c.flatness_diff.map(|d| d.unwrap());
        // Measured when the thresholds were set (seeds 7 and 8): under 2 kHz |diff| at most 0.037,
        // above it the cluster at least 0.151 less flat.
        for (b, d) in flat.iter().enumerate().take(4) {
            assert!(d.abs() < 0.06, "band {b} ({:?} Hz) should agree: noise {:?}, cluster {:?}", c.bands_hz[b], c.reference_flatness[b], c.take_flatness[b]);
        }
        for (b, d) in flat.iter().enumerate().skip(4) {
            assert!(*d < -0.10, "band {b} ({:?} Hz) should be less flat in the cluster: noise {:?}, cluster {:?}", c.bands_hz[b], c.reference_flatness[b], c.take_flatness[b]);
        }
    }

    #[test]
    fn swells_show_in_the_slow_fluctuation_band_and_not_in_band_levels() {
        let len = 10 * SR as usize;
        let steady = noise(len, 0.3, 31);
        // The same noise, its level swinging +/-6 dB as a sine with a 1 s period.
        let swelling: Vec<f32> =
            steady.iter().enumerate().map(|(i, v)| v * 10f32.powf((-6.0 + 6.0 * (2.0 * PI * i as f32 / SR as f32).sin()) / 20.0)).collect();
        let a = analyze_texture(&steady, SR).unwrap();
        let b = analyze_texture(&swelling, SR).unwrap();
        let c = compare_textures(&a, &b, TextureMode::Steady).unwrap();
        let fl = c.fluctuation_diff_db.map(|d| d.unwrap());
        let swing = c.take_fluctuation_db[0].unwrap();
        assert!((3.8..4.5).contains(&swing), "a +/-6 dB swing at 1 Hz reads {swing} dB RMS in 0.25 to 2 Hz; 6 / sqrt(2) is 4.24");
        assert!(fl[0] > 3.5, "the swell should show in 0.25 to 2 Hz: steady {:?}, swelling {:?}", c.reference_fluctuation_db, c.take_fluctuation_db);
        for (k, d) in fl.iter().enumerate().skip(1) {
            assert!(d.abs() < 0.5, "modulation band {k} should not move: steady {:?}, swelling {:?}", c.reference_fluctuation_db, c.take_fluctuation_db);
        }
        for (k, d) in c.band_level_diff_db.iter().enumerate() {
            let d = d.unwrap();
            assert!(d.abs() < 0.3, "band {k} level should not move with the swell: {d} dB (steady {:?}, swelling {:?})", c.reference_band_level_db, c.take_band_level_db);
        }
        // Both sound from the first sample, and that start is each one's only onset: the swell adds none.
        for (side, p) in [("steady", &a), ("swelling", &b)] {
            assert_eq!(p.onset_times_s, [0.5 * FRAME_S], "{side}: a swell of level is not an onset");
        }
        assert_eq!(c.onsets_per_s_diff, 0.0);
    }

    /// Single-sample clicks of 0.5 at `per_s` a second from 0.1 s, over noise at about -85 dBFS,
    /// 4 s at 48 kHz.
    fn clicks(per_s: f32, seed: u64) -> Vec<f32> {
        let mut x = noise(4 * SR as usize, 1e-4, seed);
        let step = (SR as f32 / per_s).round() as usize;
        for i in (SR as usize / 10..x.len()).step_by(step) {
            x[i] += 0.5;
        }
        x
    }

    #[test]
    fn a_click_train_at_10_per_second_reads_about_5_onsets_per_second_more_than_one_at_5() {
        let five = analyze_texture(&clicks(5.0, 41), SR).unwrap();
        let ten = analyze_texture(&clicks(10.0, 42), SR).unwrap();
        let c = compare_textures(&five, &ten, TextureMode::Steady).unwrap();
        assert!((c.reference_onsets_per_s - 5.0).abs() < 0.3, "5 clicks a second read {} onsets a second", c.reference_onsets_per_s);
        assert!((c.take_onsets_per_s - 10.0).abs() < 0.5, "10 clicks a second read {} onsets a second", c.take_onsets_per_s);
        assert!((c.onsets_per_s_diff - 5.0).abs() < 0.5, "the difference reads {} onsets a second", c.onsets_per_s_diff);
    }

    #[test]
    fn each_burst_after_digital_silence_is_one_onset_the_last_one_too() {
        // Nine bursts, at 0.3 s and every second after; the last starts 0.2 s before the end, so
        // the 0.5 s either side its median reads is mostly digital silence.
        let p = analyze_texture(&bursts_with_silence(), SR).unwrap();
        let expected: Vec<f32> = (0..9).map(|k| 0.3 + k as f32).collect();
        assert_eq!(p.onset_times_s.len(), expected.len(), "onsets at {:?} s for bursts at {expected:?} s", p.onset_times_s);
        for (t, e) in p.onset_times_s.iter().zip(&expected) {
            assert!((t - e).abs() < 0.03, "onset at {t} s for a burst at {e} s");
        }
    }

    /// A noise burst at `at_s` (5 ms attack, 0.4 s decay) joined 0.3 s in by a 3 kHz tone with the
    /// same decay, over a floor of other noise at about -75 dBFS: `len_s` at 48 kHz. The band
    /// shape moves when the tone enters, so a path read out of step differs.
    fn event(at_s: f32, len_s: f32, floor_seed: u64) -> Vec<f32> {
        let len = (len_s * SR as f32) as usize;
        let burst = noise(len, 0.4, 51);
        let floor = noise(len, 3e-4, floor_seed);
        (0..len)
            .map(|i| {
                let t = i as f32 / SR as f32 - at_s;
                if t < 0.0 {
                    return floor[i];
                }
                let env = (t / 0.005).min(1.0) * (-t / 0.4).exp();
                let tone = if t >= 0.3 { 0.3 * (2.0 * PI * 3000.0 * t).sin() } else { 0.0 };
                floor[i] + env * (burst[i - (at_s * SR as f32) as usize] + tone)
            })
            .collect()
    }

    #[test]
    fn event_mode_aligns_a_copy_delayed_by_300_ms() {
        let reference = analyze_texture(&event(0.2, 2.5, 61), SR).unwrap();
        let take = analyze_texture(&event(0.5, 2.8, 62), SR).unwrap();
        let c = compare_textures(&reference, &take, TextureMode::Event).unwrap();
        let e = c.event.as_ref().unwrap();
        assert!(((e.take_onset_s - e.reference_onset_s) - 0.3).abs() < 0.011, "onsets {} and {}", e.reference_onset_s, e.take_onset_s);
        assert!(e.gated_frames > 50, "only {} frames compared inside the gate", e.gated_frames);
        for (k, d) in e.band_level_rms_db.iter().enumerate() {
            let d = d.unwrap();
            assert!(d < 0.5, "band {k} path differs by {d} dB RMS after alignment");
        }
        assert!(e.level_rms_db < 0.5, "the level path differs by {} dB RMS after alignment", e.level_rms_db);
        assert!(e.gate_mismatch_pct.unwrap() < 5.0, "{:?} % of frames gated on one side only", e.gate_mismatch_pct);
        assert!(e.path.reference_band_db[0].is_some() && e.path.take_band_db[0].is_some(), "the onset frame is inside the gate on both sides");
    }

    /// A reference trimmed to the burst's first sample against the same burst after 0.5 s of floor,
    /// both 2.5 s (2.46 s of frames): one onset each, so the onset rates agree. Before the first
    /// frame counted, the trimmed side read no onset and the difference was one onset over the
    /// length. The other way round, the take's quiet first frame is not an onset: its one onset is
    /// the burst.
    #[test]
    fn a_sound_from_the_first_sample_has_its_onset_as_one_after_a_lead_in_does() {
        let trimmed = analyze_texture(&event(0.0, 2.5, 61), SR).unwrap();
        let lead_in = analyze_texture(&event(0.5, 2.5, 62), SR).unwrap();
        assert!(trimmed.gated(0) && !lead_in.gated(0), "the trimmed side sounds in its first frame and the lead-in does not");
        assert_eq!(trimmed.onset_times_s, [0.5 * FRAME_S], "the trimmed burst's onset is its first frame");
        assert_eq!(lead_in.onset_times_s.len(), 1, "one burst, one onset: {:?} s", lead_in.onset_times_s);
        assert!((lead_in.onset_times_s[0] - 0.5).abs() < 0.03, "the lead-in's onset is the burst's, at {} s", lead_in.onset_times_s[0]);
        let c = compare_textures(&trimmed, &lead_in, TextureMode::Steady).unwrap();
        let one = r2(1.0 / trimmed.duration_s);
        assert_eq!((c.reference_onsets_per_s, c.take_onsets_per_s, c.onsets_per_s_diff), (one, one, 0.0));
    }

    /// A burst 25 ms after the first sample reaches the first frame's gate (4.6 dB under the loudest
    /// frame when this test was built) and peaks the flux in the next frame: one event, counted once.
    #[test]
    fn a_burst_inside_the_first_frame_is_one_onset_not_two() {
        let p = analyze_texture(&event(0.025, 2.5, 63), SR).unwrap();
        assert!(p.gated(0), "the burst reaches the first frame's gate");
        assert_eq!(p.onset_times_s.len(), 1, "onsets at {:?} s for one burst at 0.025 s", p.onset_times_s);
    }

    /// One second of noise-like sound made of every whole Hz from 100 Hz to 16.5 kHz, seeded
    /// amplitudes and phases, rendered at `sr` and repeated three times. The same continuous
    /// signal at every rate.
    fn same_sound_at(sr: u32) -> Vec<f32> {
        let mut r = Lcg(71);
        let parts: Vec<(f64, f64)> = (100..16_500).map(|hz| (f64::from(hz), (-2.0 * (1.0 - r.next()).ln()).sqrt())).collect();
        let one = partials(&parts, sr as usize, sr, 72);
        let one = normalize(one, 0.5);
        one.iter().chain(&one).chain(&one).copied().collect()
    }

    #[test]
    fn one_sound_reads_the_same_at_44_1_and_48_khz() {
        let a = analyze_texture(&same_sound_at(44_100), 44_100).unwrap();
        let b = analyze_texture(&same_sound_at(48_000), 48_000).unwrap();
        let c = compare_textures(&a, &b, TextureMode::Steady).unwrap();
        for k in 0..BANDS {
            let (l, f) = (c.band_level_diff_db[k].unwrap(), c.flatness_diff[k].unwrap());
            assert!(l.abs() <= 0.05, "band {k} level differs by {l} dB between the rates ({:?} against {:?})", c.reference_band_level_db, c.take_band_level_db);
            assert!(f.abs() <= 0.005, "band {k} flatness differs by {f} between the rates ({:?} against {:?})", c.reference_flatness, c.take_flatness);
        }
        assert_eq!((a.bin_hz, b.bin_hz), (20.0, 20.0));
    }

    #[test]
    fn a_rate_whose_top_band_does_not_fit_is_refused() {
        assert!(MIN_SAMPLE_RATE as f32 * NYQUIST_MARGIN >= BAND_EDGES_HZ[BANDS]);
        assert!(((MIN_SAMPLE_RATE - 1) as f32 * NYQUIST_MARGIN) < BAND_EDGES_HZ[BANDS]);
        let x = noise(SR as usize, 0.3, 81);
        let refused = analyze_texture(&x, 32_000);
        assert!(
            refused.as_ref().is_err_and(|e| e.contains("32000 Hz")),
            "32 kHz should be refused: {:?}",
            refused.as_ref().map(|p| format!("read {} frames at {} Hz bins", p.frames, p.bin_hz))
        );
        assert!(analyze_texture(&x, MIN_SAMPLE_RATE).is_ok());
        assert!(analyze_texture(&x[..100], SR).is_err(), "less than one frame is refused");
    }

    #[test]
    fn a_silent_side_is_refused() {
        let quiet = analyze_texture(&vec![0.0; SR as usize], SR).unwrap();
        let loud = analyze_texture(&noise(SR as usize, 0.3, 91), SR).unwrap();
        assert_eq!(quiet.gated_frames, 0);
        assert!(compare_textures(&quiet, &loud, TextureMode::Steady).is_err());
        assert!(compare_textures(&loud, &quiet, TextureMode::Event).is_err());
    }
}
