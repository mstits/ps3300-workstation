//! Curves for a control that moves at up to one value a millisecond: monotone cubic segments
//! (Fritsch and Carlson), cubic Bezier eases and steps, and a solver for the next moment the
//! rounded 7-bit value changes. Section 2.2 and Package 4 of docs/hyper-modulation.md.
//!
//! Every segment runs one way from its first point to its last, so the curve passes through
//! every point and stays between the two points around it, and a segment whose two ends round to
//! one CC holds that CC all the way. The solver rests on that: it looks at points until one
//! rounds to another CC, then bisects that one segment.
//!
//! [`Spline::new`] checks the points and is the only call here that allocates. Evaluation and
//! the solver read the stored segments and return `Copy` values.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codec::unit_to_pos;
use crate::trajectory::MAX_DURATION_MS;

/// Two points closer than this are refused. Half a microsecond, so
/// points written in whole microseconds always pass.
pub const MIN_POINT_SPACING_MS: f64 = 0.0005;

/// How close the solver comes to a crossing: 1 ns, the step of `std::time::Duration`.
const CROSSING_MS: f64 = 1e-6;

/// Halvings when a Bezier ease is read at a time: the curve parameter to one part in 2^48.
const BEZIER_HALVINGS: u32 = 48;

/// How a lane travels from the point before to this one.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum SegmentShape {
    /// A smooth curve through the points that never overshoots them (monotone cubic). Two equal
    /// values in a row hold still between them.
    #[default]
    Smooth,
    /// Hold the previous point's value, then jump to this one at its time.
    Step,
    /// A hand-drawn cubic Bezier ease, as in CSS `cubic-bezier`: 0,0 is the previous point, 1,1 is
    /// this one, and both handles stay inside that square.
    Bezier {
        /// First handle's place in time, 0.0 (previous point) to 1.0 (this point).
        x1: f64,
        /// First handle's place in value, 0.0 (previous point's value) to 1.0 (this point's value).
        y1: f64,
        /// Second handle's place in time, 0.0 (previous point) to 1.0 (this point).
        x2: f64,
        /// Second handle's place in value, 0.0 (previous point's value) to 1.0 (this point's value).
        y2: f64,
    },
}

/// One point of a lane.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LanePoint {
    /// Time from the lane's start in ms, 0 to 60000, fractions allowed. Points go in time order,
    /// each at least 0.0005 ms after the one before. The lane holds its first value before the
    /// first point and its last value after the last.
    pub time_ms: f64,
    /// The control's position, 0.0 (CC 0) to 1.0 (CC 127). A control with a centre has it at CC 64,
    /// 0.5039.
    pub value: f64,
    /// How the lane travels here from the previous point: smooth (default), step or bezier. Not
    /// used on the first point.
    #[serde(default)]
    pub shape: SegmentShape,
}

/// Why a list of points was refused. Points are counted from 1.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SplineError {
    #[error("a lane needs at least one point")]
    NoPoints,
    #[error("point {point}: {field} is not a finite number")]
    NotFinite { point: usize, field: &'static str },
    #[error("point {point}: time_ms {time_ms} is outside 0 to {MAX_DURATION_MS}")]
    TimeOutOfRange { point: usize, time_ms: f64 },
    #[error("point {point}: value {value} is outside 0 to 1")]
    ValueOutOfRange { point: usize, value: f64 },
    #[error("point {point}: Bezier handle {field} is {value}, outside 0 to 1")]
    HandleOutOfRange { point: usize, field: &'static str, value: f64 },
    #[error("point {point} is at {time_ms} ms, before the point ahead of it at {previous_ms} ms; list points in time order")]
    Unsorted { point: usize, time_ms: f64, previous_ms: f64 },
    #[error("point {point} is at {time_ms} ms, less than {MIN_POINT_SPACING_MS} ms after the point ahead of it at {previous_ms} ms; for a jump use one point with shape step")]
    TooClose { point: usize, time_ms: f64, previous_ms: f64 },
}

/// The next moment to send, and what to send if the wake is on time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NextChange {
    /// Time from the lane's start in ms.
    pub at_ms: f64,
    /// The curve's CC at `at_ms`. A late wake sends [`Spline::cc_at`] its own time instead.
    pub cc: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Travel {
    /// The tangents at both ends, each multiplied by the segment's length in ms.
    Cubic { start: f64, end: f64 },
    Step,
    Bezier { x1: f64, y1: f64, x2: f64, y2: f64 },
}

/// A checked lane, ready to evaluate.
#[derive(Debug, Clone, PartialEq)]
pub struct Spline {
    /// `(time_ms, value)`, in time order, never empty.
    knots: Vec<(f64, f64)>,
    /// `travel[k]` joins `knots[k]` to `knots[k + 1]`.
    travel: Vec<Travel>,
}

impl Spline {
    /// Check `points` and work out the tangents. Allocates; build it before the lane starts.
    pub fn new(points: &[LanePoint]) -> Result<Self, SplineError> {
        validate(points)?;
        let knots: Vec<(f64, f64)> = points.iter().map(|p| (p.time_ms, p.value)).collect();
        let tangents = tangents(&knots, points);
        let travel = (1..points.len())
            .map(|k| {
                let length = knots[k].0 - knots[k - 1].0;
                match points[k].shape {
                    SegmentShape::Smooth => Travel::Cubic { start: tangents[k - 1] * length, end: tangents[k] * length },
                    SegmentShape::Step => Travel::Step,
                    SegmentShape::Bezier { x1, y1, x2, y2 } => Travel::Bezier { x1, y1, x2, y2 },
                }
            })
            .collect();
        Ok(Self { knots, travel })
    }

    /// Time of the last point, from which the lane rests on its final value.
    pub fn end_ms(&self) -> f64 {
        self.knots[self.knots.len() - 1].0
    }

    /// The control's position at `time_ms`, 0 to 1. The first value before the first point (and
    /// for a time that is not a number), the last value from the last point on.
    pub fn value_at(&self, time_ms: f64) -> f64 {
        let Some(k) = self.segment_at(time_ms) else {
            return if time_ms >= self.end_ms() { self.knots[self.knots.len() - 1].1 } else { self.knots[0].1 };
        };
        // The curve is inside its two points by construction; this takes off the last bit of
        // rounding in the arithmetic, so the bound holds exactly on what leaves here.
        let (a, b) = (self.knots[k].1, self.knots[k + 1].1);
        self.raw(k, time_ms).clamp(a.min(b), a.max(b))
    }

    /// The CC at `time_ms`, 0 to 127.
    pub fn cc_at(&self, time_ms: f64) -> u8 {
        round7(self.value_at(time_ms))
    }

    /// The first moment after `after_ms` when the CC is no longer the one the curve has at
    /// `after_ms`, and at least `min_gap_ms` later. For a lane that sent its value at `after_ms`.
    /// `None` when the value never changes again.
    pub fn next_change(&self, after_ms: f64, min_gap_ms: f64) -> Option<NextChange> {
        self.next_change_from(self.cc_at(after_ms), after_ms, min_gap_ms)
    }

    /// The first moment at or after `sent_ms + min_gap_ms` when the curve's CC differs from `held`,
    /// the value last sent. A crossing sooner than the gap waits for it and takes the curve's value
    /// there; one that has come back to `held` by then needs no message and is passed over.
    ///
    /// The moment is at most 1 ns after the crossing and never before it. Round a wake up, not
    /// down: just before the crossing the CC is still `held`.
    pub fn next_change_from(&self, held: u8, sent_ms: f64, min_gap_ms: f64) -> Option<NextChange> {
        // `max` gives 0 for a gap that is negative or not a number.
        let from = sent_ms + min_gap_ms.max(0.0);
        let at = |at_ms: f64| NextChange { at_ms, cc: self.cc_at(at_ms) };
        if self.cc_at(from) != held {
            return Some(at(from));
        }
        if from >= self.end_ms() {
            return None;
        }
        let first = self.segment_at(from).unwrap_or(0);
        for k in first..self.travel.len() {
            let ((start, _), (end, value)) = (self.knots[k], self.knots[k + 1]);
            // Each segment runs one way, so one that ends on `held` never left it.
            if round7(value) == held {
                continue;
            }
            // `lo` always reads `held` and `hi` never does. On a step `hi` stays on the jump.
            let (mut lo, mut hi) = (from.max(start), end);
            while hi - lo > CROSSING_MS {
                let mid = lo + (hi - lo) / 2.0;
                if self.cc_at(mid) == held {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Some(at(hi));
        }
        None
    }

    /// The segment `time_ms` falls in. A point's own time belongs to the segment it starts. `None`
    /// before the first point, from the last point on, and for a time that is not a number.
    fn segment_at(&self, time_ms: f64) -> Option<usize> {
        if time_ms >= self.knots[0].0 && time_ms < self.end_ms() {
            Some(self.knots.partition_point(|k| k.0 <= time_ms) - 1)
        } else {
            None
        }
    }

    /// Segment `k` at `time_ms`, before the clamp in [`Self::value_at`].
    fn raw(&self, k: usize, time_ms: f64) -> f64 {
        let ((t0, y0), (t1, y1)) = (self.knots[k], self.knots[k + 1]);
        let u = (time_ms - t0) / (t1 - t0);
        let rise = y1 - y0;
        match self.travel[k] {
            // The cubic Hermite form in powers of u.
            Travel::Cubic { start, end } => {
                y0 + u * (start + u * ((3.0 * rise - 2.0 * start - end) + u * (start + end - 2.0 * rise)))
            }
            Travel::Step => y0,
            // Halving stops a hair past the start, which would miss the point by its last digits.
            Travel::Bezier { .. } if u <= 0.0 => y0,
            Travel::Bezier { x1, y1, x2, y2 } => {
                // x runs one way in the curve parameter for handles inside the square, so halving
                // finds the parameter at this time.
                let (mut lo, mut hi) = (0.0, 1.0);
                for _ in 0..BEZIER_HALVINGS {
                    let mid = (lo + hi) / 2.0;
                    if bezier(x1, x2, mid) < u {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                y0 + rise * bezier(y1, y2, hi)
            }
        }
    }
}

/// The 7-bit value a position sends, rounded as `codec::unit_to_cc` rounds.
fn round7(value: f64) -> u8 {
    unit_to_pos(value).round() as u8
}

/// One axis of a cubic Bezier from 0 to 1 with handles `a` and `b`, at curve parameter `s`.
fn bezier(a: f64, b: f64, s: f64) -> f64 {
    let r = 1.0 - s;
    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
}

fn validate(points: &[LanePoint]) -> Result<(), SplineError> {
    if points.is_empty() {
        return Err(SplineError::NoPoints);
    }
    let mut previous: Option<f64> = None;
    for (i, p) in points.iter().enumerate() {
        let point = i + 1;
        for (field, x) in [("time_ms", p.time_ms), ("value", p.value)] {
            if !x.is_finite() {
                return Err(SplineError::NotFinite { point, field });
            }
        }
        if !(0.0..=MAX_DURATION_MS as f64).contains(&p.time_ms) {
            return Err(SplineError::TimeOutOfRange { point, time_ms: p.time_ms });
        }
        if !(0.0..=1.0).contains(&p.value) {
            return Err(SplineError::ValueOutOfRange { point, value: p.value });
        }
        if let SegmentShape::Bezier { x1, y1, x2, y2 } = p.shape {
            for (field, value) in [("x1", x1), ("y1", y1), ("x2", x2), ("y2", y2)] {
                if !value.is_finite() {
                    return Err(SplineError::NotFinite { point, field });
                }
                if !(0.0..=1.0).contains(&value) {
                    return Err(SplineError::HandleOutOfRange { point, field, value });
                }
            }
        }
        if let Some(previous_ms) = previous {
            if p.time_ms < previous_ms {
                return Err(SplineError::Unsorted { point, time_ms: p.time_ms, previous_ms });
            }
            if p.time_ms - previous_ms < MIN_POINT_SPACING_MS {
                return Err(SplineError::TooClose { point, time_ms: p.time_ms, previous_ms });
            }
        }
        previous = Some(p.time_ms);
    }
    Ok(())
}

/// The slope at each point, per ms, by Fritsch and Carlson's rule. A point with a smooth segment
/// on one side only takes that segment's own slope, as the ends of a lane do; a point with none
/// is left at 0 and not read.
fn tangents(knots: &[(f64, f64)], points: &[LanePoint]) -> Vec<f64> {
    // The slope of the smooth segment that ends at point `k`, if there is one.
    let secant = |k: usize| {
        let smooth = k >= 1 && k < knots.len() && points[k].shape == SegmentShape::Smooth;
        smooth.then(|| (knots[k].1 - knots[k - 1].1) / (knots[k].0 - knots[k - 1].0))
    };
    let mut slopes: Vec<f64> = (0..knots.len())
        .map(|k| match (secant(k), secant(k + 1)) {
            // A turn, or a flat on either side: level here, or the curve would pass the point.
            (Some(before), Some(after)) if before * after <= 0.0 => 0.0,
            (Some(before), Some(after)) => (before + after) / 2.0,
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => 0.0,
        })
        .collect();
    for k in 1..knots.len() {
        let Some(d) = secant(k).filter(|d| *d != 0.0) else { continue };
        // Inside this circle the segment cannot turn back. Shrinking a slope here only moves the
        // neighbouring segment further inside its own. Nothing is divided by `d`: a tiny rise
        // beside a steep one would overflow.
        let limit = 3.0 * d.abs();
        let size = slopes[k - 1].hypot(slopes[k]);
        if size > limit {
            slopes[k - 1] *= limit / size;
            slopes[k] *= limit / size;
        }
    }
    slopes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::character::splitmix64;

    fn smooth(time_ms: f64, value: f64) -> LanePoint {
        LanePoint { time_ms, value, shape: SegmentShape::Smooth }
    }

    fn step(time_ms: f64, value: f64) -> LanePoint {
        LanePoint { time_ms, value, shape: SegmentShape::Step }
    }

    fn refusal(points: &[LanePoint]) -> String {
        Spline::new(points).expect_err("these points should be refused").to_string()
    }

    /// 0 up to 1.
    fn unit(rng: &mut u64) -> f64 {
        (splitmix64(rng) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// 2 to 8 points on whole microseconds: gaps of 1 to 5 us, up to 0.3 ms or up to 3 ms; flats,
    /// small moves, ends of travel and free values; every shape, smooth half the time.
    fn random_points(rng: &mut u64) -> Vec<LanePoint> {
        let count = 2 + splitmix64(rng) % 7;
        let mut us = splitmix64(rng) % 500;
        let mut value = unit(rng);
        (0..count)
            .map(|_| {
                let longest = [5, 300, 3000][(splitmix64(rng) % 3) as usize];
                us += 1 + splitmix64(rng) % longest;
                value = match splitmix64(rng) % 6 {
                    0 => value,
                    1 => (value + (unit(rng) - 0.5) * 0.02).clamp(0.0, 1.0),
                    2 => (splitmix64(rng) % 2) as f64,
                    _ => unit(rng),
                };
                let shape = match splitmix64(rng) % 6 {
                    0 => SegmentShape::Step,
                    1 => SegmentShape::Bezier { x1: unit(rng), y1: unit(rng), x2: unit(rng), y2: unit(rng) },
                    // Handles in the corners: the steepest eases there are.
                    2 => {
                        let mut corner = || (splitmix64(rng) % 2) as f64;
                        SegmentShape::Bezier { x1: corner(), y1: corner(), x2: corner(), y2: corner() }
                    }
                    _ => SegmentShape::Smooth,
                };
                LanePoint { time_ms: us as f64 / 1000.0, value, shape }
            })
            .collect()
    }

    /// Read before the clamp in `value_at`, which would hide an overshoot.
    #[test]
    fn two_thousand_random_curves_stay_between_neighbours_and_run_one_way() {
        let mut rng = 0x5350_4c49;
        for set in 0..2000 {
            let points = random_points(&mut rng);
            let spline = Spline::new(&points).unwrap();
            for k in 0..points.len() - 1 {
                let (a, b) = (points[k], points[k + 1]);
                let (low, high) = (a.value.min(b.value), a.value.max(b.value));
                let mut last = a.value;
                for i in 0..240 {
                    // 200 even steps, then halvings of what is left, down to a hair before the end.
                    let u = if i < 200 { f64::from(i) / 200.0 } else { 1.0 - 0.5f64.powi(i - 192) };
                    let t = a.time_ms + (b.time_ms - a.time_ms) * u;
                    let raw = spline.raw(k, t);
                    assert!(
                        raw >= low - 1e-12 && raw <= high + 1e-12,
                        "set {set}, segment {k}, {t} ms: {raw} is outside {low} to {high}"
                    );
                    let back = if b.value >= a.value { last - raw } else { raw - last };
                    assert!(back <= 1e-12, "set {set}, segment {k}, {t} ms: turned back by {back}");
                    last = raw;
                    let out = spline.value_at(t);
                    assert!(out >= low && out <= high, "set {set}, segment {k}, {t} ms: sent {out}");
                }
            }
        }
    }

    #[test]
    fn every_point_is_hit_from_both_sides() {
        let mut rng = 0x4849_5453;
        for set in 0..2000 {
            let points = random_points(&mut rng);
            let spline = Spline::new(&points).unwrap();
            for (k, p) in points.iter().enumerate() {
                assert_eq!(spline.value_at(p.time_ms), p.value, "set {set}, point {}", k + 1);
                if k > 0 && p.shape != SegmentShape::Step {
                    // An ease that arrives straight up has all but no time left for its last bit, so
                    // it can stop short: with time handles at 1 and value handles at 0, by about
                    // 3 times the cube root of an f64's rounding, 2e-5. A CC step is 0.0079.
                    let arrival = spline.raw(k - 1, p.time_ms);
                    let near = if p.shape == SegmentShape::Smooth { 1e-12 } else { 1e-4 };
                    assert!((arrival - p.value).abs() < near, "set {set}: arrives at {arrival}, point {} is {}", k + 1, p.value);
                }
            }
            assert_eq!(spline.value_at(-1.0), points[0].value);
            assert_eq!(spline.value_at(f64::NAN), points[0].value);
            assert_eq!(spline.value_at(f64::INFINITY), points[points.len() - 1].value);
        }
    }

    /// Worked by hand. Secants 0.1 and 0.9, so slopes 0.1, 0.5, 0.9 before the limit. The first
    /// segment has alpha 1 and beta 5, scaled by 3/sqrt(26) to slopes 0.0588348 and 0.2941742. A
    /// Hermite segment of length 1 has its middle at the mean of its ends plus an eighth of the
    /// difference of its slopes.
    #[test]
    fn smooth_segments_match_a_worked_example() {
        let s = Spline::new(&[smooth(0.0, 0.0), smooth(1.0, 0.1), smooth(2.0, 1.0)]).unwrap();
        assert!((s.value_at(0.5) - 0.020_582_6).abs() < 1e-6, "{}", s.value_at(0.5));
        assert!((s.value_at(1.5) - 0.474_271_8).abs() < 1e-6, "{}", s.value_at(1.5));
    }

    /// Worked by hand at curve parameter 1/2, where an axis reads 3/8 of its handles' sum plus 1/8:
    /// time 0.3125, value 0.5375. From 0.2 to 0.6 over 10 ms that is 0.415 at 3.125 ms.
    #[test]
    fn a_bezier_ease_matches_a_worked_example() {
        let shape = SegmentShape::Bezier { x1: 0.25, y1: 0.1, x2: 0.25, y2: 1.0 };
        let s = Spline::new(&[smooth(0.0, 0.2), LanePoint { time_ms: 10.0, value: 0.6, shape }]).unwrap();
        assert!((s.value_at(3.125) - 0.415).abs() < 1e-12, "{}", s.value_at(3.125));
    }

    #[test]
    fn a_step_holds_then_jumps_and_equal_values_hold_still() {
        let s = Spline::new(&[smooth(0.0, 0.0), smooth(5.0, 0.0), step(10.0, 1.0), smooth(12.0, 1.0)]).unwrap();
        for t in [0.0, 2.5, 5.0, 9.999] {
            assert_eq!(s.value_at(t), 0.0, "{t} ms");
        }
        assert_eq!(s.next_change(0.0, 0.0), Some(NextChange { at_ms: 10.0, cc: 127 }));
        assert_eq!(s.next_change(10.0, 0.0), None);
        assert_eq!(Spline::new(&[smooth(3.0, 0.4)]).unwrap().next_change(0.0, 1.0), None, "one point is a hold");
    }

    /// Walks every change of each curve and checks each against reading the curve every
    /// microsecond. Points sit on whole microseconds and segments run one way, so the scan cannot
    /// miss a change between two readings.
    #[test]
    fn the_solver_agrees_with_a_microsecond_scan() {
        let mut rng = 0x5343_414e;
        let mut changes = [0, 0];
        for set in 0..250 {
            let points = random_points(&mut rng);
            let spline = Spline::new(&points).unwrap();
            let last_us = (spline.end_ms() * 1000.0).round() as u64;
            let scan: Vec<u8> = (0..=last_us).map(|us| spline.cc_at(us as f64 / 1000.0)).collect();
            for (which, gap_us) in [0, 1000].into_iter().enumerate() {
                let mut after = 0;
                loop {
                    let held = scan[after];
                    let scanned = (after + gap_us..scan.len()).find(|&us| scan[us] != held);
                    let from = after + gap_us;
                    let solved = spline.next_change(after as f64 / 1000.0, gap_us as f64 / 1000.0);
                    let Some(us) = scanned else {
                        // The gap can end past the last point, off the end of the scan.
                        if from >= scan.len() && scan[scan.len() - 1] != held {
                            let solved = solved.expect("the final value is still owed");
                            assert!((solved.at_ms - from as f64 / 1000.0).abs() < 1e-9 && solved.cc == scan[scan.len() - 1]);
                        } else {
                            assert_eq!(solved, None, "set {set}, gap {gap_us} us, after {after} us");
                        }
                        break;
                    };
                    let what = format!("set {set}, gap {gap_us} us, after {after} us: scan {us} us, solver {solved:?}");
                    let solved = solved.unwrap_or_else(|| panic!("{what}"));
                    let at_us = solved.at_ms * 1000.0;
                    // The change lies after the scan's reading before it and by the one that saw it.
                    assert!(at_us > us as f64 - 1.0 - 1e-6 && at_us <= us as f64 + 0.002, "{what}");
                    assert_ne!(solved.cc, held, "{what}");
                    assert_eq!(solved.cc, spline.cc_at(solved.at_ms), "{what}");
                    changes[which] += 1;
                    after = us;
                }
            }
        }
        assert!(changes[0] > 10_000 && changes[1] > 250, "too few changes to prove anything: {changes:?}");
    }

    /// 0 to CC 100 in 10 ms is ten steps a ms, the first at 0.05 ms.
    #[test]
    fn a_crossing_inside_the_gap_waits_and_takes_the_value_there() {
        let s = Spline::new(&[smooth(0.0, 0.0), smooth(10.0, 100.0 / 127.0)]).unwrap();
        let free = s.next_change(0.0, 0.0).unwrap();
        assert!((free.at_ms - 0.05).abs() < 2e-6 && free.cc == 1, "{free:?}");
        assert_eq!(s.next_change(0.02, 1.0), Some(NextChange { at_ms: 1.02, cc: 10 }));
        // The last value still goes out when the gap ends after the curve does.
        assert_eq!(s.next_change(9.5, 1.0), Some(NextChange { at_ms: 10.5, cc: 100 }));
    }

    #[test]
    fn a_move_that_is_back_when_the_gap_ends_is_not_sent() {
        let s = Spline::new(&[smooth(0.0, 0.0), step(0.2, 1.0), step(0.6, 0.0), step(5.0, 0.5)]).unwrap();
        assert_eq!(s.next_change(0.0, 0.0), Some(NextChange { at_ms: 0.2, cc: 127 }));
        assert_eq!(s.next_change(0.0, 1.0), Some(NextChange { at_ms: 5.0, cc: 64 }));
    }

    /// What was sent is what counts, not what the curve read then.
    #[test]
    fn a_value_never_sent_is_still_owed() {
        let s = Spline::new(&[smooth(0.0, 0.5), smooth(10.0, 0.5)]).unwrap();
        assert_eq!(s.next_change_from(20, 3.0, 1.0), Some(NextChange { at_ms: 4.0, cc: 64 }));
        assert_eq!(s.next_change_from(20, 30.0, 1.0), Some(NextChange { at_ms: 31.0, cc: 64 }));
        assert_eq!(s.next_change_from(64, 3.0, 1.0), None);
    }

    /// One CC step a ms. The wake planned for 11.1 ms runs at 14.1 ms, three steps on.
    #[test]
    fn a_wake_three_ms_late_gets_the_value_for_that_moment() {
        let s = Spline::new(&[smooth(0.0, 0.0), smooth(100.0, 100.0 / 127.0)]).unwrap();
        let planned = s.next_change(10.1, 1.0).unwrap();
        assert!((planned.at_ms - 11.1).abs() < 1e-9 && planned.cc == 11, "{planned:?}");
        let now = planned.at_ms + 3.0;
        assert_eq!(s.cc_at(now), 14);
        // The lane goes on from what it sent, with no catching up on 12 and 13.
        let next = s.next_change_from(14, now, 1.0).unwrap();
        assert!((next.at_ms - 15.1).abs() < 1e-9 && next.cc == 15, "{next:?}");
    }

    /// A rise too small for its slope to divide by, beside a steep one. With the limit worked out as
    /// ratios to the rise, the first case read NaN at its first ms.
    #[test]
    fn a_tiny_rise_beside_a_steep_one_stays_a_number() {
        for (first, tiny) in [(1.0, 1e-309), (1000.0, 1e-307), (1.0, 5e-324)] {
            let up = [smooth(0.0, 0.0), smooth(first, tiny), smooth(first + 1.0, 1.0)];
            let down = [smooth(0.0, 1.0), smooth(1.0, tiny), smooth(1.0 + first, 0.0)];
            for points in [up, down] {
                let s = Spline::new(&points).unwrap();
                for k in 0..2 {
                    let (a, b) = (points[k], points[k + 1]);
                    for i in 0..100 {
                        let t = a.time_ms + (b.time_ms - a.time_ms) * f64::from(i) / 100.0;
                        // Read before the clamp and the rounding, which turns NaN into CC 0.
                        let raw = s.raw(k, t);
                        let (low, high) = (a.value.min(b.value), a.value.max(b.value));
                        assert!(raw >= low - 1e-12 && raw <= high + 1e-12, "{first} ms, rise {tiny:e}: {raw} at {t} ms");
                    }
                }
            }
            assert_eq!(Spline::new(&up).unwrap().next_change(0.0, 0.0).map(|c| c.cc), Some(1), "the ramp is not one jump");
        }
    }

    /// With the guard off, a gap of -5 answers for a moment before the last send.
    #[test]
    fn a_gap_that_is_negative_or_not_a_number_counts_as_none() {
        let s = Spline::new(&[smooth(0.0, 0.0), smooth(10.0, 100.0 / 127.0)]).unwrap();
        let none = s.next_change_from(s.cc_at(6.0), 6.0, 0.0);
        assert!(none.is_some());
        for gap in [-5.0, f64::NAN] {
            assert_eq!(s.next_change_from(s.cc_at(6.0), 6.0, gap), none, "gap {gap}");
        }
    }

    #[test]
    fn bad_points_are_refused_in_plain_words() {
        let bezier = |x1, y1, x2, y2| LanePoint { time_ms: 1.0, value: 1.0, shape: SegmentShape::Bezier { x1, y1, x2, y2 } };
        let start = smooth(0.0, 0.0);
        for (points, says) in [
            (vec![], "a lane needs at least one point"),
            (
                vec![smooth(50.0, 0.0), smooth(40.0, 1.0)],
                "point 2 is at 40 ms, before the point ahead of it at 50 ms; list points in time order",
            ),
            (
                vec![start, smooth(7.0, 0.0), smooth(7.0, 1.0)],
                "point 3 is at 7 ms, less than 0.0005 ms after the point ahead of it at 7 ms; for a jump use one point with shape step",
            ),
            (
                vec![smooth(1.0, 0.0), smooth(1.0004, 1.0)],
                "point 2 is at 1.0004 ms, less than 0.0005 ms after the point ahead of it at 1 ms; for a jump use one point with shape step",
            ),
            (
                vec![smooth(1.0004, 0.0), smooth(1.0, 1.0)],
                "point 2 is at 1 ms, before the point ahead of it at 1.0004 ms; list points in time order",
            ),
            (vec![smooth(f64::NAN, 0.0)], "point 1: time_ms is not a finite number"),
            (vec![start, smooth(1.0, f64::INFINITY)], "point 2: value is not a finite number"),
            (vec![smooth(-1.0, 0.0)], "point 1: time_ms -1 is outside 0 to 60000"),
            (vec![smooth(60_000.5, 0.0)], "point 1: time_ms 60000.5 is outside 0 to 60000"),
            (vec![smooth(0.0, 1.01)], "point 1: value 1.01 is outside 0 to 1"),
            (vec![smooth(0.0, -0.01)], "point 1: value -0.01 is outside 0 to 1"),
            (vec![start, bezier(0.0, 1.5, 1.0, 1.0)], "point 2: Bezier handle y1 is 1.5, outside 0 to 1"),
            (vec![start, bezier(0.0, 0.0, -0.1, 1.0)], "point 2: Bezier handle x2 is -0.1, outside 0 to 1"),
            (vec![start, bezier(f64::NAN, 0.0, 1.0, 1.0)], "point 2: x1 is not a finite number"),
        ] {
            assert_eq!(refusal(&points), says);
        }
        // One microsecond apart is two points; the ends of every range pass.
        assert!(Spline::new(&[smooth(0.002, 0.0), smooth(0.003, 1.0), smooth(60_000.0, 0.0)]).is_ok());
    }

    #[test]
    fn points_read_from_json_and_every_field_is_described() {
        let text = r#"[{"time_ms":0,"value":0.5},{"time_ms":2.5,"value":1,"shape":"step"},
            {"time_ms":9,"value":0,"shape":{"bezier":{"x1":0.4,"y1":0,"x2":0.6,"y2":1}}}]"#;
        let points: Vec<LanePoint> = serde_json::from_str(text).unwrap();
        assert_eq!(points[0], smooth(0.0, 0.5));
        assert_eq!(points[1], step(2.5, 1.0));
        assert_eq!(points[2].shape, SegmentShape::Bezier { x1: 0.4, y1: 0.0, x2: 0.6, y2: 1.0 });
        let again: Vec<LanePoint> = serde_json::from_str(&serde_json::to_string(&points).unwrap()).unwrap();
        assert_eq!(again, points);
        for bad in [
            r#"{"time_ms":0,"value":0,"easing":"linear"}"#,
            r#"{"time_ms":0,"value":0,"shape":{"bezier":{"x1":0,"y1":0,"x2":1,"y2":1,"x3":1}}}"#,
        ] {
            assert!(serde_json::from_str::<LanePoint>(bad).is_err(), "accepted {bad}");
        }

        /// Counts the properties in a schema and fails on one with no description.
        fn described(schema: &serde_json::Value, seen: &mut Vec<String>) {
            if let Some(fields) = schema.get("properties").and_then(|p| p.as_object()) {
                for (name, field) in fields {
                    // The `bezier` tag itself is described on its variant.
                    assert!(name == "bezier" || field.get("description").is_some(), "{name} has no description");
                    seen.push(name.clone());
                }
            }
            match schema {
                serde_json::Value::Object(map) => map.values().for_each(|v| described(v, seen)),
                serde_json::Value::Array(list) => list.iter().for_each(|v| described(v, seen)),
                _ => {}
            }
        }
        let mut seen = Vec::new();
        let schema = serde_json::to_value(schemars::schema_for!(LanePoint)).unwrap();
        let time = schema["properties"]["time_ms"]["description"].as_str().unwrap();
        assert!(time.contains(&format!("{MIN_POINT_SPACING_MS} ms")), "the spacing is not stated: {time}");
        described(&schema, &mut seen);
        seen.sort();
        assert_eq!(seen, ["bezier", "shape", "time_ms", "value", "x1", "x2", "y1", "y2"]);
    }
}
