//! Frames side by side as the solver asks for them: how far each misses its voice, and what moving
//! a band or a low-pass corner from one frame to the next costs.

use super::frame::{CORNER_OCTAVES, Frame, Powers, Reading};
use super::{Anchor, CONTROLS};
use crate::lsq::blocks::{Model, Normal};

/// The controls whose motion costs something: LEFT's bands, CENTER's bands, the two corners.
const MOVING: [usize; 8] = [0, 1, 2, 3, 4, 5, 8, 9];

/// One number for each of those.
type Each = [f64; 8];

fn each(band: f64, corner: f64) -> Each {
    std::array::from_fn(|j| if j < 6 { band } else { corner })
}

/// Where a frame's moving controls stand, in octaves, and how fast each goes there with its own
/// control.
#[derive(Clone, Copy)]
struct Places {
    at: Each,
    slope: Each,
}

impl Places {
    fn of(powers: &Powers, controls: &[f64]) -> Places {
        let (bands, slopes) = (powers.octaves(controls), powers.octave_slopes(controls));
        Places {
            at: std::array::from_fn(|j| if j < 6 { bands[j] } else { controls[MOVING[j]] * CORNER_OCTAVES }),
            slope: std::array::from_fn(|j| if j < 6 { slopes[j] } else { CORNER_OCTAVES }),
        }
    }
}

/// Frames fitted together, ten unknowns each.
pub(super) struct Chain<'a> {
    powers: &'a Powers,
    frames: &'a [Frame],
    /// Cost of moving a band from each frame to the next, per octave.
    band_cost: &'a [f64],
    /// Cost of moving a corner, per octave.
    corner_cost: f64,
    /// Where a frame ahead of the first stands, and what moving away from it costs. That frame has
    /// been sent, so it is not fitted.
    sent: Option<(Places, Each)>,
    reading: Reading,
}

impl<'a> Chain<'a> {
    pub(super) fn new(
        powers: &'a Powers,
        frames: &'a [Frame],
        band_cost: &'a [f64],
        corner_cost: f64,
        anchor: Option<&Anchor>,
    ) -> Chain<'a> {
        let sent =
            anchor.map(|anchor| (Places::of(powers, &anchor.controls), each(anchor.band_cost, anchor.corner_cost)));
        Chain { powers, frames, band_cost, corner_cost, sent, reading: Reading::new() }
    }
}

impl Model<CONTROLS> for Chain<'_> {
    fn read(&mut self, x: &[f64], out: &mut Normal<CONTROLS>) {
        let mut squares = 0.0;
        let mut before: Option<Places> = None;
        for (i, (frame, controls)) in self.frames.iter().zip(x.chunks_exact(CONTROLS)).enumerate() {
            let first = i * CONTROLS;
            frame.read::<true>(self.powers, controls, &mut self.reading);
            squares += frame.normal(&self.reading, &mut out.gradient[first..][..CONTROLS], &mut out.blocks[i].own);
            let now = Places::of(self.powers, controls);
            if let Some(before) = before {
                let cost = each(self.band_cost[i - 1], self.corner_cost);
                for (j, control) in MOVING.into_iter().enumerate() {
                    let moved = (now.at[j] - before.at[j]) * cost[j];
                    let (on, off) = (now.slope[j] * cost[j], -before.slope[j] * cost[j]);
                    squares += moved * moved;
                    out.gradient[first + control] += on * moved;
                    out.gradient[first - CONTROLS + control] += off * moved;
                    out.blocks[i].own[control][control] += on * on;
                    out.blocks[i - 1].own[control][control] += off * off;
                    out.blocks[i - 1].tie[control] = on * off;
                }
            } else if let Some((sent, cost)) = &self.sent {
                for (j, control) in MOVING.into_iter().enumerate() {
                    let moved = (now.at[j] - sent.at[j]) * cost[j];
                    let on = now.slope[j] * cost[j];
                    squares += moved * moved;
                    out.gradient[first + control] += on * moved;
                    out.blocks[i].own[control][control] += on * on;
                }
            }
            before = Some(now);
        }
        out.cost = 0.5 * squares;
    }
}

#[cfg(test)]
mod tests {
    use super::super::frame::tests::{Dice, anywhere, miss_in_decibels, voice};
    use super::super::{HARMONICS, SCALE, Settings, bounds, partial};
    use super::*;
    use crate::laws::Laws;
    use crate::lsq::blocks::{Limits, Solver};
    use crate::lsq::{Pattern, Problem, least_squares};

    /// What frames side by side leave, written as the reference writes it: every law in dB.
    struct Written<'a> {
        frames: &'a [Frame],
        band_cost: &'a [f64],
        corner_cost: f64,
        anchor: Option<&'a Anchor>,
    }

    impl Written<'_> {
        fn residuals(&self, x: &[f64]) -> Vec<f64> {
            let laws = Laws::measured();
            let octaves = |controls: &[f64]| -> [f64; 8] {
                std::array::from_fn(|j| match j {
                    0..=2 => laws.left_bank.hz(controls[j]).log2(),
                    3..=5 => laws.center_bank.hz(j - 3, controls[j]).log2(),
                    _ => 10f64.powf(controls[j + 2]).log2(),
                })
            };
            let rows: Vec<&[f64]> = x.chunks(CONTROLS).collect();
            let mut out = Vec::new();
            for (frame, controls) in self.frames.iter().zip(&rows) {
                out.extend((0..frame.count()).map(|k| miss_in_decibels(frame, controls, k)));
            }
            let mut tie = |from: &[f64], to: &[f64], band: f64, corner: f64| {
                let (from, to) = (octaves(from), octaves(to));
                out.extend((0..8).map(|j| (to[j] - from[j]) * if j < 6 { band } else { corner }));
            };
            for (pair, &band) in rows.windows(2).zip(self.band_cost) {
                tie(pair[0], pair[1], band, self.corner_cost);
            }
            if let Some(anchor) = self.anchor {
                tie(&anchor.controls, rows[0], anchor.band_cost, anchor.corner_cost);
            }
            out
        }

        /// Which residuals read which unknowns.
        fn pattern(&self) -> Pattern {
            let mut rows = Vec::new();
            for (i, frame) in self.frames.iter().enumerate() {
                let own: Vec<usize> = (i * CONTROLS..(i + 1) * CONTROLS).collect();
                rows.extend(std::iter::repeat_n(own, frame.count()));
            }
            for i in 1..self.frames.len() {
                rows.extend(MOVING.map(|j| vec![(i - 1) * CONTROLS + j, i * CONTROLS + j]));
            }
            Pattern::from_rows(self.frames.len() * CONTROLS, &rows)
        }
    }

    #[test]
    fn the_normal_equations_are_those_of_the_laws_in_decibels() {
        let powers = Powers::new(Laws::measured());
        let mut dice = Dice(11);
        for round in 0..20 {
            let frames: Vec<Frame> = (0..3).map(|i| voice(&mut dice, 140.0 + 9.0 * i as f64, 34)).collect();
            let anchor = Anchor { controls: anywhere(&mut dice), band_cost: 7.0, corner_cost: 3.0 };
            let anchor = (round % 2 == 0).then_some(&anchor);
            let band_cost = [6.0, 9.0];
            let x: Vec<f64> = (0..3).flat_map(|_| anywhere(&mut dice)).collect();
            let mut got = Normal::new(frames.len());
            Chain::new(&powers, &frames, &band_cost, 5.0, anchor).read(&x, &mut got);

            let written = Written { frames: &frames, band_cost: &band_cost, corner_cost: 5.0, anchor };
            let miss = written.residuals(&x);
            let cost = 0.5 * miss.iter().map(|value| value * value).sum::<f64>();
            assert!((got.cost - cost).abs() < 1e-9 * cost, "cost {} against {cost}", got.cost);
            let step = 1e-6;
            let slopes: Vec<Vec<f64>> = (0..x.len())
                .map(|j| {
                    let moved = |by: f64| {
                        let mut x = x.clone();
                        x[j] += by;
                        written.residuals(&x)
                    };
                    moved(step).iter().zip(moved(-step)).map(|(up, down)| (up - down) / (2.0 * step)).collect()
                })
                .collect();
            let product = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
            let size = |a: &[f64]| product(a, a).sqrt();
            for (j, slope) in slopes.iter().enumerate() {
                let want = product(slope, &miss);
                let off = (got.gradient[j] - want).abs();
                assert!(off < 1e-3 * (1e-3 + size(slope) * size(&miss)), "{j}: {} against {want}", got.gradient[j]);
                for (i, other) in slopes.iter().enumerate() {
                    let ((frame, control), (other_frame, other_control)) =
                        ((j / CONTROLS, j % CONTROLS), (i / CONTROLS, i % CONTROLS));
                    let held = if frame == other_frame {
                        got.blocks[frame].own[control][other_control]
                    } else if frame.abs_diff(other_frame) == 1 && control == other_control {
                        got.blocks[frame.min(other_frame)].tie[control]
                    } else {
                        0.0
                    };
                    let want = product(slope, other);
                    let off = (held - want).abs();
                    assert!(off < 1e-3 * (1e-3 + size(slope) * size(other)), "{i}, {j}: {held} against {want}");
                }
            }
        }
    }

    /// Four frames of a voice the two panels can make, and the controls that make it.
    fn made_by_the_panels() -> (Vec<Frame>, Vec<f64>) {
        let laws = Laws::measured();
        let controls: Vec<[f64; CONTROLS]> = (0..4)
            .map(|i| {
                let on = i as f64;
                [0.36 + 0.01 * on, 0.45, 0.62, 0.42 - 0.01 * on, 0.55, 0.7, 4.0, 2.0 + on, 3.5, 3.0 + 0.02 * on]
            })
            .collect();
        let frames = controls
            .iter()
            .enumerate()
            .map(|(i, controls)| {
                let f0 = 180.0 + 4.0 * i as f64;
                let levels: Vec<f64> = (0..HARMONICS)
                    .map(|k| {
                        let (center, left) = partial(laws, controls, (k + 1) as f64 * f0, k + 1);
                        10.0 * (10f64.powf(center / 10.0) + 10f64.powf(left / 10.0)).log10()
                    })
                    .collect();
                Frame::new(laws, &levels, f0, 28, 50.0)
            })
            .collect();
        (frames, controls.concat())
    }

    #[test]
    fn both_solvers_end_on_one_fit() {
        let laws = Laws::measured();
        let powers = Powers::new(laws);
        let (frames, made_by) = made_by_the_panels();
        let band_cost = [0.8, 1.0, 0.6];
        let (mut low, mut high) = (Vec::new(), Vec::new());
        for frame in &frames {
            let (frame_low, frame_high) = bounds(laws, frame.f0, &Settings::default());
            low.extend(frame_low);
            high.extend(frame_high);
        }
        let scale = SCALE.repeat(frames.len());
        let written = Written { frames: &frames, band_cost: &band_cost, corner_cost: 0.5, anchor: None };
        let pattern = written.pattern();
        let mut residuals = |x: &[f64], out: &mut [f64]| out.copy_from_slice(&written.residuals(x));
        let problem = Problem {
            residuals: pattern.rows(),
            lower: &low,
            upper: &high,
            scale: &scale,
            pattern: Some(&pattern),
            max_nfev: 400,
        };
        let limits = Limits { lower: &low, upper: &high, scale: &scale, max_nfev: 400 };
        let mut dice = Dice(5);
        for _ in 0..4 {
            let from: Vec<f64> =
                made_by.iter().zip(&scale).map(|(at, unit)| at + unit * dice.between(-0.3, 0.3)).collect();
            let want = least_squares(&mut residuals, &from, &problem).expect("a start inside its bounds");
            let mut solver = Solver::side_by_side(frames.len());
            let mut chain = Chain::new(&powers, &frames, &band_cost, 0.5, None);
            let found = solver.fit(&mut chain, &from, &limits).expect("the same start");
            assert!((found.cost - want.cost).abs() < 1e-6 * want.cost, "{} against {}", found.cost, want.cost);
            let apart = solver.x().iter().zip(&want.x).zip(&scale).map(|((a, b), unit)| (a - b).abs() / unit);
            let apart = apart.fold(0.0, f64::max);
            assert!(apart < 1e-3, "{apart} of a unit apart");
        }
    }
}
