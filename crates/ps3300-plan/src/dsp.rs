//! The signal routines the analysis needs, each worked the way scipy 1.17 or numpy works it:
//! Butterworth sections, the zero-phase filter, the polyphase resampler, the Hilbert envelope,
//! windows and spectra.

use std::f64::consts::PI;
use std::sync::Arc;

use num_complex::Complex64;
use rustfft::{Fft, FftPlanner};

/// One second-order section: b0, b1, b2, a0, a1, a2.
pub type Section = [f64; 6];

/// The analog Butterworth prototype's poles.
fn prototype(order: usize) -> Vec<Complex64> {
    let n = order as f64;
    (0..order)
        .map(|i| {
            let m = -n + 1.0 + 2.0 * i as f64;
            -Complex64::new(0.0, PI * m / (2.0 * n)).exp()
        })
        .collect()
}

/// A frequency as a share of half the sample rate, moved to where the bilinear transform puts it.
fn warped(share: f64) -> f64 {
    4.0 * (PI * share / 2.0).tan()
}

/// Poles and gain taken through the bilinear transform at a sample rate of 2, with `zeros` analog
/// zeros at the origin. Returns the poles, the count of digital zeros at +1 and at -1, the gain.
fn bilinear(poles: &[Complex64], zeros: usize, gain: f64) -> (Vec<Complex64>, usize, usize, f64) {
    let fs2 = 4.0;
    let digital: Vec<Complex64> = poles.iter().map(|pole| (fs2 + pole) / (fs2 - pole)).collect();
    let over: Complex64 = (0..zeros).map(|_| Complex64::new(fs2, 0.0)).product();
    let under: Complex64 = poles.iter().map(|pole| fs2 - pole).product();
    (digital, zeros, poles.len() - zeros, gain * (over / under).re)
}

/// Sections from conjugate poles and real zeros at +1 and -1, paired as scipy's `zpk2sos` pairs
/// them: the pole nearest the unit circle goes last and takes the zeros nearest to it.
fn sections(poles: &[Complex64], at_plus: usize, at_minus: usize, gain: f64) -> Vec<Section> {
    // One of each conjugate pair, by real part and then by size of the imaginary part.
    let mut upper: Vec<Complex64> = poles.iter().copied().filter(|pole| pole.im > 0.0).collect();
    upper.sort_by(|a, b| a.re.total_cmp(&b.re).then(a.im.abs().total_cmp(&b.im.abs())));
    let mut zeros: Vec<f64> = std::iter::repeat_n(-1.0, at_minus).chain(std::iter::repeat_n(1.0, at_plus)).collect();
    let count = upper.len();
    let mut out = vec![[0.0; 6]; count];
    for section in out.iter_mut().rev() {
        let mut worst = 0;
        for (i, pole) in upper.iter().enumerate() {
            if (1.0 - pole.norm()).abs() < (1.0 - upper[worst].norm()).abs() {
                worst = i;
            }
        }
        let pole = upper.remove(worst);
        let mut take = || {
            let mut nearest = 0;
            for (i, zero) in zeros.iter().enumerate() {
                if (zero - pole).norm() < (zeros[nearest] - pole).norm() {
                    nearest = i;
                }
            }
            zeros.remove(nearest)
        };
        let (z1, z2) = (take(), take());
        *section = [1.0, -z2 - z1, z1 * z2, 1.0, -(pole.re + pole.re), pole.re * pole.re + pole.im * pole.im];
    }
    for value in &mut out[0][..3] {
        *value *= gain;
    }
    out
}

/// A Butterworth low-pass of even `order` with its corner at `hz`, as second-order sections.
pub fn butter_lowpass(order: usize, hz: f64, sr: f64) -> Vec<Section> {
    let wo = warped(hz / (sr / 2.0));
    let poles: Vec<Complex64> = prototype(order).iter().map(|pole| wo * pole).collect();
    let (digital, at_plus, at_minus, gain) = bilinear(&poles, 0, wo.powi(order as i32));
    sections(&digital, at_plus, at_minus, gain)
}

/// A Butterworth band-pass from `lo` to `hi` Hz, `order` poles a side, as second-order sections.
pub fn butter_bandpass(order: usize, lo: f64, hi: f64, sr: f64) -> Vec<Section> {
    let (w1, w2) = (warped(lo / (sr / 2.0)), warped(hi / (sr / 2.0)));
    let bw = w2 - w1;
    let wo = (w1 * w2).sqrt();
    let low: Vec<Complex64> = prototype(order).iter().map(|pole| pole * bw / 2.0).collect();
    let mut poles: Vec<Complex64> = low.iter().map(|pole| pole + (pole * pole - wo * wo).sqrt()).collect();
    poles.extend(low.iter().map(|pole| pole - (pole * pole - wo * wo).sqrt()));
    let (digital, at_plus, at_minus, gain) = bilinear(&poles, order, bw.powi(order as i32));
    sections(&digital, at_plus, at_minus, gain)
}

/// One pass of the sections over `x`, each starting from its state in `state`.
fn sosfilt(sos: &[Section], x: &mut [f64], state: &mut [[f64; 2]]) {
    for (section, memory) in sos.iter().zip(state.iter_mut()) {
        let [b0, b1, b2, _, a1, a2] = *section;
        for sample in x.iter_mut() {
            let input = *sample;
            let output = b0 * input + memory[0];
            memory[0] = b1 * input - a1 * output + memory[1];
            memory[1] = b2 * input - a2 * output;
            *sample = output;
        }
    }
}

/// The state each section settles in under a constant input of 1.
fn settled(sos: &[Section]) -> Vec<[f64; 2]> {
    let mut scale = 1.0;
    sos.iter()
        .map(|section| {
            let [b0, b1, b2, a0, a1, a2] = *section;
            // (I - A^T) zi = B for the section's companion matrix A.
            let (m00, m01, m10, m11) = (1.0 + a1, -1.0, a2, 1.0);
            let (r0, r1) = (b1 - a1 * b0, b2 - a2 * b0);
            let det = m00 * m11 - m01 * m10;
            let zi = [(r0 * m11 - m01 * r1) / det * scale, (m00 * r1 - m10 * r0) / det * scale];
            scale *= (b0 + b1 + b2) / (a0 + a1 + a2);
            zi
        })
        .collect()
}

/// The sections run forward and then backward over `x`, so the result has no delay. The ends are
/// held by an odd extension, as scipy's `sosfiltfilt` holds them. A signal no longer than that
/// extension comes back unfiltered.
pub fn sosfiltfilt(sos: &[Section], x: &[f64]) -> Vec<f64> {
    let b2_zero = sos.iter().filter(|section| section[2] == 0.0).count();
    let a2_zero = sos.iter().filter(|section| section[5] == 0.0).count();
    let edge = (2 * sos.len() + 1 - b2_zero.min(a2_zero)) * 3;
    let n = x.len();
    if n <= edge {
        return x.to_vec();
    }
    let mut extended = Vec::with_capacity(n + 2 * edge);
    extended.extend((1..=edge).rev().map(|i| 2.0 * x[0] - x[i]));
    extended.extend_from_slice(x);
    extended.extend((1..=edge).map(|i| 2.0 * x[n - 1] - x[n - 1 - i]));
    let zi = settled(sos);
    let first = extended[0];
    let mut state: Vec<[f64; 2]> = zi.iter().map(|z| [z[0] * first, z[1] * first]).collect();
    sosfilt(sos, &mut extended, &mut state);
    extended.reverse();
    let first = extended[0];
    let mut state: Vec<[f64; 2]> = zi.iter().map(|z| [z[0] * first, z[1] * first]).collect();
    sosfilt(sos, &mut extended, &mut state);
    extended.reverse();
    extended[edge..edge + n].to_vec()
}

/// The modified Bessel function of the first kind, order 0.
fn bessel_i0(x: f64) -> f64 {
    let quarter = x * x / 4.0;
    let (mut term, mut sum) = (1.0, 1.0);
    for k in 1..200 {
        term *= quarter / (k as f64 * k as f64);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

fn sinc(x: f64) -> f64 {
    let y = PI * if x == 0.0 { 1.0e-20 } else { x };
    y.sin() / y
}

/// `x` at `up / down` times its rate: scipy's `resample_poly` with its Kaiser window of 5.
pub fn resample_poly(x: &[f64], up: usize, down: usize) -> Vec<f64> {
    fn gcd(a: usize, b: usize) -> usize {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let common = gcd(up, down);
    let (up, down) = (up / common, down / common);
    if up == 1 && down == 1 {
        return x.to_vec();
    }
    let n_in = x.len();
    let n_out = (n_in * up).div_ceil(down);
    let max_rate = up.max(down);
    let cutoff = 1.0 / max_rate as f64;
    let half_len = 10 * max_rate;
    let taps = 2 * half_len + 1;
    let alpha = 0.5 * (taps - 1) as f64;
    let mut h: Vec<f64> = (0..taps)
        .map(|i| {
            let m = i as f64 - alpha;
            let window = bessel_i0(5.0 * (1.0 - ((i as f64 - alpha) / alpha).powf(2.0)).sqrt()) / bessel_i0(5.0);
            cutoff * sinc(cutoff * m) * window
        })
        .collect();
    let sum: f64 = h.iter().sum();
    for value in &mut h {
        *value = *value / sum * up as f64;
    }
    // Zeros ahead of the filter put the output samples at its centre.
    let n_pre_pad = down - half_len % down;
    let n_pre_remove = (half_len + n_pre_pad) / down;
    let output_len = |len_h: usize| ((n_in - 1) * up + len_h - 1) / down + 1;
    let mut n_post_pad = 0;
    while output_len(taps + n_pre_pad + n_post_pad) < n_out + n_pre_remove {
        n_post_pad += 1;
    }
    let len_h = taps + n_pre_pad + n_post_pad;
    let mut out = Vec::with_capacity(n_out);
    for n in n_pre_remove..n_pre_remove + n_out {
        // Output n is the sum of h[k] x[m] over the pairs with m * up + k = n * down.
        let t = n * down;
        let first = (t + 1).saturating_sub(len_h).div_ceil(up);
        let last = (t / up).min(n_in - 1);
        let mut sum = 0.0;
        for (m, sample) in x.iter().enumerate().take(last + 1).skip(first) {
            let k = t - m * up;
            if (n_pre_pad..n_pre_pad + taps).contains(&k) {
                sum += sample * h[k - n_pre_pad];
            }
        }
        out.push(sum);
    }
    out
}

/// Fourier transforms of the lengths the analysis asks for, planned once.
pub struct Spectra {
    planner: FftPlanner<f64>,
    buffer: Vec<Complex64>,
}

impl Default for Spectra {
    fn default() -> Self {
        Spectra::new()
    }
}

impl Spectra {
    pub fn new() -> Spectra {
        Spectra { planner: FftPlanner::new(), buffer: Vec::new() }
    }

    fn forward(&mut self, len: usize) -> Arc<dyn Fft<f64>> {
        self.planner.plan_fft_forward(len)
    }

    /// The first `nfft / 2 + 1` bins of the transform of `segment` times `taper`, padded with
    /// zeros to `nfft` or cut to it. `each` is called with every bin.
    fn half_spectrum(&mut self, segment: &[f64], taper: &[f64], nfft: usize, mut each: impl FnMut(usize, Complex64)) {
        let fft = self.forward(nfft);
        self.buffer.clear();
        self.buffer.extend(segment.iter().zip(taper).take(nfft).map(|(sample, weight)| Complex64::new(sample * weight, 0.0)));
        self.buffer.resize(nfft, Complex64::new(0.0, 0.0));
        fft.process(&mut self.buffer);
        for (bin, value) in self.buffer[..nfft / 2 + 1].iter().enumerate() {
            each(bin, *value);
        }
    }

    /// Magnitude of each bin of a tapered segment's transform.
    pub fn magnitudes(&mut self, segment: &[f64], taper: &[f64], nfft: usize, out: &mut Vec<f64>) {
        out.clear();
        self.half_spectrum(segment, taper, nfft, |_, value| out.push(value.norm()));
    }

    /// Squared magnitude of each bin of a tapered segment's transform.
    pub fn powers(&mut self, segment: &[f64], taper: &[f64], nfft: usize, out: &mut Vec<f64>) {
        out.clear();
        self.half_spectrum(segment, taper, nfft, |_, value| {
            let magnitude = value.norm();
            out.push(magnitude * magnitude);
        });
    }

    /// The envelope of `x`: the size of its analytic signal, as scipy's `hilbert` gives it.
    pub fn envelope(&mut self, x: &[f64]) -> Vec<f64> {
        let n = x.len();
        if n == 0 {
            return Vec::new();
        }
        let mut buffer: Vec<Complex64> = x.iter().map(|sample| Complex64::new(*sample, 0.0)).collect();
        self.forward(n).process(&mut buffer);
        let half = n.div_ceil(2);
        for value in &mut buffer[1..half] {
            *value *= 2.0;
        }
        let from = if n.is_multiple_of(2) { n / 2 + 1 } else { half };
        for value in &mut buffer[from.min(n)..] {
            *value = Complex64::new(0.0, 0.0);
        }
        self.planner.plan_fft_inverse(n).process(&mut buffer);
        buffer.iter().map(|value| (value / n as f64).norm()).collect()
    }
}

/// numpy's `hanning`: a raised cosine that reaches zero at both ends.
pub fn hanning(len: usize) -> Vec<f64> {
    if len == 1 {
        return vec![1.0];
    }
    let span = (len - 1) as f64;
    (0..len).map(|i| 0.5 + 0.5 * (PI * (2.0 * i as f64 - span) / span).cos()).collect()
}

/// scipy's `get_window("hamming", len)`: the periodic form, one period over `len` samples.
pub fn hamming_periodic(len: usize) -> Vec<f64> {
    let step = 2.0 * PI / len as f64;
    (0..len).map(|i| 0.54 + 0.46 * (-PI + i as f64 * step).cos()).collect()
}

/// A sum taken in numpy's order: in eight strands, and in halves once past 128 numbers. A sum of
/// many numbers then agrees with `numpy.sum` to the last bit.
pub fn sum(values: &[f64]) -> f64 {
    let n = values.len();
    if n < 8 {
        return values.iter().fold(0.0, |total, value| total + value);
    }
    if n <= 128 {
        let mut strands = [0.0; 8];
        strands.copy_from_slice(&values[..8]);
        let whole = n - n % 8;
        for chunk in values[8..whole].chunks_exact(8) {
            for (strand, value) in strands.iter_mut().zip(chunk) {
                *strand += value;
            }
        }
        let mut total =
            ((strands[0] + strands[1]) + (strands[2] + strands[3])) + ((strands[4] + strands[5]) + (strands[6] + strands[7]));
        for value in &values[whole..] {
            total += value;
        }
        return total;
    }
    let mut half = n / 2;
    half -= half % 8;
    sum(&values[..half]) + sum(&values[half..])
}

/// The sum of the products of two rows, pair by pair, in numpy's order for `sum(a * b)`.
pub fn sum_of_products(a: &[f64], b: &[f64], scratch: &mut Vec<f64>) -> f64 {
    scratch.clear();
    scratch.extend(a.iter().zip(b).map(|(x, y)| x * y));
    sum(scratch)
}

/// The median as numpy takes it: the mean of the middle two when the count is even.
pub fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    if n == 0 {
        return f64::NAN;
    }
    if n % 2 == 1 { sorted[n / 2] } else { 0.5 * (sorted[n / 2 - 1] + sorted[n / 2]) }
}

/// The value `share` of the way up the sorted `values`, drawn straight between the two it falls between,
/// as numpy's `percentile` draws it. Not a number when there are none.
pub fn percentile(values: &[f64], share: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let Some(top) = sorted.len().checked_sub(1) else {
        return f64::NAN;
    };
    let at = share * top as f64;
    let below = (at as usize).min(top);
    let above = (below + 1).min(top);
    sorted[below] + (at - below as f64) * (sorted[above] - sorted[below])
}

/// The order that puts `values` ascending, as numpy's `argsort` gives it. numpy's default sort
/// is a quicksort that leaves equal values in an order of its own, and a caller that walks the
/// order and stops early sees that order.
///
/// numpy turns to a heap sort when its partitions nest deeper than twice log2 of the length. A
/// partition takes at least two values off the longer side, so 34 values cannot get there. Past
/// that depth this sorts the rest by insertion, which still sorts but may order equals otherwise.
pub fn argsort(values: &[f64]) -> Vec<usize> {
    // A stretch of 16 values or fewer is sorted by insertion: numpy 2.5.5 leaves 16 equal values
    // in place and reorders 17.
    const SMALL: usize = 15;
    let n = values.len();
    let mut order: Vec<usize> = (0..n).collect();
    if n < 2 {
        return order;
    }
    // A number that is not one sorts last.
    let less = |a: f64, b: f64| a < b || (b.is_nan() && !a.is_nan());
    let at = |order: &[usize], i: usize| values[order[i]];
    let mut stack: Vec<(usize, usize, i32)> = Vec::new();
    let (mut pl, mut pr) = (0usize, n - 1);
    let mut depth = 2 * (usize::BITS - 1 - n.leading_zeros()) as i32;
    loop {
        while depth >= 0 && pr - pl > SMALL {
            // numpy looks at the depth once for each stretch it takes up, not after every
            // partition, so a stretch that is started is partitioned to the end.
            let pm = pl + ((pr - pl) >> 1);
            if less(at(&order, pm), at(&order, pl)) {
                order.swap(pm, pl);
            }
            if less(at(&order, pr), at(&order, pm)) {
                order.swap(pr, pm);
            }
            if less(at(&order, pm), at(&order, pl)) {
                order.swap(pm, pl);
            }
            let pivot = at(&order, pm);
            let (mut pi, mut pj) = (pl, pr - 1);
            order.swap(pm, pj);
            loop {
                pi += 1;
                while less(at(&order, pi), pivot) {
                    pi += 1;
                }
                pj -= 1;
                while less(pivot, at(&order, pj)) {
                    pj -= 1;
                }
                if pi >= pj {
                    break;
                }
                order.swap(pi, pj);
            }
            order.swap(pi, pr - 1);
            depth -= 1;
            // The longer side waits.
            if pi - pl < pr - pi {
                stack.push((pi + 1, pr, depth));
                pr = pi - 1;
            } else {
                stack.push((pl, pi - 1, depth));
                pl = pi + 1;
            }
            if depth < 0 && pr - pl > SMALL {
                depth = 0;
            }
        }
        for i in pl + 1..=pr {
            let moved = order[i];
            let value = values[moved];
            let mut j = i;
            while j > pl && less(value, at(&order, j - 1)) {
                order[j] = order[j - 1];
                j -= 1;
            }
            order[j] = moved;
        }
        match stack.pop() {
            Some((left, right, kept)) => (pl, pr, depth) = (left, right, kept),
            None => break,
        }
    }
    order
}

/// Python's `round`: to the nearest whole number, a half going to the even one.
pub fn round_half_even(x: f64) -> f64 {
    x.round_ties_even()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(sos: &[Section], hz: f64, sr: f64) -> f64 {
        let z = Complex64::new(0.0, -2.0 * PI * hz / sr).exp();
        sos.iter()
            .map(|s| ((s[0] + s[1] * z + s[2] * z * z) / (s[3] + s[4] * z + s[5] * z * z)).norm())
            .product()
    }

    #[test]
    fn a_butterworth_low_pass_is_3_db_down_at_its_corner() {
        let sos = butter_lowpass(4, 1000.0, 48000.0);
        assert_eq!(sos.len(), 2);
        assert!((response(&sos, 1000.0, 48000.0) - 0.5f64.sqrt()).abs() < 1e-9);
        assert!((response(&sos, 10.0, 48000.0) - 1.0).abs() < 1e-9);
        assert!(response(&sos, 8000.0, 48000.0) < 1e-3);
    }

    #[test]
    fn the_sections_are_scipy_s() {
        // scipy.signal.butter(..., output="sos") in scipy 1.17.1, read 2026-12-30.
        let low = [
            [1.555172178089176e-05, 3.110344356178352e-05, 1.555172178089176e-05, 1.0, -1.7695043485128368, 0.7847733317825629],
            [1.0, 2.0, 1.0, 1.0, -1.8885559538890464, 0.9048522287685677],
        ];
        let band = [
            [7.237985021150833e-06, 1.4475970042301665e-05, 7.237985021150833e-06, 1.0, -1.8287683309496912, 0.8379479301050993],
            [1.0, 2.0, 1.0, 1.0, -1.9148022759708314, 0.9276587627554913],
            [1.0, -2.0, 1.0, 1.0, -1.9782807138032974, 0.9784314095281602],
            [1.0, -2.0, 1.0, 1.0, -1.9929607493940205, 0.9930743396748591],
        ];
        for (got, want) in [(butter_lowpass(4, 1000.0, 48000.0), &low[..]), (butter_bandpass(4, 80.0, 900.0, 48000.0), &band[..])] {
            assert_eq!(got.len(), want.len());
            for (section, wanted) in got.iter().zip(want) {
                for (value, wanted) in section.iter().zip(wanted) {
                    assert!((value - wanted).abs() <= 1e-12 * wanted.abs(), "{value} against {wanted}");
                }
            }
        }
    }

    #[test]
    fn a_sum_follows_numpy_s_order() {
        // 300 numbers of mixed size and sign, each made by operations that round one way only.
        let values: Vec<f64> = (0..300)
            .map(|i| (1.0 / (1.0 + i as f64)) * if i % 2 == 0 { 1.0 } else { -1.0 } * 2f64.powi(i % 11))
            .collect();
        // numpy.sum of the same numbers in numpy 2.5.5, read 2026-12-30: all 300, then the first
        // 100. A running sum of the 300 ends one unit lower, at 43.07102954499783.
        assert_eq!(sum(&values), 43.071029544997835);
        assert_eq!(sum(&values[..100]), 45.19252441823705);
        assert_eq!(values.iter().sum::<f64>(), 43.07102954499783);
        assert_eq!(sum(&values[..5]), values[..5].iter().sum::<f64>());
        let mut scratch = Vec::new();
        assert_eq!(sum_of_products(&[1.0, 2.0], &[3.0, 4.0], &mut scratch), 11.0);
    }

    #[test]
    fn a_butterworth_band_pass_is_3_db_down_at_both_edges() {
        let sos = butter_bandpass(4, 80.0, 900.0, 48000.0);
        assert_eq!(sos.len(), 4);
        for edge in [80.0, 900.0] {
            assert!((response(&sos, edge, 48000.0) - 0.5f64.sqrt()).abs() < 1e-8, "{edge}");
        }
        assert!((response(&sos, 300.0, 48000.0) - 1.0).abs() < 1e-3);
        assert!(response(&sos, 5.0, 48000.0) < 1e-3 && response(&sos, 9000.0, 48000.0) < 1e-3);
    }

    #[test]
    fn the_zero_phase_filter_passes_a_tone_in_its_band_without_delay() {
        let sr = 48000.0;
        let x: Vec<f64> = (0..24000).map(|n| (2.0 * PI * 300.0 * n as f64 / sr).sin()).collect();
        let sos = butter_bandpass(4, 80.0, 900.0, sr);
        let y = sosfiltfilt(&sos, &x);
        assert_eq!(y.len(), x.len());
        // Far from the ends the tone comes back in step with itself, scaled by the gain of the two
        // passes. The slowest pole of this filter dies away in about 290 samples, so 8000 samples
        // from an end nothing of the start is left.
        let gain = response(&sos, 300.0, sr).powi(2);
        for n in 8000..16000 {
            assert!((y[n] - gain * x[n]).abs() < 1e-9, "sample {n}: {} against {}", y[n], gain * x[n]);
        }
        let stopped = sosfiltfilt(&butter_lowpass(4, 1000.0, sr), &(0..4800).map(|n| (2.0 * PI * 9000.0 * n as f64 / sr).sin()).collect::<Vec<_>>());
        assert!(stopped[1000..3800].iter().all(|sample| sample.abs() < 1e-5));
    }

    #[test]
    fn the_resampler_keeps_a_slow_tone_and_gives_scipy_s_length() {
        let x: Vec<f64> = (0..4801).map(|n| (2.0 * PI * 200.0 * n as f64 / 48000.0).sin()).collect();
        let quarter = resample_poly(&x, 1, 4);
        assert_eq!(quarter.len(), 1201);
        for (n, sample) in quarter.iter().enumerate().take(1100).skip(100) {
            let want = (2.0 * PI * 200.0 * n as f64 / 12000.0).sin();
            assert!((sample - want).abs() < 2e-3, "sample {n}: {sample} against {want}");
        }
        let eleventh = resample_poly(&x, 11000, 48000);
        assert_eq!(eleventh.len(), (4801usize * 11).div_ceil(48));
        for (n, sample) in eleventh.iter().enumerate().take(1000).skip(100) {
            let want = (2.0 * PI * 200.0 * n as f64 / 11000.0).sin();
            assert!((sample - want).abs() < 2e-3, "sample {n}: {sample} against {want}");
        }
        assert_eq!(resample_poly(&x, 3, 3), x);
    }

    #[test]
    fn the_envelope_of_a_tone_is_its_amplitude() {
        let mut spectra = Spectra::new();
        for len in [4800, 4801] {
            let x: Vec<f64> = (0..len).map(|n| 0.7 * (2.0 * PI * 3000.0 * n as f64 / 48000.0).sin()).collect();
            let envelope = spectra.envelope(&x);
            assert_eq!(envelope.len(), len);
            assert!(envelope[200..len - 200].iter().all(|value| (value - 0.7).abs() < 2e-3), "length {len}");
        }
    }

    #[test]
    fn a_spectrum_reads_a_tone_in_its_bin() {
        let mut spectra = Spectra::new();
        let nfft = 2048;
        let segment: Vec<f64> = (0..512).map(|n| (2.0 * PI * 64.0 * n as f64 / nfft as f64).cos()).collect();
        let taper = vec![1.0; 512];
        let (mut magnitudes, mut powers) = (Vec::new(), Vec::new());
        spectra.magnitudes(&segment, &taper, nfft, &mut magnitudes);
        spectra.powers(&segment, &taper, nfft, &mut powers);
        assert_eq!(magnitudes.len(), nfft / 2 + 1);
        let loudest = (0..magnitudes.len()).max_by(|&a, &b| magnitudes[a].total_cmp(&magnitudes[b])).unwrap();
        assert_eq!(loudest, 64);
        assert!((magnitudes[64] - 256.0).abs() < 1e-9);
        assert!((powers[64] - 65536.0).abs() < 1e-6);
    }

    #[test]
    fn windows_and_small_helpers_follow_numpy() {
        assert_eq!(hanning(5), vec![0.0, 0.5, 1.0, 0.5, 0.0]);
        let hamming = hamming_periodic(4);
        for (got, want) in hamming.iter().zip([0.08, 0.54, 1.0, 0.54]) {
            assert!((got - want).abs() < 1e-15);
        }
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!([0.1, 0.5, 1.0].map(|share| percentile(&[5.0, 1.0, 4.0, 2.0], share)), [1.3, 3.0, 5.0]);
        assert_eq!(percentile(&[3.0], 0.1), 3.0);
        assert_eq!(round_half_even(0.5), 0.0);
        assert_eq!(round_half_even(1.5), 2.0);
        assert_eq!(round_half_even(2.5), 2.0);
        assert_eq!(round_half_even(-0.5), 0.0);
        assert!((bessel_i0(5.0) - 27.239871823604442).abs() < 1e-12);
    }
}
