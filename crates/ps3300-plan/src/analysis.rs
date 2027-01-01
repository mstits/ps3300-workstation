//! What a speech clip holds, read every 10 ms: level, voicing, pitch, formants, harmonics and how
//! periodic it is.
//!
//! The pitch path and the formant path are both chosen over the whole stretch of sound they are
//! given, working back from its last frame. On a finished clip that is the whole clip. A live run
//! gives them the sound it has, which ends a few frames after the frame it must decide.

use std::f64::consts::PI;

use crate::dsp::{self, Spectra};
use crate::laws::interp;
use crate::lsq::poly_roots;
use crate::table::{Table, runs};

/// One frame of every track, seconds.
pub const HOP_S: f64 = 0.010;

/// What a frame is taken to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Class {
    Silent = 0,
    Voiced = 1,
    Unvoiced = 2,
}

/// One value a frame, on the clip's own clock.
#[derive(Clone, Debug, PartialEq)]
pub struct Tracks {
    pub frames: usize,
    /// dB, mean square of 20 ms.
    pub level: Vec<f64>,
    /// dB within 80 to 900 Hz, where a voice's first harmonics are.
    pub low: Vec<f64>,
    /// dB within 2 to 10 kHz, where a consonant's noise is.
    pub hi: Vec<f64>,
    pub voiced: Vec<bool>,
    /// Hz, nan where unvoiced.
    pub f0: Vec<f64>,
    /// How periodic the frame is at its pitch, up to 1.
    pub strength: Vec<f64>,
    /// (frames, 3) Hz, nan where no three resonances were found.
    pub formants: Table,
    /// Level of the loudest frame.
    pub peak_db: f64,
}

/// A signal as overlapping windows, one every 10 ms. Window `i` starts half a window before
/// sample `i * hop`, so it is centred on its frame's start.
struct Windows {
    padded: Vec<f64>,
    width: usize,
    hop: usize,
    count: usize,
}

impl Windows {
    fn new(x: &[f64], rate: usize, win_s: f64) -> Windows {
        let width = dsp::round_half_even(win_s * rate as f64) as usize;
        let hop = dsp::round_half_even(HOP_S * rate as f64) as usize;
        let count = 1 + x.len().saturating_sub(1) / hop;
        let mut padded = vec![0.0; width / 2];
        padded.extend_from_slice(x);
        padded.resize(padded.len() + width, 0.0);
        Windows { padded, width, hop, count }
    }

    fn at(&self, i: usize) -> &[f64] {
        &self.padded[i * self.hop..i * self.hop + self.width]
    }

    /// Mean-square level of each window, dB.
    fn mean_square_db(&self) -> Vec<f64> {
        let mut squares = Vec::with_capacity(self.width);
        (0..self.count)
            .map(|i| {
                let window = self.at(i);
                let power = dsp::sum_of_products(window, window, &mut squares) / self.width as f64;
                10.0 * (power + 1e-12).log10()
            })
            .collect()
    }
}

/// Mean-square level of each frame, dB.
pub fn level_db(x: &[f64], sr: usize) -> Vec<f64> {
    Windows::new(x, sr, 0.020).mean_square_db()
}

/// Mean-square level of each frame within `lo` to `hi` Hz, dB.
pub fn band_db(x: &[f64], sr: usize, lo: f64, hi: f64, win_s: f64) -> Vec<f64> {
    let sos = dsp::butter_bandpass(4, lo, hi.min(sr as f64 / 2.0 - 100.0), sr as f64);
    Windows::new(&dsp::sosfiltfilt(&sos, x), sr, win_s).mean_square_db()
}

/// Pitch of each frame in Hz and how periodic the frame is there.
///
/// The score of a lag is the normalised autocorrelation of the sound under 1 kHz. The lag of each
/// frame is the one on the best path through all the frames, where a jump in pitch between frames
/// costs 1.2 an octave and longer lags give up 0.02 an octave, against a drop to the octave below.
pub fn pitch(x: &[f64], sr: usize) -> (Vec<f64>, Vec<f64>) {
    let (fmin, fmax, win_s) = (70.0, 420.0, 0.040);
    let sos = dsp::butter_lowpass(4, 1000.0, sr as f64);
    let decimate = 4;
    let y = dsp::resample_poly(&dsp::sosfiltfilt(&sos, x), 1, decimate);
    let rate = sr / decimate;
    let windows = Windows::new(&y, rate, win_s);
    let (count, width) = (windows.count, windows.width);
    let lags: Vec<usize> = ((rate as f64 / fmax) as usize..=(rate as f64 / fmin) as usize).collect();
    let n_lags = lags.len();
    let mut score = vec![0.0; count * n_lags];
    let mut centred = vec![0.0; width];
    let mut squares = vec![0.0; width];
    let mut products = Vec::with_capacity(width);
    for i in 0..count {
        let window = windows.at(i);
        let mean = dsp::sum(window) / width as f64;
        for n in 0..width {
            centred[n] = window[n] - mean;
            squares[n] = centred[n] * centred[n];
        }
        for (j, &lag) in lags.iter().enumerate() {
            let energy = dsp::sum(&squares[..width - lag]) * dsp::sum(&squares[lag..]);
            let together = dsp::sum_of_products(&centred[..width - lag], &centred[lag..], &mut products);
            score[i * n_lags + j] = together / (energy + 1e-12).sqrt();
        }
    }
    let log_hz: Vec<f64> = lags.iter().map(|&lag| (rate as f64 / lag as f64).log2()).collect();
    let length_cost: Vec<f64> = lags.iter().map(|&lag| 0.02 * (lag as f64 / lags[0] as f64).log2()).collect();
    let mut best: Vec<f64> = (0..n_lags).map(|j| score[j] - length_cost[j]).collect();
    let mut came_from = vec![0usize; count * n_lags];
    let mut next = vec![0.0; n_lags];
    for i in 1..count {
        for to in 0..n_lags {
            let (mut top, mut from) = (f64::NEG_INFINITY, 0);
            for (j, &before) in best.iter().enumerate() {
                let total = before + -1.2 * (log_hz[to] - log_hz[j]).abs();
                if total > top {
                    top = total;
                    from = j;
                }
            }
            came_from[i * n_lags + to] = from;
            next[to] = (score[i * n_lags + to] - length_cost[to]) + top;
        }
        std::mem::swap(&mut best, &mut next);
    }
    let mut path = vec![0usize; count];
    let mut last = 0;
    for j in 1..n_lags {
        if best[j] > best[last] {
            last = j;
        }
    }
    path[count - 1] = last;
    for i in (1..count).rev() {
        path[i - 1] = came_from[i * n_lags + path[i]];
    }
    let f0 = path.iter().map(|&j| rate as f64 / lags[j] as f64).collect();
    let strength = path.iter().enumerate().map(|(i, &j)| score[i * n_lags + j]).collect();
    (f0, strength)
}

/// Linear-prediction coefficients of one windowed frame, or `None` for a silent or degenerate one.
fn lpc(frame: &[f64], order: usize) -> Option<Vec<f64>> {
    let r: Vec<f64> =
        (0..=order).map(|lag| frame[lag..].iter().zip(frame).map(|(late, early)| late * early).sum()).collect();
    if r[0] <= 0.0 {
        return None;
    }
    let mut a = vec![0.0; order + 1];
    a[0] = 1.0;
    let mut error = r[0];
    for i in 1..=order {
        let mut acc = 0.0;
        for j in 1..i {
            acc += a[j] * r[i - j];
        }
        let acc = r[i] + acc;
        let k = -acc / error;
        let mut grown = a.clone();
        for j in 1..i {
            grown[j] = a[j] + k * a[i - j];
        }
        grown[i] = k;
        a = grown;
        error *= 1.0 - k * k;
        if error <= 0.0 {
            return None;
        }
    }
    Some(a)
}

/// Per frame, the resonances linear prediction finds: sorted (centre Hz, bandwidth Hz) pairs with
/// a centre within 180 to 5200 Hz and a bandwidth under 700 Hz.
pub fn formant_candidates(x: &[f64], sr: usize) -> Vec<Vec<(f64, f64)>> {
    let (rate, order, win_s) = (11000usize, 12, 0.025);
    let mut y = dsp::resample_poly(x, rate, sr);
    // A first difference that lifts the top of the spectrum, taken from the last sample back.
    for n in (1..y.len()).rev() {
        y[n] += -0.97 * y[n - 1];
    }
    let windows = Windows::new(&y, rate, win_s);
    let taper = dsp::hamming_periodic(windows.width);
    let mut tapered = vec![0.0; windows.width];
    (0..windows.count)
        .map(|i| {
            for (slot, (sample, weight)) in tapered.iter_mut().zip(windows.at(i).iter().zip(&taper)) {
                *slot = sample * weight;
            }
            let mut found = Vec::new();
            if let Some(a) = lpc(&tapered, order) {
                for root in poly_roots(&a) {
                    if root.im <= 0.0 {
                        continue;
                    }
                    let centre = root.arg() * rate as f64 / (2.0 * PI);
                    let width = -root.norm().max(1e-9).ln() * rate as f64 / PI;
                    if 180.0 < centre && centre < 5200.0 && width < 700.0 {
                        found.push((centre, width));
                    }
                }
            }
            found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
            found
        })
        .collect()
}

/// F1 to F3 of every frame, Hz, nan where a frame has no three candidates in range.
///
/// Each frame offers every ordered choice of three of its candidates that fits the ranges below.
/// The choices are joined into the path that costs least over all the frames: narrow resonances
/// near the usual places cost little, and a jump between frames costs 6 an octave, less across a
/// gap of frames that offer nothing.
pub fn track_formants(candidates: &[Vec<(f64, f64)>]) -> Table {
    const USUAL: [f64; 3] = [550.0, 1650.0, 2750.0];
    const LOWEST: [f64; 3] = [200.0, 700.0, 1500.0];
    const HIGHEST: [f64; 3] = [1100.0, 2800.0, 3800.0];
    let count = candidates.len();
    let mut choices: Vec<Vec<([f64; 3], f64)>> = Vec::with_capacity(count);
    for found in candidates {
        let mut options = Vec::new();
        for first in 0..found.len() {
            for second in first + 1..found.len() {
                for third in second + 1..found.len() {
                    let centres = [found[first].0, found[second].0, found[third].0];
                    let widths = [found[first].1, found[second].1, found[third].1];
                    if (0..3).all(|k| centres[k] >= LOWEST[k] && centres[k] <= HIGHEST[k]) {
                        let off: f64 = (0..3).map(|k| (centres[k] / USUAL[k]).log2().abs()).sum();
                        options.push((centres, widths.iter().sum::<f64>() / 400.0 + 0.3 * off));
                    }
                }
            }
        }
        choices.push(options);
    }
    let mut formants = Table::filled(count, 3, f64::NAN);
    let with_options: Vec<usize> = (0..count).filter(|&i| !choices[i].is_empty()).collect();
    let Some(&first) = with_options.first() else {
        return formants;
    };
    let mut cost: Vec<f64> = choices[first].iter().map(|option| option.1).collect();
    let mut came_from: Vec<Vec<usize>> = vec![Vec::new()];
    for pair in with_options.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let jump_cost = 6.0 / (1.0 + 0.5 * (b - a - 1) as f64);
        let mut back = Vec::with_capacity(choices[b].len());
        let mut grown = Vec::with_capacity(choices[b].len());
        for (after, local) in &choices[b] {
            let (mut least, mut from) = (f64::INFINITY, 0);
            for (j, (before, _)) in choices[a].iter().enumerate() {
                let jump: f64 = (0..3).map(|k| (after[k] / before[k]).log2().abs()).sum();
                let total = cost[j] + jump_cost * jump;
                if total < least {
                    least = total;
                    from = j;
                }
            }
            back.push(from);
            grown.push(least + local);
        }
        cost = grown;
        came_from.push(back);
    }
    let mut k = 0;
    for j in 1..cost.len() {
        if cost[j] < cost[k] {
            k = j;
        }
    }
    for j in (0..with_options.len()).rev() {
        let i = with_options[j];
        formants.row_mut(i).copy_from_slice(&choices[i][k].0);
        if j > 0 {
            k = came_from[j][k];
        }
    }
    formants
}

/// Each value that is not nan replaced by the median of the values within two frames of it.
fn median_of_five(v: &[f64]) -> Vec<f64> {
    (0..v.len())
        .map(|i| {
            let near: Vec<f64> = v[i.saturating_sub(2)..(i + 3).min(v.len())].iter().copied().filter(|x| !x.is_nan()).collect();
            if near.is_empty() || v[i].is_nan() { v[i] } else { dsp::median(&near) }
        })
        .collect()
}

/// The tracks of a clip before any decision about consonants.
pub fn analyze(x: &[f64], sr: usize) -> Tracks {
    let level = level_db(x, sr);
    let count = level.len();
    let (f0, strength) = pitch(x, sr);
    let mut low = band_db(x, sr, 80.0, 900.0, 0.020);
    low.truncate(count);
    let mut hi = band_db(x, sr, 2000.0, 10000.0, 0.010);
    hi.truncate(count);
    let peak_db = level.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let low_top = low.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut voiced: Vec<bool> =
        (0..count).map(|i| strength[i] > 0.55 && low[i] > low_top - 32.0 && level[i] > peak_db - 40.0).collect();
    // A one-frame dropout inside a voiced stretch is closed, and a stretch under three frames is
    // dropped: neither is long enough to be a decision about the voice.
    for i in 1..count.saturating_sub(1) {
        if !voiced[i] && voiced[i - 1] && voiced[i + 1] {
            voiced[i] = true;
        }
    }
    let mut length = 0;
    for i in 0..=count {
        if i < count && voiced[i] {
            length += 1;
        } else {
            if 0 < length && length < 3 {
                voiced[i - length..i].iter_mut().for_each(|frame| *frame = false);
            }
            length = 0;
        }
    }
    let mut candidates = formant_candidates(x, sr);
    candidates.truncate(count);
    let mut formants = track_formants(&candidates);
    for k in 0..3 {
        let smoothed = median_of_five(&formants.column(k));
        for (i, value) in smoothed.into_iter().enumerate() {
            formants.row_mut(i)[k] = value;
        }
    }
    let f0 = (0..count).map(|i| if voiced[i] { f0[i] } else { f64::NAN }).collect();
    let mut strength = strength;
    strength.truncate(count);
    Tracks { frames: count, level, low, hi, voiced, f0, strength, formants, peak_db }
}

/// The pitch track made finer than the lag grid of [`pitch`], which steps 30 cents at 200 Hz.
///
/// Each frame's pitch moves, within 70 cents, to where a comb over its harmonics up to 2.2 kHz
/// reads most. Then every frame inside a voiced stretch takes the median of itself and its two
/// neighbours.
pub fn refine_f0(x: &[f64], sr: usize, f0: &[f64], voiced: &[bool], spectra: &mut Spectra) -> Vec<f64> {
    let mut out = comb_f0(x, sr, f0, voiced, spectra);
    let known: Vec<bool> = (0..out.len()).map(|i| voiced[i] && !out[i].is_nan()).collect();
    for (a, b) in runs(&known) {
        if b - a >= 3 {
            let stretch = out[a..b].to_vec();
            for i in 1..b - a - 1 {
                out[a + i] = dsp::median(&stretch[i - 1..i + 2]);
            }
        }
    }
    out
}

/// The comb step of [`refine_f0`] alone, each frame on its own.
pub fn comb_f0(x: &[f64], sr: usize, f0: &[f64], voiced: &[bool], spectra: &mut Spectra) -> Vec<f64> {
    let width = (0.030 * sr as f64) as usize;
    let taper = dsp::hanning(width);
    let nfft = 16384;
    let hop = (HOP_S * sr as f64) as usize;
    let mut padded = vec![0.0; width / 2];
    padded.extend_from_slice(x);
    padded.resize(padded.len() + width, 0.0);
    let bin_hz = sr as f64 / nfft as f64;
    let mut out = f0.to_vec();
    let mut spectrum = Vec::new();
    let mut picked = Vec::new();
    for i in 0..f0.len() {
        if !voiced[i] || f0[i].is_nan() {
            continue;
        }
        spectra.magnitudes(&padded[i * hop..i * hop + width], &taper, nfft, &mut spectrum);
        let harmonics = ((2200.0 / f0[i]) as usize).max(2);
        let (mut top, mut top_try) = (f64::NEG_INFINITY, f0[i]);
        for step in 0..71 {
            let cents = -70.0 + 2.0 * step as f64;
            let tried = f0[i] * 2f64.powf(cents / 1200.0);
            picked.clear();
            picked.extend((1..=harmonics).map(|harmonic| {
                let bin = dsp::round_half_even(tried * harmonic as f64 / bin_hz) as usize;
                spectrum[bin.min(nfft / 2)]
            }));
            let reads = dsp::sum(&picked);
            if reads > top {
                top = reads;
                top_try = tried;
            }
        }
        out[i] = top_try;
    }
    out
}

/// [`analyze`], then three corrections to where the voice is taken to start and stop.
///
/// A voicing dropout of up to `bridge` frames inside a loud voiced stretch is bridged, with the
/// pitch drawn straight across it. A voiced stretch starts when the voice's low band arrives:
/// leading frames still made of noise go back to the noise. And a soft first glottal frame just
/// before a stretch is taken into it.
pub fn front_end(x: &[f64], sr: usize, bridge: usize) -> Tracks {
    let mut tracks = analyze(x, sr);
    let (voiced, f0) = corrected_voicing(&tracks, bridge);
    let masked: Vec<f64> = (0..tracks.frames).map(|i| if voiced[i] { f0[i] } else { f64::NAN }).collect();
    tracks.f0 = refine_f0(x, sr, &masked, &voiced, &mut Spectra::new());
    tracks.voiced = voiced;
    tracks
}

/// The voicing and the pitch of [`analyze`] after the three corrections of [`front_end`], before
/// the pitch is refined.
pub fn corrected_voicing(tracks: &Tracks, bridge: usize) -> (Vec<bool>, Vec<f64>) {
    let mut voiced = tracks.voiced.clone();
    let mut f0 = tracks.f0.clone();
    let (level, low, count) = (&tracks.level, &tracks.low, tracks.frames);
    let unvoiced: Vec<bool> = voiced.iter().map(|frame| !frame).collect();
    for (a, b) in runs(&unvoiced) {
        let inside = 0 < a && b < count;
        if inside && b - a <= bridge {
            let quietest = level[a..b].iter().copied().fold(f64::INFINITY, f64::min);
            if quietest > level[a - 1].min(level[b]) - 8.0 {
                let ends = [(a - 1) as f64, b as f64];
                let pitches = [f0[a - 1], f0[b]];
                for i in a..b {
                    voiced[i] = true;
                    f0[i] = interp(i as f64, &ends, &pitches);
                }
            }
        }
    }
    for (a, b) in runs(&voiced.clone()) {
        let mut i = a;
        while i + 2 < b {
            let ahead = low[i..b.min(i + 7)].iter().copied().fold(f64::NEG_INFINITY, f64::max);
            if !(low[i] < ahead - 12.0 && level[i] - low[i] > 3.0) {
                break;
            }
            voiced[i] = false;
            f0[i] = f64::NAN;
            i += 1;
        }
        let soft_start = i == a
            && a > 0
            && !voiced[a - 1]
            && tracks.strength[a - 1] > 0.7
            && level[a - 1] - low[a - 1] < 3.5
            && level[a - 1] > tracks.peak_db - 45.0;
        if soft_start {
            voiced[a - 1] = true;
            f0[a - 1] = f0[a];
        }
    }
    (voiced, f0)
}

/// Each frame as silent, voiced or unvoiced.
///
/// An unvoiced frame counts as sound when it is within 42 dB of the clip's loudest frame, or
/// within 30 dB of the clip's strongest frame from 2 kHz up.
pub fn classify(tracks: &Tracks) -> Vec<Class> {
    let noise_floor_db = 42.0;
    let count = tracks.frames;
    let hi_top = tracks.hi.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut classes: Vec<Class> = (0..count)
        .map(|i| {
            let loud = tracks.level[i] > tracks.peak_db - noise_floor_db || tracks.hi[i] > hi_top - 30.0;
            if tracks.voiced[i] {
                Class::Voiced
            } else if loud {
                Class::Unvoiced
            } else {
                Class::Silent
            }
        })
        .collect();
    silence_tails(&mut classes);
    classes
}

/// A lone unvoiced frame after a voiced stretch is that stretch's tail, not a consonant.
fn silence_tails(classes: &mut [Class]) {
    let unvoiced: Vec<bool> = classes.iter().map(|class| *class == Class::Unvoiced).collect();
    for (a, b) in runs(&unvoiced) {
        let alone_after_voice = b - a == 1 && a > 0 && classes[a - 1] == Class::Voiced;
        if alone_after_voice && classes.get(b) != Some(&Class::Voiced) {
            classes[a] = Class::Silent;
        }
    }
}

/// A frame of nothing but the room stands no further than this over the clip's quietest tenth, dB.
const ROOM_WITHIN_DB: f64 = 9.0;
/// The quietest tenth is a room when it lies this far under the loudest frame, dB. Nearer than that it is
/// quiet speech, in a clip that was cut tight.
const ROOM_UNDER_DB: f64 = 25.0;

/// Silence the room a clip was recorded in, ahead of its first voiced frame and after its last one.
///
/// [`classify`] keeps every frame within 42 dB of the loudest, and a fan or a street behind a voice can be
/// nearer than that. The wait before the first word would then be played as a consonant, and the key would
/// be held for that long before it speaks. So the noise ahead of the first voiced frame goes, up to the
/// first frame that stands over the room in its level or from 2 kHz up, and after the last one the same
/// from the other end.
///
/// The Python package has no such step. It changes no frame of the 78 development clips, which are silent
/// around their words. Between the voices it does nothing, since quiet consonants would go too: 51 of the
/// 1,645 frames of noise there with those clips cut tight to their words (2026-12-30). So a room is still
/// played in the pauses inside a sentence.
pub fn silence_the_room(tracks: &Tracks, classes: &mut [Class]) {
    let voiced = |class: &Class| *class == Class::Voiced;
    let (Some(first), Some(last)) = (classes.iter().position(voiced), classes.iter().rposition(voiced)) else {
        return;
    };
    let (room, room_above) = (dsp::percentile(&tracks.level, 0.1), dsp::percentile(&tracks.hi, 0.1));
    if room >= tracks.peak_db - ROOM_UNDER_DB {
        return;
    }
    let stands = |&i: &usize| tracks.level[i] > room + ROOM_WITHIN_DB || tracks.hi[i] > room_above + ROOM_WITHIN_DB;
    let begins = (0..first).find(|i| classes[*i] == Class::Unvoiced && stands(i)).unwrap_or(first);
    let ends = (last + 1..classes.len()).rev().find(|i| classes[*i] == Class::Unvoiced && stands(i)).unwrap_or(last);
    classes[..begins].fill(Class::Silent);
    classes[ends + 1..].fill(Class::Silent);
    silence_tails(classes);
}

/// Normalised autocorrelation of a segment at one lag.
fn at_lag(segment: &[f64], lag: usize, scratch: &mut Vec<f64>) -> f64 {
    let early = &segment[..segment.len() - lag];
    let late = &segment[lag..];
    let together = dsp::sum_of_products(early, late, scratch);
    let energy = dsp::sum_of_products(early, early, scratch) * dsp::sum_of_products(late, late, scratch);
    together / (energy.sqrt() + 1e-20)
}

/// How periodic each frame is at its pitch, in two bands: (low, top), each from -1 to 1.
///
/// low is the normalised autocorrelation of the low band's waveform (80 to 900 Hz), at the lag
/// within 6 percent of the pitch period where it reads most. top is that of the envelope of the
/// top band (2 to 8 kHz) at the same lag or two samples either side of it, and not at its own
/// best lag, so noise reads near 0 and not the largest of many chance values. The envelope is
/// taken less its running mean over one period, so the rise and fall of a burst is not taken for
/// a period. The windows are short, so a short aspiration is not averaged with the vowel after
/// it: 2.5 periods and at least 20 ms for the low band, 3 periods and at least 30 ms for the top.
///
/// `f0`: Hz for every frame, its gaps filled by the caller.
pub fn periodicity(x: &[f64], sr: usize, f0: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let rate = sr as f64;
    let low_wave = dsp::sosfiltfilt(&dsp::butter_bandpass(4, 80.0, 900.0, rate), x);
    let top_wave = dsp::sosfiltfilt(&dsp::butter_bandpass(4, 2000.0, 8000.0, rate), x);
    let envelope = dsp::sosfiltfilt(&dsp::butter_lowpass(2, 700.0, rate), &Spectra::new().envelope(&top_wave));
    let hop = (HOP_S * rate) as usize;
    let margin = (0.06 * rate) as usize;
    let pad = |wave: Vec<f64>| {
        let mut padded = vec![0.0; margin];
        padded.extend(wave);
        padded.resize(padded.len() + margin, 0.0);
        padded
    };
    let (low_wave, envelope) = (pad(low_wave), pad(envelope));
    let mut low = vec![0.0; f0.len()];
    let mut top = vec![0.0; f0.len()];
    let mut scratch = Vec::new();
    let mut flattened = Vec::new();
    for i in 0..f0.len() {
        let period = rate / f0[i];
        let centre = i * hop + margin;
        let width = (0.020 * rate).max(2.5 * period) as usize;
        let segment = &low_wave[centre - width / 2..centre + width / 2];
        let first_lag = (period * 0.94) as usize;
        let last_lag = (period * 1.06) as usize + 1;
        let (mut best, mut best_lag) = (f64::NEG_INFINITY, first_lag);
        for lag in first_lag..=last_lag {
            let reads = at_lag(segment, lag, &mut scratch);
            if reads > best {
                best = reads;
                best_lag = lag;
            }
        }
        low[i] = best;
        let width = (0.030 * rate).max(3.0 * period) as usize;
        let half = best_lag / 2;
        let segment = &envelope[centre - width / 2 - half..centre + width / 2 + half + 1];
        // The envelope less its mean over one period, where the whole period is inside the segment.
        let share = 1.0 / (2 * half + 1) as f64;
        flattened.clear();
        for n in half..segment.len() - half {
            let mean: f64 = segment[n - half..=n + half].iter().rev().map(|value| value * share).sum();
            flattened.push(segment[n] - mean);
        }
        top[i] = [best_lag - 2, best_lag, best_lag + 2]
            .into_iter()
            .map(|near| at_lag(&flattened, near, &mut scratch))
            .fold(f64::NEG_INFINITY, f64::max);
    }
    (low, top)
}

/// Amplitude of each harmonic of every voiced frame, dB, where a sine of amplitude 1 reads 0.
///
/// A harmonic is the energy within half a harmonic spacing of it, in a window of `periods` pitch
/// periods (16 to 40 ms), so a gliding pitch or a fast onset is not read low. Frames that are not
/// voiced, and harmonics within 300 Hz of half the sample rate, stay at -120.
pub fn harmonic_amps(
    x: &[f64],
    sr: usize,
    f0: &[f64],
    voiced: &[bool],
    harmonics: usize,
    periods: f64,
    spectra: &mut Spectra,
) -> Table {
    let rate = sr as f64;
    let count = f0.len();
    let hop = (HOP_S * rate) as usize;
    let nfft = 8192;
    let margin = (0.025 * rate) as usize;
    let bin_hz = rate / nfft as f64;
    let mut padded = vec![0.0; margin];
    padded.extend_from_slice(x);
    padded.resize(padded.len() + 2 * margin, 0.0);
    let mut amps = Table::filled(count, harmonics, -120.0);
    let mut power = Vec::new();
    let mut running = Vec::new();
    let mut squares = Vec::new();
    for i in 0..count {
        if !voiced[i] || f0[i].is_nan() {
            continue;
        }
        let width = ((periods / f0[i]).clamp(0.016, 0.040) * rate) as usize;
        let taper = dsp::hanning(width);
        let start = i * hop + margin - width / 2;
        spectra.powers(&padded[start..start + width], &taper, nfft, &mut power);
        running.clear();
        running.push(0.0);
        let mut total = 0.0;
        for value in &power {
            total += value;
            running.push(total);
        }
        let highest = harmonics.min(((rate / 2.0 - 300.0) / f0[i]) as usize);
        let scale = 4.0 / (nfft as f64 * dsp::sum_of_products(&taper, &taper, &mut squares));
        let last = running.len() - 1;
        for number in 1..=highest {
            let below = dsp::round_half_even((number as f64 - 0.5) * f0[i] / bin_hz) as usize;
            let above = dsp::round_half_even((number as f64 + 0.5) * f0[i] / bin_hz) as usize;
            let energy = (running[above.min(last)] - running[below.min(last)]) * scale;
            amps.row_mut(i)[number - 1] = 10.0 * (energy + 1e-12).log10();
        }
    }
    amps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, seconds: f64, amplitude: f64) -> Vec<f64> {
        (0..(seconds * 48000.0) as usize).map(|n| amplitude * (2.0 * PI * hz * n as f64 / 48000.0).sin()).collect()
    }

    /// A pulse train: every harmonic of `hz` at the same amplitude up to 4 kHz.
    fn buzz(hz: f64, seconds: f64) -> Vec<f64> {
        let top = (4000.0 / hz) as usize;
        (0..(seconds * 48000.0) as usize)
            .map(|n| (1..=top).map(|k| 0.02 * (2.0 * PI * hz * k as f64 * n as f64 / 48000.0).cos()).sum())
            .collect()
    }

    #[test]
    fn the_level_of_a_tone_is_its_mean_square() {
        let level = level_db(&tone(1000.0, 0.2, 0.5), 48000);
        assert_eq!(level.len(), 20);
        // A sine of amplitude 0.5 has a mean square of 0.125: -9.03 dB.
        assert!((level[10] + 9.0309).abs() < 0.01, "{}", level[10]);
        // The first window is half outside the clip.
        assert!((level[0] + 12.04).abs() < 0.1, "{}", level[0]);
    }

    #[test]
    fn a_band_level_reads_a_tone_inside_the_band_only() {
        let x = tone(300.0, 0.3, 0.5);
        let inside = band_db(&x, 48000, 80.0, 900.0, 0.020);
        let outside = band_db(&x, 48000, 2000.0, 10000.0, 0.010);
        assert!((inside[15] + 9.03).abs() < 0.05, "{}", inside[15]);
        assert!(outside[15] < -80.0, "{}", outside[15]);
    }

    #[test]
    fn the_pitch_of_a_buzz_is_found_and_refined() {
        let x = buzz(120.0, 0.4);
        let (f0, strength) = pitch(&x, 48000);
        assert_eq!(f0.len(), 40);
        // The lag grid at 12 kHz gives 120 Hz exactly (lag 100).
        assert!((f0[20] - 120.0).abs() < 1e-9 && strength[20] > 0.95, "{} {}", f0[20], strength[20]);
        let voiced = vec![true; 40];
        let coarse = vec![118.0; 40];
        let refined = refine_f0(&x, 48000, &coarse, &voiced, &mut Spectra::new());
        // From 118 Hz the comb's 2 cent steps pass 120 Hz at 28 and 30 cents up: 1.1 cents under
        // and 0.9 cents over. It takes one of the two.
        assert!((1200.0 * (refined[20] / 120.0).log2()).abs() < 1.2, "{}", refined[20]);
        assert_eq!(refined.len(), 40);
    }

    #[test]
    fn linear_prediction_finds_a_resonance() {
        // White-ish noise through one resonator at 1500 Hz, 11 kHz rate: x[n] = e[n] + b x[n-1] + c x[n-2].
        let rate = 11000.0;
        let radius = (-PI * 80.0 / rate).exp();
        let (b, c) = (2.0 * radius * (2.0 * PI * 1500.0 / rate).cos(), -radius * radius);
        let mut state = 12345u64;
        let mut x = vec![0.0; 600];
        for n in 2..600 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let noise = (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
            x[n] = noise + b * x[n - 1] + c * x[n - 2];
        }
        let a = lpc(&x[100..500], 2).expect("coefficients");
        assert!((a[1] + b).abs() < 0.1 && (a[2] + c).abs() < 0.1, "{a:?} against {b} {c}");
        assert!(lpc(&[0.0; 50], 2).is_none());
    }

    #[test]
    fn the_formant_path_takes_the_narrow_candidates_near_the_usual_places() {
        let frame = vec![(500.0, 60.0), (900.0, 650.0), (1500.0, 80.0), (2500.0, 100.0)];
        let formants = track_formants(&[frame.clone(), Vec::new(), frame]);
        assert_eq!(formants.row(0), &[500.0, 1500.0, 2500.0]);
        assert!(formants.row(1).iter().all(|value| value.is_nan()));
        assert_eq!(formants.row(2), &[500.0, 1500.0, 2500.0]);
        assert!(track_formants(&[Vec::new()]).row(0).iter().all(|value| value.is_nan()));
    }

    #[test]
    fn a_median_of_five_leaves_gaps_as_gaps() {
        let smoothed = median_of_five(&[1.0, 9.0, 2.0, f64::NAN, 3.0]);
        assert_eq!(&smoothed[..3], &[2.0, 2.0, 2.5]);
        assert!(smoothed[3].is_nan());
        assert_eq!(smoothed[4], 2.5);
    }

    #[test]
    fn the_harmonics_of_a_buzz_read_their_amplitude() {
        let x = buzz(120.0, 0.4);
        let f0 = vec![120.0; 40];
        let voiced: Vec<bool> = (0..40).map(|i| i != 5).collect();
        let amps = harmonic_amps(&x, 48000, &f0, &voiced, 60, 4.0, &mut Spectra::new());
        // Each harmonic has amplitude 0.02: -33.98 dB.
        for harmonic in [0, 4, 20, 32] {
            assert!((amps.row(20)[harmonic] + 33.98).abs() < 0.2, "harmonic {}: {}", harmonic + 1, amps.row(20)[harmonic]);
        }
        // Past 4 kHz the buzz has nothing, and a frame that is not voiced is not read.
        assert!(amps.row(20)[40] < -80.0);
        assert!(amps.row(5).iter().all(|&value| value == -120.0));
    }

    #[test]
    fn a_buzz_is_periodic_in_both_bands_and_noise_is_not() {
        let x = buzz(120.0, 0.4);
        let (low, top) = periodicity(&x, 48000, &vec![120.0; 40]);
        assert!(low[20] > 0.95 && top[20] > 0.9, "{} {}", low[20], top[20]);
        let mut state = 99u64;
        let noise: Vec<f64> = (0..19200)
            .map(|_| {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (state >> 11) as f64 / (1u64 << 53) as f64 - 0.5
            })
            .collect();
        let (_, top) = periodicity(&noise, 48000, &vec![120.0; 40]);
        assert!(top[20] < 0.5, "{}", top[20]);
    }

    #[test]
    fn frames_are_classified_and_a_lone_unvoiced_frame_after_a_voice_is_silence() {
        let frames = 6;
        let tracks = Tracks {
            frames,
            level: vec![-80.0, -20.0, -20.0, -30.0, -90.0, -30.0],
            low: vec![-80.0; frames],
            hi: vec![-90.0, -40.0, -40.0, -45.0, -100.0, -45.0],
            voiced: vec![false, true, true, false, false, false],
            f0: vec![f64::NAN; frames],
            strength: vec![0.0; frames],
            formants: Table::filled(frames, 3, f64::NAN),
            peak_db: -20.0,
        };
        use Class::*;
        // Frame 3 is a lone unvoiced frame after the voice: silence. Frame 5 is one too, but no
        // voice comes before it.
        assert_eq!(classify(&tracks), vec![Silent, Voiced, Voiced, Silent, Silent, Unvoiced]);
    }

    /// Frames as letters, and what the room rule leaves of them: `v` a voice at -20 dB, `r` the room at
    /// `room_db`, `n` noise well over the room, `h` a hiss that stands over it from 2 kHz up alone, and `.`
    /// a frame `classify` finds silent.
    fn without_the_room(frames: &str, room_db: f64) -> String {
        let track = |of: fn(char, f64) -> f64| frames.chars().map(|letter| of(letter, room_db)).collect::<Vec<f64>>();
        let tracks = Tracks {
            frames: frames.len(),
            level: track(|letter, room| match letter {
                'v' => -20.0,
                'n' => room + 12.0,
                '.' => -90.0,
                _ => room,
            }),
            low: vec![-40.0; frames.len()],
            hi: track(|letter, room| match letter {
                'v' | 'h' => room + 5.0,
                '.' => -100.0,
                _ => room - 10.0,
            }),
            voiced: frames.chars().map(|letter| letter == 'v').collect(),
            f0: vec![f64::NAN; frames.len()],
            strength: vec![0.0; frames.len()],
            formants: Table::filled(frames.len(), 3, f64::NAN),
            peak_db: -20.0,
        };
        let mut classes = classify(&tracks);
        silence_the_room(&tracks, &mut classes);
        let letters = frames.chars().zip(classes);
        letters.map(|(letter, class)| if class == Class::Silent { '.' } else { letter }).collect()
    }

    #[test]
    fn the_room_goes_from_the_two_ends_and_stays_between_the_voices() {
        assert_eq!(without_the_room("rrrrrrvvvvrrvvvvrrrr", -52.0), "......vvvvrrvvvv....");
        // The first consonant and the last one stay, with whatever lies between them and the voice.
        assert_eq!(without_the_room("rrrrnrrvvvvvvrnnrrrr", -52.0), "....nrrvvvvvvrnn....");
        assert_eq!(without_the_room("rrrrhhvvvvvvvvrhhrrr", -52.0), "....hhvvvvvvvvrhh...");
        // What is left as one frame after the voice is the voice's own tail, as it is without a room.
        assert_eq!(without_the_room("rrrrrrvvvvvvvvvnrrrr", -52.0), "......vvvvvvvvv.....");
        // With no room there is nothing to take, and so in a part that was cut tight to its words: 24 dB
        // under the voice the quietest tenth counts as speech.
        assert_eq!(without_the_room("....nnvvvv..vvvvnn..", -52.0), "....nnvvvv..vvvvnn..");
        assert_eq!(without_the_room("rrrrrrvvvvrrvvvvrrrr", -44.0), "rrrrrrvvvvrrvvvvrrrr");
        assert_eq!(without_the_room("rrrrrrvvvvrrvvvvrrrr", -46.0), "......vvvvrrvvvv....");
        // A clip with no voice in it is refused by that, and not emptied here.
        assert_eq!(without_the_room("rrrrnnrr", -52.0), "rrrrnnrr");
    }
}
