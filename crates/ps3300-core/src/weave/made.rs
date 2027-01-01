//! Two made sounds, the same every time: a tap on a glass and a breath. Nothing in them is recorded.
//! The breath that comes with the app is fitted to this one (`examples/one_breath.rs`).

use std::f64::consts::PI;

pub const RATE: f64 = 48_000.0;
/// The silence each starts with, s: the room the fit measures a sound against.
pub const BEFORE_S: f64 = 0.05;
/// One breath in and out, s. It ends as it starts, so that it can go round.
pub const BREATH_S: f64 = 3.0;
/// What is left of it after the lift, s.
pub const PUFF_S: f64 = 0.6;

/// Noise that is the same every time, -1 to 1.
fn hiss() -> impl Iterator<Item = f64> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    std::iter::repeat_with(move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as f64 / u64::MAX as f64 * 2.0 - 1.0
    })
}

/// To a peak of 0.5, after the silence.
fn levelled(x: &[f64]) -> Vec<f32> {
    let peak = x.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let before = std::iter::repeat_n(0.0, (BEFORE_S * RATE) as usize);
    before.chain(x.iter().map(|v| (0.5 * v / peak) as f32)).collect()
}

/// A tap on a glass: three pitches that are no harmonics of one another. They
/// fall by 60 dB in 1.2, 0.72 and 0.39 s.
pub fn glass() -> Vec<f32> {
    tap(&[(560.0, 1.0, 1.2), (1299.0, 0.7, 0.72), (2380.0, 0.45, 0.39)])
}

/// A tap that rings on `tones`: each a pitch, Hz, its share, and the time it falls by 60 dB in, s.
pub fn tap(tones: &[(f64, f64, f64)]) -> Vec<f32> {
    let at = |t: f64| (t / 0.001).min(1.0) * tones.iter().map(|(hz, level, fall_s)| level * 10f64.powf(-3.0 * t / fall_s) * (2.0 * PI * hz * t).sin()).sum::<f64>();
    levelled(&(0..(1.2 * RATE) as usize).map(|i| at(i as f64 / RATE)).collect::<Vec<_>>())
}

/// Where the breath stands `t` seconds in: its level, dB, and its two bands, Hz.
fn breathing(t: f64) -> (f64, [f64; 2]) {
    let round = (t / BREATH_S).rem_euclid(1.0);
    // In for the first 43 of 100, then out: louder, quicker to rise and slower to go.
    let level = match round {
        r if r < 0.43 => -18.0 + 14.0 * (PI * r / 0.43).sin().powi(2),
        r => -18.0 + 18.0 * (PI * ((r - 0.43) / 0.57).powf(0.7)).sin().powi(2),
    };
    // Higher going in than coming out, as the mouth narrows and opens.
    let swing = |octaves: f64, top: f64| (octaves * (2.0 * PI * (round - top)).cos()).exp2();
    (level, [1000.0 * swing(0.45, 0.21), 2500.0 * swing(0.35, 0.25)])
}

/// One breath in and out, [`BREATH_S`], and a puff that dies away in [`PUFF_S`].
pub fn breath() -> Vec<f32> {
    let mut bands = [[0.0f64; 2]; 2];
    let out: Vec<f64> = hiss()
        .take(((BREATH_S + PUFF_S) * RATE) as usize)
        .enumerate()
        .map(|(i, x)| {
            let t = i as f64 / RATE;
            let after = t - BREATH_S;
            // The puff has the shape of the breath going out, and rises in 30 ms.
            let (level, hz) = if after < 0.0 {
                breathing(t)
            } else {
                (-6.0 - 12.0 * (1.0 - (after / 0.03).min(1.0)) - 45.0 * (after / PUFF_S).powf(1.3), breathing(0.7 * BREATH_S).1)
            };
            let mut y = 0.0;
            for (band, (hz, gain)) in bands.iter_mut().zip([(hz[0], 1.0), (hz[1], 0.7)]) {
                // A two-pole resonance of Q 3 with a gain of 1 at its top.
                let w = 2.0 * PI * hz / RATE;
                let r = 1.0 - w / 6.0;
                let [a, b] = *band;
                let now = (1.0 - r) * 2.0 * w.sin() * x + 2.0 * r * w.cos() * a - r * r * b;
                *band = [now, a];
                y += 3.0 * gain * now;
            }
            y * 10f64.powf(level / 20.0)
        })
        .collect();
    levelled(&out)
}
