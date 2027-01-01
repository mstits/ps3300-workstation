//! A hum or a sung line, read as notes, articulation and timbre, so it can be mapped onto the
//! synth.
//!
//! Pitch and level come from the gesture tracker (`gesture::PitchTracker`, 5 ms steps), with a
//! frame read an octave lower where the odd multiples of half its pitch carry energy (a vowel
//! whose F1 sits on the second harmonic otherwise tracks an octave high). The line
//! is cut into notes at unvoiced gaps, at level dips of more than `DIP_DB`, and at pitch steps of
//! `STEP_SEMITONES` or more held for `STEP_HOLD_S`. Each note gets its onset rise and slope, its
//! release tail, a scoop into the note, vibrato (the same detrended rate search as the held-note
//! analysis), and a key folded by octaves into the keyboard (48 to 96).
//!
//! Timbre: every 10 ms the take is resampled to 10 kHz and fitted with an order-12 LPC model;
//! the roots of the predictor give F1 to F3 with a confidence score. The averaged spectrum gives
//! the centroid, the tilt per octave and the share of energy above 1 kHz. A closed-mouth hum has
//! little energy above 1 kHz and no second resonance: it is flagged, and it gives pitch, vibrato
//! and dynamics but no formants. A hum whose nasal resonances do show above F1 (250, 1000 and
//! 2200 Hz on a Rosenberg source at 110 to 220 Hz: -26 to -36 dB above 1 kHz, F2 7 to 24 dB
//! under F1) measures like an "oo" or "ee" there (-31 to -38 dB, F2 14 to 18 dB under F1) and is
//! read as a vowel, with the low confidence its pitch gives F1.
//!
//! A take's octave check and timbre frames run on scoped threads (`analysis::map_in_order`) with
//! the serial loop's answers, bit for bit. The resampler to 10 kHz works its taps out once per
//! phase (`Resampler`); a live reader keeps one for its rate and starts no threads.

use std::f32::consts::PI;

use rustfft::FftPlanner;
use rustfft::num_complex::Complex;
use serde::Serialize;

use crate::analysis::{Frames, map_in_order, median, midi_to_hz, modulation};
use crate::gesture::{PATH_HOP_S, PathFrame, PitchTracker};

/// Pitch band searched, Hz: a low bass hum to a high soprano.
pub const PITCH_BAND_HZ: (f32, f32) = (65.0, 1100.0);
/// A new note starts where the pitch moves this many semitones or more ...
pub const STEP_SEMITONES: f32 = 0.8;
/// ... and stays moved for this long, seconds.
pub const STEP_HOLD_S: f32 = 0.06;
/// A new note starts at a level dip deeper than this under the louder parts either side, dB.
pub const DIP_DB: f32 = 6.0;
/// A pitch step is judged against the median of at most this much of the note before it, seconds.
const NOTE_MEMORY_S: f32 = 0.3;
/// Notes shorter than this are merged into the next note or dropped, seconds.
pub const MIN_NOTE_S: f32 = 0.06;
/// A gliding piece shorter than this that runs straight into a note is a scoop into it, seconds.
const SCOOP_MAX_S: f32 = 0.15;
/// Frames more than this many dB under the take's loudest frame are silence.
pub const GATE_DB: f32 = -35.0;
/// Frames under this level are silence whatever the take's peak, dBFS.
pub const FLOOR_DBFS: f32 = -65.0;
/// An unvoiced gap longer than this ends a note, seconds.
const MAX_GAP_S: f32 = 0.03;
/// Keys the PS-3010 keyboard plays.
pub const KEY_RANGE: (u8, u8) = (48, 96);
/// LPC sample rate and order: 2 poles per kHz plus 2.
pub const LPC_RATE: u32 = 10_000;
pub const LPC_ORDER: usize = 12;
const LPC_FRAME_S: f32 = 0.025;
/// Step of the timbre frames, seconds.
pub const FRAME_HOP_S: f32 = 0.01;
/// A closed-mouth hum has less of its energy than this above 1 kHz, dB ...
pub const HUM_HF_RATIO_DB: f32 = -20.0;
/// ... and a second resonance (F2) in fewer than this share of its voiced frames. The energy
/// alone does not separate them: a synthetic "oo" or "ee" at C3 has -33 to -35 dB above 1 kHz,
/// a synthetic hum -38 to -48, while every vowel frame shows F2 and no hum frame does.
pub const HUM_F2_SHARE: f32 = 0.3;
/// Vibrato counts when it is at least this deep (+/- cents) ...
pub const VIBRATO_MIN_CENTS: f32 = 8.0;
/// ... at a rate inside this band, Hz.
pub const VIBRATO_RATE_HZ: (f32, f32) = (3.0, 9.0);
/// Notes shorter than this are not read for vibrato, seconds.
const MIN_VIBRATO_S: f32 = 0.3;
/// A tracked pitch is an octave high when the odd multiples of half of it hold more than this
/// against its own harmonics, dB. On a Rosenberg source, five vowels at 110 to 700 Hz with 1%
/// jitter: -31 dB or less at the right pitch, -13 dB or more an octave up.
const OCTAVE_SUB_DB: f32 = -20.0;
/// Above this f0 the LPC fit follows the harmonics more than the formants, Hz.
pub const HIGH_PITCH_HZ: f32 = 350.0;
/// Formant candidates: inside this band, Hz, and narrower than `MAX_FORMANT_BW_HZ`.
const FORMANT_BAND_HZ: (f64, f64) = (90.0, 4700.0);
/// On a Rosenberg glottal source at 196 to 300 Hz the order-12 fit puts a spare root of 380 to
/// 480 Hz bandwidth between F1 and F2 ("eh", "ae", "uh"), which a 500 Hz limit took for F2 (36 to
/// 50% low). At 350, eight vowels at 110 to 330 Hz on that source and on `synthetic` read F2
/// within 10% except five at 262 Hz and up ("uh", "ah", "aw", "eh": 13 to 21%), and every reading off by
/// more than 15% carries the F1 resolution warning.
const MAX_FORMANT_BW_HZ: f64 = 350.0;
/// F1 sampled by harmonics this far apart, as a share of F1 (`f0 / (2 F1)`, the worst case of
/// landing on the nearest harmonic), keeps full confidence ...
const F1_RESOLUTION_FULL: f32 = 0.1;
/// ... and none at this share. Past `F1_RESOLUTION_WARN` the take says so.
const F1_RESOLUTION_NONE: f32 = 0.5;
const F1_RESOLUTION_WARN: f32 = 0.2;

fn r1(x: f32) -> f32 {
    (x * 10.0).round() / 10.0
}

fn r2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

fn r3(x: f32) -> f32 {
    (x * 1000.0).round() / 1000.0
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Formants {
    pub f1_hz: f32,
    pub f2_hz: f32,
    pub f3_hz: Option<f32>,
    /// 0 to 1: the share of analysed frames where F1 and F2 were found, times how steady they
    /// were (1 when the median absolute spread of F1 and F2 is nil, 0 when it sums to 30%), times
    /// how finely the harmonics sample F1 (1 while half the harmonic spacing is under 10% of F1,
    /// 0 at 50%: LPC puts F1 on a nearby harmonic, so a steady reading can still be off by that
    /// much), halved when the pitch is above `HIGH_PITCH_HZ`.
    pub confidence: f32,
    /// Frames the medians were taken over.
    pub frames: usize,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VoiceVibrato {
    pub rate_hz: f32,
    /// Sine-equivalent depth, +/- cents.
    pub depth_cents: f32,
    pub peak_to_peak_cents: f32,
    /// From the note's start until the vibrato reaches 60% of its depth, ms.
    pub onset_ms: Option<f32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VoiceNote {
    pub start_s: f32,
    pub end_s: f32,
    /// Median sung pitch as a fractional MIDI note.
    pub midi: f32,
    /// The nearest MIDI note.
    pub nearest: u8,
    /// Sung pitch against the nearest note, cents.
    pub cents_off: f32,
    /// The nearest note folded by octaves into 48 to 96.
    pub key: u8,
    /// key = nearest + 12 x fold_octaves.
    pub fold_octaves: i8,
    /// Median level over the second half of the note, dBFS.
    pub level_dbfs: f32,
    pub peak_dbfs: f32,
    /// 10% to 90% of the note's peak amplitude, ms. None when the note starts out of the last one.
    pub onset_rise_ms: Option<f32>,
    /// Rise from the 10% point to the peak, dB per second.
    pub onset_slope_db_per_s: Option<f32>,
    /// From the last frame within 3 dB of the held level until 20 dB under it, ms. None when
    /// the next note starts first.
    pub release_ms: Option<f32>,
    /// Pitch of the note's first 40 ms against its median, semitones (a scoop is negative).
    pub glide_in_semitones: Option<f32>,
    pub vibrato: Option<VoiceVibrato>,
    pub formants: Option<Formants>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Timbre {
    /// Power-weighted mean frequency from 50 Hz to 8 kHz of the voiced frames, Hz.
    pub centroid_hz: Option<f32>,
    /// Slope of the octave-band levels from 125 Hz to 4 kHz, dB per octave.
    pub tilt_db_per_octave: Option<f32>,
    /// Energy from 1 to 5 kHz against 50 Hz to 5 kHz, dB.
    pub hf_ratio_db: Option<f32>,
    pub closed_mouth_hum: bool,
    /// F1 to F3 over every voiced frame. None for a closed-mouth hum.
    pub formants: Option<Formants>,
    /// What the formant reading means for this take.
    pub note: String,
}

/// One 10 ms step of the take.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
pub struct VoiceFrame {
    pub t_s: f32,
    /// Smoothed pitch where voiced and above the gate.
    pub midi: Option<f32>,
    pub level_dbfs: f32,
    pub f1_hz: Option<f32>,
    pub f2_hz: Option<f32>,
    pub f3_hz: Option<f32>,
    /// Centroid of this frame, 50 Hz to 8 kHz, where above the gate.
    pub centroid_hz: Option<f32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VoiceAnalysis {
    pub sample_rate: u32,
    pub duration_s: f32,
    pub peak_dbfs: f32,
    /// Level under which frames count as silence, dBFS.
    pub gate_dbfs: f32,
    pub notes: Vec<VoiceNote>,
    pub timbre: Timbre,
    /// Every 10 ms step, for lanes and pictures; left out of the serialized form.
    #[serde(skip)]
    pub frames: Vec<VoiceFrame>,
    pub warnings: Vec<String>,
}

impl VoiceAnalysis {
    /// Median of the notes' pitches, weighted by nothing.
    pub fn median_midi(&self) -> Option<f32> {
        median(&self.notes.iter().map(|n| n.midi).collect::<Vec<_>>())
    }

    /// Whether formants were read: false for a closed-mouth hum or a take with too few
    /// voiced frames.
    pub fn has_formants(&self) -> bool {
        self.timbre.formants.is_some()
    }
}

/// Fold a MIDI note by octaves into `KEY_RANGE`: (key, octaves moved).
pub fn fold_key(note: i32) -> (u8, i8) {
    let (lo, hi) = (i32::from(KEY_RANGE.0), i32::from(KEY_RANGE.1));
    let mut k = note;
    let mut o = 0i8;
    while k < lo {
        k += 12;
        o += 1;
    }
    while k > hi {
        k -= 12;
        o -= 1;
    }
    (k as u8, o)
}

/// Median of the voiced values in `v[a..b]`, needing at least `min` of them.
fn voiced_median(v: &[Option<f32>], a: usize, b: usize, min: usize) -> Option<f32> {
    let xs: Vec<f32> = v[a.min(v.len())..b.min(v.len())].iter().flatten().copied().collect();
    (xs.len() >= min.max(1)).then(|| median(&xs)).flatten()
}

/// Read a mono take.
pub fn analyze(x: &[f32], sample_rate: u32) -> VoiceAnalysis {
    analyze_by(x, sample_rate, Frames::Threads(None), resample)
}

/// Timbre frames read on one thread before the next group starts: the group's power spectra are
/// added to the take's average in frame order, so it comes out as the serial loop's, bit for bit,
/// while at most this many spectra per thread wait to be added.
const TIMBRE_FRAMES_PER_THREAD: usize = 32;

/// `analyze` with its octave check and timbre frames run as `how` says, on scoped threads
/// (`map_in_order`) whose results come back in frame order, and the take brought to `LPC_RATE` by
/// `to_lpc`.
fn analyze_by(x: &[f32], sample_rate: u32, how: Frames, to_lpc: fn(&[f32], u32, u32) -> Vec<f32>) -> VoiceAnalysis {
    let sr = sample_rate.max(1) as f32;
    let duration_s = x.len() as f32 / sr;
    let mut warnings = Vec::new();
    let tracker = PitchTracker::new(sample_rate, PITCH_BAND_HZ.0, PITCH_BAND_HZ.1);
    let path = if x.is_empty() { Vec::new() } else { tracker.track(x, 0.0, duration_s) };
    let peak_dbfs = path.iter().map(|f| f.level_dbfs).fold(f32::MIN, f32::max);
    let gate = (peak_dbfs + GATE_DB).max(FLOOR_DBFS);
    let empty_timbre = |note: &str| Timbre {
        centroid_hz: None,
        tilt_db_per_octave: None,
        hf_ratio_db: None,
        closed_mouth_hum: false,
        formants: None,
        note: note.into(),
    };
    if path.is_empty() || peak_dbfs < FLOOR_DBFS {
        warnings.push(format!("the take is silent: its loudest 10 ms is {peak_dbfs:.0} dBFS, under {FLOOR_DBFS:.0}"));
        return VoiceAnalysis {
            sample_rate,
            duration_s,
            peak_dbfs: r1(peak_dbfs.max(-200.0)),
            gate_dbfs: r1(gate),
            notes: Vec::new(),
            timbre: empty_timbre("nothing was heard"),
            frames: Vec::new(),
            warnings,
        };
    }

    // Pitch: voiced and above the gate, an octave lower where the odd multiples of half the pitch
    // carry energy, then a 25 ms median so one stray frame cannot split a note. Each frame's
    // check reads only the take, so the frames are checked in parallel; the count is taken after.
    let (raw, octave_down): (Vec<Option<f32>>, usize) = match how {
        #[cfg(test)]
        Frames::Reference => {
            let mut octave_down = 0usize;
            let raw: Vec<Option<f32>> = path
                .iter()
                .map(|f| {
                    let m = f.midi.filter(|_| f.level_dbfs >= gate)?;
                    let hz = midi_to_hz(m);
                    let centre = (f.t_s * sr).round() as usize;
                    let high =
                        hz / 2.0 >= PITCH_BAND_HZ.0 && subharmonic_db(x, sample_rate, centre, hz).is_some_and(|d| d > OCTAVE_SUB_DB);
                    octave_down += usize::from(high);
                    Some(if high { m - 12.0 } else { m })
                })
                .collect();
            (raw, octave_down)
        }
        Frames::Threads(_) => {
            let check = |_: &mut (), f: &PathFrame| {
                let m = f.midi.filter(|_| f.level_dbfs >= gate)?;
                let hz = midi_to_hz(m);
                let centre = (f.t_s * sr).round() as usize;
                let high = hz / 2.0 >= PITCH_BAND_HZ.0 && subharmonic_db(x, sample_rate, centre, hz).is_some_and(|d| d > OCTAVE_SUB_DB);
                Some((if high { m - 12.0 } else { m }, high))
            };
            let checked = map_in_order(&path, how.threads(path.len(), 0), || (), check);
            (checked.iter().map(|c| c.map(|(m, _)| m)).collect(), checked.iter().flatten().filter(|(_, high)| *high).count())
        }
    };
    let pitch: Vec<Option<f32>> =
        (0..raw.len()).map(|i| raw[i].and_then(|_| voiced_median(&raw, i.saturating_sub(2), i + 3, 1))).collect();
    // Level: 25 ms mean in dB.
    let level: Vec<f32> = (0..path.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(2), (i + 3).min(path.len()));
            path[a..b].iter().map(|f| f.level_dbfs).sum::<f32>() / (b - a) as f32
        })
        .collect();

    let hop = PATH_HOP_S;
    let frames_of = |s: f32| (s / hop).round() as usize;
    let mut segments = Vec::new();
    for run in voiced_runs(&pitch, frames_of(MAX_GAP_S)) {
        split_dips(&level, run, &mut segments);
    }
    let mut spans = Vec::new();
    for seg in segments {
        split_steps(&pitch, seg, frames_of(STEP_HOLD_S), &mut spans);
    }
    let spans = merge_short(spans, &pitch, frames_of(MIN_NOTE_S));

    // Timbre frames every 10 ms.
    let x10k = if sample_rate == LPC_RATE { x.to_vec() } else { to_lpc(x, sample_rate, LPC_RATE) };
    let lpc_len = (LPC_FRAME_S * LPC_RATE as f32) as usize;
    let n_fft = ((0.032 * sr) as usize).next_power_of_two().clamp(256, 16384);
    let fft = FftPlanner::<f32>::new().plan_fft_forward(n_fft);
    let hann: Vec<f32> = (0..n_fft).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (n_fft - 1) as f32).cos()).collect();
    let bin_hz = sr / n_fft as f32;
    let mut avg = vec![0.0f64; n_fft / 2 + 1];
    let mut avg_frames = 0usize;
    let step = (FRAME_HOP_S / hop).round().max(1.0) as usize;
    let mut frames = Vec::new();
    // One timbre frame from the path frame at `k`, on one thread's FFT buffer and scratch: its
    // reading, and for a voiced frame the power spectrum the take's average adds.
    let zero = Complex::new(0.0f32, 0.0);
    let scratch_len = fft.get_inplace_scratch_len();
    let timbre = |(buf, scratch): &mut (Vec<Complex<f32>>, Vec<Complex<f32>>), &k: &usize| {
        let t_s = path[k].t_s;
        let mut f = VoiceFrame { t_s, midi: pitch[k], level_dbfs: level[k], f1_hz: None, f2_hz: None, f3_hz: None, centroid_hz: None };
        let mut voiced_power = None;
        if level[k] >= gate {
            let start = (t_s * sr) as isize - n_fft as isize / 2;
            for (i, slot) in buf.iter_mut().enumerate() {
                let v = usize::try_from(start + i as isize).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0);
                *slot = Complex::new(v * hann[i], 0.0);
            }
            fft.process_with_scratch(buf, scratch);
            let power: Vec<f32> = buf[..=n_fft / 2].iter().map(|c| c.norm_sqr()).collect();
            f.centroid_hz = centroid(&power, bin_hz);
            if pitch[k].is_some() {
                let c = (t_s * LPC_RATE as f32) as isize - lpc_len as isize / 2;
                let seg: Vec<f32> =
                    (0..lpc_len).map(|i| usize::try_from(c + i as isize).ok().and_then(|j| x10k.get(j)).copied().unwrap_or(0.0)).collect();
                [f.f1_hz, f.f2_hz, f.f3_hz] = formants_of(&seg, LPC_RATE);
                voiced_power = Some(power);
            }
        }
        (f, voiced_power)
    };
    let ks: Vec<usize> = (0..path.len()).step_by(step).collect();
    match how {
        #[cfg(test)]
        Frames::Reference => {
            let mut buf = vec![Complex::new(0.0f32, 0.0); n_fft];
            for k in (0..path.len()).step_by(step) {
                let t_s = path[k].t_s;
                let mut f = VoiceFrame { t_s, midi: pitch[k], level_dbfs: level[k], f1_hz: None, f2_hz: None, f3_hz: None, centroid_hz: None };
                if level[k] >= gate {
                    let start = (t_s * sr) as isize - n_fft as isize / 2;
                    for (i, slot) in buf.iter_mut().enumerate() {
                        let v = usize::try_from(start + i as isize).ok().and_then(|j| x.get(j)).copied().unwrap_or(0.0);
                        *slot = Complex::new(v * hann[i], 0.0);
                    }
                    fft.process(&mut buf);
                    let power: Vec<f32> = buf[..=n_fft / 2].iter().map(|c| c.norm_sqr()).collect();
                    f.centroid_hz = centroid(&power, bin_hz);
                    if pitch[k].is_some() {
                        for (a, p) in avg.iter_mut().zip(&power) {
                            *a += f64::from(*p);
                        }
                        avg_frames += 1;
                        let c = (t_s * LPC_RATE as f32) as isize - lpc_len as isize / 2;
                        let seg: Vec<f32> = (0..lpc_len)
                            .map(|i| usize::try_from(c + i as isize).ok().and_then(|j| x10k.get(j)).copied().unwrap_or(0.0))
                            .collect();
                        let [f1, f2, f3] = formants_of(&seg, LPC_RATE);
                        f.f1_hz = f1;
                        f.f2_hz = f2;
                        f.f3_hz = f3;
                    }
                }
                frames.push(f);
            }
        }
        Frames::Threads(_) => {
            let work_bytes = (n_fft + scratch_len) * std::mem::size_of::<Complex<f32>>();
            let threads = how.threads(ks.len(), work_bytes);
            for group in ks.chunks(threads * TIMBRE_FRAMES_PER_THREAD) {
                for (f, power) in map_in_order(group, threads, || (vec![zero; n_fft], vec![zero; scratch_len]), timbre) {
                    if let Some(power) = power {
                        for (a, p) in avg.iter_mut().zip(&power) {
                            *a += f64::from(*p);
                        }
                        avg_frames += 1;
                    }
                    frames.push(f);
                }
            }
        }
    }

    let avg: Vec<f32> = avg.iter().map(|&v| (v / avg_frames.max(1) as f64) as f32).collect();
    let centroid_hz = (avg_frames > 0).then(|| centroid(&avg, bin_hz)).flatten();
    let tilt = (avg_frames > 0).then(|| tilt_db_per_octave(&avg, bin_hz)).flatten();
    let hf_ratio_db = (avg_frames > 0).then(|| band_ratio_db(&avg, bin_hz)).flatten();
    let voiced_count = frames.iter().filter(|f| f.midi.is_some()).count();
    let f2_share = frames.iter().filter(|f| f.midi.is_some() && f.f2_hz.is_some()).count() as f32 / voiced_count.max(1) as f32;
    let closed_mouth_hum = voiced_count > 0 && f2_share < HUM_F2_SHARE && hf_ratio_db.is_some_and(|r| r < HUM_HF_RATIO_DB);
    let median_f0 = median(&pitch.iter().flatten().map(|&m| midi_to_hz(m)).collect::<Vec<_>>());
    let high = median_f0.is_some_and(|f| f > HIGH_PITCH_HZ);
    if high && !closed_mouth_hum {
        warnings.push(format!(
            "the line sits at {:.0} Hz, above {HIGH_PITCH_HZ:.0}: formants read there follow the harmonics, so their \
             confidence is halved",
            median_f0.unwrap_or(0.0)
        ));
    }
    let formants_over = |fs: &[&VoiceFrame], f0: Option<f32>| -> Option<Formants> {
        if closed_mouth_hum {
            return None;
        }
        aggregate_formants(fs, f0, high)
    };

    let mut notes = Vec::new();
    for (i, &(a, b)) in spans.iter().enumerate() {
        let next_start = spans.get(i + 1).map_or(path.len(), |s| s.0);
        let prev_end = if i == 0 { 0 } else { spans[i - 1].1 + 1 };
        let Some(midi) = voiced_median(&pitch, a, b + 1, 1) else { continue };
        let nearest = midi.round().clamp(0.0, 127.0) as i32;
        let (key, fold_octaves) = fold_key(nearest);
        let half = a + (b - a) / 2;
        let held = median(&level[half..=b]).unwrap_or(level[b]);
        let p = (a..=b).max_by(|&i, &j| level[i].total_cmp(&level[j])).unwrap_or(a);
        let peak = level[p];

        // Onset: from up to 100 ms before voicing, 10% (-20 dB) to 90% (-0.92 dB) of the peak.
        let s = prev_end.max(a.saturating_sub(20));
        let first10 = (s..=p).find(|&i| level[i] >= peak - 20.0);
        let first90 = (s..=p).find(|&i| level[i] >= peak - 0.92);
        let (onset_rise_ms, onset_slope_db_per_s) = match (first10, first90) {
            (Some(i10), Some(i90)) if i10 > s => {
                let slope = (p > i10).then(|| r1((peak - level[i10]) / ((p - i10) as f32 * hop)));
                (Some(((i90 - i10) as f32 * hop * 1000.0).round()), slope)
            }
            _ => (None, None),
        };
        // Release: last frame within 3 dB of the held level, to 20 dB under it.
        let t0 = (a..=b).rev().find(|&i| level[i] >= held - 3.0).unwrap_or(b);
        let limit = next_start.min(t0 + (2.0 / hop) as usize).min(level.len());
        let release_ms = (t0..limit).find(|&j| level[j] <= held - 20.0).map(|j| ((j - t0) as f32 * hop * 1000.0).round());
        let glide_in_semitones = (b + 1 - a >= 24).then(|| voiced_median(&pitch, a, a + 8, 4).map(|g| r2(g - midi))).flatten();
        let vibrato = note_vibrato(&path.iter().map(|f| f.t_s).collect::<Vec<_>>(), &pitch, a, b, midi);
        let note_frames: Vec<&VoiceFrame> =
            frames.iter().filter(|f| f.t_s >= path[a].t_s && f.t_s <= path[b].t_s && f.level_dbfs >= held - 10.0).collect();
        notes.push(VoiceNote {
            start_s: r3(path[a].t_s),
            end_s: r3(path[b].t_s),
            midi: r2(midi),
            nearest: nearest as u8,
            cents_off: ((midi - nearest as f32) * 100.0).round(),
            key,
            fold_octaves,
            level_dbfs: r1(held),
            peak_dbfs: r1(peak),
            onset_rise_ms,
            onset_slope_db_per_s,
            release_ms,
            glide_in_semitones,
            vibrato,
            formants: formants_over(&note_frames, Some(midi_to_hz(midi))),
        });
    }

    let voiced_frames: Vec<&VoiceFrame> = frames.iter().filter(|f| f.midi.is_some()).collect();
    let take_formants = formants_over(&voiced_frames, median_f0);
    if let (Some(fm), Some(f0)) = (&take_formants, median_f0) {
        let share = f1_resolution(f0, fm.f1_hz);
        if share > F1_RESOLUTION_WARN {
            warnings.push(format!(
                "F1 {:.0} Hz is sampled by harmonics {f0:.0} Hz apart: LPC lands it on a nearby harmonic, so it can be off \
                 by up to {:.0}% however steady it reads; the confidence is lowered to match",
                fm.f1_hz,
                share * 100.0
            ));
        }
    }
    let note = if closed_mouth_hum {
        format!(
            "closed-mouth hum: {:.0} dB of the energy is above 1 kHz and a second resonance shows in {:.0}% of the voiced \
             frames, so the take gives pitch, vibrato and dynamics but no formants. Sing an open vowel (ah, oh, ee) for \
             formants.",
            hf_ratio_db.unwrap_or(0.0),
            f2_share * 100.0
        )
    } else if take_formants.is_none() {
        "too few voiced frames for a formant reading".to_string()
    } else {
        "formants from an order-12 LPC fit at 10 kHz, median over the voiced frames".to_string()
    };
    if octave_down > 0 {
        warnings.push(format!(
            "{} of {} voiced 5 ms frames tracked an octave high (energy at the odd multiples of half their pitch) and \
             were read an octave lower",
            octave_down,
            raw.iter().flatten().count()
        ));
    }
    if notes.is_empty() {
        warnings.push("no notes found: nothing voiced held for 60 ms above the gate".into());
    }
    VoiceAnalysis {
        sample_rate,
        duration_s: r2(duration_s),
        peak_dbfs: r1(peak_dbfs),
        gate_dbfs: r1(gate),
        notes,
        timbre: Timbre {
            centroid_hz: centroid_hz.map(|c| c.round()),
            tilt_db_per_octave: tilt.map(r1),
            hf_ratio_db: hf_ratio_db.map(r1),
            closed_mouth_hum,
            formants: take_formants,
            note,
        },
        frames,
        warnings,
    }
}

/// Runs of voiced frames, bridging unvoiced gaps of up to `max_gap` frames. Inclusive ends.
fn voiced_runs(pitch: &[Option<f32>], max_gap: usize) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut cur: Option<(usize, usize)> = None;
    for (i, p) in pitch.iter().enumerate() {
        if p.is_none() {
            continue;
        }
        cur = match cur {
            Some((a, b)) if i - b <= max_gap + 1 => Some((a, i)),
            Some(run) => {
                runs.push(run);
                Some((i, i))
            }
            None => Some((i, i)),
        };
    }
    runs.extend(cur);
    runs
}

/// Split `seg` at its deepest level dip that sits more than `DIP_DB` under the loudest frame on
/// each side, then split each half the same way.
fn split_dips(level: &[f32], seg: (usize, usize), out: &mut Vec<(usize, usize)>) {
    let (a, b) = seg;
    let mut best: Option<(usize, f32)> = None;
    if b > a + 2 {
        let mut left_max = level[a];
        // Loudest frame from each index to the end.
        let mut right_max = vec![f32::MIN; b + 2 - a];
        for i in (a..=b).rev() {
            right_max[i - a] = level[i].max(right_max[i + 1 - a]);
        }
        for m in a + 1..b {
            left_max = left_max.max(level[m - 1]);
            let depth = left_max.min(right_max[m + 1 - a]) - level[m];
            if depth > DIP_DB && best.is_none_or(|(_, d)| depth > d) {
                best = Some((m, depth));
            }
        }
    }
    match best {
        Some((m, _)) => {
            split_dips(level, (a, m - 1), out);
            split_dips(level, (m + 1, b), out);
        }
        None => out.push(seg),
    }
}

/// Split `seg` where the pitch steps by `STEP_SEMITONES` or more: every voiced frame of the next
/// `hold` frames stays that far, on one side, from the median of the note so far (its last
/// `NOTE_MEMORY_S` at most). Judging against the note rather than the last few frames keeps a
/// short excursion from splitting the note on its way back.
fn split_steps(pitch: &[Option<f32>], seg: (usize, usize), hold: usize, out: &mut Vec<(usize, usize)>) {
    let (a, b) = seg;
    let memory = (NOTE_MEMORY_S / PATH_HOP_S) as usize;
    let mut start = a;
    let mut i = a + hold;
    while i + hold <= b + 1 {
        let behind = voiced_median(pitch, start.max(i.saturating_sub(memory)), i, hold / 2);
        let ahead: Vec<f32> = pitch[i..i + hold].iter().flatten().copied().collect();
        let stepped = behind.is_some_and(|m| {
            ahead.len() >= hold / 2
                && pitch[i].is_some()
                && (ahead.iter().all(|&p| p - m >= STEP_SEMITONES) || ahead.iter().all(|&p| m - p >= STEP_SEMITONES))
        });
        if stepped && i > start {
            out.push((start, i - 1));
            start = i;
            i += hold;
        } else {
            i += 1;
        }
    }
    out.push((start, b));
}

/// Notes under `min` frames join the next note when they touch it, and are dropped otherwise.
/// A note under `SCOOP_MAX_S` whose pitch moves `STEP_SEMITONES` or more across it, touching the
/// next note, is a scoop into that note and joins it too.
fn merge_short(spans: Vec<(usize, usize)>, pitch: &[Option<f32>], min: usize) -> Vec<(usize, usize)> {
    let scoop = (SCOOP_MAX_S / PATH_HOP_S) as usize;
    let moving = |a: usize, b: usize| {
        let p: Vec<f32> = pitch[a..=b].iter().flatten().copied().collect();
        p.iter().copied().fold(f32::MIN, f32::max) - p.iter().copied().fold(f32::MAX, f32::min) >= STEP_SEMITONES
    };
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut carry: Option<usize> = None;
    for (i, &(a, b)) in spans.iter().enumerate() {
        let a = carry.take().unwrap_or(a);
        let touches_next = spans.get(i + 1).is_some_and(|n| n.0 == b + 1);
        if touches_next && (b + 1 - a < min || (b + 1 - a < scoop && moving(a, b))) {
            carry = Some(a);
        } else if b + 1 - a >= min {
            out.push((a, b));
        }
    }
    out
}

/// Vibrato of the note `a..=b`, read past its first 60 ms and before its last 30 ms.
fn note_vibrato(ts: &[f32], pitch: &[Option<f32>], a: usize, b: usize, midi: f32) -> Option<VoiceVibrato> {
    let hop = PATH_HOP_S;
    if ((b + 1 - a) as f32) * hop < MIN_VIBRATO_S {
        return None;
    }
    let (from, to) = (a + (0.06 / hop) as usize, b.saturating_sub((0.03 / hop) as usize));
    let pts: Vec<(f32, f32)> = (from..=to).filter_map(|i| pitch[i].map(|p| (ts[i], (p - midi) * 100.0))).collect();
    if pts.len() < 40 {
        return None;
    }
    let (t, c): (Vec<f32>, Vec<f32>) = pts.iter().copied().unzip();
    let (rate, depth, p2p) = modulation(&t, &c);
    if depth < VIBRATO_MIN_CENTS || !(VIBRATO_RATE_HZ.0..=VIBRATO_RATE_HZ.1).contains(&rate) {
        return None;
    }
    // Onset: the first one-period window whose swing reaches 60% of the depth.
    let n = t.len() as f32;
    let (mt, mc) = (t.iter().sum::<f32>() / n, c.iter().sum::<f32>() / n);
    let var: f32 = t.iter().map(|x| (x - mt).powi(2)).sum();
    let slope = if var > 0.0 { t.iter().zip(&c).map(|(x, y)| (x - mt) * (y - mc)).sum::<f32>() / var } else { 0.0 };
    let r: Vec<f32> = t.iter().zip(&c).map(|(x, y)| y - mc - slope * (x - mt)).collect();
    let w = ((1.0 / rate / hop).round() as usize).max(4);
    let onset_ms = (0..r.len().saturating_sub(w)).find_map(|i| {
        let win = &r[i..i + w];
        let swing = (win.iter().copied().fold(f32::MIN, f32::max) - win.iter().copied().fold(f32::MAX, f32::min)) / 2.0;
        (swing >= 0.6 * depth).then(|| ((t[i] - ts[a]) * 1000.0).round())
    });
    Some(VoiceVibrato { rate_hz: r1(rate), depth_cents: r1(depth), peak_to_peak_cents: p2p.round(), onset_ms })
}

fn rel_mad(v: &[f32], m: f32) -> f32 {
    median(&v.iter().map(|x| (x - m).abs()).collect::<Vec<_>>()).unwrap_or(0.0) / m.max(1.0)
}

/// How far F1 can sit from the harmonic LPC lands it on, as a share of F1: half the harmonic
/// spacing over F1.
pub fn f1_resolution(f0_hz: f32, f1_hz: f32) -> f32 {
    f0_hz / (2.0 * f1_hz.max(1.0))
}

/// Medians of F1 to F3 over `frames`, with the confidence described on `Formants`. `f0_hz` is
/// the pitch they were sung at.
fn aggregate_formants(frames: &[&VoiceFrame], f0_hz: Option<f32>, high_pitch: bool) -> Option<Formants> {
    let found: Vec<&&VoiceFrame> = frames.iter().filter(|f| f.f1_hz.is_some() && f.f2_hz.is_some()).collect();
    if found.len() < 5 {
        return None;
    }
    let f1s: Vec<f32> = found.iter().filter_map(|f| f.f1_hz).collect();
    let f2s: Vec<f32> = found.iter().filter_map(|f| f.f2_hz).collect();
    let f3s: Vec<f32> = found.iter().filter_map(|f| f.f3_hz).collect();
    let (f1, f2) = (median(&f1s)?, median(&f2s)?);
    let f3 = (f3s.len() * 2 >= found.len()).then(|| median(&f3s)).flatten();
    let share = found.len() as f32 / frames.iter().filter(|f| f.midi.is_some()).count().max(1) as f32;
    let steady = 1.0 - ((rel_mad(&f1s, f1) + rel_mad(&f2s, f2)) / 0.3).min(1.0);
    let resolved = f0_hz.map_or(1.0, |f0| {
        1.0 - ((f1_resolution(f0, f1) - F1_RESOLUTION_FULL) / (F1_RESOLUTION_NONE - F1_RESOLUTION_FULL)).clamp(0.0, 1.0)
    });
    let mut confidence = share.min(1.0) * steady * resolved;
    if high_pitch {
        confidence *= 0.5;
    }
    Some(Formants { f1_hz: f1.round(), f2_hz: f2.round(), f3_hz: f3.map(f32::round), confidence: r2(confidence), frames: found.len() })
}

fn centroid(power: &[f32], bin_hz: f32) -> Option<f32> {
    let (a, b) = ((50.0 / bin_hz).ceil() as usize, ((8000.0 / bin_hz) as usize).min(power.len() - 1));
    let (mut num, mut den) = (0.0f64, 0.0f64);
    for (k, &p) in power.iter().enumerate().take(b + 1).skip(a) {
        num += f64::from(p) * k as f64 * f64::from(bin_hz);
        den += f64::from(p);
    }
    (den > 0.0).then(|| (num / den) as f32)
}

fn band_power(power: &[f32], bin_hz: f32, lo: f32, hi: f32) -> f64 {
    let (a, b) = ((lo / bin_hz).ceil() as usize, ((hi / bin_hz) as usize).min(power.len() - 1));
    power.get(a..=b.max(a).min(power.len() - 1)).map_or(0.0, |s| s.iter().map(|&p| f64::from(p)).sum())
}

/// Energy from 1 to 5 kHz against 50 Hz to 5 kHz, dB.
fn band_ratio_db(power: &[f32], bin_hz: f32) -> Option<f32> {
    let top = 5000.0f32.min(bin_hz * (power.len() - 1) as f32);
    let total = band_power(power, bin_hz, 50.0, top);
    (total > 0.0).then(|| (10.0 * (band_power(power, bin_hz, 1000.0, top).max(1e-30) / total).log10()) as f32)
}

/// Least-squares slope of the octave-band levels centred 125 Hz to 4 kHz, dB per octave.
fn tilt_db_per_octave(power: &[f32], bin_hz: f32) -> Option<f32> {
    let nyquist = bin_hz * (power.len() - 1) as f32;
    let pts: Vec<(f32, f32)> = (0..6)
        .map(|i| 125.0 * 2f32.powi(i))
        .filter(|&c| c * std::f32::consts::SQRT_2 <= nyquist)
        .filter_map(|c| {
            let p = band_power(power, bin_hz, c / std::f32::consts::SQRT_2, c * std::f32::consts::SQRT_2);
            (p > 0.0).then(|| ((c / 125.0).log2(), (10.0 * p.log10()) as f32))
        })
        .collect();
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len() as f32;
    let (mx, my) = (pts.iter().map(|p| p.0).sum::<f32>() / n, pts.iter().map(|p| p.1).sum::<f32>() / n);
    let var: f32 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
    Some(pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f32>() / var)
}

/// Resample with a Blackman-windowed sinc low-passed at 45% of the lower rate.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    // A zero rate gives no samples (the old routine gave none for `to` 0 and ran out of memory
    // for `from` 0).
    if from == 0 || to == 0 {
        return Vec::new();
    }
    Resampler::new(from, to).run(x)
}

/// A `Resampler` keeps a table of at most this many taps; past it, each tap is worked out where it
/// is used. 48 or 192 kHz to 10 kHz keep 5 x 87 and 5 x 343 taps, 44.1 kHz 100 x 81.
const MAX_KERNEL_TAPS: usize = 1 << 18;

/// One tap of the resampling kernel: a sinc low-passed at `fc` (a fraction of the input rate),
/// under a Blackman window `half` samples each side, at `d` input samples from the output
/// sample's position, with the gain of 2 fc.
fn tap(fc: f64, half: f64, d: f64) -> f64 {
    let arg = 2.0 * fc * d;
    let sinc = if arg.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * arg).sin() / (std::f64::consts::PI * arg) };
    let w = 0.42 + 0.5 * (std::f64::consts::PI * d / half).cos() + 0.08 * (2.0 * std::f64::consts::PI * d / half).cos();
    2.0 * fc * sinc * w
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// `resample` for one pair of rates, its taps worked out once per phase. Output sample m sits at
/// input position m from / to = q + r / to, q whole and 0 <= r < to, and reads the input samples
/// q + j for j from -half (or 1 - half when r > 0) to half. The taps depend on nothing but the two
/// rates and r, and r takes to / gcd(from, to) values: 5 from 48 or 192 kHz to 10 kHz, 100 from
/// 44.1 kHz. So the table holds one row per value of r, built here for this pair of rates; it is
/// never shared with another pair.
///
/// The old routine (`resample_reference` in the tests) worked every tap out for every output
/// sample from m as f64 times from / to. That position carries a rounding error of up to half an
/// ulp of m from / to, which the table's exact remainder does not; with the taps' products
/// grouped differently too, outputs agree within the tolerance the tests state, not bit for bit.
pub(crate) struct Resampler {
    from: u32,
    to: u32,
    fc: f64,
    half: usize,
    /// gcd(from, to): the remainder r of row p is p times this.
    g: u64,
    /// One row of 2 half + 1 taps for each remainder, tap i at input offset i - half; empty when
    /// that passes `MAX_KERNEL_TAPS`.
    kernel: Vec<f64>,
}

impl Resampler {
    pub(crate) fn new(from: u32, to: u32) -> Self {
        let fc = 0.45 * f64::from(from.min(to)) / f64::from(from);
        let half = (4.0 / fc).ceil();
        let g = gcd(u64::from(from), u64::from(to)).max(1);
        let rows = u64::from(to) / g;
        let width = 2 * half as usize + 1;
        let kernel = if (rows as usize).saturating_mul(width) <= MAX_KERNEL_TAPS {
            (0..rows)
                .flat_map(|p| {
                    let frac = (p * g) as f64 / f64::from(to);
                    (0..width).map(move |i| tap(fc, half, (i as f64 - half) - frac))
                })
                .collect()
        } else {
            Vec::new()
        };
        Self { from, to, fc, half: half as usize, g, kernel }
    }

    /// How many output samples `n` input samples give: the old routine's count, from the same
    /// float division.
    pub(crate) fn len_out(&self, n: usize) -> usize {
        (n as f64 / (f64::from(self.from) / f64::from(self.to))).floor() as usize
    }

    /// Every output sample of `x`.
    pub(crate) fn run(&self, x: &[f32]) -> Vec<f32> {
        self.run_range(x, 0..self.len_out(x.len()))
    }

    /// The output samples `range` of `x` alone: each is what `run` gives at that index.
    pub(crate) fn run_range(&self, x: &[f32], range: std::ops::Range<usize>) -> Vec<f32> {
        range.map(|m| self.sample(x, m)).collect()
    }

    fn sample(&self, x: &[f32], m: usize) -> f32 {
        let (from, to) = (u64::from(self.from), u64::from(self.to));
        let at = m as u64 * from;
        let (q, r) = ((at / to) as i64, at % to);
        let half = self.half as i64;
        let first = if r == 0 { -half } else { 1 - half };
        let (lo, hi) = (first.max(-q), half.min(x.len() as i64 - 1 - q));
        if lo > hi {
            return 0.0;
        }
        let xs = &x[(q + lo) as usize..=(q + hi) as usize];
        let mut acc = 0.0f64;
        if self.kernel.is_empty() {
            let frac = r as f64 / to as f64;
            for (j, &v) in (lo..=hi).zip(xs) {
                acc += f64::from(v) * tap(self.fc, half as f64, j as f64 - frac);
            }
        } else {
            let width = 2 * self.half + 1;
            let row = &self.kernel[(r / self.g) as usize * width..][..width];
            for (&v, k) in xs.iter().zip(&row[(lo + half) as usize..=(hi + half) as usize]) {
                acc += f64::from(v) * k;
            }
        }
        acc as f32
    }
}

/// Power at the odd multiples of `f0 / 2` (1 to 7) against power at the multiples of `f0` (1 to
/// 4), dB, over a Hann window of four periods of `f0 / 2` centred on sample `centre`. A pitch
/// read an octave high leaves the true fundamental and odd harmonics at the odd multiples; a
/// right one leaves only leakage there.
fn subharmonic_db(x: &[f32], sample_rate: u32, centre: usize, f0: f32) -> Option<f32> {
    let sr = sample_rate as f32;
    let len = ((8.0 * sr / f0) as usize).max(16);
    let start = centre.checked_sub(len / 2)?;
    let seg = x.get(start..start + len)?;
    let windowed: Vec<f32> =
        seg.iter().enumerate().map(|(i, &v)| v * (0.5 - 0.5 * (2.0 * PI * i as f32 / (len - 1) as f32).cos())).collect();
    // Goertzel: one multiply-add per sample and frequency.
    let power = |hz: f32| {
        let c = 2.0 * (2.0 * PI * hz / sr).cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &v in &windowed {
            let s = v + c * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        (s1 * s1 + s2 * s2 - c * s1 * s2).max(0.0)
    };
    let half = f0 / 2.0;
    let odd: f32 = [1.0, 3.0, 5.0, 7.0].iter().map(|k| power(k * half)).sum();
    let even: f32 = [2.0, 4.0, 6.0, 8.0].iter().map(|k| power(k * half)).sum();
    (even > 0.0).then(|| 10.0 * (odd.max(1e-30) / even).log10())
}

/// Predictor coefficients a[0] = 1, a[1..=order] by the autocorrelation method.
fn lpc(frame: &[f32], order: usize) -> Option<Vec<f64>> {
    let n = frame.len();
    if n <= order {
        return None;
    }
    // Pre-emphasis, then a Hamming window.
    let y: Vec<f64> = (0..n)
        .map(|i| {
            let pre = f64::from(frame[i]) - if i > 0 { 0.97 * f64::from(frame[i - 1]) } else { 0.0 };
            pre * (0.54 - 0.46 * (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos())
        })
        .collect();
    let mut r: Vec<f64> = (0..=order).map(|k| y.iter().zip(&y[k..]).map(|(a, b)| a * b).sum()).collect();
    if r[0] <= 1e-12 {
        return None;
    }
    r[0] *= 1.0 + 1e-9;
    let mut a = vec![0.0f64; order + 1];
    a[0] = 1.0;
    let mut err = r[0];
    for i in 1..=order {
        let acc: f64 = (1..i).map(|j| a[j] * r[i - j]).sum::<f64>() + r[i];
        let k = -acc / err;
        let prev = a.clone();
        for j in 1..i {
            a[j] = prev[j] + k * prev[i - j];
        }
        a[i] = k;
        err *= 1.0 - k * k;
        if err <= 0.0 {
            return None;
        }
    }
    Some(a)
}

/// Roots of the monic polynomial z^n + c[1] z^(n-1) + ... + c[n], by Durand-Kerner.
fn poly_roots(c: &[f64]) -> Vec<Complex<f64>> {
    let n = c.len() - 1;
    let eval = |z: Complex<f64>| c.iter().fold(Complex::new(0.0, 0.0), |acc, &k| acc * z + k);
    let seed = Complex::new(0.4, 0.9);
    let mut z: Vec<Complex<f64>> = (0..n).map(|i| seed.powu(i as u32 + 1)).collect();
    for _ in 0..500 {
        let mut moved = 0.0f64;
        for i in 0..n {
            let mut den = Complex::new(1.0, 0.0);
            for j in 0..n {
                if i != j {
                    den *= z[i] - z[j];
                }
            }
            if den.norm() < 1e-300 {
                continue;
            }
            let d = eval(z[i]) / den;
            z[i] -= d;
            moved = moved.max(d.norm());
        }
        if moved < 1e-12 {
            break;
        }
    }
    z
}

/// F1 to F3 of one frame sampled at `rate`: the LPC roots in the upper half plane between 90 Hz
/// and 4.7 kHz with bandwidth under `MAX_FORMANT_BW_HZ`, lowest first.
pub fn formants_of(frame: &[f32], rate: u32) -> [Option<f32>; 3] {
    let Some(a) = lpc(frame, LPC_ORDER) else { return [None; 3] };
    let fs = f64::from(rate);
    let mut cands: Vec<f64> = poly_roots(&a)
        .into_iter()
        .filter(|z| z.im > 0.0)
        .filter_map(|z| {
            let hz = z.arg() * fs / (2.0 * std::f64::consts::PI);
            let bw = -(fs / std::f64::consts::PI) * z.norm().ln();
            (hz > FORMANT_BAND_HZ.0 && hz < FORMANT_BAND_HZ.1 && bw > 0.0 && bw < MAX_FORMANT_BW_HZ).then_some(hz)
        })
        .collect();
    cands.sort_by(f64::total_cmp);
    [0, 1, 2].map(|i| cands.get(i).map(|&f| f as f32))
}

/// Audio the harmonics are read from (`cpp_db`, `tilt_db`, `h1_a1_db`), seconds: two periods of the
/// lowest pitch searched (65 Hz is 30.8 ms) and more. The spectral envelope reads less of it
/// (`EnvelopeWindow`).
pub const LIVE_WINDOW_S: f32 = 0.04;
/// How long the envelope's window rises, and then how long it falls, seconds. It is read twice, ending
/// at the newest sample and half a period before it (`EnvelopeWindow::Lopsided`).
pub const ENVELOPE_RISE_S: f32 = 0.022;
pub const ENVELOPE_FALL_S: f32 = 0.005;
/// How much of the envelope's power the newer of those two readings gives; the older gives the rest.
pub const ENVELOPE_NEWER_SHARE: f32 = 0.6;
/// The live level is the RMS of the newest this much, seconds.
pub const LIVE_LEVEL_S: f32 = 0.02;
/// Live levels are floored here, dBFS.
pub const LIVE_FLOOR_DBFS: f32 = -100.0;
/// The live formant frame ends this many 10 kHz samples before the newest, clear of the
/// resampler's truncated kernel at the edge (its half-length is under 16 samples from 16 kHz up).
const LIVE_EDGE: usize = 16;
/// The live spectrum (band levels, the share above `HF_SPLIT_HZ`, the HF centroid) reads the
/// newest this much, seconds, rounded up to a power of two in samples (1024 at 48 kHz, 21.3 ms).
pub const LIVE_SPECTRUM_S: f32 = 0.02;
/// Where the high band starts for the unvoiced reading and the HF centroid, Hz. A fricative ("s",
/// "sh", "f") puts most of its energy above it; a vowel's F1 and its strong low harmonics sit
/// under it.
pub const HF_SPLIT_HZ: f32 = 2000.0;
/// The high band and the share's whole band stop here, or at Nyquist below it, Hz.
pub const HF_TOP_HZ: f32 = 10_000.0;
/// The share's whole band starts here, Hz, under the lowest pitch searched by a third of an octave.
const SHARE_FLOOR_HZ: f32 = 50.0;
/// A frame at or above the gate with no pitch found and at least this share of its power above
/// `HF_SPLIT_HZ` reads as unvoiced. Design value, checked on synthetic input only
/// (`the_unvoiced_reading_tells_a_fricative_from_a_vowel`): the synthetic "s" and "sh" read 0.98
/// or more, the "ah" fixture under 0.001. A real voice is brighter than the fixture; how far, on
/// the SM7dB, is not measured.
pub const UNVOICED_HF_SHARE: f32 = 0.5;
/// An unvoiced reading also needs at least this spectral flatness from `HF_SPLIT_HZ` to
/// `HF_TOP_HZ`: noise spreads over the band, while a bright vowel's harmonics stand apart in it.
/// Without it a bass singing "e" and "i" in fast arpeggios, where the tracker lost the pitch,
/// read unvoiced with 50 to 73% of the power high and passed Sing's hiss switch (VocalSet m8,
/// replayed on the synth 2026-12-18). Measured offline over 20 ms Hann frames on 2026-12-18:
/// VocalSet's bright vowel frames (consonant level over -62 dBFS, share at least 0.5) read at
/// most 0.017 (n 1080); the same frames on his SM7dB takes read 0.020, 0.073, 0.20 and 0.22 at
/// the 1st percentile by take, and GTSinger's unpitched bright frames in 90 sung phrases 0.067 at
/// the 5th (99.2% at or over 0.03, n 4392). The threshold is a design value between them.
pub const UNVOICED_HF_FLATNESS: f32 = 0.03;
/// Where the consonant level's band starts, Hz: above the F3 of most vowels.
pub const CONSONANT_FROM_HZ: f32 = 2500.0;
/// Where the breath reading's air band starts, Hz: it sets the power from here to `HF_TOP_HZ`
/// against the power from `HF_SPLIT_HZ` up to here. A sung tone's upper harmonics sit mostly
/// under it and a breathy voice's noise runs on above it. On VocalSet's 20 trained singers, read
/// through this reader on 2026-12-17, breathy singing read 9.0 to 13.9 dB higher than standard,
/// loud, soft, straight and belted singing (tick medians by sex, voiced ticks smoothed 150 ms), and
/// above standard, loud, soft and straight singing in each of the 20 singers.
pub const AIR_SPLIT_HZ: f32 = 5000.0;
/// The cepstral peak prominence reads the dB spectrum up to here, Hz. Above it the mic's own top
/// end and an "s" carry little of the voice's periodicity. Over GTSinger's three English singers,
/// breathy against plain (2026-12-17, per tick, the live reader's own frames), the reading to 8 kHz
/// separated 0.716, 0.782 and 0.882 (AUC) where the reading to Nyquist gave 0.693, 0.769 and 0.888.
pub const CPP_TOP_HZ: f32 = 8000.0;
/// The quefrencies, seconds, over which the cepstrum's trend line is fitted before the peak is
/// measured above it.
pub const CPP_TREND_S: [f32; 2] = [0.001, 0.02];
/// How far either side of the sung period the cepstral peak is looked for, as a share of it.
pub const CPP_PEAK_SPAN: f32 = 0.1;
/// The spectrum the cepstral peak prominence is read from is zero-padded to at least this many
/// samples.
pub const CPP_FFT_MIN: usize = 8192;
/// The spectral tilt (`LiveVoiceFrame::tilt_db`) reads the harmonics under here, Hz.
pub const TILT_TOP_HZ: f32 = 4900.0;
/// F1 of a neutral vowel, Hz, for `LiveVoiceFrame::h1_a1_db` where the formant fit finds no F1.
pub const NEUTRAL_F1_HZ: f32 = 500.0;
/// The newest audio `LiveVoiceFrame::pulse_ms` reads, seconds: three pulses of a 25 Hz fry.
pub const PULSE_WINDOW_S: f32 = 0.1;
/// Audio before that window that only settles its filter, seconds.
const PULSE_LEAD_S: f32 = 0.02;
/// The band the pulses are read in, Hz (Ishi et al., 2008).
const PULSE_BAND_HZ: (f32, f32) = (100.0, 1500.0);
/// How far the level falls between one pulse and the next, dB, median over the window.
pub const PULSE_FALL_DB: f32 = 3.0;
/// How alike successive pulses are, as the correlation of the 10 ms about each, median: the
/// throat rings the same way after each one, where noise's peaks do not match.
pub const PULSE_ALIKE: f32 = 0.5;
/// How far the gaps between pulses stray from their median, as a share of it, median.
pub const PULSE_UNEVEN: f32 = 0.35;

/// One live reading of the newest audio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct LiveVoiceFrame {
    /// RMS of the newest `LIVE_LEVEL_S`, dBFS, floored at `LIVE_FLOOR_DBFS`.
    pub level_dbfs: f32,
    /// Pitch as a fractional MIDI note, where voiced and at or above the gate.
    pub midi: Option<f32>,
    /// F1 to F3, where voiced and at or above the gate, as `analyze` reads one frame.
    pub f1_hz: Option<f32>,
    pub f2_hz: Option<f32>,
    pub f3_hz: Option<f32>,
    /// Share of the power from 50 Hz to `HF_TOP_HZ` that lies above `HF_SPLIT_HZ`, 0 to 1, at or
    /// above the gate.
    pub hf_share: Option<f32>,
    /// Power-weighted mean frequency from `HF_SPLIT_HZ` to `HF_TOP_HZ`, Hz, at or above the gate.
    pub hf_centroid_hz: Option<f32>,
    /// Power from 5000 to 7900 Hz relative to 3000 to 5000 Hz, dB, even without pitch.
    pub hf_balance_db: Option<f32>,
    /// Strongest voiced spectral line in 1100 to 2500 Hz. Absent if that band is weak.
    pub upper_peak_hz: Option<f32>,
    /// Voiced power from 1500 to 3000 Hz relative to 900 to 1500 Hz, dB.
    pub vowel_balance_db: Option<f32>,
    /// At or above the gate, no pitch found, and `hf_share` at least `UNVOICED_HF_SHARE`.
    pub unvoiced: bool,
    /// The consonant level, dBFS: see `consonant_ms`. Read under the gate too, as the band levels
    /// are, so a silence reads low rather than absent.
    pub consonant_dbfs: f32,
    /// The consonant level as the spectrum gives it, dBFS, pitch or no pitch: `consonant_dbfs`
    /// before it is floored over the gate. A "d" or "k" burst can carry the vowel's pitch or most
    /// of its power low and still stand near its own level here; Sing reads it only for a burst
    /// before a note (`VoiceAttackMs`), never for the hiss.
    pub burst_dbfs: f32,
    /// Breath over tone, dB: the power from `AIR_SPLIT_HZ` to `HF_TOP_HZ` (or Nyquist) less the
    /// power from `HF_SPLIT_HZ` to `AIR_SPLIT_HZ`. Read only where a pitch is found at or above
    /// the gate, so an "s" or a breath alone gives none.
    pub air_db: Option<f32>,
    /// Cepstral peak prominence, dB: how far the cepstrum of the newest `LIVE_WINDOW_S` (Hann,
    /// dB spectrum to `CPP_TOP_HZ`) peaks at the sung period over its trend line. A voice whose
    /// harmonics stand clear reads high; breath fills the gaps between them and it falls. It reads
    /// the harmonics against the noise between them, not one band against another: a synthetic
    /// breathy "ah" through a mic dark above 1.5 kHz read it within 1 dB of the bright mic's while
    /// its `air_db` fell over 10 dB. Read only where a pitch is found at or above the gate.
    pub cpp_db: Option<f32>,
    /// Spectral tilt, dB per octave: the slope of the straight line through the levels of every
    /// harmonic under `TILT_TOP_HZ` against their octaves over the pitch, from the cepstral peak's
    /// spectrum. Vocal folds that close softly, as in falsetto, put out fewer upper harmonics and
    /// read further under 0. Read only where a pitch is found at or above the gate.
    pub tilt_db: Option<f32>,
    /// H1-A1, dB: the first harmonic's level less that of the harmonic nearest the first formant
    /// (`NEUTRAL_F1_HZ` where none is found). Air leaking through folds that do not close widens the
    /// first formant and lowers its peak (Hanson, 1997), so a breathy voice reads high. Read only
    /// where a pitch is found at or above the gate.
    pub h1_a1_db: Option<f32>,
    /// The time between the voice's pulses, ms, where the newest `PULSE_WINDOW_S` holds pulses
    /// that stand apart and match (`PULSE_FALL_DB`, `PULSE_ALIKE`, `PULSE_UNEVEN`). A sung note's
    /// pulses run together and read none or a few ms; a fry's come slowly enough for the throat
    /// to fall quiet between them. Read with or without a pitch, at or above the gate: the pitch
    /// band ends at 65 Hz and fry runs under it.
    pub pulse_ms: Option<f32>,
    /// The spectral envelope: the power of the newest audio, as `EnvelopeWindow::Lopsided` weighs it
    /// (34.7 ms of it at 65 Hz, 27.5 at 1 kHz), averaged over a harmonic's spacing about each of
    /// `ENVELOPE_POINTS` frequencies, evenly spaced in octaves over `ENVELOPE_HZ`, dB. It reads the
    /// throat's shape and not the harmonics, whatever the pitch. Read only where a pitch is found at
    /// or above the gate.
    pub envelope_db: Option<[f32; ENVELOPE_POINTS]>,
    /// Pitch as `midi`, found under the gate and at most `UNDER_GATE_DB` under it: the sign of a
    /// voice too quiet to play, for learning the input trim. Every other reading stays None there.
    pub under_gate_midi: Option<f32>,
}

/// How far under the gate a pitch is still looked for, dB (`LiveVoiceFrame::under_gate_midi`).
pub const UNDER_GATE_DB: f32 = 18.0;

/// The points of `LiveVoiceFrame::envelope_db`, the same as `voice_match` in ps3300-core reads.
pub const ENVELOPE_POINTS: usize = 28;
pub const ENVELOPE_HZ: (f32, f32) = (200.0, 7000.0);
/// How far the envelope averages either side of a point: this share of the pitch, and never under
/// `ENVELOPE_LEAST_HZ`.
const ENVELOPE_SPAN: f32 = 0.6;
const ENVELOPE_LEAST_HZ: f32 = 30.0;

/// The window `LiveVoiceFrame::envelope_db` is read through.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EnvelopeWindow {
    /// The rising half of a Hann over `ENVELOPE_RISE_S`, then the falling half of one over
    /// `ENVELOPE_FALL_S`: most of its weight is on the newest audio. Of a low voice it holds
    /// two to four periods, so its reading rises and falls with where in the period it ends. Two
    /// readings half a period apart, their powers added by `ENVELOPE_NEWER_SHARE`, take most of that
    /// out.
    #[default]
    Lopsided,
    /// A symmetric Hann over `LIVE_WINDOW_S`, which every reader had before. Kept for one release, so
    /// the two can be compared (`tests/match_bands.rs` in ps3300-mcp).
    Hann,
}

/// `LiveVoiceFrame::pulse_ms` of the newest audio in `x`; None when `x` is shorter than the window
/// and its lead.
fn pulse_gap_ms(x: &[f32], sample_rate: u32) -> Option<f32> {
    let sr = sample_rate as f32;
    let need = ((PULSE_WINDOW_S + PULSE_LEAD_S) * sr) as usize;
    let x = &x[x.len().checked_sub(need)?..];
    // Averaged down to about 10 kHz, then a high-pass and a low-pass (second-order Butterworth).
    let by = (sample_rate / LPC_RATE).max(1) as usize;
    let rate = sr / by as f32;
    let mut y: Vec<f32> = x.chunks_exact(by).map(|c| c.iter().sum::<f32>() / by as f32).collect();
    for (hz, high) in [(PULSE_BAND_HZ.0, true), (PULSE_BAND_HZ.1, false)] {
        let k = (PI * hz / rate).tan();
        let root2 = std::f32::consts::SQRT_2;
        let n = 1.0 / (1.0 + k * root2 + k * k);
        let (b0, b1) = if high { (n, -2.0 * n) } else { (k * k * n, 2.0 * k * k * n) };
        let (a1, a2) = (2.0 * (k * k - 1.0) * n, (1.0 - k * root2 + k * k) * n);
        let (mut z1, mut z2) = (0.0, 0.0);
        for v in &mut y {
            let out = b0 * *v + z1;
            z1 = b1 * *v - a1 * out + z2;
            z2 = b0 * *v - a2 * out;
            *v = out;
        }
    }
    let y = &y[(PULSE_LEAD_S * rate) as usize..];
    // The level over 4 ms, every 1 ms.
    let at = |ms: usize| (ms as f32 * rate / 1000.0) as usize;
    let wide = at(4);
    let level: Vec<f32> = (0..)
        .map_while(|ms| y.get(at(ms)..at(ms) + wide))
        .map(|w| 10.0 * (w.iter().map(|v| v * v).sum::<f32>() / wide as f32 + 1e-12).log10())
        .collect();
    // Peaks: (ms, rise from the lowest 10 ms before, fall to the lowest 10 ms after).
    let low = |w: &[f32]| w.iter().copied().fold(f32::MAX, f32::min);
    let tops: Vec<(usize, f32, f32)> = (5..level.len().saturating_sub(5))
        .filter(|&i| level[i] >= level[i - 1] && level[i] > level[i + 1])
        .map(|i| (i, level[i] - low(&level[i.saturating_sub(10)..i]), level[i] - low(&level[i + 1..(i + 11).min(level.len())])))
        .collect();
    // One peak a pulse: the highest within 3 ms.
    let peaks: Vec<_> = tops.iter().filter(|a| !tops.iter().any(|b| b.0 != a.0 && b.0.abs_diff(a.0) <= 3 && level[b.0] > level[a.0])).collect();
    if median(&peaks.iter().map(|p| p.1.min(p.2)).collect::<Vec<_>>())? < PULSE_FALL_DB {
        return None;
    }
    let pulses: Vec<usize> = peaks.iter().filter(|p| p.1.max(p.2) >= 6.0).map(|p| p.0).collect();
    if pulses.len() < 3 {
        return None;
    }
    let gaps: Vec<f32> = pulses.windows(2).map(|w| (w[1] - w[0]) as f32).collect();
    let gap = median(&gaps)?;
    if median(&gaps.iter().map(|g| (g - gap).abs() / gap).collect::<Vec<_>>())? > PULSE_UNEVEN {
        return None;
    }
    let (half, slip) = (at(5), at(2) as isize);
    let about = |ms: usize, by: isize| {
        let c = (at(ms) + wide / 2) as isize + by;
        let a = usize::try_from(c - half as isize).ok()?;
        y.get(a..a + 2 * half)
    };
    let alike: Vec<f32> = pulses
        .windows(2)
        .filter_map(|w| {
            let a = about(w[0], 0)?;
            (-slip..=slip)
                .filter_map(|by| {
                    let b = about(w[1], by)?;
                    let dot = |p: &[f32], q: &[f32]| p.iter().zip(q).map(|(p, q)| p * q).sum::<f32>();
                    Some(dot(a, b) / (dot(a, a) * dot(b, b) + 1e-24).sqrt())
                })
                .reduce(f32::max)
        })
        .collect();
    (median(&alike)? >= PULSE_ALIKE).then_some(gap)
}

/// Power of a live spectrum, one-sided, scaled so a band's sum is its mean square.
struct Spectrum {
    power: Vec<f32>,
    bin_hz: f32,
}

impl Spectrum {
    // Half-open on both bands. The split bin belongs only to the upper band.
    fn split_power(&self, edges: [f32; 3]) -> Option<(f64, f64)> {
        if self.power.is_empty() || !self.bin_hz.is_finite() || self.nyquist() < edges[2] {
            return None;
        }
        let [a, b, c] = edges.map(|hz| (hz / self.bin_hz).ceil() as usize);
        let sum = |bins: &[f32]| bins.iter().map(|&x| f64::from(x)).sum::<f64>();
        let (low, high) = (sum(self.power.get(a..b)?), sum(self.power.get(b..c)?));
        (low + high).is_finite().then_some((low, high))
    }

    // Half-open bands so even a harmonic exactly at 1500 Hz counts only once.
    // The reference is this frame's power, available without looking ahead.
    fn vowel_balance_db(&self, whole: f64) -> Option<f32> {
        if !whole.is_finite() || whole <= 0.0 {
            return None;
        }
        let (low, high) = self.split_power([900., 1500., 3000.])?;
        if low + high <= whole * 0.001 {
            return None;
        }
        let floor = whole * 1e-6;
        Some((10.0 * (high.max(floor) / low.max(floor)).log10()) as f32)
    }

    /// Mean square of the band `[lo, hi]` Hz, clipped to Nyquist.
    fn band(&self, lo: f32, hi: f32) -> f64 {
        let last = self.power.len() - 1;
        let a = ((lo.max(0.0) / self.bin_hz).ceil() as usize).min(last + 1);
        let b = ((hi / self.bin_hz).floor().max(0.0) as usize).min(last);
        if a > b {
            return 0.0;
        }
        self.power[a..=b].iter().map(|&p| f64::from(p)).sum()
    }

    /// Spectral flatness of the band `[lo, hi]` Hz: the geometric mean of its bins' power over the
    /// arithmetic mean, 1 for white noise and near 0 for a few harmonics standing over silence.
    fn flatness(&self, lo: f32, hi: f32) -> Option<f32> {
        let last = self.power.len() - 1;
        let a = ((lo.max(0.0) / self.bin_hz).ceil() as usize).min(last + 1);
        let b = ((hi / self.bin_hz).floor().max(0.0) as usize).min(last);
        if a > b {
            return None;
        }
        let bins = &self.power[a..=b];
        let n = bins.len() as f64;
        let mean = bins.iter().map(|&p| f64::from(p)).sum::<f64>() / n;
        if mean <= 0.0 {
            return None;
        }
        let log_mean = bins.iter().map(|&p| f64::from(p).max(mean * 1e-12).ln()).sum::<f64>() / n;
        Some((log_mean.exp() / mean) as f32)
    }

    fn nyquist(&self) -> f32 {
        self.bin_hz * (self.power.len() - 1) as f32
    }

    /// Mean frequency of the band `[lo, hi]` weighted by power, Hz; None when it holds none.
    fn centroid(&self, lo: f32, hi: f32) -> Option<f32> {
        let last = self.power.len() - 1;
        let a = ((lo / self.bin_hz).ceil() as usize).min(last);
        let b = ((hi / self.bin_hz).floor() as usize).min(last);
        let (mut num, mut den) = (0.0f64, 0.0f64);
        for (k, &p) in self.power.iter().enumerate().take(b + 1).skip(a) {
            num += f64::from(p) * k as f64 * f64::from(self.bin_hz);
            den += f64::from(p);
        }
        (den > 1e-20).then(|| (num / den) as f32)
    }
}

/// The consonant level of a spectrum, as a mean square: the power from `CONSONANT_FROM_HZ` to
/// `HF_TOP_HZ` (or Nyquist) times that band's share of the power from 50 Hz up. A fricative, with
/// nearly all its power high, reads about its high band's level; a vowel, whose power sits low,
/// reads its high band's level less how far that band falls under the whole. One spectrum and no
/// pitch: it is continuous, needs no switch, and lags only the spectrum's half length.
fn consonant_ms(spec: &Spectrum) -> f64 {
    let top = HF_TOP_HZ.min(spec.nyquist());
    let whole = spec.band(SHARE_FLOOR_HZ, top);
    let high = spec.band(CONSONANT_FROM_HZ, top);
    if whole > 0.0 { high * high / whole } else { 0.0 }
}

/// A mean square as dBFS RMS, floored at `LIVE_FLOOR_DBFS`.
fn ms_dbfs(ms: f64) -> f32 {
    ((10.0 * ms.max(1e-30).log10()) as f32).max(LIVE_FLOOR_DBFS)
}

/// Reads a live input's newest audio every tick with the frame readers `analyze` uses: the
/// gesture pitch tracker over the 65 to 1100 Hz band, and an order-12 LPC fit at 10 kHz over a
/// 25 ms frame. A live reading has no take to judge against, so it skips what needs one: the
/// gate is a fixed level, not one under the take's peak; there is no octave check, no median
/// over neighbouring frames and no closed-mouth hum test.
///
/// A spectrum of the newest `LIVE_SPECTRUM_S` (Hann window) gives the level of any band, the
/// share of the power above `HF_SPLIT_HZ`, the HF centroid, and with the pitch the unvoiced
/// reading: a fricative has no pitch and most of its power high, while a vowel's pitch is found
/// and its power sits low. Pitch absence alone also holds for breath under a vowel's onset and for
/// the tracker's misses inside a vowel; the high share alone also holds for a bright vowel's
/// sibilance with the pitch present. Both together are what the readers give most reliably.
pub struct LiveVoice {
    tracker: PitchTracker,
    sample_rate: u32,
    gate_dbfs: f32,
    /// Added to every level read, dB (`set_trim_db`).
    trim_db: f32,
    pitch_window: usize,
    spectrum_len: usize,
    fft: std::sync::Arc<dyn rustfft::Fft<f32>>,
    hann: Vec<f32>,
    /// Hann's sum of squares times the length: a band's power sum over this is its mean square.
    norm: f64,
    /// From `sample_rate` to `LPC_RATE`, built once for this reader's rate; None at that rate.
    resampler: Option<Resampler>,
    cepstrum: Cepstrum,
}

/// What the cepstral peak prominence (`LiveVoiceFrame::cpp_db`) is read with: the newest
/// `LIVE_WINDOW_S` under a Hann window, a forward FFT of `n` (zero-padded), the dB spectrum's bins 0 to
/// `top` mirrored into an inverse FFT of 2 `top`. The envelope takes the same FFT and bins.
struct Cepstrum {
    sample_rate: f32,
    n: usize,
    top: usize,
    hann: Vec<f32>,
    /// The envelope's own window; None where it reads the `hann` spectrum.
    lopsided: Option<Vec<f32>>,
    forward: std::sync::Arc<dyn rustfft::Fft<f32>>,
    inverse: std::sync::Arc<dyn rustfft::Fft<f32>>,
    /// Seconds of quefrency per cepstrum sample.
    q_step: f32,
}

/// `EnvelopeWindow::Lopsided` at `sr` Hz, scaled to the sum of squares of `hann`: a steady sound
/// reads the same level through either.
fn lopsided(sr: u32, hann: &[f32]) -> Vec<f32> {
    let samples = |s: f32| ((s * sr as f32).round() as usize).max(1);
    let (rise, fall) = (samples(ENVELOPE_RISE_S), samples(ENVELOPE_FALL_S));
    let half = |i: usize, of: usize| 0.5 - 0.5 * (PI * i as f32 / of as f32).cos();
    let mut window: Vec<f32> = (0..rise).map(|i| half(i, rise)).chain((0..fall).map(|i| half(fall + i, fall))).collect();
    let squares = |w: &[f32]| w.iter().map(|v| f64::from(v * v)).sum::<f64>();
    let gain = (squares(hann) / squares(&window)).sqrt() as f32;
    window.iter_mut().for_each(|v| *v *= gain);
    window
}

impl Cepstrum {
    fn new(sr: u32, window: EnvelopeWindow) -> Self {
        let len = ((LIVE_WINDOW_S * sr as f32).ceil() as usize).max(2);
        let n = len.next_power_of_two().max(CPP_FFT_MIN);
        let top = ((CPP_TOP_HZ * n as f32 / sr as f32) as usize).clamp(2, n / 2);
        let hann: Vec<f32> = (0..len).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / len as f32).cos()).collect();
        let lopsided = (window == EnvelopeWindow::Lopsided).then(|| lopsided(sr, &hann));
        let mut planner = FftPlanner::<f32>::new();
        let (forward, inverse) = (planner.plan_fft_forward(n), planner.plan_fft_inverse(2 * top));
        let q_step = n as f32 / (sr as f32 * (2 * top) as f32);
        Self { sample_rate: sr as f32, n, top, hann, lopsided, forward, inverse, q_step }
    }

    /// The power spectrum of the newest samples of `x`, bins 0 to `top`; None when `x` is short.
    fn power(&self, x: &[f32]) -> Option<Vec<f32>> {
        let len = self.hann.len();
        let tail = &x[x.len().checked_sub(len)?..];
        let mut buf: Vec<Complex<f32>> = (0..self.n).map(|i| Complex::new(if i < len { tail[i] * self.hann[i] } else { 0.0 }, 0.0)).collect();
        self.forward.process(&mut buf);
        Some(buf[..=self.top].iter().map(|c| c.norm_sqr()).collect())
    }

    /// Two power spectra under `window`, at most `n` long, added by `ENVELOPE_NEWER_SHARE`: of the
    /// newest samples of `x` and of those `back` before them. One FFT gives both: with one reading as
    /// the real part and the other as the imaginary, the powers at bin k and at n - k add to twice the
    /// sum of theirs.
    fn power_twice(&self, window: &[f32], x: &[f32], back: usize) -> Option<Vec<f32>> {
        let from = x.len().checked_sub(window.len())?;
        let (newer, older) = (&x[from..], &x[from.checked_sub(back)?..]);
        let (a, b) = (ENVELOPE_NEWER_SHARE.sqrt(), (1.0 - ENVELOPE_NEWER_SHARE).sqrt());
        let mut buf = vec![Complex::new(0.0, 0.0); self.n];
        for (z, ((w, newer), older)) in buf.iter_mut().zip(window.iter().zip(newer).zip(older)) {
            *z = Complex::new(a * w * newer, b * w * older);
        }
        self.forward.process(&mut buf);
        Some((0..=self.top).map(|k| (buf[k].norm_sqr() + buf[(self.n - k) % self.n].norm_sqr()) / 2.0).collect())
    }

    /// Hz per bin of `power`.
    fn bin_hz(&self) -> f32 {
        1.0 / (self.q_step * (2 * self.top) as f32)
    }

    /// The spectral envelope of the newest samples of `x` at a pitch of `f0` Hz
    /// (`LiveVoiceFrame::envelope_db`), where `hann_power` is their `power`.
    fn envelope_of(&self, x: &[f32], hann_power: &[f32], f0: f32) -> Option<[f32; ENVELOPE_POINTS]> {
        match &self.lopsided {
            Some(window) => {
                let half_a_period = (self.sample_rate / (2.0 * f0)).round() as usize;
                Some(self.envelope(&self.power_twice(window, x, half_a_period)?, f0))
            }
            None => Some(self.envelope(hann_power, f0)),
        }
    }

    /// The spectral envelope of `power` at a pitch of `f0` Hz.
    fn envelope(&self, power: &[f32], f0: f32) -> [f32; ENVELOPE_POINTS] {
        let b = self.bin_hz();
        let half = (f0 * ENVELOPE_SPAN).max(ENVELOPE_LEAST_HZ);
        let (lo, hi) = ENVELOPE_HZ;
        std::array::from_fn(|i| {
            let hz = lo * (hi / lo).powf(i as f32 / (ENVELOPE_POINTS - 1) as f32);
            let from = (((hz - half) / b).max(0.0) as usize).min(power.len() - 1);
            let to = (((hz + half) / b) as usize + 1).min(power.len()).max(from + 1);
            10.0 * (power[from..to].iter().sum::<f32>() / (to - from) as f32 + 1e-14).log10()
        })
    }

    /// The largest power within a quarter of `f0` either side of `hz`, or None past `top`.
    fn peak(&self, power: &[f32], hz: f32, f0: f32) -> Option<f32> {
        let b = self.bin_hz();
        let (lo, hi) = (((hz - f0 / 4.0) / b).ceil().max(1.0) as usize, ((hz + f0 / 4.0) / b).floor() as usize);
        (hi < power.len() && lo <= hi).then(|| power[lo..=hi].iter().copied().fold(0.0, f32::max))
    }

    /// Use the same Hann spectrum as the pitch harmonics. The strongest resolved
    /// line can switch from H5 to H4 even when the formant estimate stays put.
    fn upper_peak(&self, power: &[f32]) -> Option<f32> {
        let bin = self.sample_rate / self.n as f32;
        let start = (1100. / bin).ceil() as usize;
        let end = ((2500. / bin).ceil() as usize).min(power.len());
        let (i, &peak) = power.get(start..end)?.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        // Reject spectral leakage more than 40 dB below the strongest line.
        let strongest = power.iter().copied().fold(0.0_f32, f32::max);
        (peak.is_finite() && peak > strongest * 1e-4).then_some((i + start) as f32 * bin)
    }

    /// The spectral tilt (`LiveVoiceFrame::tilt_db`) and H1-A1 (`h1_a1_db`) at a pitch of `f0` Hz
    /// with the first formant at `f1` Hz.
    fn harmonics(&self, power: &[f32], f0: f32, f1: f32) -> (Option<f32>, Option<f32>) {
        let level = |k: usize| self.peak(power, k as f32 * f0, f0).filter(|&p| p > 0.0).map(|p| 10.0 * p.log10());
        let h1_a1 = level(1).zip(level(((f1 / f0).round() as usize).max(1))).map(|(h1, a1)| h1 - a1);
        let points: Vec<(f32, f32)> = (1..).take_while(|&k| k as f32 * f0 < TILT_TOP_HZ).filter_map(|k| Some(((k as f32).log2(), level(k)?))).collect();
        let n = points.len() as f32;
        let (mx, my) = (points.iter().map(|p| p.0).sum::<f32>() / n, points.iter().map(|p| p.1).sum::<f32>() / n);
        let sxx: f32 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
        let sxy: f32 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        ((sxx > 0.0).then(|| sxy / sxx), h1_a1)
    }

    /// The cepstral peak prominence of `power` (from `Cepstrum::power`) at a pitch of `f0` Hz, dB.
    fn prominence(&self, power: &[f32], f0: f32) -> Option<f32> {
        if !f0.is_finite() || f0 <= 0.0 {
            return None;
        }
        let l = 2 * self.top;
        let db = |p: f32| 10.0 * (p + 1e-20).log10();
        let mut cep = vec![Complex::new(0.0f32, 0.0); l];
        for j in 0..=self.top {
            let v = Complex::new(db(power[j]), 0.0);
            cep[j] = v;
            if j > 0 && j < self.top {
                cep[l - j] = v;
            }
        }
        self.inverse.process(&mut cep);
        let at = |i: usize| cep[i].re / l as f32;
        let q = |i: usize| i as f32 * self.q_step;
        let idx = |s: f32| (s / self.q_step).round() as usize;
        let (a, b) = (idx(CPP_TREND_S[0]), idx(CPP_TREND_S[1]).min(self.top - 1));
        let (lo, hi) = (idx((1.0 - CPP_PEAK_SPAN) / f0), idx((1.0 + CPP_PEAK_SPAN) / f0).min(self.top - 1));
        if b <= a + 1 || hi < lo {
            return None;
        }
        let m = (b - a + 1) as f32;
        let (mq, mc) = ((a..=b).map(q).sum::<f32>() / m, (a..=b).map(at).sum::<f32>() / m);
        let sqq: f32 = (a..=b).map(|i| (q(i) - mq).powi(2)).sum();
        let sqc: f32 = (a..=b).map(|i| (q(i) - mq) * (at(i) - mc)).sum();
        let slope = sqc / sqq;
        let peak = (lo..=hi).max_by(|&i, &j| at(i).total_cmp(&at(j)))?;
        Some(at(peak) - (mc + slope * (q(peak) - mq)))
    }
}

impl LiveVoice {
    pub fn new(sample_rate: u32, gate_dbfs: f32) -> Self {
        Self::with_envelope_window(sample_rate, gate_dbfs, EnvelopeWindow::default())
    }

    /// `new` with the envelope read through `window`.
    pub fn with_envelope_window(sample_rate: u32, gate_dbfs: f32, window: EnvelopeWindow) -> Self {
        let sr = sample_rate.max(1);
        let tracker = PitchTracker::new(sr, PITCH_BAND_HZ.0, PITCH_BAND_HZ.1);
        let pitch_window = tracker.window_samples();
        let spectrum_len = ((LIVE_SPECTRUM_S * sr as f32).ceil() as usize).next_power_of_two().max(64);
        let fft = FftPlanner::<f32>::new().plan_fft_forward(spectrum_len);
        let hann: Vec<f32> = (0..spectrum_len).map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / spectrum_len as f32).cos()).collect();
        let norm = spectrum_len as f64 * hann.iter().map(|&w| f64::from(w) * f64::from(w)).sum::<f64>();
        let resampler = (sr != LPC_RATE).then(|| Resampler::new(sr, LPC_RATE));
        Self { tracker, sample_rate: sr, gate_dbfs, trim_db: 0.0, pitch_window, spectrum_len, fft, hann, norm, resampler, cepstrum: Cepstrum::new(sr, window) }
    }

    /// Read every level from here on `db` higher, as a gain on the input would: the level, the
    /// bands and the consonant, and so the gate. The other readings compare the sound with itself.
    pub fn set_trim_db(&mut self, db: f32) {
        self.trim_db = db;
    }

    /// How far before the newest sample the spectrum is centred, ms.
    pub fn spectrum_lag_ms(&self) -> f32 {
        self.spectrum_len as f32 / self.sample_rate as f32 * 500.0
    }

    /// Newest samples used by RMS and the FFT in one full voice read.
    /// The spectrum rounds up to an FFT size. Both exclude older pitch history.
    pub fn level_and_spectrum_samples(&self) -> (usize, usize) {
        (((LIVE_LEVEL_S * self.sample_rate as f32) as usize).max(1), self.spectrum_len)
    }

    /// The one-sided power spectrum of the newest `spectrum_len` samples of `x` (zero-padded at
    /// the old end when `x` is shorter).
    fn spectrum(&self, x: &[f32]) -> Spectrum {
        let n = self.spectrum_len;
        let pad = n.saturating_sub(x.len());
        let tail = &x[x.len().saturating_sub(n)..];
        let mut buf: Vec<Complex<f32>> = (0..n)
            .map(|i| Complex::new(if i < pad { 0.0 } else { tail[i - pad] } * self.hann[i], 0.0))
            .collect();
        self.fft.process(&mut buf);
        let scale = 2.0 / self.norm;
        let power = buf[..=n / 2].iter().map(|c| (f64::from(c.norm_sqr()) * scale) as f32).collect();
        Spectrum { power, bin_hz: self.sample_rate as f32 / n as f32 }
    }

    /// Read the newest audio as `read` does, and the level of each band in `bands` ([low, high]
    /// Hz, clipped to Nyquist), dBFS RMS over the newest `LIVE_SPECTRUM_S`, floored at
    /// `LIVE_FLOOR_DBFS`. The band levels are read under the gate too, as the level is.
    pub fn read_with_bands(&self, x: &[f32], bands: &[[f32; 2]]) -> (LiveVoiceFrame, Vec<f32>) {
        let spec = self.spectrum(x);
        let levels = bands.iter().map(|&[lo, hi]| self.trimmed(ms_dbfs(spec.band(lo, hi)))).collect();
        (self.read_spectrum(x, &spec), levels)
    }

    /// A level with the trim on it; silence stays at the floor.
    fn trimmed(&self, dbfs: f32) -> f32 {
        if dbfs <= LIVE_FLOOR_DBFS { dbfs } else { (dbfs + self.trim_db).max(LIVE_FLOOR_DBFS) }
    }

    /// Samples to pass to `read`: what the pulses read, the longest of its windows. Every other
    /// reading takes the newest part of it.
    pub fn window_len(&self) -> usize {
        (((PULSE_WINDOW_S + PULSE_LEAD_S) * self.sample_rate as f32).ceil() as usize).max(self.pitch_window)
    }

    /// How far before the newest sample each reading is centred, ms: level, pitch, formants. A
    /// reading describes audio this old on average, before any smoothing.
    pub fn centre_lag_ms(&self) -> (f32, f32, f32) {
        let sr = self.sample_rate as f32;
        let lpc = LPC_FRAME_S * LPC_RATE as f32;
        (
            LIVE_LEVEL_S * 500.0,
            self.pitch_window as f32 / sr * 500.0,
            (lpc / 2.0 + LIVE_EDGE as f32) / LPC_RATE as f32 * 1000.0,
        )
    }

    /// Read the newest audio, `x` ending at the newest sample.
    pub fn read(&self, x: &[f32]) -> LiveVoiceFrame {
        self.read_spectrum(x, &self.spectrum(x))
    }

    // The file reader can skip windows which cannot produce a voiced
    // envelope, using exactly the same samples and level as read_spectrum.
    pub(crate) fn reaches_gate(&self, x: &[f32]) -> bool {
        self.window_level(x) >= self.gate_dbfs
    }

    fn window_level(&self, x: &[f32]) -> f32 {
        let n_level = self.level_and_spectrum_samples().0;
        let tail = &x[x.len().saturating_sub(n_level)..];
        let rms = if tail.is_empty() { 0.0 } else { (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt() };
        self.trimmed((20.0 * rms.max(1e-12).log10()).max(LIVE_FLOOR_DBFS))
    }

    /// Minimum suffix that reproduces a complete pitch reading. Covers the
    /// level gate, FFT (including rounding) and autocorrelation, without the
    /// older pulse history required by a full voice analysis.
    pub fn pitch_samples(&self) -> usize {
        let (level, spectrum) = self.level_and_spectrum_samples();
        self.pitch_window.max(level).max(spectrum)
    }

    /// Read just the three inputs for pitch decisions: trimmed level, MIDI pitch and
    /// high-frequency power share. All other fields stay at their defaults. A short
    /// or quiet window needs neither the pitch tracker nor the FFT.
    pub fn read_pitch(&self, x: &[f32]) -> LiveVoiceFrame {
        let mut f = LiveVoiceFrame::default();
        let _ = self.pitch_fields(x, None, &mut f);
        f
    }

    // A full read already has a spectrum and also wants the quiet pitch estimate.
    // Return the band limit and total power for its remaining measurements.
    fn pitch_fields(&self, x: &[f32], spectrum: Option<&Spectrum>, f: &mut LiveVoiceFrame) -> Option<(f32, f64)> {
        f.level_dbfs = self.window_level(x);
        if x.len() < self.pitch_window {
            return None;
        }
        let t = (x.len() - self.pitch_window / 2) as f32 / self.sample_rate as f32;
        let pitch = || self.tracker.midi_at(x, t);
        if f.level_dbfs < self.gate_dbfs {
            if spectrum.is_some() && f.level_dbfs >= self.gate_dbfs - UNDER_GATE_DB {
                f.under_gate_midi = pitch();
            }
            return None;
        }
        f.midi = pitch();
        let fresh;
        let spec = match spectrum {
            Some(s) => s,
            None => {
                fresh = self.spectrum(x);
                &fresh
            }
        };
        let top = HF_TOP_HZ.min(spec.nyquist());
        let whole = spec.band(SHARE_FLOOR_HZ, top);
        f.hf_share = (whole > 0.0).then(|| (spec.band(HF_SPLIT_HZ, top) / whole) as f32);
        Some((top, whole))
    }

    fn read_spectrum(&self, x: &[f32], spec: &Spectrum) -> LiveVoiceFrame {
        let consonant_dbfs = self.trimmed(ms_dbfs(consonant_ms(spec)));
        let mut f = LiveVoiceFrame { consonant_dbfs, burst_dbfs: consonant_dbfs, ..Default::default() };
        let Some((top, whole)) = self.pitch_fields(x, Some(spec), &mut f) else {
            return f;
        };
        f.pulse_ms = pulse_gap_ms(x, self.sample_rate);
        f.hf_centroid_hz = spec.centroid(HF_SPLIT_HZ, top);
        // The two bands share the centroid's frame and gate. An absent band
        // means hold, never a trip to the opposite end of the resonator.
        if f.hf_centroid_hz.is_some()
            && let Some((lo, hi)) = spec.split_power([3000., 5000., 7900.])
        {
            let [lo, hi] = [lo, hi].map(|p| self.trimmed(ms_dbfs(p)));
            if lo > LIVE_FLOOR_DBFS && hi > LIVE_FLOOR_DBFS {
                f.hf_balance_db = Some(hi - lo);
            }
        }
        if f.midi.is_some() {
            f.vowel_balance_db = spec.vowel_balance_db(whole);
            // A pitched reading is sung, not a consonant. Replayed through Sing on the synth
            // (2026-12-18), VocalSet's sung vowels passed the hiss switch 10 to 58 times a take:
            // every reading over its -62 dBFS was pitched, a loud vowel's high band riding its
            // level. On his SM7dB take the readings over it were 84% unpitched, his "s".
            f.consonant_dbfs = LIVE_FLOOR_DBFS;
            f.burst_dbfs = LIVE_FLOOR_DBFS;
        }
        if f.midi.is_none() {
            f.unvoiced = f.hf_share.is_some_and(|s| s >= UNVOICED_HF_SHARE)
                && spec.flatness(HF_SPLIT_HZ, top).is_some_and(|v| v >= UNVOICED_HF_FLATNESS);
            if !f.unvoiced {
                // No pitch but not a fricative (most power low, or harmonics standing apart high
                // rather than noise): a vowel the tracker missed. A bass's fast
                // arpeggios replayed on the synth passed the hiss switch 48 times this way; the
                // readings over it ran a median 0.26 share above 2 kHz, his "s" 0.89.
                f.consonant_dbfs = LIVE_FLOOR_DBFS;
            }
            return f;
        }
        let (tone, air) = (spec.band(HF_SPLIT_HZ, AIR_SPLIT_HZ), spec.band(AIR_SPLIT_HZ, top));
        f.air_db = (tone > 0.0 && air > 0.0).then(|| (10.0 * (air / tone).log10()) as f32);
        // Only the formant frame is resampled: each 10 kHz sample is what resampling the whole
        // window gives at that index.
        let lpc_len = (LPC_FRAME_S * LPC_RATE as f32) as usize;
        let end = self.resampler.as_ref().map_or(x.len(), |r| r.len_out(x.len())).saturating_sub(LIVE_EDGE);
        if end >= lpc_len {
            let seg = match &self.resampler {
                Some(r) => r.run_range(x, end - lpc_len..end),
                None => x[end - lpc_len..end].to_vec(),
            };
            [f.f1_hz, f.f2_hz, f.f3_hz] = formants_of(&seg, LPC_RATE);
        }
        if let (Some(m), Some(power)) = (f.midi, self.cepstrum.power(x)) {
            let f0 = 440.0 * ((m - 69.0) / 12.0).exp2();
            f.cpp_db = self.cepstrum.prominence(&power, f0);
            f.upper_peak_hz = self.cepstrum.upper_peak(&power);
            f.envelope_db = self.cepstrum.envelope_of(x, &power, f0);
            (f.tilt_db, f.h1_a1_db) = self.cepstrum.harmonics(&power, f0, f.f1_hz.unwrap_or(NEUTRAL_F1_HZ));
        }
        f
    }
}

/// Synthetic voices for tests and offline checks: a pulse train through formant resonators.
pub mod synthetic {
    use std::f32::consts::PI;

    /// Formants of three vowels, (Hz, bandwidth Hz), after Peterson and Barney's adult male means.
    pub const AH: [(f32, f32); 3] = [(730.0, 90.0), (1090.0, 110.0), (2440.0, 170.0)];
    pub const EE: [(f32, f32); 3] = [(270.0, 60.0), (2290.0, 100.0), (3010.0, 170.0)];
    pub const OO: [(f32, f32); 3] = [(300.0, 60.0), (870.0, 90.0), (2240.0, 150.0)];
    /// A closed-mouth hum: one low nasal resonance; `voice` with `lowpass_hz` Some(400) darkens it further.
    pub const HUM: [(f32, f32); 1] = [(250.0, 80.0)];

    struct Reso {
        y1: f32,
        y2: f32,
    }

    /// A pulse train at `midi_at(t)` (None is silence), through a one-pole low-pass at 150 Hz
    /// (the glottal source's 12 dB per octave fall less the 6 dB per octave lip radiation adds),
    /// the two-pole resonators `formants_at(t)` in cascade, each with unity gain at DC (Hz,
    /// bandwidth Hz; the count must not change over time), and an optional pair of one-pole
    /// low-passes at `lowpass_hz`. Normalised to a peak of 0.5 before `level_at(t)` (linear, 0 to 1)
    /// scales it.
    pub fn voice(
        sample_rate: u32,
        seconds: f32,
        midi_at: impl Fn(f32) -> Option<f32>,
        level_at: impl Fn(f32) -> f32,
        formants_at: impl Fn(f32) -> Vec<(f32, f32)>,
        lowpass_hz: Option<f32>,
    ) -> Vec<f32> {
        let sr = sample_rate as f32;
        let n = (seconds * sr) as usize;
        let mut src = vec![0.0f32; n + 1];
        let mut phase = 0.0f32;
        for i in 0..n {
            let Some(m) = midi_at(i as f32 / sr) else {
                phase = 0.0;
                continue;
            };
            let inc = 440.0 * 2f32.powf((m - 69.0) / 12.0) / sr;
            phase += inc;
            if phase >= 1.0 {
                phase -= 1.0;
                // Split the pulse between two samples by where it fell.
                let frac = (phase / inc).clamp(0.0, 1.0);
                src[i] += 1.0 - frac;
                if i > 0 {
                    src[i - 1] += frac;
                }
            }
        }
        let pole = |hz: f32| (-2.0 * PI * hz / sr).exp();
        let one_pole = |x: &mut [f32], p: f32| {
            let mut y = 0.0;
            for v in x.iter_mut() {
                y = (1.0 - p) * *v + p * y;
                *v = y;
            }
        };
        one_pole(&mut src, pole(150.0));
        let count = formants_at(0.0).len();
        let mut state: Vec<Reso> = (0..count).map(|_| Reso { y1: 0.0, y2: 0.0 }).collect();
        let mut out = vec![0.0f32; n];
        let mut coeffs = Vec::new();
        for i in 0..n {
            if i % 64 == 0 {
                coeffs = formants_at(i as f32 / sr)
                    .into_iter()
                    .map(|(f, bw)| {
                        let r = (-PI * bw / sr).exp();
                        let (c1, c2) = (2.0 * r * (2.0 * PI * f / sr).cos(), -r * r);
                        (c1, c2, 1.0 - c1 - c2)
                    })
                    .collect();
            }
            let mut v = src[i];
            for (s, &(c1, c2, g)) in state.iter_mut().zip(&coeffs) {
                let y = g * v + c1 * s.y1 + c2 * s.y2;
                s.y2 = s.y1;
                s.y1 = y;
                v = y;
            }
            out[i] = v;
        }
        if let Some(hz) = lowpass_hz {
            one_pole(&mut out, pole(hz));
            one_pole(&mut out, pole(hz));
        }
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-12);
        for (i, v) in out.iter_mut().enumerate() {
            *v *= 0.5 / peak * level_at(i as f32 / sr);
        }
        out
    }

    /// A held vowel at one pitch and level.
    pub fn vowel(sample_rate: u32, seconds: f32, midi: f32, formants: &[(f32, f32)]) -> Vec<f32> {
        let f = formants.to_vec();
        voice(sample_rate, seconds, |_| Some(midi), |t| (t / 0.03).min(1.0), move |_| f.clone(), None)
    }

    /// A closed-mouth hum at one pitch.
    pub fn hum(sample_rate: u32, seconds: f32, midi: f32) -> Vec<f32> {
        voice(sample_rate, seconds, |_| Some(midi), |t| (t / 0.03).min(1.0), |_| HUM.to_vec(), Some(400.0))
    }

    /// Centre and bandwidth, Hz, of a synthetic "s" and "sh" for `fricative`. Design values for
    /// tests, placed where a phonetics text puts the two noises (an "s" high, an "sh" lower and
    /// darker), not measured from a voice.
    pub const S: (f32, f32) = (6500.0, 3000.0);
    pub const SH: (f32, f32) = (3200.0, 1500.0);

    /// A voiceless fricative: white noise from a fixed seed through two band-pass resonators in
    /// cascade at `centre_hz` with `bandwidth_hz`, then a one-pole high-pass at 1 kHz. Normalised
    /// to a peak of 0.5 times `level` (linear), with a 20 ms fade in.
    pub fn fricative(sample_rate: u32, seconds: f32, centre_hz: f32, bandwidth_hz: f32, level: f32) -> Vec<f32> {
        let sr = sample_rate as f32;
        let n = (seconds * sr) as usize;
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut x: Vec<f32> = (0..n)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 40) as f32 / (1u64 << 23) as f32 - 1.0
            })
            .collect();
        let r = (-PI * bandwidth_hz / sr).exp();
        let (c1, c2) = (2.0 * r * (2.0 * PI * centre_hz / sr).cos(), -r * r);
        for _ in 0..2 {
            let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for v in x.iter_mut() {
                let y = (1.0 - r) * (*v - x2) + c1 * y1 + c2 * y2;
                x2 = x1;
                x1 = *v;
                y2 = y1;
                y1 = y;
                *v = y;
            }
        }
        let a = (-2.0 * PI * 1000.0 / sr).exp();
        let (mut prev_x, mut prev_y) = (0.0f32, 0.0f32);
        for v in x.iter_mut() {
            let y = a * (prev_y + *v - prev_x);
            prev_x = *v;
            prev_y = y;
            *v = y;
        }
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-12);
        let fade = (0.02 * sr) as usize;
        x.iter().enumerate().map(|(i, v)| v * 0.5 / peak * level * (i as f32 / fade.max(1) as f32).min(1.0)).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hf_balance_split_excludes_the_upper_edge_and_missing_bandwidth() {
        let mut s = super::Spectrum { power: vec![0.; 81], bin_hz: 100. };
        let edges = [3000., 5000., 7900.];
        for (bin, power) in [(29, 8.), (30, 1.), (50, 2.), (79, 16.)] {
            s.power[bin] = power;
        }
        assert_eq!(s.split_power(edges), Some((1., 2.)));
        s.power[50] = f32::NAN;
        assert_eq!(s.split_power(edges), None);
        s.power[50] = 2.;
        s.power.truncate(79);
        assert_eq!(s.split_power(edges), None);
    }

    #[test]
    fn vowel_balance_counts_the_split_once_and_rejects_unreliable_frames() {
        let mut s = super::Spectrum { power: vec![0.; 31], bin_hz: 100. };
        assert_eq!(s.vowel_balance_db(0.), None);
        s.power[9] = 0.5;
        s.power[15] = 0.5;
        s.power[30] = 0.5;
        assert_eq!(s.vowel_balance_db(1.5), Some(0.));
        assert_eq!(s.vowel_balance_db(1001.), None);
        assert_eq!(s.vowel_balance_db(f64::NAN), None);
        s.power[11] = f32::NAN;
        assert_eq!(s.vowel_balance_db(1.5), None);
        s.power.clear();
        assert_eq!(s.vowel_balance_db(1.5), None);
    }

    use super::synthetic::{AH, EE, OO, hum, voice, vowel};
    use super::*;

    const SR: u32 = 48_000;

    fn within(got: f32, want: f32, share: f32) -> bool {
        (got - want).abs() <= want * share
    }

    #[test]
    fn synthetic_vowels_give_back_f1_and_f2_within_ten_percent() {
        for (name, f, midi) in [("ah", AH, 48.0), ("ee", EE, 48.0), ("oo", OO, 48.0), ("ah high", AH, 55.0)] {
            let v = analyze(&vowel(SR, 1.2, midi, &f), SR);
            let fm = v.timbre.formants.clone().unwrap_or_else(|| panic!("{name}: no formants; {:?}", v.timbre));
            assert!(within(fm.f1_hz, f[0].0, 0.1), "{name}: F1 {} against {}", fm.f1_hz, f[0].0);
            assert!(within(fm.f2_hz, f[1].0, 0.1), "{name}: F2 {} against {}", fm.f2_hz, f[1].0);
            // "ee" and "oo" at C3 have F1 under the third harmonic, so it reads less sure however steady.
            let floor = if f1_resolution(midi_to_hz(midi), f[0].0) > F1_RESOLUTION_WARN { 0.5 } else { 0.7 };
            assert!(fm.confidence >= floor, "{name}: a steady vowel reads with confidence {}", fm.confidence);
            assert!(!v.timbre.closed_mouth_hum, "{name} is not a hum: {:?}", v.timbre.hf_ratio_db);
            assert_eq!(v.notes.len(), 1, "{name}: one held note, got {:?}", v.notes);
            let n = &v.notes[0];
            assert!(within(n.formants.as_ref().unwrap().f2_hz, f[1].0, 0.1), "{name}: the note carries its formants too");
        }
    }

    #[test]
    fn a_closed_mouth_hum_is_flagged_and_gives_no_formants() {
        for midi in [48.0, 60.0] {
            let v = analyze(&hum(SR, 1.2, midi), SR);
            assert!(v.timbre.closed_mouth_hum, "{midi}: {:?}", v.timbre);
            assert!(v.timbre.formants.is_none());
            assert!(v.notes[0].formants.is_none());
            assert!(v.timbre.note.contains("no formants"), "{}", v.timbre.note);
            assert_eq!(v.notes.len(), 1, "the hum still gives its pitch");
            assert_eq!(v.notes[0].nearest, midi as u8);
        }
    }

    #[test]
    fn notes_split_at_pitch_steps_and_fold_into_the_keyboard() {
        // C3, D3, then E3 a quarter tone sharp, legato, from a bass voice an octave below the keyboard.
        let line = |t: f32| Some(if t < 0.5 { 36.0 } else if t < 1.0 { 38.0 } else { 40.25 });
        let x = voice(SR, 1.5, line, |t| (t / 0.03).min(1.0), |_| AH.to_vec(), None);
        let v = analyze(&x, SR);
        let nearest: Vec<u8> = v.notes.iter().map(|n| n.nearest).collect();
        assert_eq!(nearest, [36, 38, 40], "{:?}", v.notes);
        let keys: Vec<(u8, i8)> = v.notes.iter().map(|n| (n.key, n.fold_octaves)).collect();
        assert_eq!(keys, [(48, 1), (50, 1), (52, 1)]);
        assert!((v.notes[2].cents_off - 25.0).abs() <= 5.0, "{}", v.notes[2].cents_off);
        assert!((v.notes[1].start_s - 0.5).abs() <= 0.03, "the step is placed at 0.5 s: {}", v.notes[1].start_s);
    }

    #[test]
    fn a_small_wobble_or_a_short_blip_does_not_split_a_note() {
        // Half a semitone up for 200 ms, then 1.5 semitones up for only 40 ms.
        let line = |t: f32| Some(if (0.4..0.6).contains(&t) { 48.5 } else if (0.9..0.94).contains(&t) { 49.5 } else { 48.0 });
        let v = analyze(&voice(SR, 1.4, line, |_| 1.0, |_| AH.to_vec(), None), SR);
        assert_eq!(v.notes.len(), 1, "{:?}", v.notes);
    }

    #[test]
    fn a_level_dip_over_six_db_re_articulates_the_same_pitch() {
        let dip = |depth_db: f32| {
            move |t: f32| if (0.48..0.56).contains(&t) { 10f32.powf(-depth_db / 20.0) } else { (t / 0.03).min(1.0) }
        };
        let deep = analyze(&voice(SR, 1.0, |_| Some(50.0), dip(12.0), |_| AH.to_vec(), None), SR);
        assert_eq!(deep.notes.len(), 2, "a 12 dB dip splits: {:?}", deep.notes);
        assert_eq!(deep.notes[0].key, deep.notes[1].key);
        let shallow = analyze(&voice(SR, 1.0, |_| Some(50.0), dip(3.0), |_| AH.to_vec(), None), SR);
        assert_eq!(shallow.notes.len(), 1, "a 3 dB dip does not: {:?}", shallow.notes);
    }

    #[test]
    fn a_fast_scoop_stays_part_of_the_note_it_leads_into() {
        // Out of silence, three semitones under D4, up to it in 100 ms, then held.
        let line = |t: f32| Some(if t < 0.1 { 59.0 + 30.0 * t } else { 62.0 });
        let v = analyze(&voice(SR, 0.8, line, |t| (t / 0.02).min(1.0), |_| AH.to_vec(), None), SR);
        assert_eq!(v.notes.len(), 1, "{:?}", v.notes);
        assert_eq!(v.notes[0].nearest, 62);
        assert!(v.notes[0].glide_in_semitones.unwrap() <= -1.0, "{:?}", v.notes[0]);
    }

    #[test]
    fn silence_between_notes_splits_them() {
        let line = |t: f32| if (0.5..0.65).contains(&t) { None } else { Some(55.0) };
        let v = analyze(&voice(SR, 1.2, line, |_| 1.0, |_| OO.to_vec(), None), SR);
        assert_eq!(v.notes.len(), 2, "{:?}", v.notes);
    }

    #[test]
    fn vibrato_rate_depth_and_a_delayed_onset_are_read() {
        // 5.5 Hz, +/-40 cents, starting 400 ms into a 1.5 s note.
        let line = |t: f32| {
            let depth = if t < 0.4 { 0.0 } else { 0.4 };
            Some(55.0 + depth * (2.0 * PI * 5.5 * (t - 0.4)).sin())
        };
        let v = analyze(&voice(SR, 1.5, line, |t| (t / 0.03).min(1.0), |_| AH.to_vec(), None), SR);
        assert_eq!(v.notes.len(), 1, "{:?}", v.notes);
        let vib = v.notes[0].vibrato.clone().expect("vibrato found");
        assert!((vib.rate_hz - 5.5).abs() <= 0.3, "{vib:?}");
        assert!(vib.depth_cents >= 20.0 && vib.depth_cents <= 40.0, "the delay dilutes the sine-equivalent depth: {vib:?}");
        let onset = vib.onset_ms.expect("onset read");
        assert!((280.0..=520.0).contains(&onset), "onset {onset} ms against 400");
        let plain = analyze(&vowel(SR, 1.5, 55.0, &AH), SR);
        assert!(plain.notes[0].vibrato.is_none(), "a steady note has none: {:?}", plain.notes[0].vibrato);
    }

    #[test]
    fn onset_rise_scoop_and_release_tail_are_measured() {
        // A 200 ms linear swell, a scoop from a semitone under, a 300 ms fade to silence.
        let level = |t: f32| if t < 0.2 { t / 0.2 } else if t < 1.0 { 1.0 } else { (1.0 - (t - 1.0) / 0.3).max(0.0) };
        let line = |t: f32| Some(if t < 0.06 { 54.0 + t / 0.06 } else { 55.0 });
        let v = analyze(&voice(SR, 1.6, line, level, |_| AH.to_vec(), None), SR);
        assert_eq!(v.notes.len(), 1, "{:?}", v.notes);
        let n = &v.notes[0];
        // A linear amplitude ramp passes 10% at 20 ms and 90% at 180 ms.
        let rise = n.onset_rise_ms.expect("rise");
        assert!((120.0..=200.0).contains(&rise), "rise {rise} ms");
        assert!(n.onset_slope_db_per_s.unwrap() > 0.0);
        let g = n.glide_in_semitones.expect("glide");
        assert!(g < -0.15, "a scoop from below reads negative: {g}");
        // The fade reaches -20 dB (10% amplitude) 270 ms after it starts.
        let rel = n.release_ms.expect("release");
        assert!((150.0..=330.0).contains(&rel), "release {rel} ms");
    }

    #[test]
    fn fold_key_moves_by_octaves_only() {
        assert_eq!(fold_key(36), (48, 1));
        assert_eq!(fold_key(60), (60, 0));
        assert_eq!(fold_key(100), (88, -1));
        assert_eq!(fold_key(23), (59, 3));
    }

    #[test]
    fn resampling_keeps_a_tone_and_its_level() {
        let x: Vec<f32> = (0..48_000).map(|i| (2.0 * PI * 1000.0 * i as f32 / 48_000.0).sin()).collect();
        let y = resample(&x, 48_000, 10_000);
        assert_eq!(y.len(), 10_000);
        let mid = &y[2000..8000];
        let rms = (mid.iter().map(|v| v * v).sum::<f32>() / mid.len() as f32).sqrt();
        assert!((rms - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.02, "rms {rms}");
        // A 7 kHz tone is above the new Nyquist and must not fold down into the take.
        let hi: Vec<f32> = (0..48_000).map(|i| (2.0 * PI * 7000.0 * i as f32 / 48_000.0).sin()).collect();
        let z = resample(&hi, 48_000, 10_000);
        let rms = (z[2000..8000].iter().map(|v| v * v).sum::<f32>() / 6000.0).sqrt();
        assert!(rms < 0.01, "aliased rms {rms}");
    }

    #[test]
    fn silence_reads_as_nothing_heard() {
        let v = analyze(&vec![0.0; SR as usize], SR);
        assert!(v.notes.is_empty());
        assert!(v.warnings.iter().any(|w| w.contains("silent")), "{:?}", v.warnings);
    }

    /// An independent test voice: a Rosenberg glottal pulse (40% rise, 16% fall), differentiated
    /// for the lip radiation, through Klatt-style resonators in cascade, with optional period
    /// jitter (share of the period, deterministic). Peak 0.5.
    fn rosenberg(sr: u32, seconds: f32, f0: f32, formants: &[(f32, f32)], jitter: f32) -> Vec<f32> {
        let fs = sr as f32;
        let n = (seconds * fs) as usize;
        let mut src = vec![0.0f32; n];
        let (mut t0, mut k) = (0.0f32, 0u32);
        while (t0 * fs) < n as f32 {
            k += 1;
            let wob = jitter * ((k as f32 * 2.399).sin() + 0.5 * (k as f32 * 0.711).sin());
            let period = (1.0 + wob) / f0;
            let (tp, tn) = (0.4 * period, 0.16 * period);
            let a = (t0 * fs).ceil() as usize;
            let b = (((t0 + tp + tn) * fs).ceil() as usize).min(n);
            for (i, s) in src.iter_mut().enumerate().take(b).skip(a) {
                let t = i as f32 / fs - t0;
                *s = if t <= tp { 0.5 * (1.0 - (PI * t / tp).cos()) } else { (PI * (t - tp) / (2.0 * tn)).cos() };
            }
            t0 += period;
        }
        let mut x: Vec<f32> = (0..n).map(|i| if i == 0 { 0.0 } else { src[i] - src[i - 1] }).collect();
        for &(f, bw) in formants {
            let r = (-PI * bw / fs).exp();
            let (c1, c2) = (2.0 * r * (2.0 * PI * f / fs).cos(), -r * r);
            let g = 1.0 - c1 - c2;
            let (mut y1, mut y2) = (0.0f32, 0.0f32);
            for v in x.iter_mut() {
                let y = g * *v + c1 * y1 + c2 * y2;
                y2 = y1;
                y1 = y;
                *v = y;
            }
        }
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-12);
        let ramp = (0.03 * fs) as usize;
        x.iter().enumerate().map(|(i, v)| v * 0.5 / peak * (i as f32 / ramp as f32).min(1.0)).collect()
    }

    /// Peterson and Barney's adult male "eh" and "ae", with the bandwidths of `synthetic`.
    const EH: [(f32, f32); 3] = [(530.0, 80.0), (1840.0, 110.0), (2480.0, 170.0)];
    const AE: [(f32, f32); 3] = [(660.0, 90.0), (1720.0, 110.0), (2410.0, 170.0)];

    #[test]
    fn a_spare_root_between_f1_and_f2_of_a_glottal_source_is_not_read_as_f2() {
        // The order-12 fit leaves a 380 to 480 Hz wide root near 1 kHz on these; it read as F2, 36 to 50% low.
        for (name, f, f0) in [("eh", EH, 220.0), ("eh", EH, 240.0), ("ae", AE, 260.0), ("ae", AE, 300.0)] {
            let v = analyze(&rosenberg(SR, 1.2, f0, &f, 0.005), SR);
            let fm = v.timbre.formants.clone().unwrap_or_else(|| panic!("{name} {f0}: no formants"));
            assert!(within(fm.f2_hz, f[1].0, 0.1), "{name} at {f0} Hz: F2 {} against {}", fm.f2_hz, f[1].0);
        }
    }

    #[test]
    fn f1_between_sparse_harmonics_lowers_the_confidence_and_says_so() {
        // "ee" at E3: harmonics 165 Hz apart around an F1 of 270 Hz; it reads about 17% high however steady.
        for (name, x) in [("synthetic ee E3", vowel(SR, 1.2, 52.0, &EE)), ("glottal ee G3", rosenberg(SR, 1.2, 196.0, &EE, 0.005))] {
            let v = analyze(&x, SR);
            let fm = v.timbre.formants.clone().unwrap_or_else(|| panic!("{name}: no formants"));
            assert!(fm.confidence < 0.65, "{name}: F1 {} against 270 reads with confidence {}", fm.f1_hz, fm.confidence);
            assert!(v.warnings.iter().any(|w| w.contains("sampled by harmonics")), "{name}: {:?}", v.warnings);
        }
        // "ah" at C3: F1 730 Hz has five harmonics under it.
        let v = analyze(&vowel(SR, 1.2, 48.0, &AH), SR);
        assert!(v.timbre.formants.as_ref().unwrap().confidence >= 0.9, "{:?}", v.timbre.formants);
        assert!(!v.warnings.iter().any(|w| w.contains("sampled by harmonics")), "{:?}", v.warnings);
    }

    #[test]
    fn a_vowel_with_f1_on_its_second_harmonic_is_not_read_an_octave_high() {
        // C4 "eh": F1 530 Hz sits on the second harmonic, and the tracker alone reads C5.
        for jitter in [0.0, 0.01] {
            let v = analyze(&rosenberg(SR, 1.2, 261.6, &EH, jitter), SR);
            let keys: Vec<u8> = v.notes.iter().map(|n| n.nearest).collect();
            assert_eq!(keys, [60], "jitter {jitter}: {:?} {:?}", v.notes, v.warnings);
            assert!(!v.warnings.iter().any(|w| w.contains("the line sits at")), "{:?}", v.warnings);
            assert!(v.warnings.iter().any(|w| w.contains("an octave lower")), "the move is reported: {:?}", v.warnings);
        }
        // Every pitch up to C5 reads its own note ("ae" at E4 has F1 on its second harmonic too).
        for (name, f) in [("eh", EH), ("ae", AE), ("ee", EE)] {
            for f0 in [196.0f32, 330.0, 392.0, 523.3] {
                let v = analyze(&rosenberg(SR, 0.8, f0, &f, 0.005), SR);
                let want = (69.0 + 12.0 * (f0 / 440.0).log2()).round() as u8;
                let keys: Vec<u8> = v.notes.iter().map(|n| n.nearest).collect();
                assert_eq!(keys, [want], "{name} at {f0} Hz: {:?}", v.notes);
            }
        }
    }

    #[test]
    fn timbre_tilt_and_centroid_follow_the_vowel() {
        let ah = analyze(&vowel(SR, 1.0, 48.0, &AH), SR).timbre;
        let oo = analyze(&vowel(SR, 1.0, 48.0, &OO), SR).timbre;
        assert!(ah.centroid_hz.unwrap() > oo.centroid_hz.unwrap(), "ah is brighter than oo: {ah:?} {oo:?}");
        assert!(ah.tilt_db_per_octave.unwrap() < 0.0, "a voice falls with frequency: {ah:?}");
    }

    /// Live readings of the golden "ah" fixture, every 10 ms on the newest 40 ms, give its
    /// formants as the take analysis does; under the gate they give level only.
    #[test]
    fn upper_peak_tracks_the_fourth_and_fifth_without_an_octave_change() {
        for sr in [16000, 44100, 48000, 192000] {
            let live = LiveVoice::new(sr, -54.);
            let read = |fourth: f32, fifth: f32, gain: f32| {
                let input: Vec<_> = (0..sr / 8).map(|i| {
                    let phase = 2. * std::f32::consts::PI * 340. * i as f32 / sr as f32;
                    gain * (phase.sin() + 0.4 * (3. * phase).sin() + fourth * (4. * phase).sin() + fifth * (5. * phase).sin())
                }).collect();
                live.read(&input)
            };
            for (fifth, expected) in [(0.24, 1700.), (0.06, 1360.)] {
                let frame = read(0.18, fifth, 0.15);
                assert!(frame.midi.is_some());
                assert!(frame.upper_peak_hz.is_some_and(|hz| (hz - expected).abs() < 15.), "{sr} {frame:?}");
            }
            assert_eq!(read(0.18, 0.24, 0.0001).upper_peak_hz, None);
            assert_eq!(read(0., 0., 0.15).upper_peak_hz, None);
        }
    }

    #[test]
    fn live_readings_of_the_vowel_fixture_find_its_formants() {
        let (x, sr) = crate::wav::read_mono(&crate::fixtures::path("vowel_ah.wav"), None).unwrap();
        let live = LiveVoice::new(sr, -50.0);
        let n = live.window_len();
        let hop = sr as usize / 100;
        let frames: Vec<LiveVoiceFrame> = (n..=x.len()).step_by(hop).map(|end| live.read(&x[end - n..end])).collect();
        let (f1s, f2s): (Vec<f32>, Vec<f32>) = frames.iter().filter_map(|f| Some((f.f1_hz?, f.f2_hz?))).unzip();
        assert!(f1s.len() * 10 >= frames.len() * 9, "F1 and F2 in {} of {} readings", f1s.len(), frames.len());
        let (f1, f2) = (median(&f1s).unwrap(), median(&f2s).unwrap());
        assert!((f1 / AH[0].0 - 1.0).abs() < 0.1 && (f2 / AH[1].0 - 1.0).abs() < 0.1, "F1 {f1}, F2 {f2}");
        let pitch = median(&frames.iter().filter_map(|f| f.midi).collect::<Vec<_>>()).unwrap();
        assert!((pitch - crate::fixtures::VOWEL_MIDI).abs() < 0.3, "{pitch}");
        let quiet: Vec<f32> = x[..n].iter().map(|v| v * 1e-3).collect();
        let q = live.read(&quiet);
        assert!(q.level_dbfs < -50.0 && q.midi.is_none() && q.f1_hz.is_none(), "{q:?}");
        let (level, pitch_lag, formant_lag) = live.centre_lag_ms();
        assert!(level == 10.0 && formant_lag < 15.0 && pitch_lag > 15.0, "{:?}", live.centre_lag_ms());
    }

    /// An "ah" at 40 pulses a second, under the pitch band, reads pulses 25 ms apart, and at 60 reads
    /// them 16 to 17 apart, at each rate an input runs at; the same "ah" sung at A2 and A3 and
    /// broadband noise read none. Seen failing with `PULSE_FALL_DB` at 100 (no pulses at all), and
    /// with it at 0, `PULSE_ALIKE` at -1 and `PULSE_UNEVEN` at 99 together (10 of 384 readings of
    /// the noise read pulses). Any one of the three keeps this noise out.
    #[test]
    fn slow_pulses_read_and_a_sung_note_or_noise_does_not() {
        let gaps = |x: &[f32], sr: u32| -> Vec<Option<f32>> { live_frames(x, sr, &[]).iter().skip(5).map(|(f, _)| f.pulse_ms).collect() };
        let ah = |hz: f32, sr: u32| synthetic::voice(sr, 1.0, |_| Some(69.0 + 12.0 * (hz / 440.0).log2()), |_| 0.5, |_| AH.to_vec(), None);
        for sr in [44_100, 48_000, 192_000] {
            for (hz, ms) in [(40.0, 25.0), (60.0, 16.7)] {
                let g = gaps(&ah(hz, sr), sr);
                let near = g.iter().flatten().filter(|&&v| (v - ms).abs() <= 1.0).count();
                assert!(near * 10 >= g.len() * 9, "{hz} pulses a second at {sr} Hz: {near} of {} readings near {ms} ms", g.len());
            }
            for hz in [110.0, 220.0] {
                assert!(gaps(&ah(hz, sr), sr).iter().flatten().all(|&v| v < 11.0), "an ah at {hz} Hz, {sr} Hz");
            }
        }
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..SR * 4)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
            })
            .collect();
        let g = gaps(&noise, SR);
        let read = g.iter().flatten().filter(|&&v| v >= 12.0).count();
        assert!(read * 100 <= g.len(), "{read} of {} readings of noise", g.len());
    }

    /// The envelope of an "ah" reads the throat and not the note: sung at A2 and at A3 it keeps its
    /// shape within 3 dB rms, where an "ee" on the same note stands over 8 dB off, at each rate an
    /// input runs at; silence has none. Seen failing with `ENVELOPE_SPAN` at 0.1, which reads the
    /// harmonics themselves.
    #[test]
    fn the_envelope_reads_the_vowel_whatever_the_note() {
        let read = |vowel: &'static [(f32, f32)], midi: f32, sr: u32| {
            let frames = live_frames(&synthetic::vowel(sr, 1.0, midi, vowel), sr, &[]);
            let e = frames[frames.len() / 2].0.envelope_db.expect("a sung vowel has an envelope");
            let mean = e.iter().sum::<f32>() / ENVELOPE_POINTS as f32;
            e.map(|v| v - mean)
        };
        let off = |a: [f32; ENVELOPE_POINTS], b: [f32; ENVELOPE_POINTS]| {
            (a.iter().zip(&b).map(|(x, y)| (x - y).powi(2)).sum::<f32>() / ENVELOPE_POINTS as f32).sqrt()
        };
        for sr in [44_100, 48_000, 192_000] {
            let ah = read(&AH, 45.0, sr);
            let (same, other) = (off(ah, read(&AH, 57.0, sr)), off(ah, read(&synthetic::EE, 45.0, sr)));
            assert!(same < 3.0 && other > 8.0, "{sr} Hz: the same vowel an octave up {same:.1} dB off, an ee {other:.1}");
        }
        assert!(live_frames(&vec![0.0; SR as usize], SR, &[]).iter().all(|(f, _)| f.envelope_db.is_none()));
    }

    /// Readings of `x` through each window, Hann then lopsided, every `hop` samples.
    fn through_each_window(x: &[f32], sr: u32, hop: usize) -> Vec<[LiveVoiceFrame; 2]> {
        let readers = [EnvelopeWindow::Hann, EnvelopeWindow::Lopsided].map(|w| LiveVoice::with_envelope_window(sr, -50.0, w));
        let n = readers[0].window_len();
        (n..=x.len()).step_by(hop).map(|end| readers.each_ref().map(|r| r.read(&x[end - n..end]))).collect()
    }

    /// A voice that switches from "ah" to "ee" in one step: the envelope is half way over at least
    /// 8 ms sooner through the lopsided window than through the Hann one, at each rate an input runs
    /// at. How far over is the envelope's place between the two steady vowels, along the line that
    /// joins them. It is read at the note made, since the switch can lose the tracker the pitch for a
    /// few ms. Seen failing with the Hann window in both (0 ms sooner).
    #[test]
    fn the_envelope_follows_a_new_vowel_8_ms_sooner_through_the_lopsided_window() {
        for sr in [44_100, 48_000, 192_000] {
            for midi in [45.0f32, 52.0, 57.0, 60.0, 64.0] {
                let f0 = 440.0 * ((midi - 69.0) / 12.0).exp2();
                let vowel = |t: f32| if t < 0.25 { AH.to_vec() } else { EE.to_vec() };
                let x = synthetic::voice(sr, 0.36, |_| Some(midi), |_| 1.0, vowel, None);
                let half_way = [EnvelopeWindow::Hann, EnvelopeWindow::Lopsided].map(|w| {
                    let c = Cepstrum::new(sr, w);
                    let read = |ms: usize| {
                        let x = &x[..sr as usize * ms / 1000];
                        c.envelope_of(x, &c.power(x).unwrap(), f0).unwrap()
                    };
                    let e: Vec<[f32; ENVELOPE_POINTS]> = (200..=360).map(read).collect();
                    // The steady vowels: the 40 ms read first and the 40 read last.
                    let steady = |at: usize| -> [f32; ENVELOPE_POINTS] { std::array::from_fn(|i| e[at..at + 40].iter().map(|e| e[i]).sum::<f32>() / 40.0) };
                    let (ah, ee) = (steady(0), steady(e.len() - 40));
                    let along = |e: &[f32; ENVELOPE_POINTS]| (0..ENVELOPE_POINTS).map(|i| (e[i] - ah[i]) * (ee[i] - ah[i])).sum::<f32>();
                    let whole = along(&ee);
                    e.iter().rposition(|e| along(e) < whole / 2.0).unwrap()
                });
                let sooner = half_way[0] as i32 - half_way[1] as i32;
                assert!(sooner >= 8, "{sr} Hz, note {midi}: half way {sooner} ms sooner");
            }
        }
    }

    /// The window moves the envelope and nothing else: through either, every other reading of the
    /// "ah" fixture and of a breathy "ah" is the same to the bit. A reader made with `new` has the
    /// lopsided one. Seen failing with the tilt and H1-A1 read from the envelope's spectrum, and with
    /// the Hann window as the default.
    #[test]
    fn the_lopsided_window_leaves_every_other_reading_alone() {
        let (fixture, sr) = crate::wav::read_mono(&crate::fixtures::path("vowel_ah.wav"), None).unwrap();
        let hiss = synthetic::fricative(SR, 1.0, synthetic::S.0, synthetic::S.1, 0.02);
        let breathy: Vec<f32> = vowel(SR, 1.0, 57.0, &AH).iter().zip(&hiss).map(|(a, h)| a + h).collect();
        for (name, x, sr) in [("the fixture", fixture, sr), ("a breathy ah", breathy, SR)] {
            let read = through_each_window(&x, sr, sr as usize / 100);
            let pitched = read.iter().filter(|[hann, _]| hann.envelope_db.is_some()).count();
            assert!(pitched > 50, "{name}: {pitched} pitched readings");
            let as_shipped: Vec<_> = live_frames(&x, sr, &[]).into_iter().map(|(f, _)| f).collect();
            assert!(as_shipped.iter().eq(read.iter().map(|[_, lopsided]| lopsided)), "{name}: `new` reads through another window");
            for [hann, lopsided] in &read {
                let bits = |f: &LiveVoiceFrame| [f.cpp_db, f.tilt_db, f.h1_a1_db].map(|v| v.map(f32::to_bits));
                assert_eq!(bits(hann), bits(lopsided), "{name}");
                assert_eq!(LiveVoiceFrame { envelope_db: None, ..*hann }, LiveVoiceFrame { envelope_db: None, ..*lopsided }, "{name}");
                assert!(hann.envelope_db.is_none() || hann.envelope_db != lopsided.envelope_db, "{name}: one window read twice");
            }
        }
    }

    /// A steady vowel's envelope stands at the same level through both windows, its mean over the
    /// points and over the take within 0.5 dB, at each rate an input runs at. Points are floored
    /// 35 dB under the peak, as Match reads them. Under that the lopsided window's steep end lets more of
    /// the loud harmonics through: a synthetic vowel over no noise at all reads up to 25 dB higher
    /// at 7 kHz, 100 dB and more under its peak. Seen failing with the window left unscaled (1.2 dB
    /// lower).
    #[test]
    fn a_steady_vowel_reads_the_same_level_through_both_windows() {
        for sr in [44_100, 48_000, 192_000] {
            for (midi, formants) in [(45.0, AH), (57.0, EE), (57.0, OO)] {
                let read = through_each_window(&vowel(sr, 1.0, midi, &formants), sr, sr as usize / 100);
                let level = [0, 1].map(|w| {
                    let floored = |e: [f32; ENVELOPE_POINTS]| {
                        let peak = e.iter().copied().fold(f32::MIN, f32::max);
                        e.map(|v| v.max(peak - 35.0))
                    };
                    let e: Vec<f32> = read[10..].iter().flat_map(|f| floored(f[w].envelope_db.expect("a pitched voice"))).collect();
                    e.iter().sum::<f32>() / e.len() as f32
                });
                assert!((level[1] - level[0]).abs() < 0.5, "{sr} Hz, note {midi}: {level:?} dB");
            }
        }
    }

    /// A held low note keeps the envelope still: over 3 s of a steady vowel, each of its points
    /// stays by its own mean, within the bound below in dB rms over the points and readings. Points
    /// are floored 35 dB under the peak, as Match reads them. The window holds fewer periods the lower
    /// the note, so the bound is widest there. It reads 0.54 dB at most on D2, 0.24 on A2 and 0.18 on
    /// C3, and the 40 ms Hann window 0.05 at most on all three. The mean level cannot show this: up
    /// and down cancel in it. Seen failing with the window read once, as it is (1.42 dB on D2), at 26
    /// and 4 ms (1.28) and at 18 and 3 ms (2.69, where every other test here passes), and with it
    /// shortened to 14 and 3 ms and still read twice (1.26).
    #[test]
    fn a_held_low_note_keeps_the_envelope_still() {
        for (note, midi, bound) in [("D2", 38.0, 0.6), ("A2", 45.0, 0.3), ("C3", 48.0, 0.2)] {
            for (name, vowel) in [("ah", AH), ("ee", EE), ("oo", OO)] {
                let read = through_each_window(&synthetic::vowel(SR, 3.0, midi, &vowel), SR, SR as usize / 100);
                let wander = [0, 1].map(|w| {
                    let floored = |e: [f32; ENVELOPE_POINTS]| {
                        let peak = e.iter().copied().fold(f32::MIN, f32::max);
                        e.map(|v| v.max(peak - 35.0))
                    };
                    let e: Vec<_> = read[20..].iter().map(|f| floored(f[w].envelope_db.expect("a pitched voice"))).collect();
                    let off = |i: usize| {
                        let mean = e.iter().map(|e| e[i]).sum::<f32>() / e.len() as f32;
                        e.iter().map(|e| (e[i] - mean).powi(2)).sum::<f32>() / e.len() as f32
                    };
                    ((0..ENVELOPE_POINTS).map(off).sum::<f32>() / ENVELOPE_POINTS as f32).sqrt()
                });
                assert!(wander[0] < 0.1 && wander[1] < bound, "{name} on {note}: {wander:?} dB, the second under {bound}");
            }
        }
    }

    #[test]
    fn pitch_observer_matches_full_reads_across_rates_and_at_the_gate() {
        fn compare(reader: &LiveVoice, x: &[f32]) -> LiveVoiceFrame {
            let full = reader.read(x);
            let pitch = reader.read_pitch(x);
            if x.len() >= reader.pitch_samples() {
                assert_eq!(reader.read_pitch(&x[x.len() - reader.pitch_samples()..]), pitch);
            }
            assert_eq!(pitch, LiveVoiceFrame {
                level_dbfs: full.level_dbfs,
                midi: full.midi,
                hf_share: full.hf_share,
                ..Default::default()
            });
            pitch
        }

        for sr in [22_050, 44_100, 48_000, 96_000, 192_000] {
            let mut reader = LiveVoice::new(sr, -54.0);
            let n = reader.window_len();
            let voice = vowel(sr, 0.4, 57.0, &AH);
            let x = &voice[sr as usize / 5..][..n];
            let level = reader.read(x).level_dbfs;
            // Use the exact same RMS for the equality case.
            reader.gate_dbfs = level;
            let at_gate = compare(&reader, x);
            assert!(at_gate.midi.is_some() && at_gate.hf_share.is_some(), "{sr}");
            reader.set_trim_db(-1.0);
            let quiet = compare(&reader, x);
            assert_eq!((quiet.level_dbfs, quiet.midi, quiet.hf_share), (level - 1.0, None, None));
            assert!(reader.read(x).under_gate_midi.is_some());
            reader.set_trim_db(6.0);
            let raised = compare(&reader, x);
            assert_eq!(raised.level_dbfs, level + 6.0);
            assert_eq!((raised.midi, raised.hf_share), (at_gate.midi, at_gate.hf_share));
            let short = compare(&reader, &x[..reader.pitch_window - 1]);
            assert_eq!((short.midi, short.hf_share), (None, None));
            assert_eq!(compare(&reader, &[]).level_dbfs, LIVE_FLOOR_DBFS);
            assert_eq!(compare(&reader, &vec![0.0; n]).level_dbfs, LIVE_FLOOR_DBFS);
            reader.gate_dbfs = -54.0;
            let hiss = synthetic::fricative(sr, 0.4, synthetic::S.0, synthetic::S.1, 0.5);
            let air = compare(&reader, &hiss[sr as usize / 5..][..n]);
            assert!(air.hf_share.is_some_and(|share| share > 0.5), "{sr}");
        }
    }

    /// Live readings every 10 ms over a take: (frame, band levels).
    /// A vowel 10 dB under the gate gives no pitch, only `under_gate_midi`; with a 20 dB trim it
    /// reads as the same vowel sung 20 dB louder, bands included. Silence gives neither. Seen
    /// failing with the bands left untrimmed.
    #[test]
    fn a_voice_under_the_gate_is_heard_and_a_trim_reads_it_as_sung_louder() {
        let x = vowel(SR, 0.5, 48.0, &AH);
        let mut live = LiveVoice::new(SR, -50.0);
        let x = &x[SR as usize / 4..][..live.window_len()];
        let level = live.read(x).level_dbfs;
        let at = |db: f32| x.iter().map(|v| v * 10f32.powf((db - level) / 20.0)).collect::<Vec<_>>();
        let bands = [[200.0, 800.0], [900.0, 1500.0]];
        let (quiet, _) = live.read_with_bands(&at(-60.0), &bands);
        assert_eq!(quiet.midi, None);
        assert!(quiet.under_gate_midi.is_some_and(|m| (m - 48.0).abs() < 0.5), "{:?}", quiet.under_gate_midi);
        assert_eq!(live.read(&vec![0.0; x.len()]).under_gate_midi, None);
        live.set_trim_db(20.0);
        let (lifted, lifted_bands) = live.read_with_bands(&at(-60.0), &bands);
        live.set_trim_db(0.0);
        let (loud, loud_bands) = live.read_with_bands(&at(-40.0), &bands);
        assert!((lifted.level_dbfs - loud.level_dbfs).abs() < 0.05, "{} {}", lifted.level_dbfs, loud.level_dbfs);
        assert!(lifted.midi.zip(loud.midi).is_some_and(|(a, b)| (a - b).abs() < 0.02));
        assert!(lifted_bands.iter().zip(&loud_bands).all(|(a, b)| (a - b).abs() < 0.05), "{lifted_bands:?} {loud_bands:?}");
    }

    fn live_frames(x: &[f32], sr: u32, bands: &[[f32; 2]]) -> Vec<(LiveVoiceFrame, Vec<f32>)> {
        let live = LiveVoice::new(sr, -50.0);
        let n = live.window_len();
        (n..=x.len()).step_by(sr as usize / 100).map(|end| live.read_with_bands(&x[end - n..end], bands)).collect()
    }

    const BANDS: [[f32; 2]; 3] = [[250.0, 900.0], [900.0, 2500.0], [2500.0, 8000.0]];

    /// A band's level is the RMS of what lies in it: a 500 Hz sine at 0.5 reads -9.0 dBFS in the
    /// band that holds it and far under that in the others, and a band past Nyquist reads the floor.
    #[test]
    fn band_levels_read_the_rms_in_each_band() {
        let x: Vec<f32> = (0..SR as usize / 2).map(|i| 0.5 * (2.0 * PI * 500.0 * i as f32 / SR as f32).sin()).collect();
        let bands = [BANDS[0], BANDS[1], BANDS[2], [30_000.0, 40_000.0]];
        let (_, levels) = live_frames(&x, SR, &bands).pop().unwrap();
        let want = 20.0 * (0.5f32 / 2f32.sqrt()).log10();
        assert!((levels[0] - want).abs() < 0.5, "{levels:?} against {want}");
        assert!(levels[1] < want - 30.0 && levels[2] < want - 30.0, "{levels:?}");
        assert_eq!(levels[3], LIVE_FLOOR_DBFS, "{levels:?}");
        // The "ah" fixture: F1 at 730 Hz puts the most in the low band, F3 at 2440 Hz little above 2.5 kHz.
        let (x, sr) = crate::wav::read_mono(&crate::fixtures::path("vowel_ah.wav"), None).unwrap();
        let frames = live_frames(&x, sr, &BANDS);
        let med = |b: usize| median(&frames.iter().map(|(_, l)| l[b]).collect::<Vec<_>>()).unwrap();
        assert!(med(0) > med(1) && med(1) > med(2), "low {} mid {} high {}", med(0), med(1), med(2));
    }

    /// The unvoiced reading: a synthetic "s" and "sh" read unvoiced in nearly every frame, the "ah"
    /// fixture in none, and the HF centroid puts the "s" well above the "sh".
    #[test]
    fn the_unvoiced_reading_tells_a_fricative_from_a_vowel() {
        let (ah, sr) = crate::wav::read_mono(&crate::fixtures::path("vowel_ah.wav"), None).unwrap();
        let vowel = live_frames(&ah, sr, &[]);
        let voiced = vowel.iter().filter(|(f, _)| f.level_dbfs >= -50.0).collect::<Vec<_>>();
        assert!(voiced.len() > 50, "{}", voiced.len());
        assert!(voiced.iter().all(|(f, _)| !f.unvoiced), "{:?}", voiced.iter().find(|(f, _)| f.unvoiced));
        let share = median(&voiced.iter().filter_map(|(f, _)| f.hf_share).collect::<Vec<_>>()).unwrap();
        assert!(share < 0.1, "ah: {share} of its power above 2 kHz");
        let mut centroids = Vec::new();
        let mut balances = Vec::new();
        for (name, (centre, bw)) in [("s", synthetic::S), ("sh", synthetic::SH)] {
            let x = synthetic::fricative(SR, 0.6, centre, bw, 0.5);
            let frames: Vec<LiveVoiceFrame> = live_frames(&x, SR, &[]).into_iter().map(|(f, _)| f).skip(5).collect();
            let unvoiced = frames.iter().filter(|f| f.unvoiced).count();
            assert!(unvoiced * 10 >= frames.len() * 9, "{name}: unvoiced in {unvoiced} of {}: {:?}", frames.len(), frames[0]);
            centroids.push(median(&frames.iter().filter_map(|f| f.hf_centroid_hz).collect::<Vec<_>>()).unwrap());
            let db: Vec<_> = frames.iter().filter(|f| f.unvoiced).filter_map(|f| f.hf_balance_db).collect();
            assert_eq!(db.len(), unvoiced, "{name} must not require a pitch");
            balances.push(median(&db).unwrap());
        }
        assert!(centroids[0] > 5000.0 && centroids[1] < 4000.0, "s {} sh {}", centroids[0], centroids[1]);
        assert!(balances[0] > balances[1] + 5.0, "s {} sh {} dB", balances[0], balances[1]);
    }

    /// The breath reading: a synthetic "ah" with an "s"-shaped hiss mixed in under it reads well
    /// above the "ah" alone, an "s" alone and the "ah" under the gate read none, and every vowel
    /// read stays under the breathy "ah".
    #[test]
    fn the_breath_reading_rises_with_noise_under_a_sung_vowel() {
        let air = |x: &[f32]| -> (Option<f32>, usize, usize) {
            let frames: Vec<LiveVoiceFrame> = live_frames(x, SR, &[]).into_iter().map(|(f, _)| f).skip(10).collect();
            let read: Vec<f32> = frames.iter().filter_map(|f| f.air_db).collect();
            (median(&read), read.len(), frames.len())
        };
        let ah = vowel(SR, 1.0, 48.0, &AH);
        let hiss = synthetic::fricative(SR, 1.0, synthetic::S.0, synthetic::S.1, 0.02);
        let breathy: Vec<f32> = ah.iter().zip(&hiss).map(|(a, h)| a + h).collect();
        let (plain, n, of) = air(&ah);
        assert_eq!(n, of, "the ah reads its breath on every frame");
        let (with_air, n, of) = air(&breathy);
        assert_eq!(n, of, "the breathy ah keeps its pitch and its reading on every frame");
        let (plain, with_air) = (plain.unwrap(), with_air.unwrap());
        assert!(with_air >= plain + 20.0, "breathy ah {with_air} dB against the ah's {plain}");
        for (name, f) in [("ee", EE), ("oo", OO)] {
            let (v, _, _) = air(&vowel(SR, 1.0, 48.0, &f));
            assert!(v.unwrap() < with_air - 10.0, "{name} reads {v:?} against the breathy ah's {with_air}");
        }
        let s = synthetic::fricative(SR, 1.0, synthetic::S.0, synthetic::S.1, 0.5);
        assert_eq!(air(&s).1, 0, "an s alone has no pitch, so no breath reading");
        let quiet: Vec<f32> = breathy.iter().map(|v| v * 0.001).collect();
        assert_eq!(air(&quiet).1, 0, "under the gate there is no reading");
    }

    /// The spectral tilt reads the slope the harmonics were made with: 22 harmonics of A3 that
    /// fall 6 and then 18 dB an octave read within 1 dB of it. H1-A1 reads the level made too:
    /// with harmonic 2 nearest the neutral first formant and 6 or 18 dB under harmonic 1, within
    /// 1 dB. Both reach a live reading of a sung "ah", and neither does for an "s" alone. Seen
    /// failing with the tilt taken against the harmonic's number and not its octave (-1.0 read for
    /// -6), and with A1 read at harmonic 1 (0 read for 6).
    #[test]
    fn the_tilt_and_h1_a1_read_the_harmonics_levels() {
        let f0 = 440.0 * ((57.0f32 - 69.0) / 12.0).exp2();
        for slope in [-6.0f32, -18.0] {
            let power = {
                let c = Cepstrum::new(SR, EnvelopeWindow::default());
                let x: Vec<f32> = (0..c.hann.len())
                    .map(|i| {
                        let p = 2.0 * PI * f0 * i as f32 / SR as f32;
                        (1..=22).map(|k| k as f32).map(|k| 0.2 * 10f32.powf(slope * k.log2() / 20.0) * (k * p + k * k).sin()).sum()
                    })
                    .collect();
                c.harmonics(&c.power(&x).unwrap(), f0, NEUTRAL_F1_HZ)
            };
            let (tilt, h1_a1) = (power.0.unwrap(), power.1.unwrap());
            assert!((tilt - slope).abs() < 1.0, "made at {slope} dB an octave, read {tilt}");
            assert!((h1_a1 + slope).abs() < 1.0, "harmonic 2 is {slope} dB on harmonic 1, read {h1_a1}");
        }
        let read = |x: &[f32]| live_frames(x, SR, &[]).into_iter().filter(|(f, _)| f.tilt_db.is_some() && f.h1_a1_db.is_some()).count();
        assert!(read(&vowel(SR, 1.0, 57.0, &AH)) > 50, "a sung ah reads both");
        assert_eq!(read(&synthetic::fricative(SR, 1.0, synthetic::S.0, synthetic::S.1, 0.5)), 0, "an s alone has no harmonics");
    }

    /// Two one-pole low-passes at `hz`: a mic far darker above 2 kHz than a studio's.
    fn dark(x: &[f32], hz: f32) -> Vec<f32> {
        let a = (-2.0 * PI * hz / SR as f32).exp();
        let mut y = x.to_vec();
        for _ in 0..2 {
            let mut s = 0.0f32;
            for v in y.iter_mut() {
                s = (1.0 - a) * *v + a * s;
                *v = s;
            }
        }
        y
    }

    /// The cepstral peak prominence: a synthetic "ah" on A3 reads at least 3 dB higher than the
    /// same "ah" with broadband breath noise under it, and still does through a mic dark above
    /// 1.5 kHz, which moves the breathy reading under 1 dB while its `air_db` falls over 10 dB
    /// (read 9.3 and 2.3 bright, 6.6 and 2.3 dark; air -6.9 and -17.6). An "s" alone reads none.
    /// Seen failing with `CPP_TOP_HZ` past Nyquist: through the dark mic the plain "ah" read 2.4
    /// and the breathy 0.9.
    #[test]
    fn the_cepstral_peak_falls_with_breath_through_a_bright_or_a_dark_mic() {
        let cpp = |x: &[f32]| -> (f32, f32) {
            let frames: Vec<LiveVoiceFrame> = live_frames(x, SR, &[]).into_iter().map(|(f, _)| f).skip(10).collect();
            let read: Vec<f32> = frames.iter().filter_map(|f| f.cpp_db).collect();
            assert_eq!(read.len(), frames.len(), "a reading on every pitched frame");
            (median(&read).unwrap(), median(&frames.iter().filter_map(|f| f.air_db).collect::<Vec<_>>()).unwrap())
        };
        let ah = vowel(SR, 1.0, 57.0, &AH);
        let noise = synthetic::fricative(SR, 1.0, 2000.0, 4000.0, 0.1);
        let breathy: Vec<f32> = ah.iter().zip(&noise).map(|(a, n)| a + n).collect();
        let (plain, breath) = (cpp(&ah).0, cpp(&breathy).0);
        let ((dark_plain, _), (dark_breath, dark_air)) = (cpp(&dark(&ah, 1500.0)), cpp(&dark(&breathy, 1500.0)));
        assert!(plain >= breath + 3.0, "plain {plain} breathy {breath}");
        assert!(dark_plain >= dark_breath + 3.0, "dark: plain {dark_plain} breathy {dark_breath}");
        assert!((dark_breath - breath).abs() < 1.0, "the dark mic moved the breathy reading from {breath} to {dark_breath}");
        assert!(dark_air < cpp(&breathy).1 - 10.0 && dark_air < -10.0, "the dark breathy ah's air reads {dark_air} dB");
        let s = synthetic::fricative(SR, 1.0, synthetic::S.0, synthetic::S.1, 0.5);
        assert!(live_frames(&s, SR, &[]).iter().all(|(f, _)| f.cpp_db.is_none()), "an s alone has no pitch, so no reading");
    }

    /// The consonant level reads a synthetic "s" at its high band's level and a synthetic "ee"
    /// (F3 at 3 kHz, the brightest of the three vowels) at least 25 dB under the "s", with the
    /// "ee" scaled so its band above 2.5 kHz is only 15 dB under the "s"'s, as a sung "ah" was
    /// on the SM7dB (14 to 25 dB under the "s" in take v2 of 2026-12-11); an "s" 60 dB down,
    /// under the gate, still reads 60 dB down, and silence reads the floor. Seen failing with the
    /// share left out (the high band's level alone): the "ee" read 15 dB under the "s".
    #[test]
    fn the_consonant_level_reads_an_s_high_and_a_bright_vowel_low() {
        let s = synthetic::fricative(SR, 0.6, synthetic::S.0, synthetic::S.1, 0.5);
        let read = |x: &[f32]| {
            let frames = live_frames(x, SR, &[[CONSONANT_FROM_HZ, HF_TOP_HZ]]);
            let steady = &frames[frames.len() / 4..];
            let consonant = median(&steady.iter().map(|(f, _)| f.consonant_dbfs).collect::<Vec<_>>()).unwrap();
            let high = median(&steady.iter().map(|(_, b)| b[0]).collect::<Vec<_>>()).unwrap();
            (consonant, high)
        };
        let (s_cons, s_high) = read(&s);
        assert!((s_cons - s_high).abs() < 1.0, "s: consonant {s_cons} against its high band {s_high}");
        let ee = vowel(SR, 0.6, 48.0, &EE);
        let k = 10f32.powf((s_high - 15.0 - read(&ee).1) / 20.0);
        let ee: Vec<f32> = ee.iter().map(|v| v * k).collect();
        let (ee_cons, ee_high) = read(&ee);
        assert!((ee_high - (s_high - 15.0)).abs() < 1.0, "ee: high band {ee_high} against the s's {s_high}");
        assert!(ee_cons <= s_cons - 25.0, "ee: consonant {ee_cons} (high band {ee_high}) against the s's {s_cons}");
        let quiet: Vec<f32> = s.iter().map(|v| v * 0.001).collect();
        let (q_cons, _) = read(&quiet);
        assert!((q_cons - (s_cons - 60.0)).abs() < 1.0, "an s 60 dB down reads {q_cons} against {s_cons}");
        let (zero, _) = read(&vec![0.0; SR as usize / 2]);
        assert_eq!(zero, LIVE_FLOOR_DBFS);
    }

    /// A loud, bright vowel sung high (an "ee" at C6, its high band level with the "s"'s) reads
    /// the consonant floor: it is pitched. Seen failing with pitched readings left as they were:
    /// the "ee" read within a few dB of its high band, over Sing's hiss switch. Unpitched noise with
    /// its power low reads the floor as well; seen failing with only pitched readings floored. Its
    /// raw reading (`burst_dbfs`, what Sing's burst reads) keeps its level; seen failing with that
    /// floored along with the consonant level: it read -100 dBFS.
    #[test]
    fn a_loud_high_sung_vowel_reads_no_consonant() {
        let s = synthetic::fricative(SR, 0.6, synthetic::S.0, synthetic::S.1, 0.5);
        let frames = |x: &[f32]| live_frames(x, SR, &[[CONSONANT_FROM_HZ, HF_TOP_HZ]]);
        let high = |x: &[f32]| {
            let f = frames(x);
            median(&f[f.len() / 4..].iter().map(|(_, b)| b[0]).collect::<Vec<_>>()).unwrap()
        };
        let ee = vowel(SR, 0.6, 84.0, &EE);
        let k = 10f32.powf((high(&s) - high(&ee)) / 20.0);
        let ee: Vec<f32> = ee.iter().map(|v| v * k).collect();
        let f = frames(&ee);
        let steady = &f[f.len() / 4..];
        assert!(steady.iter().all(|(r, _)| r.midi.is_some()), "the ee is pitched throughout");
        assert!(steady.iter().all(|(r, _)| r.consonant_dbfs == LIVE_FLOOR_DBFS), "{:?}", steady.iter().map(|(r, _)| r.consonant_dbfs).collect::<Vec<_>>());
        // No pitch with most of the power low, as a vowel the tracker misses, reads the floor too;
        // the "s" itself still reads its level.
        let low = synthetic::fricative(SR, 0.6, 900.0, 1600.0, 0.5);
        let f = frames(&low);
        let steady = &f[f.len() / 4..];
        let shown: Vec<_> = steady.iter().map(|(r, _)| (r.midi.is_some(), r.unvoiced, r.hf_share)).collect();
        assert!(steady.iter().all(|(r, _)| r.midi.is_none() && !r.unvoiced), "low noise: no pitch, not unvoiced: {shown:?}");
        assert!(steady.iter().all(|(r, _)| r.consonant_dbfs == LIVE_FLOOR_DBFS), "low noise reads {:?}", steady.iter().map(|(r, _)| r.consonant_dbfs).collect::<Vec<_>>());
        // The raw reading a burst is read from keeps its level.
        assert!(steady.iter().all(|(r, _)| r.burst_dbfs > -60.0), "low noise's raw reading {:?}", steady.iter().map(|(r, _)| r.burst_dbfs).collect::<Vec<_>>());
        let f = frames(&s);
        assert!(f[f.len() / 4..].iter().all(|(r, _)| r.consonant_dbfs > -40.0), "the s keeps its level");
    }

    /// Thirty partials from 2.2 to 9 kHz, 5% apart, nothing under: no pitch (none is periodic, so
    /// the tracker finds none, as on a bright vowel whose pitch it lost) and all the power high,
    /// but the power stands in peaks. It reads neither unvoiced nor a consonant, and the synthetic
    /// "s" still reads unvoiced. Seen failing with the flatness test off: every frame read unvoiced.
    #[test]
    fn harmonics_high_with_no_pitch_are_not_a_fricative() {
        let n = (SR as f32 * 0.6) as usize;
        let tone: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / SR as f32;
                (0..30).map(|k| (std::f32::consts::TAU * 2200.0 * 1.05f32.powi(k) * t).sin()).sum::<f32>() * 0.02
            })
            .collect();
        let f = live_frames(&tone, SR, &[[CONSONANT_FROM_HZ, HF_TOP_HZ]]);
        let steady = &f[f.len() / 4..];
        let shown: Vec<_> = steady.iter().map(|(r, _)| (r.midi.is_some(), r.unvoiced, r.hf_share)).take(4).collect();
        assert!(steady.iter().all(|(r, _)| r.midi.is_none() && r.hf_share.is_some_and(|s| s > 0.9)), "{shown:?}");
        assert!(steady.iter().all(|(r, _)| !r.unvoiced), "{shown:?}");
        assert!(steady.iter().all(|(r, _)| r.consonant_dbfs == LIVE_FLOOR_DBFS));
        let s = synthetic::fricative(SR, 0.6, synthetic::S.0, synthetic::S.1, 0.5);
        let f = live_frames(&s, SR, &[[CONSONANT_FROM_HZ, HF_TOP_HZ]]);
        assert!(f[f.len() / 4..].iter().all(|(r, _)| r.unvoiced), "the s reads unvoiced");
    }

    /// `resample` as it was before its table: every tap of every output sample worked out
    /// from the position m as f64 times from / to. The reference the table is held to.
    fn resample_reference(x: &[f32], from: u32, to: u32) -> Vec<f32> {
        if from == to || x.is_empty() {
            return x.to_vec();
        }
        let ratio = f64::from(from) / f64::from(to);
        let fc = 0.45 * f64::from(from.min(to)) / f64::from(from);
        let half = (4.0 / fc).ceil();
        let n_out = (x.len() as f64 / ratio).floor() as usize;
        (0..n_out)
            .map(|m| {
                let c = m as f64 * ratio;
                let (lo, hi) = ((c - half).ceil().max(0.0) as usize, ((c + half).floor() as usize).min(x.len() - 1));
                let mut acc = 0.0f64;
                for (n, &v) in x.iter().enumerate().take(hi + 1).skip(lo) {
                    let d = n as f64 - c;
                    let arg = 2.0 * fc * d;
                    let sinc = if arg.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * arg).sin() / (std::f64::consts::PI * arg) };
                    let w = 0.42 + 0.5 * (std::f64::consts::PI * d / half).cos() + 0.08 * (2.0 * std::f64::consts::PI * d / half).cos();
                    acc += f64::from(v) * 2.0 * fc * sinc * w;
                }
                acc as f32
            })
            .collect()
    }

    /// White noise, deterministic (the generator of `analysis.rs`'s tests), RMS `rms`.
    fn noise(len: usize, rms: f32, mut seed: u32) -> Vec<f32> {
        (0..len)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                rms * 1.732 * ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    /// The table resampler may differ from the old routine by this much, as a share of the
    /// input's peak: two f32 steps at the top of the range, 2 x 2^-24. The old routine placed
    /// output m at m as f64 times from / to, which carries the rounding of the ratio and of the
    /// product, a few parts in 1e16 of the position; the table's remainder is exact. The two also
    /// group each tap's product differently. Both differences stay in the f64 sum's last digits,
    /// so the outputs round to the same f32 or a neighbouring one: on the short takes here they
    /// are the same bit for bit, and over a 30 s take the table sits within 8.9e-8 of the peak at
    /// 48 kHz and 4.4e-8 at 192 kHz (`the_resampling_table_holds_over_a_30_s_take`). A one-tap
    /// error of 1e-6 in the table reads as 1.0e-6.
    const RESAMPLE_TOLERANCE: f32 = 2.0 / (1u32 << 24) as f32;

    /// The largest difference between the table resampler and the old routine on `x`, over the
    /// peak of `x`; the lengths must agree.
    fn resample_error(x: &[f32], from: u32, to: u32) -> f32 {
        let (new, old) = (resample(x, from, to), resample_reference(x, from, to));
        assert_eq!(new.len(), old.len(), "{from} to {to}: lengths");
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-30);
        new.iter().zip(&old).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) / peak
    }

    /// The per-phase table gives what the old routine gave within
    /// `RESAMPLE_TOLERANCE`, on noise, a tone, the vowel fixture and a sung line, for every pair of
    /// rates the code resamples between (to 10 kHz from 16, 44.1, 48, 96 and 192 kHz, 48 kHz up to
    /// 192 kHz) and an odd rate, 47,999 Hz, whose 10,000 rows of 87 taps would pass
    /// `MAX_KERNEL_TAPS`, so its taps are worked out where they are used. The pairs run in turn,
    /// back and forth, so a table carried over from the last pair would read wrong.
    #[test]
    fn the_resampling_table_gives_the_old_routines_answers() {
        let (vowel_16k, _) = crate::wav::read_mono(&crate::fixtures::path("vowel_ah.wav"), None).unwrap();
        let mut worst = 0.0f32;
        for (from, to) in [(48_000u32, LPC_RATE), (44_100, LPC_RATE), (192_000, LPC_RATE), (48_000, LPC_RATE), (16_000, LPC_RATE), (96_000, LPC_RATE), (48_000, 192_000), (47_999, LPC_RATE), (44_100, LPC_RATE)] {
            let n = (from / 4) as usize;
            let tone: Vec<f32> = (0..n).map(|i| 0.7 * (2.0 * PI * 1234.5 * i as f32 / from as f32).sin()).collect();
            let sung = voice(from, 0.25, |t| Some(50.0 + 2.0 * t), |_| 0.5, |_| AH.to_vec(), None);
            let mut signals = vec![noise(n, 0.3, from), tone, sung];
            if from == crate::fixtures::SAMPLE_RATE {
                signals.push(vowel_16k.clone());
            }
            for x in &signals {
                let e = resample_error(x, from, to);
                worst = worst.max(e);
                assert!(e <= RESAMPLE_TOLERANCE, "{from} to {to}: off by {e:e} of the peak, over {RESAMPLE_TOLERANCE:e}");
            }
        }
        eprintln!("resampling table against the old routine: worst {worst:e} of the peak");
    }

    /// The same on a 30 s take at 48 and 192 kHz, where the old routine's position m as f64 times
    /// from / to is largest and so carries its largest rounding. Ignored in the normal run: the
    /// old routine takes most of a minute on it in a debug build. Run it with
    /// `cargo test --release -p ps3300-audio --lib -- --ignored the_resampling_table_holds_over_a_30_s_take`.
    #[test]
    #[ignore]
    fn the_resampling_table_holds_over_a_30_s_take() {
        for from in [48_000u32, 192_000] {
            let n = 30 * from as usize;
            let tone: Vec<f32> = (0..n).map(|i| 0.5 * (2.0 * PI * 1234.5 * i as f32 / from as f32).sin()).collect();
            let x: Vec<f32> = tone.iter().zip(noise(n, 0.1, 29)).map(|(a, b)| a + b).collect();
            let e = resample_error(&x, from, LPC_RATE);
            eprintln!("{from} Hz, 30 s: the table is off the old routine by {e:e} of the peak");
            assert!(e <= RESAMPLE_TOLERANCE, "{from} Hz: off by {e:e}, over {RESAMPLE_TOLERANCE:e}");
            // A sung line as long, through the take analysis.
            let sung = voice(from, 30.0, |t| (t % 3.0 < 2.6).then(|| 50.0 + 4.0 * ((t / 3.0).floor() % 4.0)), |_| 0.5, |_| AH.to_vec(), None);
            let (new, old) = (analyze_by(&sung, from, Frames::Threads(None), resample), analyze_by(&sung, from, Frames::Threads(None), resample_reference));
            let worst = formant_error(&new, &old);
            eprintln!("{from} Hz, 30 s sung: formants off the old routine's by {worst} Hz");
            assert!(worst <= FORMANT_TOLERANCE_HZ, "{from} Hz: a formant moved {worst} Hz");
            assert_eq!(format!("{:?}", new.notes), format!("{:?}", old.notes));
        }
    }

    /// A part of the output read alone is that part of the whole, bit for bit, and a live reader
    /// at each rate keeps a table for its own rate: two readers at different rates, read in turn,
    /// each give the formants their own rate's whole-window resampling gives.
    #[test]
    fn a_live_reader_resamples_at_its_own_rate() {
        let r = Resampler::new(44_100, LPC_RATE);
        let x = noise(4410, 0.3, 5);
        let whole = r.run(&x);
        assert!(r.run_range(&x, 600..900).iter().zip(&whole[600..900]).all(|(a, b)| a.to_bits() == b.to_bits()));
        // Without the table (a pair whose rows would pass `MAX_KERNEL_TAPS`) each tap is the one
        // the table would hold.
        let untabled = Resampler { kernel: Vec::new(), ..Resampler::new(44_100, LPC_RATE) };
        assert!(untabled.run(&x).iter().zip(&whole).all(|(a, b)| a.to_bits() == b.to_bits()));
        let lpc_len = (LPC_FRAME_S * LPC_RATE as f32) as usize;
        let readers = [(48_000u32, vowel(48_000, 0.4, 48.0, &AH)), (44_100, vowel(44_100, 0.4, 48.0, &EE))];
        let readers: Vec<(u32, Vec<f32>, LiveVoice)> = readers.into_iter().map(|(sr, x)| (sr, x, LiveVoice::new(sr, -50.0))).collect();
        let mut read = 0;
        for step in 0..12 {
            for (sr, x, live) in &readers {
                let n = live.window_len();
                let end = n + step * (*sr as usize / 50);
                let window = &x[end - n..end];
                let got = live.read(window);
                let x10k = resample(window, *sr, LPC_RATE);
                let e = x10k.len() - LIVE_EDGE;
                let want = formants_of(&x10k[e - lpc_len..e], LPC_RATE);
                assert_eq!([got.f1_hz, got.f2_hz, got.f3_hz], want, "{sr} Hz reader, step {step}");
                read += usize::from(got.f1_hz.is_some());
            }
        }
        assert!(read >= 20, "formants read in {read} of 24 readings");
    }

    /// The take of `the_threaded_voice_loops_give_the_serial_loops_answers_bit_for_bit`: a sung
    /// line at 48 kHz, two notes and a breath.
    fn sung_line() -> Vec<f32> {
        voice(SR, 1.6, |t| (!(0.7..=0.8).contains(&t)).then_some(if t < 0.7 { 48.0 } else { 52.0 }), |_| 0.5, |_| AH.to_vec(), None)
    }

    /// The octave check and the timbre frames read on scoped threads,
    /// each with its own FFT buffer and scratch, give what the serial loop gave, bit for bit: the
    /// whole `VoiceAnalysis` as Debug prints it, every 10 ms frame included. On the vowel fixture
    /// as its file holds it, a C4 "eh" whose pitch the octave check moves, and a sung line at
    /// 48 kHz; at 1, 3 and 7 threads and the count `frame_threads` picks.
    #[test]
    fn the_threaded_voice_loops_give_the_serial_loops_answers_bit_for_bit() {
        let (vowel_16k, sr16) = crate::wav::read_mono(&crate::fixtures::path("vowel_ah.wav"), None).unwrap();
        let takes = [(sr16, vowel_16k), (SR, rosenberg(SR, 1.0, 261.6, &EH, 0.01)), (SR, sung_line())];
        let mut moved = false;
        for (sr, x) in &takes {
            let reference = analyze_by(x, *sr, Frames::Reference, resample);
            assert!(reference.frames.len() >= 60, "{sr} Hz: {} frames", reference.frames.len());
            moved |= reference.warnings.iter().any(|w| w.contains("an octave lower"));
            let reference = format!("{reference:?}");
            for n in [Some(1), Some(3), Some(7), None] {
                let new = format!("{:?}", analyze_by(x, *sr, Frames::Threads(n), resample));
                let i = new.bytes().zip(reference.bytes()).position(|(a, b)| a != b).unwrap_or(new.len().min(reference.len()));
                assert!(new == reference, "{sr} Hz, {n:?} threads: differs at byte {i}: {:?}", new.get(i.saturating_sub(60)..(i + 60).min(new.len())));
            }
        }
        assert!(moved, "one take has frames the octave check moves");
    }

    /// How far a formant read through the table resampler may sit from the old routine's, Hz. A
    /// one-tap error of 1e-6 in the table, about eight times `RESAMPLE_TOLERANCE`, moved the
    /// formants of these takes by up to 0.012 Hz; scaled down, the two f32 steps the table may
    /// differ by move them by about 0.0015 Hz, and this is twice that. The reported formants are
    /// rounded to whole Hz.
    const FORMANT_TOLERANCE_HZ: f32 = 0.003;

    /// Formants of `new` against `old`, frame by frame: found in the same frames, the largest
    /// difference returned; every other frame field the same bit for bit.
    fn formant_error(new: &VoiceAnalysis, old: &VoiceAnalysis) -> f32 {
        assert_eq!(new.frames.len(), old.frames.len());
        let mut worst = 0.0f32;
        for (a, b) in new.frames.iter().zip(&old.frames) {
            for (p, q) in [(a.f1_hz, b.f1_hz), (a.f2_hz, b.f2_hz), (a.f3_hz, b.f3_hz)] {
                assert_eq!(p.is_some(), q.is_some(), "at {} s: {a:?} against {b:?}", a.t_s);
                worst = worst.max(p.zip(q).map_or(0.0, |(p, q)| (p - q).abs()));
            }
            assert_eq!((a.t_s, a.midi, a.level_dbfs, a.centroid_hz), (b.t_s, b.midi, b.level_dbfs, b.centroid_hz));
        }
        worst
    }

    /// The table through the take analysis: with the table resampler the formants of
    /// every 10 ms frame are what the old routine gave to within `FORMANT_TOLERANCE_HZ`, found in
    /// the same frames, and the notes, timbre and warnings are the same.
    #[test]
    fn the_take_analysis_reads_the_same_formants_with_the_resampling_table() {
        for (sr, x) in [(SR, vowel(SR, 1.0, 48.0, &AH)), (44_100, rosenberg(44_100, 1.0, 220.0, &EH, 0.005)), (SR, sung_line())] {
            let new = analyze_by(&x, sr, Frames::Threads(None), resample);
            let old = analyze_by(&x, sr, Frames::Threads(None), resample_reference);
            let worst = formant_error(&new, &old);
            assert!(worst <= FORMANT_TOLERANCE_HZ, "{sr} Hz: a formant moved {worst} Hz");
            assert_eq!(format!("{:?}", new.notes), format!("{:?}", old.notes), "{sr} Hz: notes");
            assert_eq!(format!("{:?}", new.timbre), format!("{:?}", old.timbre), "{sr} Hz: timbre");
            assert_eq!(new.warnings, old.warnings);
        }
    }
}
