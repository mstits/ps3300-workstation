//! Bounded nonlinear least squares, solved the way scipy 1.17 solves
//! `least_squares(method="trf")`.
//!
//! The planner's fits were tuned on that solver, and a fit is a search: a solver that takes other
//! steps stops somewhere else. So this follows it step for step: a Jacobian by forward differences
//! with scipy's step sizes, the Coleman and Li scaling for bounds, the reflected step, and its two
//! ways to take a trust-region step.
//!
//! * A dense Jacobian and the exact step by singular values: what scipy does when it is given no
//!   sparsity pattern. See [`Problem::pattern`] `None`.
//! * A sparse Jacobian and a step in the plane of the gradient and an LSMR solution: what scipy
//!   does for `jac_sparsity=..., tr_solver="lsmr"`.
//!
//! `blocks` takes the same steps for a model that knows its own slopes, many times faster. The
//! voiced fit runs on it.
//!
//! Only the bounded path is here. Every fit of the planner has bounds.

pub(crate) mod blocks;
mod linalg;
mod lsmr;
mod trf;

pub(crate) use linalg::{dot_in_lanes, poly_roots};

use std::fmt;

/// Why there is no fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The start, the bounds, the scale and the pattern do not have one length.
    Shape,
    /// A lower bound is not under its upper bound, or a scale is not positive.
    Bounds,
    /// The start lies outside the bounds.
    StartOutOfBounds,
    /// A residual at the start is not a finite number.
    NotFinite,
    /// The caller said not to go on ([`least_squares_while`]).
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Shape => "the start, the bounds, the scale and the pattern differ in length",
            Error::Bounds => "a lower bound is not under its upper bound, or a scale is not positive",
            Error::StartOutOfBounds => "the start lies outside the bounds",
            Error::NotFinite => "a residual at the start is not finite",
            Error::Stopped => "the fit was stopped",
        })
    }
}

impl std::error::Error for Error {}

/// Why a fit stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// It used the residual evaluations it was allowed.
    EvaluationLimit,
    /// The scaled gradient fell under the tolerance.
    Gradient,
    /// The cost stopped falling.
    Cost,
    /// The step became too small to matter.
    StepSize,
    /// The cost stopped falling and the step became too small.
    CostAndStepSize,
}

/// A fit as it ended.
#[derive(Clone, Debug)]
pub struct Fit {
    /// The unknowns.
    pub x: Vec<f64>,
    /// Half the sum of the squared residuals at `x`.
    pub cost: f64,
    /// The residuals at `x`.
    pub residuals: Vec<f64>,
    /// Trial points evaluated, the start included. This is what `max_nfev` limits.
    pub nfev: usize,
    /// Jacobians estimated.
    pub njev: usize,
    /// Every call of the residual function, those for Jacobians included.
    pub calls: usize,
    /// Largest scaled gradient component at `x`.
    pub optimality: f64,
    pub status: Status,
}

/// What a number of fits cost together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Solves started.
    pub solves: usize,
    /// Trial points over all of them.
    pub nfev: usize,
    /// Calls of the residual function over all of them, those for Jacobians included.
    pub calls: usize,
}

impl Work {
    pub(crate) fn add(&mut self, fit: &Fit) {
        self.solves += 1;
        self.nfev += fit.nfev;
        self.calls += fit.calls;
    }

    pub(crate) fn merge(&mut self, other: &Work) {
        self.solves += other.solves;
        self.nfev += other.nfev;
        self.calls += other.calls;
    }
}

/// Which residuals depend on which unknowns, and the unknowns that can be moved together when a
/// Jacobian is estimated because no residual depends on two of them.
#[derive(Clone, Debug)]
pub struct Pattern {
    rows: usize,
    cols: usize,
    /// Row `i` holds `col_index[row_start[i]..row_start[i + 1]]`, ascending.
    row_start: Vec<usize>,
    col_index: Vec<usize>,
    /// Column `j` holds rows `row_of[col_start[j]..col_start[j + 1]]`, each with its place in the
    /// row-ordered values.
    col_start: Vec<usize>,
    row_of: Vec<usize>,
    place: Vec<usize>,
    groups: Vec<Vec<usize>>,
}

impl Pattern {
    /// A pattern from the unknowns each residual depends on. Repeats within a row are dropped.
    pub fn from_rows(cols: usize, rows: &[Vec<usize>]) -> Pattern {
        let mut row_start = Vec::with_capacity(rows.len() + 1);
        let mut col_index = Vec::new();
        row_start.push(0);
        for row in rows {
            let mut sorted: Vec<usize> = row.iter().copied().filter(|&j| j < cols).collect();
            sorted.sort_unstable();
            sorted.dedup();
            col_index.extend(sorted);
            row_start.push(col_index.len());
        }
        let mut counts = vec![0usize; cols + 1];
        for &j in &col_index {
            counts[j + 1] += 1;
        }
        for j in 0..cols {
            counts[j + 1] += counts[j];
        }
        let col_start = counts.clone();
        let mut next = counts;
        let mut row_of = vec![0; col_index.len()];
        let mut place = vec![0; col_index.len()];
        let mut i = 0;
        for (at, &j) in col_index.iter().enumerate() {
            while at >= row_start[i + 1] {
                i += 1;
            }
            row_of[next[j]] = i;
            place[next[j]] = at;
            next[j] += 1;
        }
        let mut pattern =
            Pattern { rows: rows.len(), cols, row_start, col_index, col_start, row_of, place, groups: Vec::new() };
        pattern.groups = pattern.group_columns();
        pattern
    }

    /// Greedy grouping: a column joins the first group none of whose columns shares a row with it.
    ///
    /// scipy tries the columns in a shuffled order and so finds other groups. The Jacobian comes
    /// out the same either way, entry for entry, when each residual depends only on the unknowns
    /// its row names.
    fn group_columns(&self) -> Vec<Vec<usize>> {
        let mut group_of = vec![usize::MAX; self.cols];
        let mut groups = Vec::new();
        let mut taken = vec![false; self.rows];
        for first in 0..self.cols {
            if group_of[first] != usize::MAX {
                continue;
            }
            let current = groups.len();
            let mut members = vec![first];
            group_of[first] = current;
            taken.iter_mut().for_each(|row| *row = false);
            for &i in self.rows_of(first) {
                taken[i] = true;
            }
            for (other, group) in group_of.iter_mut().enumerate().skip(first + 1) {
                if *group != usize::MAX || self.rows_of(other).iter().any(|&i| taken[i]) {
                    continue;
                }
                for &i in self.rows_of(other) {
                    taken[i] = true;
                }
                *group = current;
                members.push(other);
            }
            groups.push(members);
        }
        groups
    }

    fn rows_of(&self, col: usize) -> &[usize] {
        &self.row_of[self.col_start[col]..self.col_start[col + 1]]
    }

    /// How many residual evaluations one Jacobian costs.
    pub fn groups(&self) -> usize {
        self.groups.len()
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cols(&self) -> usize {
        self.cols
    }
}

/// What a fit is given besides its residual function and its start.
#[derive(Clone, Copy, Debug)]
pub struct Problem<'a> {
    /// How many residuals the function writes.
    pub residuals: usize,
    pub lower: &'a [f64],
    pub upper: &'a [f64],
    /// A step the solver takes as one unit, per unknown (scipy's `x_scale`).
    pub scale: &'a [f64],
    /// `None`: a dense Jacobian and the exact step. `Some`: a sparse Jacobian and the LSMR step.
    pub pattern: Option<&'a Pattern>,
    /// The most trial points to evaluate, the start included (scipy's `max_nfev`).
    pub max_nfev: usize,
}

/// A Jacobian as the solver holds it.
pub(crate) enum Jacobian<'a> {
    /// Row after row.
    Dense { rows: usize, cols: usize, values: Vec<f64> },
    Sparse { pattern: &'a Pattern, values: Vec<f64> },
}

impl Jacobian<'_> {
    /// `out = J x`
    pub(crate) fn apply(&self, x: &[f64], out: &mut [f64]) {
        match self {
            Jacobian::Dense { rows, cols, values } => {
                for i in 0..*rows {
                    out[i] = values[i * cols..(i + 1) * cols].iter().zip(x).map(|(a, b)| a * b).sum();
                }
            }
            Jacobian::Sparse { pattern, values } => {
                for (out, row) in out.iter_mut().zip(pattern.row_start.windows(2)) {
                    let mut sum = 0.0;
                    for at in row[0]..row[1] {
                        sum += values[at] * x[pattern.col_index[at]];
                    }
                    *out = sum;
                }
            }
        }
    }

    /// `out = J^T y`
    pub(crate) fn apply_transposed(&self, y: &[f64], out: &mut [f64]) {
        out.iter_mut().for_each(|value| *value = 0.0);
        match self {
            Jacobian::Dense { rows, cols, values } => {
                for i in 0..*rows {
                    for j in 0..*cols {
                        out[j] += values[i * cols + j] * y[i];
                    }
                }
            }
            Jacobian::Sparse { pattern, values } => {
                for (y, row) in y.iter().zip(pattern.row_start.windows(2)) {
                    for at in row[0]..row[1] {
                        out[pattern.col_index[at]] += values[at] * y;
                    }
                }
            }
        }
    }
}

/// The steps forward differences take from `x`: the square root of the machine epsilon times the
/// size of each unknown, turned back or shortened where a bound is in the way.
fn difference_steps(x: &[f64], lower: &[f64], upper: &[f64]) -> Vec<f64> {
    let relative = f64::EPSILON.sqrt();
    (0..x.len())
        .map(|i| {
            let sign = if x[i] >= 0.0 { 1.0 } else { -1.0 };
            let mut h = relative * sign * x[i].abs().max(1.0);
            let lower_room = x[i] - lower[i];
            let upper_room = upper[i] - x[i];
            let moved = x[i] + h;
            let violated = moved < lower[i] || moved > upper[i];
            let fitting = h.abs() <= lower_room.max(upper_room);
            if violated && fitting {
                h = -h;
            }
            if !fitting {
                h = if upper_room >= lower_room { upper_room } else { -lower_room };
            }
            h
        })
        .collect()
}

/// The Jacobian at `x`, where the residuals are `f`, by forward differences. Returns it with the
/// number of residual evaluations it took.
pub(crate) fn estimate_jacobian<'a>(
    fun: &mut dyn FnMut(&[f64], &mut [f64]),
    x: &[f64],
    f: &[f64],
    problem: &Problem<'a>,
) -> (Jacobian<'a>, usize) {
    let (m, n) = (f.len(), x.len());
    let h = difference_steps(x, problem.lower, problem.upper);
    let mut moved = x.to_vec();
    let mut f_moved = vec![0.0; m];
    match problem.pattern {
        None => {
            let mut values = vec![0.0; m * n];
            for j in 0..n {
                moved[j] = x[j] + h[j];
                let dx = moved[j] - x[j];
                fun(&moved, &mut f_moved);
                for i in 0..m {
                    values[i * n + j] = (f_moved[i] - f[i]) / dx;
                }
                moved[j] = x[j];
            }
            (Jacobian::Dense { rows: m, cols: n, values }, n)
        }
        Some(pattern) => {
            let mut values = vec![0.0; pattern.col_index.len()];
            for group in &pattern.groups {
                for &j in group {
                    moved[j] = x[j] + h[j];
                }
                fun(&moved, &mut f_moved);
                for &j in group {
                    let dx = moved[j] - x[j];
                    for at in pattern.col_start[j]..pattern.col_start[j + 1] {
                        let i = pattern.row_of[at];
                        values[pattern.place[at]] = (f_moved[i] - f[i]) / dx;
                    }
                    moved[j] = x[j];
                }
            }
            (Jacobian::Sparse { pattern, values }, pattern.groups.len())
        }
    }
}

/// Refuse a start no fit can begin from. The four have one length.
///
/// Written so that a bound, a scale or a start that is not a number is refused too.
fn check(start: &[f64], lower: &[f64], upper: &[f64], scale: &[f64]) -> Result<(), Error> {
    for (((x, low), high), scale) in start.iter().zip(lower).zip(upper).zip(scale) {
        let ordered = low < high;
        let positive = *scale > 0.0 && scale.is_finite();
        if !ordered || !positive {
            return Err(Error::Bounds);
        }
        let inside = x >= low && x <= high;
        if !inside {
            return Err(Error::StartOutOfBounds);
        }
    }
    Ok(())
}

/// Fit the unknowns to make the residuals `fun` writes as small as their squares can sum to,
/// from `start`, within the bounds.
///
/// `fun(x, out)` writes `problem.residuals` values into `out`.
pub fn least_squares(
    fun: &mut dyn FnMut(&[f64], &mut [f64]),
    start: &[f64],
    problem: &Problem<'_>,
) -> Result<Fit, Error> {
    least_squares_while(fun, start, problem, &mut || true)
}

/// [`least_squares`] for as long as `go_on` says yes. It is asked before each round of steps, and a no
/// ends the fit with [`Error::Stopped`].
pub fn least_squares_while(
    fun: &mut dyn FnMut(&[f64], &mut [f64]),
    start: &[f64],
    problem: &Problem<'_>,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<Fit, Error> {
    let n = start.len();
    if problem.lower.len() != n || problem.upper.len() != n || problem.scale.len() != n {
        return Err(Error::Shape);
    }
    if let Some(pattern) = problem.pattern
        && (pattern.cols != n || pattern.rows != problem.residuals)
    {
        return Err(Error::Shape);
    }
    check(start, problem.lower, problem.upper, problem.scale)?;
    trf::solve(fun, start, problem, go_on)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_groups_columns_that_share_no_row() {
        // Two frames of two unknowns, each frame with its own rows, and one row tying unknown 0
        // of both frames together.
        let rows = vec![vec![0, 1], vec![0, 1], vec![2, 3], vec![2, 3], vec![0, 2]];
        let pattern = Pattern::from_rows(4, &rows);
        assert_eq!(pattern.groups, vec![vec![0, 3], vec![1, 2]]);
        assert_eq!(pattern.groups(), 2);
        assert_eq!(pattern.rows_of(0), &[0, 1, 4]);
        assert_eq!(pattern.rows_of(2), &[2, 3, 4]);
    }

    #[test]
    fn sparse_and_dense_jacobians_agree() {
        let rows = vec![vec![0, 1], vec![0, 1], vec![2, 3], vec![2, 3], vec![0, 2]];
        let pattern = Pattern::from_rows(4, &rows);
        let mut fun = |x: &[f64], out: &mut [f64]| {
            out[0] = x[0] * x[1];
            out[1] = x[0] + 3.0 * x[1] * x[1];
            out[2] = x[2].exp() * x[3];
            out[3] = x[2] - x[3];
            out[4] = x[0] - x[2];
        };
        let x = [0.3, -0.2, 0.9, 1.4];
        let (lower, upper, scale) = ([-2.0; 4], [2.0; 4], [1.0; 4]);
        let mut f = [0.0; 5];
        fun(&x, &mut f);
        let dense = Problem { residuals: 5, lower: &lower, upper: &upper, scale: &scale, pattern: None, max_nfev: 1 };
        let sparse = Problem { pattern: Some(&pattern), ..dense };
        let (dense_jacobian, dense_calls) = estimate_jacobian(&mut fun, &x, &f, &dense);
        let (sparse_jacobian, sparse_calls) = estimate_jacobian(&mut fun, &x, &f, &sparse);
        assert_eq!((dense_calls, sparse_calls), (4, 2));
        let probe = [1.0, -2.0, 0.5, 3.0];
        let (mut by_dense, mut by_sparse) = ([0.0; 5], [0.0; 5]);
        dense_jacobian.apply(&probe, &mut by_dense);
        sparse_jacobian.apply(&probe, &mut by_sparse);
        assert_eq!(by_dense, by_sparse);
        let weights = [1.0, 2.0, -1.0, 0.5, 4.0];
        let (mut back_dense, mut back_sparse) = ([0.0; 4], [0.0; 4]);
        dense_jacobian.apply_transposed(&weights, &mut back_dense);
        sparse_jacobian.apply_transposed(&weights, &mut back_sparse);
        assert_eq!(back_dense, back_sparse);
        // d(x0 x1)/dx0 is x1, to the accuracy of a forward difference.
        assert!((by_dense[0] - (x[1] * probe[0] + x[0] * probe[1])).abs() < 1e-6);
    }

    #[test]
    fn difference_steps_turn_back_at_a_bound() {
        // 1.0 sits on its upper bound, so its step goes down. 0.0 has room both ways.
        let h = difference_steps(&[1.0, 0.0, -3.0], &[0.0, -1.0, -4.0], &[1.0, 1.0, 0.0]);
        let step = f64::EPSILON.sqrt();
        assert_eq!(h, vec![-step, step, -3.0 * step]);
        // No room for the usual step on either side: the step is the larger room.
        let tight = difference_steps(&[0.5], &[0.5 - 1e-12], &[0.5 + 2e-12]);
        assert!((tight[0] - 2e-12).abs() < 1e-15);
    }

    #[test]
    fn a_fit_refuses_a_start_outside_its_bounds() {
        let mut fun = |x: &[f64], out: &mut [f64]| out[0] = x[0];
        let problem =
            Problem { residuals: 1, lower: &[0.0], upper: &[1.0], scale: &[1.0], pattern: None, max_nfev: 10 };
        assert_eq!(least_squares(&mut fun, &[2.0], &problem).unwrap_err(), Error::StartOutOfBounds);
        let crossed = Problem { lower: &[1.0], upper: &[0.0], ..problem };
        assert_eq!(least_squares(&mut fun, &[0.5], &crossed).unwrap_err(), Error::Bounds);
    }
}
