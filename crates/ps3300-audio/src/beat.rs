//! A streaming narrow-band beat estimator: how fast two partials near one frequency beat.
//!
//! Two partials `f` and `f + r` inside one narrow band sum to a tone whose envelope swells and
//! falls `r` times a second. The estimator mixes the input down by the band's centre (a complex
//! oscillator), low-passes the two quadrature parts with a 4th-order Butterworth at the band's
//! half width, and keeps the magnitude, the band's envelope, at about 200 Hz. The rate is read
//! from the envelope's autocorrelation over the window: the first peak between the shortest and
//! the longest period asked for, refined at the highest multiple of it that fits in half the
//! window, so the period is read over several beats at once. The confidence is that first
//! peak's correlation (0 to 1), scaled down when the envelope swings by less than
//! [`MIN_DEPTH`] of its size: a flat envelope has no beat to read, however well it correlates.
//!
//! Partials of other notes lie at least the lowest note's fundamental away (65 Hz for C2), where
//! the low-pass has them 30 dB or more down at the default 12 Hz half width.

use std::collections::VecDeque;
use std::f64::consts::PI;

use serde::Serialize;

/// Envelope samples per second, about (the input rate divided by a whole number).
pub const ENV_RATE_HZ: f64 = 200.0;
/// Half width of the band, Hz.
pub const DEFAULT_BAND_HZ: f64 = 12.0;
/// The envelope must swing by this fraction (p90 - p10 over p90 + p10) for full confidence.
pub const MIN_DEPTH: f64 = 0.05;
/// Envelope dropped after a clear, while the low-pass settles, seconds.
pub const SETTLE_S: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BeatOptions {
    /// Half width of the band around the centre, Hz.
    pub band_hz: f64,
    /// Slowest and fastest beat read, Hz.
    pub min_hz: f64,
    pub max_hz: f64,
    /// Envelope kept for a reading, seconds.
    pub window_s: f64,
}

impl Default for BeatOptions {
    fn default() -> Self {
        Self { band_hz: DEFAULT_BAND_HZ, min_hz: 0.2, max_hz: 8.0, window_s: 4.0 }
    }
}

/// One reading.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct BeatReading {
    pub rate_hz: f64,
    /// 0 to 1: the correlation at the first period, scaled down for a shallow swing.
    pub confidence: f64,
    /// The autocorrelation at the first period.
    pub correlation: f64,
    /// (p90 - p10) / (p90 + p10) of the envelope: the weaker partial's share, for two partials.
    pub depth: f64,
    /// Level of the band, dBFS: about the stronger partial's peak.
    pub band_dbfs: f64,
    /// Envelope seconds read.
    pub seconds: f64,
    /// Beat periods those seconds hold.
    pub periods: f64,
    /// A second rate in the same band, Hz, when what is left of the envelope once the first beat is
    /// taken out still swings at least [`RIVAL_SHARE`] as far: a third partial is beating in it.
    pub other_hz: Option<f64>,
}

/// How strong a second rate must be, against the first, to be named.
pub const RIVAL_SHARE: f64 = 0.4;

/// One biquad section, transposed direct form II.
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    /// Low-pass at `fc` Hz with quality `q` (RBJ cookbook).
    fn low_pass(fs: f64, fc: f64, q: f64) -> Self {
        let w = 2.0 * PI * fc / fs;
        let (s, c) = w.sin_cos();
        let alpha = s / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b1 = (1.0 - c) / a0;
        Self { b: [b1 / 2.0, b1, b1 / 2.0], a: [-2.0 * c / a0, (1.0 - alpha) / a0], z: [0.0; 2] }
    }

    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The two sections of a 4th-order Butterworth low-pass.
fn butterworth4(fs: f64, fc: f64) -> [Biquad; 2] {
    [Biquad::low_pass(fs, fc, 0.541_196_1), Biquad::low_pass(fs, fc, 1.306_563)]
}

/// Follows one band of one input and reads its beat rate on demand.
#[derive(Debug, Clone)]
pub struct BeatEstimator {
    center_hz: f64,
    opts: BeatOptions,
    phase: f64,
    step: f64,
    lp_i: [Biquad; 2],
    lp_q: [Biquad; 2],
    decimate: usize,
    count: usize,
    env_rate: f64,
    skip: usize,
    env: VecDeque<f64>,
    keep: usize,
}

impl BeatEstimator {
    pub fn new(sample_rate: u32, center_hz: f64, opts: BeatOptions) -> Self {
        let fs = f64::from(sample_rate.max(1));
        let decimate = (fs / ENV_RATE_HZ).round().max(1.0) as usize;
        let env_rate = fs / decimate as f64;
        let keep = (opts.window_s * env_rate).round().max(4.0) as usize;
        Self {
            center_hz,
            opts,
            phase: 0.0,
            step: 2.0 * PI * center_hz / fs,
            lp_i: butterworth4(fs, opts.band_hz),
            lp_q: butterworth4(fs, opts.band_hz),
            decimate,
            count: 0,
            env_rate,
            skip: (SETTLE_S * env_rate).round() as usize,
            env: VecDeque::with_capacity(keep),
            keep,
        }
    }

    pub fn center_hz(&self) -> f64 {
        self.center_hz
    }

    /// Feed input samples.
    pub fn push(&mut self, x: &[f32]) {
        for &v in x {
            let v = f64::from(v);
            let (s, c) = self.phase.sin_cos();
            self.phase += self.step;
            if self.phase > 2.0 * PI {
                self.phase -= 2.0 * PI;
            }
            let i = self.lp_i.iter_mut().fold(v * c, |acc, b| b.run(acc));
            let q = self.lp_q.iter_mut().fold(-v * s, |acc, b| b.run(acc));
            self.count += 1;
            if self.count < self.decimate {
                continue;
            }
            self.count = 0;
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            if self.env.len() == self.keep {
                self.env.pop_front();
            }
            self.env.push_back((i * i + q * q).sqrt());
        }
    }

    /// Forget the envelope (the sound changed), and drop the next [`SETTLE_S`] of it.
    pub fn clear(&mut self) {
        self.env.clear();
        self.skip = (SETTLE_S * self.env_rate).round() as usize;
    }

    /// Envelope seconds held.
    pub fn seconds(&self) -> f64 {
        self.env.len() as f64 / self.env_rate
    }

    /// A full window is held.
    pub fn ready(&self) -> bool {
        self.env.len() >= self.keep
    }

    /// The rate over the envelope held now, or `None` when it holds less than two of the fastest
    /// periods, or no peak of correlation at all.
    pub fn estimate(&self) -> Option<BeatReading> {
        let env: Vec<f64> = self.env.iter().copied().collect();
        read_rate(&env, self.env_rate, &self.opts)
    }
}

/// Pearson correlation of `x[..n-lag]` with `x[lag..]`.
fn correlation(x: &[f64], lag: usize) -> f64 {
    let n = x.len() - lag;
    let (a, b) = (&x[..n], &x[lag..]);
    let (ma, mb) = (a.iter().sum::<f64>() / n as f64, b.iter().sum::<f64>() / n as f64);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for k in 0..n {
        let (da, db) = (a[k] - ma, b[k] - mb);
        sab += da * db;
        saa += da * da;
        sbb += db * db;
    }
    if saa <= 0.0 || sbb <= 0.0 { 0.0 } else { sab / (saa * sbb).sqrt() }
}

/// The peak of `r` (indexed by lag) at `k`, moved by a parabola through its neighbours.
fn refine(r: &[f64], k: usize) -> f64 {
    if k == 0 || k + 1 >= r.len() {
        return k as f64;
    }
    let (a, b, c) = (r[k - 1], r[k], r[k + 1]);
    let d = a - 2.0 * b + c;
    if d >= 0.0 { k as f64 } else { k as f64 + 0.5 * (a - c) / d }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i.min(sorted.len() - 1)]
}

fn read_rate(env: &[f64], env_rate: f64, o: &BeatOptions) -> Option<BeatReading> {
    let n = env.len();
    let lo = (env_rate / o.max_hz).floor().max(1.0) as usize;
    let hi = ((env_rate / o.min_hz).ceil() as usize).min(n / 2);
    if hi < lo + 2 {
        return None;
    }
    // Correlation at every lag up to just past half the window, so a peak at half the window
    // has a neighbour and the refinement can look past `hi`.
    let r: Vec<f64> = (0..=(n / 2 + 1).min(n - 2)).map(|l| if l == 0 { 1.0 } else { correlation(env, l) }).collect();
    let peaks: Vec<usize> = (lo.max(1)..=hi.min(r.len() - 2)).filter(|&l| r[l] >= r[l - 1] && r[l] > r[l + 1] && r[l] > 0.0).collect();
    let top = peaks.iter().map(|&l| r[l]).fold(f64::NEG_INFINITY, f64::max);
    let &first = peaks.iter().find(|&&l| r[l] >= 0.8 * top)?;
    let t1 = refine(&r, first);
    // The highest multiple of the period that fits, read the same way.
    let mut period = t1;
    let multiples = ((n / 2) as f64 / t1).floor() as usize;
    for k in (2..=multiples).rev() {
        let centre = k as f64 * t1;
        let (a, b) = ((centre - 0.25 * t1).floor().max(1.0) as usize, ((centre + 0.25 * t1).ceil() as usize).min(r.len() - 2));
        let peak = (a..=b).filter(|&l| r[l] >= r[l - 1] && r[l] > r[l + 1]).max_by(|&x, &y| r[x].total_cmp(&r[y]));
        if let Some(l) = peak.filter(|&l| r[l] >= 0.5 * r[first]) {
            period = refine(&r, l) / k as f64;
            break;
        }
    }
    let mut sorted = env.to_vec();
    sorted.sort_by(f64::total_cmp);
    let (p10, p90) = (percentile(&sorted, 0.1), percentile(&sorted, 0.9));
    let depth = if p90 + p10 > 0.0 { (p90 - p10) / (p90 + p10) } else { 0.0 };
    let mean = env.iter().sum::<f64>() / n as f64;
    let rate = env_rate / period;
    let correlation = r[first].clamp(0.0, 1.0);
    Some(BeatReading {
        rate_hz: rate,
        confidence: correlation * (depth / MIN_DEPTH).min(1.0),
        correlation,
        depth,
        band_dbfs: 20.0 * (2.0 * mean).max(1e-12).log10(),
        seconds: n as f64 / env_rate,
        periods: n as f64 / period,
        other_hz: other_rate(env, env_rate, rate, o),
    })
}

/// The amplitude of `x` at `hz`.
fn swing_at(x: &[f64], env_rate: f64, hz: f64) -> f64 {
    let w = 2.0 * PI * hz / env_rate;
    let (c, s) = x.iter().enumerate().fold((0.0, 0.0), |(c, s), (i, v)| {
        let (sin, cos) = (w * i as f64).sin_cos();
        (c + v * cos, s + v * sin)
    });
    2.0 * (c * c + s * s).sqrt() / x.len() as f64
}

/// A second beat rate in `env` beside `rate`, or `None`. The square of the envelope two partials
/// make is a level and one sine at `rate`, with no harmonics, so a rate that is a whole multiple of
/// it is a third partial's too. The level and the sine are fitted by least squares and taken out,
/// and the strongest swing left names the second rate when it reaches [`RIVAL_SHARE`] of the
/// beat's. A spectrum of the envelope alone could not say so: a 4 s window resolves half a hertz.
fn other_rate(env: &[f64], env_rate: f64, rate: f64, o: &BeatOptions) -> Option<f64> {
    let n = env.len();
    let env: Vec<f64> = env.iter().map(|v| v * v).collect();
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let w = 2.0 * PI * rate / env_rate;
    let basis: [Vec<f64>; 3] = [vec![1.0; n], (0..n).map(|i| (w * i as f64).cos()).collect(), (0..n).map(|i| (w * i as f64).sin()).collect()];
    let mut rest = env.clone();
    let mut unit: Vec<Vec<f64>> = Vec::with_capacity(basis.len());
    for mut b in basis {
        for u in &unit {
            let d = dot(&b, u);
            b.iter_mut().zip(u).for_each(|(x, y)| *x -= d * y);
        }
        let len = dot(&b, &b).sqrt();
        if len < 1e-6 * (n as f64).sqrt() {
            continue;
        }
        b.iter_mut().for_each(|x| *x /= len);
        let d = dot(&rest, &b);
        rest.iter_mut().zip(&b).for_each(|(x, y)| *x -= d * y);
        unit.push(b);
    }
    let mean = env.iter().sum::<f64>() / n as f64;
    let beat = swing_at(&env.iter().map(|v| v - mean).collect::<Vec<_>>(), env_rate, rate);
    // A swing slower than one and a half turns in the window is a level that moves, not a rate.
    let seconds = n as f64 / env_rate;
    let (from, step) = (o.min_hz.max(1.5 / seconds), 0.25 / seconds);
    let points = ((o.max_hz - from) / step).floor().max(0.0) as usize;
    let (hz, most) = (0..=points)
        .map(|i| from + i as f64 * step)
        .map(|hz| (hz, swing_at(&rest, env_rate, hz)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    (beat > 0.0 && most >= RIVAL_SHARE * beat).then_some(hz)
}

/// Read the beat rate of a whole recording around `center_hz`: the window is the recording.
pub fn estimate(x: &[f32], sample_rate: u32, center_hz: f64, opts: BeatOptions) -> Option<BeatReading> {
    let mut e = BeatEstimator::new(sample_rate, center_hz, BeatOptions { window_s: x.len() as f64 / f64::from(sample_rate.max(1)), ..opts });
    e.push(x);
    e.estimate()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 16_000;

    /// Two sawtooth-like tones, `a` Hz and `b` Hz, the second at `ratio` of the first, 8 partials
    /// each at 1/n, for `seconds`, plus white-ish noise at `noise` peak.
    fn pair(a: f64, b: f64, ratio: f64, seconds: f64, noise: f64) -> Vec<f32> {
        let n = (seconds * f64::from(SR)) as usize;
        let mut seed = 0x2545_f491u32;
        (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(SR);
                let s: f64 = (1..=8).map(|k| {
                    let k = f64::from(k);
                    ((2.0 * PI * a * k * t).sin() + ratio * (2.0 * PI * b * k * t).sin()) / k
                }).sum();
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let r = f64::from(seed) / f64::from(u32::MAX) - 0.5;
                (0.2 * s + noise * r) as f32
            })
            .collect()
    }

    #[test]
    fn a_beating_pair_reads_at_its_difference_from_0_2_to_8_hz() {
        for rate in [0.2f64, 0.5, 1.0, 2.0, 3.7, 6.0, 8.0] {
            // Two periods of the slowest rate at least, and at least 2 s.
            let seconds = (2.5 / rate).max(2.0) + SETTLE_S;
            let x = pair(220.0, 220.0 + rate, 0.5, seconds, 0.0);
            let r = estimate(&x, SR, 220.0, BeatOptions::default()).unwrap();
            assert!((r.rate_hz - rate).abs() / rate < 0.005, "{rate} Hz read {r:?}");
            assert!(r.confidence > 0.9, "{rate}: {r:?}");
        }
    }

    #[test]
    fn a_higher_coincidence_reads_its_own_beat() {
        // A fifth: partial 3 of 220 (660) against partial 2 of 331 (662) beat at 2 Hz.
        let x = pair(220.0, 331.0, 0.8, 3.0, 0.0);
        let r = estimate(&x, SR, 660.0, BeatOptions::default()).unwrap();
        assert!((r.rate_hz - 2.0).abs() < 0.01, "{r:?}");
    }

    #[test]
    fn noise_and_a_steady_tone_read_as_doubtful() {
        let x = pair(220.0, 220.0, 0.0, 3.0, 0.0);
        assert!(estimate(&x, SR, 220.0, BeatOptions::default()).is_none_or(|r| r.confidence < 0.5), "a steady tone has no beat");
        let x = pair(220.0, 222.0, 0.0, 3.0, 0.5);
        let r = estimate(&x, SR, 440.0, BeatOptions::default());
        assert!(r.is_none_or(|r| r.confidence < 0.5), "noise around one partial: {r:?}");
        // A partial 40 dB under the other swings the envelope by 1%: the rate reads, but too
        // shallow a swing to trust on a real input.
        let x = pair(220.0, 222.0, 0.01, 3.0, 0.0);
        let r = estimate(&x, SR, 220.0, BeatOptions::default()).unwrap();
        assert!(r.correlation > 0.9 && r.depth < 0.02 && r.confidence < 0.5, "{r:?}");
        // A 2 Hz beat under noise 20 dB below the partials still reads.
        let x = pair(220.0, 222.0, 0.5, 3.0, 0.02);
        let r = estimate(&x, SR, 220.0, BeatOptions::default()).unwrap();
        assert!((r.rate_hz - 2.0).abs() < 0.02 && r.confidence > 0.8, "{r:?}");
    }

    /// A third partial in the band is named, at a 1 Hz beat in a 4 s window and at whole multiples
    /// of that beat too, and a clean pair names none, whatever the share of its weaker partial or
    /// the noise under it. Seen failing with `other_rate` returning None.
    #[test]
    fn a_second_rate_in_the_band_is_named_and_a_clean_pair_has_none() {
        let window = 4.0 + SETTLE_S;
        for rate in [0.6, 1.0, 1.7, 3.3] {
            for ratio in [0.3, 0.6, 1.0] {
                for noise in [0.0, 0.05] {
                    let r = estimate(&pair(65.4, 65.4 + rate, ratio, window, noise), SR, 65.4, BeatOptions::default()).unwrap();
                    assert_eq!(r.other_hz, None, "{rate} Hz at {ratio}, noise {noise}: {r:?}");
                }
            }
        }
        for other in [1.6, 2.0, 2.4, 3.0, 3.55, 4.0] {
            let x: Vec<f32> = pair(65.4, 66.4, 0.7, window, 0.0).iter().zip(pair(65.4 + other, 0.0, 0.0, window, 0.0)).map(|(a, b)| a + 0.6 * b).collect();
            let r = estimate(&x, SR, 65.4, BeatOptions::default()).unwrap();
            assert!(r.other_hz.is_some(), "a third partial {other} Hz up: {r:?}");
        }
    }

    #[test]
    fn streaming_keeps_the_newest_window_and_a_clear_starts_over() {
        let mut e = BeatEstimator::new(SR, 220.0, BeatOptions { window_s: 2.0, ..BeatOptions::default() });
        e.push(&pair(220.0, 221.0, 0.5, 3.0, 0.0));
        assert!(e.ready());
        assert!((e.estimate().unwrap().rate_hz - 1.0).abs() < 0.01);
        // The beat speeds up to 3 Hz: once a full window of it is in, only it is read.
        e.push(&pair(220.0, 223.0, 0.5, 2.0, 0.0));
        assert!((e.estimate().unwrap().rate_hz - 3.0).abs() < 0.02, "{:?}", e.estimate());
        e.clear();
        assert!(!e.ready() && e.seconds() == 0.0);
        e.push(&pair(220.0, 223.0, 0.5, SETTLE_S, 0.0));
        assert_eq!(e.seconds(), 0.0, "the settling time is dropped");
    }
}
