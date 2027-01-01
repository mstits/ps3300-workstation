//! Optional evidence for one downward move. The two trailing estimates
//! end at the very same observation as the ordinary pitch tracker.
use ps3300_core::policy::{PitchBatch, SUNG_ONSET_SPREAD};

#[derive(Default)]
pub(super) struct Tracker {
    recent: [Option<f32>; 2],
    last: u64,
}

impl Tracker {
    pub(super) fn check(&mut self, batch: PitchBatch<'_>, end: u64, samples: &[f32]) -> Option<u64> {
        if batch.gap {
            *self = Self::default();
        }
        let newest = batch.points.last()?.step_5ms;
        let mut candidate = None;
        for p in batch.points {
            let step = p.step_5ms;
            if self.last.checked_add(1) != Some(step) {
                self.recent = [None; 2];
            }
            self.last = step;
            let [a, b] = self.recent;
            self.recent = [b, p.midi];
            let (Some(a), Some(b), Some(m)) = (a, b, p.midi) else { continue };
            let key = m.round();
            if batch.gap || newest.saturating_sub(step) > 1 || !(a > b && b > m && m > key)
                || b.round() != key || f64::from(a - m) > SUNG_ONSET_SPREAD
            {
                continue;
            }
            // 48 kHz only. No fallback when the full read lacks history.
            let behind = usize::try_from(end.checked_sub(step.checked_mul(240)?)?).ok()?;
            let stop = samples.len().checked_sub(behind)?;
            let window = &samples[stop.checked_sub(1440)?..stop];
            let (Some((short, strong)), Some((_, long))) = (estimate(&window[480..], m), estimate(window, m))
            else { continue };
            // The short estimate must agree with the ordinary pitch tracker.
            // The longer window only tests whether periodicity is weak.
            if strong >= 0.9 && long < 0.9 && short < key && short.round() == key {
                candidate = Some(step);
            }
        }
        candidate
    }
}

// Normalized square difference on the nearest period, downsampled by
// six to 8 kHz. Bounded by 240 samples. Only complete 20/30 ms suffixes
// reach here. No FFT, allocation, waiting or additional access to the ring.
fn estimate(samples: &[f32], pitch: f32) -> Option<(f32, f64)> {
    let mut storage = [0.; 240];
    let x = storage.get_mut(..samples.len() / 6)?;
    for (v, block) in x.iter_mut().zip(samples.chunks_exact(6)) {
        *v = block.iter().copied().map(f64::from).sum::<f64>() / 6.;
    }
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    for v in x.iter_mut() { *v -= mean; }
    let period = 8000. / 440. * ((69. - f64::from(pitch)) / 12.).exp2();
    let lo = ((period / 1.5).ceil() as usize).max(2);
    let hi = ((period * 1.5).floor() as usize).min(2 * x.len() / 3);
    if lo > hi { return None; }
    let score = |lag: usize| {
        let (mut cross, mut power) = (0., 0.);
        for (&a, &b) in x.iter().zip(&x[lag..]) {
            cross += a * b;
            power += a * a + b * b;
        }
        2. * cross / (power + 1e-18)
    };
    let (mut a, mut b) = (score(1), score(2));
    let mut earlier: f64 = 0.;
    let mut best = None;
    for lag in 2..=hi {
        let c = score(lag + 1);
        if b > a && b >= c && lag < lo {
            earlier = earlier.max(b);
        } else if b > a && b >= c && best.is_none_or(|(_, peak)| b > peak) {
            let refined = lag as f64 + 0.5 * (a - c) / (a - 2. * b + c);
            best = Some((refined, b));
        }
        (a, b) = (b, c);
    }
    let (lag, peak) = best?;
    // A strong earlier peak can put an octave or harmonic at the expected
    // period. Reject it instead of treating a multiple as corroboration.
    if earlier >= 0.9 * peak { return None; }
    Some(((69. + 12. * (8000. / 440. / lag).log2()) as f32, peak))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::policy::PitchPoint;

    fn points() -> [PitchPoint; 3] {
        [(18, 58.43), (19, 58.24), (20, 58.12)].map(|(step_5ms, m)| PitchPoint {
            step_5ms, level_dbfs: -18., midi: Some(m), hf_share: Some(0.01),
        })
    }

    fn wave(midi: f64) -> Vec<f32> {
        let hz = 440. * ((midi - 69.) / 12.).exp2();
        (0..1440).map(|i| {
            let level = if i < 480 { 0.0 } else { 0.8 };
            (level * (i as f64 * std::f64::consts::TAU * hz / 48_000.).sin()) as f32
        }).collect()
    }

    #[test]
    fn pitch_fall_uses_only_the_suffix_ending_at_the_observation() {
        let pts = points();
        let mut samples = wave(57.8);
        let mut tracker = Tracker::default();
        assert_eq!(tracker.check(PitchBatch { points: &pts[..2], gap: false }, 4560, &[]), None);
        samples.extend([f32::NAN; 191]);
        assert_eq!(tracker.check(PitchBatch { points: &pts[2..], gap: false }, 4991, &samples), Some(20));
        assert_eq!(tracker.check(PitchBatch { points: &[], gap: false }, 4991, &samples), None);
    }

    #[test]
    fn pitch_fall_refuses_a_gap_reversal_spread_and_weak_or_unrelated_periods() {
        let check = |pts: &[PitchPoint], gap, samples: &[f32]| {
            Tracker::default().check(PitchBatch { points: pts, gap }, 4800, samples)
        };
        let mut pts = points();
        let window = wave(57.8);
        assert_eq!(check(&pts, false, &window), Some(20));
        assert_eq!(check(&pts, true, &window), None);
        assert_eq!(check(&pts, false, &window[1..]), None);
        assert_eq!(check(&pts, false, &[0.; 1440]), None);
        for midi in [45.8, 57.2, 58.2, 69.8] {
            assert_eq!(check(&pts, false, &wave(midi)), None);
        }
        for pitch in [None, Some(58.2), Some(58.7)] {
            pts[0].midi = pitch;
            assert_eq!(check(&pts, false, &window), None);
        }
    }
}
