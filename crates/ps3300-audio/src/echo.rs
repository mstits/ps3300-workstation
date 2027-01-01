//! Takes the synth out of the mic. With the synth on speakers the mic hears it along with the
//! voice, and a live voice mode then follows the synth's own sound. The hub records the synth
//! directly, so what the room adds to the mic can be learned from that and subtracted.
//!
//! `EchoCanceller` is a partitioned-block frequency-domain Kalman filter (Enzner and Vary, "Frequency-domain
//! adaptive Kalman filter for acoustic echo control in hands-free telephones", 2006): the path
//! from the synth to the mic is a filter `Tuning::span_s` long, held as blocks, and each bin's step is set
//! by how sure the filter is of it against how much of the mic it does not explain, so a voice
//! over the synth slows the learning instead of steering it.
//!
//! `CleanMic` runs it over two hub inputs. It adds no delay: whole blocks are cleaned and learned
//! from as they arrive, and the part block after them is cleaned with the filter as it stands.
//! What ends or changes a run of it:
//! - the synth input closing or stopping: `window` gives the raw mic until it is replaced;
//! - a gap in either stream that moves their clocks apart by more than `REANCHOR_S`: the two are
//!   lined up again and the path is learned from nothing;
//! - falling behind the mic's ring: it starts again at the newest sample.

use std::borrow::Cow;
use std::sync::Arc;

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};

use crate::hub::{HubInput, plausible_samples};

/// When the synth is taken out of the mic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Remove {
    /// Only while the mic hears it: from `AUTO_ON_DB` against the rest of the mic, until it falls
    /// under `AUTO_OFF_DB`.
    WhenHeard,
    /// Always, this share of it, 0 to 1.
    Share(f32),
}

/// How a canceller learns and what it takes out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tuning {
    pub remove: Remove,
    /// Longest path from the synth's own signal to the mic that is learned, seconds. On
    /// 2026-12-17 a MacBook's mic heard the synth 35.6 ms after the interface did, the room and
    /// both inputs' delays together (reference/measured-response.md).
    pub span_s: f32,
    /// How much of the path the filter keeps from block to block, under 1; the rest is room for
    /// it to change, so a lower number learns a moved speaker sooner and wanders more.
    pub keep: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Self { remove: Remove::WhenHeard, span_s: 0.15, keep: 0.9995 }
    }
}

/// The leak against the rest of the mic, dB, at which `Remove::WhenHeard` starts and stops. The
/// held vowels of 2026-12-17 read -13 to -4 on speakers and -31 to -21 on headphones.
pub const AUTO_ON_DB: f32 = -12.0;
pub const AUTO_OFF_DB: f32 = -14.5;
/// The synth is read this much ahead of the mic, seconds, so an error in how the two inputs'
/// clocks line up does not put the leak before its cause.
const LEAD_S: f64 = 0.005;
/// How far the inputs' clocks may move against each other before they are lined up again.
const REANCHOR_S: f64 = 0.02;
/// Longest stretch cleaned without being learned from, seconds: what the synth's callbacks may lag
/// the mic's by.
const MAX_TAIL_S: f32 = 0.1;
/// Audio already in the rewind that a new run learns from, seconds.
const CATCH_UP_S: f32 = 5.0;
/// Most blocks cleaned in one call, so catching up never holds a 10 ms tick.
const BLOCKS_PER_CALL: usize = 8;
/// Partitions whose filter is held to its block each time, in turn.
const CONSTRAINED: usize = 2;
/// The band the leak is judged in, Hz: where a voice's formants lie, over the room's rumble.
const LEAK_BAND_HZ: (f32, f32) = (300.0, 5000.0);
/// Smoothing on the leak figures, seconds of sounding synth.
const LEAK_SMOOTH_S: f32 = 1.0;
/// The synth counts as sounding above this RMS, dBFS.
const SOUNDING_DBFS: f32 = -60.0;

type C = Complex<f32>;
const ZERO: C = C::new(0.0, 0.0);

/// How much of the synth the mic hears.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Leak {
    /// The synth's part of the mic from 300 to 5000 Hz, dBFS, as the filter has it.
    pub leak_dbfs: f32,
    /// What is left of the mic in that band once it is taken out, dBFS.
    pub rest_dbfs: f32,
}

impl Leak {
    /// The leak against what is left, dB. Near or over 0 the mic hears as much synth as voice.
    pub fn over_rest_db(&self) -> f32 {
        self.leak_dbfs - self.rest_dbfs
    }
}

pub struct EchoCanceller {
    tuning: Tuning,
    /// Share of the estimate taken out of the mic now.
    share: f32,
    block: usize,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    /// The path, its uncertainty, and the reference's spectra, newest first, by partition and bin.
    path: Vec<Vec<C>>,
    doubt: Vec<Vec<f32>>,
    reference: Vec<Vec<C>>,
    /// The last whole block of the reference, the old half of the next one's spectrum.
    last: Vec<f32>,
    /// Power of the mic the filter does not explain, by bin.
    unexplained: Vec<f32>,
    /// Scratch denominator for each bin, reused on every learned block.
    total: Vec<f32>,
    turn: usize,
    band: std::ops::RangeInclusive<usize>,
    /// Smoothed power of the leak and of the rest, in `band`, and the weight of one block.
    leak: Option<(f32, f32)>,
    weight: f32,
}

impl EchoCanceller {
    pub fn new(sample_rate: u32, tuning: Tuning) -> Self {
        let sr = sample_rate.max(8000) as f32;
        let block = ((sr * 0.0045) as usize).next_power_of_two();
        let parts = ((tuning.span_s * sr / block as f32).ceil() as usize).max(1);
        let mut planner = FftPlanner::new();
        let bin = |hz: f32| ((hz * 2.0 * block as f32 / sr) as usize).min(block);
        Self {
            tuning,
            share: if let Remove::Share(s) = tuning.remove { s } else { 0.0 },
            block,
            forward: planner.plan_fft_forward(2 * block),
            inverse: planner.plan_fft_inverse(2 * block),
            path: vec![vec![ZERO; block + 1]; parts],
            doubt: vec![vec![0.1; block + 1]; parts],
            reference: vec![vec![ZERO; block + 1]; parts],
            last: vec![0.0; block],
            unexplained: vec![1e-6; block + 1],
            total: vec![0.0; block + 1],
            turn: 0,
            band: bin(LEAK_BAND_HZ.0)..=bin(LEAK_BAND_HZ.1),
            leak: None,
            weight: (block as f32 / sr / LEAK_SMOOTH_S).min(1.0),
        }
    }

    /// Samples `process` takes.
    pub fn block(&self) -> usize {
        self.block
    }

    /// What is taken out now, as a share of the synth's part of the mic, 0 to 1.
    pub fn share(&self) -> f32 {
        self.share
    }

    /// Take out what `remove` says from here on, keeping what has been learned.
    pub fn set_remove(&mut self, remove: Remove) {
        self.tuning.remove = remove;
        if let Remove::Share(s) = remove {
            self.share = s.clamp(0.0, 1.0);
        }
    }

    /// The leak over the last second or so of sounding synth; None before any.
    pub fn leak(&self) -> Option<Leak> {
        // A zero-padded block of a signal holds n times its sum of squares over 2n bins, half of
        // them here.
        let db = |p: f32| 10.0 * (p / (self.block * self.block) as f32).max(1e-12).log10();
        self.leak.map(|(l, r)| Leak { leak_dbfs: db(l), rest_dbfs: db(r) })
    }

    fn spectrum(&self, old: &[f32], new: &[f32]) -> Vec<C> {
        let mut x = vec![ZERO; 2 * self.block];
        for (c, &v) in x.iter_mut().zip(old) {
            c.re = v;
        }
        for (c, &v) in x[self.block..].iter_mut().zip(new) {
            c.re = v;
        }
        self.forward.process(&mut x);
        x.truncate(self.block + 1);
        x
    }

    fn samples(&self, half: &[C]) -> Vec<f32> {
        let n = 2 * self.block;
        let mut x = vec![ZERO; n];
        x[..=self.block].copy_from_slice(half);
        for k in 1..self.block {
            x[n - k] = half[k].conj();
        }
        self.inverse.process(&mut x);
        x.iter().map(|c| c.re / n as f32).collect()
    }

    /// The synth's part of the mic over the block whose reference spectra are `refs`.
    fn estimate<'a>(&self, refs: impl Iterator<Item = &'a Vec<C>>) -> Vec<f32> {
        let mut y = vec![ZERO; self.block + 1];
        for (h, x) in self.path.iter().zip(refs) {
            for (y, (h, x)) in y.iter_mut().zip(h.iter().zip(x)) {
                *y += h * x;
            }
        }
        self.samples(&y).split_off(self.block)
    }

    /// Clean one block of the mic, appending it to `out`, and learn from it. `reference` is the
    /// synth over the same block. A sample no input gives reads as silence, and nothing is learned
    /// from a block that holds one.
    pub fn process(&mut self, mic: &[f32], reference: &[f32], out: &mut Vec<f32>) {
        debug_assert!(mic.len() == self.block && reference.len() == self.block);
        let ((mic, mic_faulty), (reference, faulty)) = (plausible_samples(mic), plausible_samples(reference));
        let reference = &*reference;
        let newest = self.spectrum(&self.last, reference);
        self.reference.rotate_right(1);
        self.reference[0] = newest;
        self.last.copy_from_slice(reference);
        let y = self.estimate(self.reference.iter());
        // Learned from the whole estimate, whatever share of it is taken out.
        let rest: Vec<f32> = mic.iter().zip(&y).map(|(m, y)| m - y).collect();
        out.extend(mic.iter().zip(&y).map(|(m, y)| m - self.share * y));
        if mic_faulty || faulty {
            return;
        }
        let e = self.spectrum(&[], &rest);

        let rms = (reference.iter().map(|v| v * v).sum::<f32>() / self.block as f32).sqrt();
        if 20.0 * rms.max(1e-9).log10() > SOUNDING_DBFS {
            let power = |s: &[C]| s[self.band.clone()].iter().map(|c| c.norm_sqr()).sum::<f32>();
            let now = (power(&self.spectrum(&[], &y)), power(&e));
            let w = self.weight;
            self.leak = Some(self.leak.map_or(now, |(l, r)| (l + w * (now.0 - l), r + w * (now.1 - r))));
        }
        if let (Remove::WhenHeard, Some(leak)) = (self.tuning.remove, self.leak()) {
            let over = leak.over_rest_db();
            if over > AUTO_ON_DB {
                self.share = 1.0;
            } else if over < AUTO_OFF_DB {
                self.share = 0.0;
            }
        }
        self.learn(&e);
        // A block's path is its first half; the rest is what a circular product adds.
        for _ in 0..CONSTRAINED {
            let i = self.turn % self.path.len();
            let h = self.samples(&self.path[i]);
            self.path[i] = self.spectrum(&h[..self.block], &[]);
            self.turn = self.turn.wrapping_add(1);
        }
    }

    /// Keep each partition contiguous in both passes. Each bin still
    /// sums the partitions in order, before any of their gains change.
    fn learn(&mut self, e: &[C]) {
        self.total.fill(0.0);
        for (p, x) in self.doubt.iter().zip(&self.reference) {
            for ((sum, p), x) in self.total.iter_mut().zip(p).zip(x) {
                *sum += p * x.norm_sqr();
            }
        }
        for ((sum, noise), e) in self.total.iter_mut().zip(&mut self.unexplained).zip(e) {
            *noise = 0.8 * *noise + 0.2 * e.norm_sqr();
            *sum = 0.5 * *sum + *noise + 1e-9;
        }
        let keep = self.tuning.keep;
        for ((h, p), x) in self.path.iter_mut().zip(&mut self.doubt).zip(&self.reference) {
            for ((((h, p), x), total), e) in h.iter_mut().zip(p).zip(x).zip(&self.total).zip(e) {
                let gain = x.conj() * (*p / *total);
                let sure = (1.0 - 0.5 * (gain * x).re).max(0.0);
                *h = (*h + gain * e) * keep;
                *p = keep * keep * sure * *p + (1.0 - keep * keep) * (h.norm_sqr() + 1e-6);
            }
        }
    }

    /// Whole blocks still learn at zero share. Only the unlearned tail can
    /// skip reading the reference and predicting an echo. Keep the subtraction
    /// for negative zero, whose sign can depend on the predicted sample.
    fn tail<'a>(&self, mic: &'a [f32], reference: impl FnOnce() -> Vec<f32>) -> Cow<'a, [f32]> {
        if self.share == 0.0 && !mic.iter().any(|v| v.to_bits() == (-0.0f32).to_bits()) {
            return plausible_samples(mic).0;
        }
        let mut tail = Vec::with_capacity(mic.len());
        self.preview(mic, &reference(), &mut tail);
        Cow::Owned(tail)
    }

    /// Clean the samples after the last whole block, appending them to `out`, with the path as it
    /// stands. Nothing is learned. `reference` may be shorter than `mic`: what has not arrived is
    /// taken as silence, which touches only the paths that short.
    pub fn preview(&self, mic: &[f32], reference: &[f32], out: &mut Vec<f32>) {
        let ((mic, _), (reference, _)) = (plausible_samples(mic), plausible_samples(reference));
        let mut old: Option<Vec<f32>> = None;
        // Borrow the learned history. Only the preview's newest blocks
        // are temporary. estimate pairs at most one spectrum per path.
        let mut spectra = std::collections::VecDeque::new();
        for (i, m) in mic.chunks(self.block).enumerate() {
            let mut new = vec![0.0; self.block];
            let at = (i * self.block).min(reference.len());
            let have = &reference[at..(at + self.block).min(reference.len())];
            new[..have.len()].copy_from_slice(have);
            if spectra.len() == self.path.len() {
                spectra.pop_back();
            }
            spectra.push_front(self.spectrum(old.as_deref().unwrap_or(&self.last), &new));
            let estimate = self.estimate(spectra.iter().chain(&self.reference));
            out.extend(m.iter().zip(estimate).map(|(m, y)| m - self.share * y));
            old = Some(new);
        }
    }
}

/// Where the synth's samples lie against the mic's: synth index = mic index * `ratio` + `offset`.
#[derive(Debug, Clone, Copy)]
struct Lineup {
    ratio: f64,
    offset: f64,
}

impl Lineup {
    /// From the two inputs' capture clocks now. None before both have delivered.
    fn read(mic: &HubInput, synth: &HubInput) -> Option<Self> {
        let (m, s) = (mic.written().checked_sub(1)?, synth.written().checked_sub(1)?);
        let (tm, ts) = (mic.instant_of(m)?, synth.instant_of(s)?);
        let ahead = if tm >= ts { (tm - ts).as_secs_f64() } else { -(ts - tm).as_secs_f64() };
        let rate = f64::from(synth.sample_rate);
        let ratio = rate / f64::from(mic.sample_rate.max(1));
        let offset = s as f64 + (ahead + LEAD_S) * rate - m as f64 * ratio;
        // At one rate a whole offset reads the synth's own samples, with no interpolation.
        Some(Self { ratio, offset: if mic.sample_rate == synth.sample_rate { offset.round() } else { offset } })
    }

    /// The synth over mic samples `from..to`, at the mic's rate: what has arrived of it.
    fn synth(&self, synth: &HubInput, from: u64, to: u64) -> Vec<f32> {
        let at = |i: u64| i as f64 * self.ratio + self.offset;
        let lo = (at(from).floor() - 1.0).max(0.0) as u64;
        let hi = ((at(to).ceil() + 2.0).max(0.0) as u64).min(synth.written());
        let mut x = Vec::new();
        if lo >= hi || synth.read_into(lo, hi, &mut x).is_err() {
            return Vec::new();
        }
        let get = |k: i64| usize::try_from(k).ok().and_then(|k| x.get(k)).copied();
        let mut out = Vec::with_capacity((to - from) as usize);
        for i in from..to {
            let p = at(i) - lo as f64;
            let (k, f) = (p.floor() as i64, p.fract().max(0.0) as f32);
            let Some(b) = get(k) else {
                if k < 0 {
                    out.push(0.0);
                    continue;
                }
                break;
            };
            if f == 0.0 {
                out.push(b);
                continue;
            }
            let (Some(c), Some(d)) = (get(k + 1), get(k + 2)) else { break };
            let a = get(k - 1).unwrap_or(b);
            out.push(b + 0.5 * f * (c - a + f * (2.0 * a - 5.0 * b + 4.0 * c - d + f * (3.0 * (b - c) + d - a))));
        }
        out
    }
}

/// The mic with the synth taken out, read window by window from two hub inputs.
pub struct CleanMic {
    mic: Arc<HubInput>,
    synth: Arc<HubInput>,
    lineup: Option<Lineup>,
    canceller: EchoCanceller,
    /// The mic sample the next whole block starts at, and the cleaned samples before it.
    next: u64,
    clean: Vec<f32>,
}

impl CleanMic {
    /// None when the mic and the synth are one input: then there is no voice to keep.
    pub fn new(mic: &Arc<HubInput>, synth: &Arc<HubInput>, tuning: Tuning) -> Option<Self> {
        if Arc::ptr_eq(mic, synth) || (mic.device == synth.device && mic.channel == synth.channel) {
            return None;
        }
        let back = (CATCH_UP_S * mic.sample_rate as f32) as u64;
        Some(Self {
            mic: mic.clone(),
            synth: synth.clone(),
            lineup: None,
            canceller: EchoCanceller::new(mic.sample_rate, tuning),
            next: mic.written().saturating_sub(back),
            clean: Vec::new(),
        })
    }

    /// Whether this still reads `synth`.
    pub fn reads(&self, synth: &Arc<HubInput>) -> bool {
        Arc::ptr_eq(&self.synth, synth)
    }

    pub fn leak(&self) -> Option<Leak> {
        self.canceller.leak()
    }

    /// Share of the leak taken out now, 0 to 1.
    pub fn share(&self) -> f32 {
        self.canceller.share()
    }

    /// Run as `tuning` says from here on. A new span or speed learns the path again.
    pub fn tune(&mut self, tuning: Tuning) {
        let was = self.canceller.tuning;
        if (was.span_s, was.keep) == (tuning.span_s, tuning.keep) {
            self.canceller.set_remove(tuning.remove);
        } else {
            self.canceller = EchoCanceller::new(self.mic.sample_rate, tuning);
        }
    }

    /// Replace `buf`, the mic's `buf.len()` samples up to index `to`, with the cleaned ones.
    /// False, and `buf` as it was, when there is no cleaned audio for them: the synth input has
    /// stopped, or this is still catching up.
    pub fn window(&mut self, to: u64, buf: &mut [f32]) -> bool {
        if !self.synth.is_live() {
            return false;
        }
        let Some(now) = Lineup::read(&self.mic, &self.synth) else { return false };
        let moved = self.lineup.map(|l| (l.offset - now.offset).abs() / f64::from(self.synth.sample_rate.max(1)));
        if let Some(s) = moved.filter(|&s| s > REANCHOR_S) {
            tracing::warn!(moved_ms = s * 1000.0, "the mic and synth inputs' clocks moved apart; learning the speaker leak again");
            self.restart(to);
        }
        let lineup = *self.lineup.get_or_insert(now);
        let block = self.canceller.block();
        let mut raw = Vec::with_capacity(block);
        for _ in 0..BLOCKS_PER_CALL {
            let end = self.next + block as u64;
            if end > to {
                break;
            }
            let reference = lineup.synth(&self.synth, self.next, end);
            if reference.len() < block {
                break;
            }
            raw.clear();
            if self.mic.read_into(self.next, end, &mut raw).is_err() {
                self.restart(to);
                return false;
            }
            self.canceller.process(&raw, &reference, &mut self.clean);
            self.next = end;
        }
        let keep = buf.len();
        if self.clean.len() > 4 * keep + block {
            self.clean.drain(..self.clean.len() - keep);
        }
        // Further behind than this it is still catching up.
        let behind = to.saturating_sub(self.next);
        if behind as f32 > MAX_TAIL_S * self.mic.sample_rate as f32 {
            return false;
        }
        raw.clear();
        if self.mic.read_into(self.next, to, &mut raw).is_err() {
            return false;
        }
        let tail = self.canceller.tail(&raw, || lineup.synth(&self.synth, self.next, to));
        if self.clean.len() + tail.len() < keep {
            return false;
        }
        let old = keep.saturating_sub(tail.len());
        buf[..old].copy_from_slice(&self.clean[self.clean.len() - old..]);
        buf[old..].copy_from_slice(&tail[tail.len() - (keep - old)..]);
        true
    }

    fn restart(&mut self, at: u64) {
        self.lineup = None;
        self.canceller = EchoCanceller::new(self.mic.sample_rate, self.canceller.tuning);
        self.next = at;
        self.clean.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::hub::Writer;
    use std::time::{Duration, Instant};

    const SR: u32 = 48_000;

    /// Compare every update with the original bin-first equations. A
    /// sliding history and changing error also expose stale scratch sums.
    #[test]
    fn partition_passes_match_bin_first_learning() {
        let mut c = EchoCanceller::new(SR, Tuning::default());
        let (mut path, mut doubt, mut noise) = (c.path.clone(), c.doubt.clone(), c.unexplained.clone());
        let keep = c.tuning.keep;
        for turn in 0..c.path.len() + 2 {
            let block: Vec<_> = (0..c.block()).map(|i| ((i * 17 + turn) % 43) as f32 / 100.0 - 0.2).collect();
            let e = c.spectrum(&[], &block);
            c.reference.rotate_right(1);
            c.reference[0] = c.spectrum(&c.last, &block);
            c.last.copy_from_slice(&block);
            for (k, error) in e.iter().enumerate() {
                noise[k] = 0.8 * noise[k] + 0.2 * error.norm_sqr();
                let explained: f32 = doubt.iter().zip(&c.reference).map(|(p, x)| p[k] * x[k].norm_sqr()).sum();
                let total = 0.5 * explained + noise[k] + 1e-9;
                for ((h, p), x) in path.iter_mut().zip(&mut doubt).zip(&c.reference) {
                    let gain = x[k].conj() * (p[k] / total);
                    let sure = (1.0 - 0.5 * (gain * x[k]).re).max(0.0);
                    h[k] = (h[k] + gain * error) * keep;
                    p[k] = keep * keep * sure * p[k] + (1.0 - keep * keep) * (h[k].norm_sqr() + 1e-6);
                }
            }
            c.learn(&e);
            assert_eq!(c.path, path);
            assert_eq!(c.doubt, doubt);
            assert_eq!(c.unexplained, noise);
        }
    }

    #[test]
    fn preview_borrows_history_through_a_short_reference_and_a_partial_block() {
        let tuning = Tuning { remove: Remove::Share(0.7), span_s: 0.05, ..Tuning::default() };
        let mut c = EchoCanceller::new(SR, tuning);
        let block = c.block();
        let n = (c.path.len() + 1) * block + 7;
        let mic: Vec<_> = (0..n).map(|i| (i % 41) as f32 / 100.0 - 0.2).collect();
        let synth: Vec<_> = (0..n).map(|i| (i % 31) as f32 / 100.0 - 0.15).collect();
        for (m, s) in mic.chunks_exact(block).zip(synth.chunks_exact(block)) {
            c.process(m, s, &mut Vec::new());
        }
        for len in [0, block + 3, n] {
            let mut expected = vec![0.125];
            let mut history = c.reference.clone();
            let mut old = c.last.clone();
            let mut padded = synth[..len].to_vec();
            padded.resize(n.next_multiple_of(block), 0.0);
            for (m, s) in mic.chunks(block).zip(padded.chunks_exact(block)) {
                history.rotate_right(1);
                history[0] = c.spectrum(&old, s);
                expected.extend(m.iter().zip(c.estimate(history.iter())).map(|(v, echo)| v - c.share * echo));
                old.copy_from_slice(s);
            }
            let mut actual = vec![0.125];
            c.preview(&mic, &synth[..len], &mut actual);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn zero_share_tail_skips_the_reference_and_sanitizes_only_faulty_samples() {
        let c = EchoCanceller::new(192_000, Tuning::default());
        let mut mic = vec![0.25; c.block() + 7];
        let unused = || -> Vec<f32> { panic!("read the synth for a zero-share tail") };
        assert!(matches!(c.tail(&mic, unused), Cow::Borrowed(_)));
        mic[1..4].copy_from_slice(&[f32::NAN, f32::INFINITY, -1e30]);
        let mut expected = Vec::new();
        c.preview(&mic, &[], &mut expected);
        let result = c.tail(&mic, unused);
        assert_eq!(&result[1..4], &[0.0; 3]);
        assert_eq!(&*result, expected.as_slice());

        mic[0] = -0.0;
        expected.clear();
        c.preview(&mic, &[], &mut expected);
        let signed = c.tail(&mic, Vec::new);
        assert!(matches!(signed, Cow::Owned(_)));
        assert_eq!(signed[0].to_bits(), expected[0].to_bits());
    }

    /// Bright chords off the vowel's own pitch, a new one every 0.4 s, as the synth's cable carries
    /// them, at `sr`. One chord held for ever fits more than one path, so it is no test of it.
    fn chord(seconds: f32, sr: u32) -> Vec<f32> {
        (0..(seconds * sr as f32) as usize)
            .map(|i| {
                let t = f64::from(i as u32) / f64::from(sr);
                let step = [0.0, 3.0, 5.0, -2.0, 7.0, 1.0, -4.0][(t / 0.4) as usize % 7];
                let up = 2f64.powf(step / 12.0);
                let partial = |f: f64, n: u32| (std::f64::consts::TAU * f * up * f64::from(n) * t).sin() / f64::from(n);
                [233.1, 293.7, 349.2].iter().flat_map(|&f| (1..=14).map(move |n| partial(f, n))).sum::<f64>() as f32 * 0.1
            })
            .collect()
    }

    /// What a mic hears of `x` from speakers: 30 ms late, with two echoes.
    fn heard(x: &[f32], sr: u32) -> Vec<f32> {
        let tap = |i: usize, ms: usize, g: f32| i.checked_sub(ms * sr as usize / 1000).map_or(0.0, |j| g * x[j]);
        (0..x.len()).map(|i| tap(i, 30, 0.3) + tap(i, 37, -0.12) + tap(i, 52, 0.06)).collect()
    }

    /// The checked-in "ah", looped to `n` samples with a vibrato of 25 cents: no person holds a
    /// pitch as still as the file, and a voice as still as the synth cannot be told from it.
    fn voice(n: usize) -> Vec<f32> {
        let (x, sr) = crate::wav::read_mono(&fixtures::path("vowel_ah.wav"), None).unwrap();
        let up = (SR / sr) as usize;
        let at = |i: usize| x[i % x.len()];
        let depth = 0.0145 * f64::from(sr) / (std::f64::consts::TAU * 5.5);
        (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(SR);
                let p = (i as f64 / up as f64 + depth * (1.0 - (std::f64::consts::TAU * 5.5 * t).cos())).max(0.0);
                let (k, f) = (p as usize, p.fract() as f32);
                at(k) + f * (at(k + 1) - at(k))
            })
            .collect()
    }

    fn db(x: impl Iterator<Item = f32>) -> f32 {
        let (n, p) = x.fold((0usize, 0.0f32), |(n, p), v| (n + 1, p + v * v));
        10.0 * (p / n.max(1) as f32).max(1e-12).log10()
    }

    fn run(mic: &[f32], synth: &[f32], tuning: Tuning) -> (Vec<f32>, EchoCanceller) {
        let mut c = EchoCanceller::new(SR, tuning);
        let mut out = Vec::new();
        for (m, s) in mic.chunks_exact(c.block()).zip(synth.chunks_exact(c.block())) {
            c.process(m, s, &mut out);
        }
        (out, c)
    }

    /// How much of the leak is gone from the last 2 s of `out`, dB.
    fn removed(out: &[f32], voice: &[f32], leak: &[f32]) -> f32 {
        let from = out.len() - 2 * SR as usize;
        db(leak[from..out.len()].iter().copied()) - db(out[from..].iter().zip(&voice[from..]).map(|(o, v)| o - v))
    }

    /// A voice over a chord from speakers comes back with the chord taken out, all of it under
    /// Auto and the share asked for by hand. Seen failing with `share` held at 0: 0 dB gone.
    #[test]
    fn the_synth_is_taken_out_of_the_voice() {
        let synth = chord(8.0, SR);
        let leak = heard(&synth, SR);
        let voice: Vec<f32> = voice(synth.len()).iter().map(|v| v * 0.5).collect();
        let mic: Vec<f32> = voice.iter().zip(&leak).map(|(v, l)| v + l).collect();
        let (out, c) = run(&mic, &synth, Tuning::default());
        let gone = removed(&out, &voice, &leak);
        assert!(gone > 6.0, "{gone:.1} dB gone, {:?}", c.leak());
        assert_eq!(c.share(), 1.0);
        let (out, _) = run(&mic, &synth, Tuning { remove: Remove::Share(0.5), ..Tuning::default() });
        let half = removed(&out, &voice, &leak);
        assert!((3.0..6.5).contains(&half), "half of it is at most 6 dB: {half:.1}");
        let (out, _) = run(&mic, &synth, Tuning { remove: Remove::Share(0.0), ..Tuning::default() });
        assert_eq!(out[..], mic[..out.len()], "off reads the mic as it is");
    }

    /// One block of the mic or the synth that is no sound (not a number, endless, or far over full
    /// scale) costs that block and not the run: every sample given is a number, and the chord is
    /// still taken out at the end. The same in the part block `preview` cleans. Seen failing with
    /// the samples taken as they are: not a number from that block to the end.
    #[test]
    fn one_faulty_block_does_not_end_the_cancelling() {
        let synth = chord(8.0, SR);
        let leak = heard(&synth, SR);
        let voice: Vec<f32> = voice(synth.len()).iter().map(|v| v * 0.5).collect();
        let mic: Vec<f32> = voice.iter().zip(&leak).map(|(v, l)| v + l).collect();
        let block = EchoCanceller::new(SR, Tuning::default()).block();
        let clean = removed(&run(&mic, &synth, Tuning::default()).0, &voice, &leak);
        for x in [f32::NAN, f32::INFINITY, 1e30] {
            for in_mic in [true, false] {
                let (mut m, mut s) = (mic.clone(), synth.clone());
                (if in_mic { &mut m } else { &mut s })[600 * block..][..block].fill(x);
                let (out, c) = run(&m, &s, Tuning::default());
                assert!(out.iter().all(|v| v.abs() < 10.0), "{x}: a sample out that is no sound");
                let gone = removed(&out, &voice, &leak);
                assert!(gone > clean - 1.0, "{x} in the {}: {gone:.1} dB gone, {clean:.1} without it", if in_mic { "mic" } else { "synth" });
                let mut part = Vec::new();
                c.preview(&[x; 100], &[x; 100], &mut part);
                assert!(part.len() == 100 && part.iter().all(|v| v.abs() < 10.0), "{x}: the part block");
            }
        }
    }

    /// On headphones Auto leaves the voice alone, sample for sample. Seen failing with
    /// `AUTO_OFF_DB` at -90: the share stayed at 1.
    #[test]
    fn auto_lets_go_when_the_mic_does_not_hear_the_synth() {
        let synth = chord(8.0, SR);
        let voice = voice(synth.len());
        let (out, c) = run(&voice, &synth, Tuning::default());
        assert_eq!(c.share(), 0.0, "{:?}", c.leak());
        let from = out.len() - SR as usize;
        assert_eq!(out[from..], voice[from..out.len()]);
    }

    /// Feeds a mic at 48 kHz and a synth input at 44.1 kHz 10 ms at a time, on one clock.
    struct Feed {
        mic: Arc<HubInput>,
        synth: Arc<HubInput>,
        mic_w: Writer,
        synth_w: Writer,
        mic_x: Vec<f32>,
        synth_x: Vec<f32>,
        start: Instant,
        ticks: usize,
    }

    const SYNTH_SR: u32 = 44_100;

    impl Feed {
        fn new(mic_x: Vec<f32>, synth_x: Vec<f32>) -> Self {
            let (mic, mic_w) = HubInput::synthetic("Mic", 0, SR);
            let (synth, synth_w) = HubInput::synthetic("Synth", 0, SYNTH_SR);
            // Stamped an hour ahead, so a slow machine never makes the synth input look stalled.
            let start = Instant::now() + Duration::from_secs(3600);
            Self { mic, synth, mic_w, synth_w, mic_x, synth_x, start, ticks: 0 }
        }

        /// The next 10 ms of the synth, and of the mic when it `delivers`; what it does not is lost.
        fn tick(&mut self, delivers: bool) {
            let at = self.start + Duration::from_millis(10 * (self.ticks as u64 + 1));
            let part = |x: &[f32], n: usize| x[self.ticks * n..(self.ticks + 1) * n].to_vec();
            self.synth_w.push_block(part(&self.synth_x, 441).into_iter(), None, at);
            if delivers {
                self.mic_w.push_block(part(&self.mic_x, 480).into_iter(), None, at);
            }
            self.ticks += 1;
        }

        /// The last 2048 mic samples, and the same cleaned.
        fn window(&self, clean: &mut CleanMic) -> (bool, Vec<f32>, Vec<f32>) {
            let w = self.mic.written();
            let mut raw = Vec::new();
            self.mic.read_into(w - 2048, w, &mut raw).unwrap();
            let mut buf = raw.clone();
            (clean.window(w, &mut buf), raw, buf)
        }
    }

    #[test]
    fn zero_share_keeps_learning_and_switching_back_changes_only_the_tail() {
        let mut f = Feed::new(vec![0.125; 2400], vec![0.25; 2205]);
        let tuning = |share| Tuning { remove: Remove::Share(share), ..Tuning::default() };
        let mut off = CleanMic::new(&f.mic, &f.synth, tuning(0.0)).unwrap();
        let mut on = CleanMic::new(&f.mic, &f.synth, tuning(1.0)).unwrap();
        for _ in 0..5 {
            f.tick(true);
        }
        let (ok, raw, untouched) = f.window(&mut off);
        assert!(ok && untouched == raw);
        let (ok, _, cleaned) = f.window(&mut on);
        assert!(ok && off.leak().is_some());
        assert_eq!(off.canceller.path, on.canceller.path);
        let split = raw.len() - (f.mic.written() - off.next) as usize;
        assert_ne!(raw[split..], cleaned[split..]);
        off.tune(tuning(1.0));
        let (ok, _, switched) = f.window(&mut off);
        assert!(ok);
        assert_eq!(switched[..split], raw[..split]);
        assert_eq!(switched[split..], cleaned[split..]);
    }

    /// Read window by window from two inputs at different rates, the newest samples included, the
    /// chord is taken out. Once the synth input closes the mic comes through as it is. Seen
    /// failing with `Lineup::read` giving a ratio of 1: the leak
    /// grew by 5 dB.
    #[test]
    fn two_inputs_at_two_rates_are_lined_up_and_a_closed_synth_leaves_the_mic_alone() {
        let leak = heard(&chord(8.0, SR), SR);
        let voice: Vec<f32> = voice(leak.len()).iter().map(|v| v * 0.5).collect();
        let mut f = Feed::new(voice.iter().zip(&leak).map(|(v, l)| v + l).collect(), chord(8.0, SYNTH_SR));
        let mut clean = CleanMic::new(&f.mic, &f.synth, Tuning::default()).unwrap();
        let (mut err, mut was) = (Vec::new(), Vec::new());
        for _ in 0..799 {
            f.tick(true);
            if f.ticks < 5 {
                continue;
            }
            let (ok, raw, buf) = f.window(&mut clean);
            if f.ticks > 600 {
                assert!(ok, "tick {}", f.ticks);
                let w = f.mic.written() as usize;
                // The newest 10 ms, which no whole block has covered yet.
                for i in 2048 - 480..2048 {
                    err.push(buf[i] - voice[w - 2048 + i]);
                    was.push(raw[i] - voice[w - 2048 + i]);
                }
            }
        }
        let gone = db(was.into_iter()) - db(err.into_iter());
        assert!(gone > 8.0, "{gone:.1} dB gone, {:?}", clean.leak());
        f.synth.close();
        let (ok, raw, buf) = f.window(&mut clean);
        assert!(!ok && raw == buf);
    }

    /// A mic that loses 300 ms of audio is lined up again, and the leak goes again. Seen failing
    /// with `REANCHOR_S` at 10 s: 1.3 dB gone.
    #[test]
    fn a_mic_that_loses_audio_is_lined_up_again() {
        let leak = heard(&chord(9.0, SR), SR);
        let mut f = Feed::new(leak, chord(9.0, SYNTH_SR));
        let mut clean = CleanMic::new(&f.mic, &f.synth, Tuning { remove: Remove::Share(1.0), ..Tuning::default() }).unwrap();
        let mut end = (Vec::new(), Vec::new());
        for i in 0..890 {
            f.tick(!(400..430).contains(&i));
            if i > 5 {
                let (_, raw, buf) = f.window(&mut clean);
                if i > 840 {
                    end.0.extend(&raw[1568..]);
                    end.1.extend(&buf[1568..]);
                }
            }
        }
        let gone = db(end.0.into_iter()) - db(end.1.into_iter());
        assert!(gone > 4.0, "{gone:.1} dB gone");
    }

    /// One input for both has no voice to keep apart.
    #[test]
    fn the_synths_own_input_is_never_cleaned_of_itself() {
        let (a, _w) = HubInput::synthetic("One", 0, SR);
        assert!(CleanMic::new(&a, &a, Tuning::default()).is_none());
    }
}
