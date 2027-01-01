//! The trust-region reflective loop for a bounded problem, after scipy's `trf_bounds`.

use super::linalg::{dot, norm, orthonormal_pair, poly_roots, svd};
use super::lsmr::{Operator, lsmr_by_products};
use super::{Error, Fit, Jacobian, Problem, Status, estimate_jacobian};

const FTOL: f64 = 1e-8;
const XTOL: f64 = 1e-8;
pub(super) const GTOL: f64 = 1e-8;

/// A point moved off any bound it sits within `rstep` of, relative to the bound's size. With
/// `rstep` 0 a point on a bound moves to the next number inside it.
fn make_strictly_feasible(x: &[f64], lower: &[f64], upper: &[f64], rstep: f64) -> Vec<f64> {
    let mut out = x.to_vec();
    for i in 0..x.len() {
        let (mut at_lower, mut at_upper) = (false, false);
        if rstep == 0.0 {
            at_lower = x[i] <= lower[i];
            at_upper = x[i] >= upper[i];
        } else {
            let lower_room = x[i] - lower[i];
            let upper_room = upper[i] - x[i];
            if lower[i].is_finite() && lower_room <= upper_room.min(rstep * lower[i].abs().max(1.0)) {
                at_lower = true;
            }
            if upper[i].is_finite() && upper_room <= lower_room.min(rstep * upper[i].abs().max(1.0)) {
                at_upper = true;
            }
        }
        // Where both hold the upper bound wins, as the later of two assignments.
        if at_upper {
            out[i] = if rstep == 0.0 { upper[i].next_down() } else { upper[i] - rstep * upper[i].abs().max(1.0) };
        } else if at_lower {
            out[i] = if rstep == 0.0 { lower[i].next_up() } else { lower[i] + rstep * lower[i].abs().max(1.0) };
        }
        if out[i] < lower[i] || out[i] > upper[i] {
            out[i] = 0.5 * (lower[i] + upper[i]);
        }
    }
    out
}

/// The Coleman and Li scaling: the room to the bound the gradient points away from, and its
/// derivative, 1 and 0 where no bound is ahead.
pub(super) fn scaling_vector(x: &[f64], g: &[f64], lower: &[f64], upper: &[f64], v: &mut [f64], dv: &mut [f64]) {
    for i in 0..x.len() {
        v[i] = 1.0;
        dv[i] = 0.0;
        if g[i] < 0.0 && upper[i].is_finite() {
            v[i] = upper[i] - x[i];
            dv[i] = -1.0;
        }
        if g[i] > 0.0 && lower[i].is_finite() {
            v[i] = x[i] - lower[i];
            dv[i] = 1.0;
        }
    }
}

fn in_bounds(x: &[f64], lower: &[f64], upper: &[f64]) -> bool {
    (0..x.len()).all(|i| x[i] >= lower[i] && x[i] <= upper[i])
}

/// How far along `s` the point `x` reaches a bound, and which unknowns reach theirs there, each
/// as the sign of its step.
fn step_size_to_bound(x: &[f64], s: &[f64], lower: &[f64], upper: &[f64]) -> (f64, Vec<f64>) {
    let steps: Vec<f64> = (0..x.len())
        .map(|i| if s[i] != 0.0 { ((lower[i] - x[i]) / s[i]).max((upper[i] - x[i]) / s[i]) } else { f64::INFINITY })
        .collect();
    let least = steps.iter().copied().fold(f64::INFINITY, f64::min);
    let hits = (0..x.len())
        .map(|i| {
            if steps[i] != least || s[i] == 0.0 {
                0.0
            } else if s[i] > 0.0 {
                1.0
            } else {
                -1.0
            }
        })
        .collect();
    (least, hits)
}

/// The positive `t` at which `x + t s` leaves the ball of radius `delta`.
///
/// scipy refuses an `x` outside the ball. Here one that rounding has put a hair outside is taken
/// as on it.
pub(super) fn to_trust_region_edge(x: &[f64], s: &[f64], delta: f64) -> f64 {
    let a = dot(s, s);
    let b = dot(x, s);
    let c = (dot(x, x) - delta * delta).min(0.0);
    let d = (b * b - a * c).sqrt();
    let q = -(b + d.copysign(b));
    let (t1, t2) = (q / a, c / q);
    t1.max(t2)
}

/// The smallest value of `a t^2 + b t + c` for `t` from `low` to `high`, as (t, value).
pub(super) fn minimize_quadratic(a: f64, b: f64, low: f64, high: f64, c: f64) -> (f64, f64) {
    let value = |t: f64| t * (a * t + b) + c;
    let mut best = (low, value(low));
    if value(high) < best.1 {
        best = (high, value(high));
    }
    if a != 0.0 {
        let extremum = -0.5 * b / a;
        if low < extremum && extremum < high && value(extremum) < best.1 {
            best = (extremum, value(extremum));
        }
    }
    best
}

/// A new trust-region radius from how the cost fell against what the model promised, and that
/// ratio.
pub(super) fn update_radius(delta: f64, actual: f64, predicted: f64, step_norm: f64, bound_hit: bool) -> (f64, f64) {
    let ratio = if predicted > 0.0 {
        actual / predicted
    } else if predicted == 0.0 && actual == 0.0 {
        1.0
    } else {
        0.0
    };
    if ratio < 0.25 {
        (0.25 * step_norm, ratio)
    } else if ratio > 0.75 && bound_hit {
        (delta * 2.0, ratio)
    } else {
        (delta, ratio)
    }
}

pub(super) fn check_termination(reduction: f64, cost: f64, step_norm: f64, x_norm: f64, ratio: f64) -> Option<Status> {
    let cost_settled = reduction < FTOL * cost && ratio > 0.25;
    let step_settled = step_norm < XTOL * (XTOL + x_norm);
    match (cost_settled, step_settled) {
        (true, true) => Some(Status::CostAndStepSize),
        (true, false) => Some(Status::Cost),
        (false, true) => Some(Status::StepSize),
        (false, false) => None,
    }
}

/// The problem in the scaled variables of one outer round: `J diag(d)`, the extra diagonal the
/// bounds add to the model, and the scaled gradient.
struct Scaled<'a> {
    jacobian: &'a Jacobian<'a>,
    d: &'a [f64],
    diag: &'a [f64],
    g: &'a [f64],
    rows: usize,
}

impl Scaled<'_> {
    /// `J diag(d) s`
    fn apply(&self, s: &[f64]) -> Vec<f64> {
        let scaled: Vec<f64> = s.iter().zip(self.d).map(|(a, b)| a * b).collect();
        let mut out = vec![0.0; self.rows];
        self.jacobian.apply(&scaled, &mut out);
        out
    }

    /// The model's value at step `s`: half of `s^T (J^T J + diag) s`, plus `g^T s`.
    fn value(&self, s: &[f64]) -> f64 {
        let js = self.apply(s);
        let mut q = dot(&js, &js);
        q += s.iter().zip(self.diag).map(|(a, b)| a * b * a).sum::<f64>();
        0.5 * q + dot(s, self.g)
    }

    /// The model along the line `s0 + t s` as the coefficients of `t^2`, `t` and 1.
    fn along(&self, s: &[f64], s0: Option<&[f64]>) -> (f64, f64, f64) {
        let v = self.apply(s);
        let mut a = dot(&v, &v);
        a += s.iter().zip(self.diag).map(|(x, d)| x * d * x).sum::<f64>();
        a *= 0.5;
        let mut b = dot(self.g, s);
        let mut c = 0.0;
        if let Some(s0) = s0 {
            let u = self.apply(s0);
            b += dot(&u, &v);
            c = 0.5 * dot(&u, &u) + dot(self.g, s0);
            b += (0..s.len()).map(|i| s0[i] * self.diag[i] * s[i]).sum::<f64>();
            c += 0.5 * (0..s.len()).map(|i| s0[i] * self.diag[i] * s0[i]).sum::<f64>();
        }
        (a, b, c)
    }
}

/// The exact trust-region step from the singular values of the scaled Jacobian, after More.
/// Returns the step and the Levenberg and Marquardt parameter it ended on.
fn exact_step(m: usize, s: &[f64], v: &[f64], suf: &[f64], delta: f64, initial_alpha: f64) -> (Vec<f64>, f64) {
    let n = s.len();
    let combine = |weights: &[f64]| -> Vec<f64> {
        let mut p = vec![0.0; n];
        for j in 0..n {
            for i in 0..n {
                p[i] -= v[j * n + i] * weights[j];
            }
        }
        p
    };
    let phi_and_slope = |alpha: f64| -> (f64, f64) {
        let mut sum = 0.0;
        let mut slope = 0.0;
        for j in 0..n {
            let denominator = s[j] * s[j] + alpha;
            let term = suf[j] / denominator;
            sum += term * term;
            slope += suf[j] * suf[j] / (denominator * denominator * denominator);
        }
        let p_norm = sum.sqrt();
        (p_norm - delta, -slope / p_norm)
    };
    let full_rank = m >= n && s[n - 1] > f64::EPSILON * m as f64 * s[0];
    if full_rank {
        let weights: Vec<f64> = (0..n).map(|j| suf[j] / (s[j] * s[j])).collect();
        let p = combine(&weights);
        if norm(&p) <= delta {
            return (p, 0.0);
        }
    }
    let mut alpha_upper = norm(suf) / delta;
    let mut alpha_lower = 0.0;
    if full_rank {
        let (phi, slope) = phi_and_slope(0.0);
        alpha_lower = -phi / slope;
    }
    let restart = |lower: f64, upper: f64| (0.001 * upper).max((lower * upper).sqrt());
    let mut alpha = if !full_rank && initial_alpha == 0.0 { restart(alpha_lower, alpha_upper) } else { initial_alpha };
    for _ in 0..10 {
        if alpha < alpha_lower || alpha > alpha_upper {
            alpha = restart(alpha_lower, alpha_upper);
        }
        let (phi, slope) = phi_and_slope(alpha);
        if phi < 0.0 {
            alpha_upper = alpha;
        }
        let ratio = phi / slope;
        alpha_lower = alpha_lower.max(alpha - ratio);
        alpha -= (phi + delta) * ratio / delta;
        if phi.abs() < 0.01 * delta {
            break;
        }
    }
    let weights: Vec<f64> = (0..n).map(|j| suf[j] / (s[j] * s[j] + alpha)).collect();
    let mut p = combine(&weights);
    let stretch = delta / norm(&p);
    p.iter_mut().for_each(|value| *value *= stretch);
    (p, alpha)
}

/// The step within radius `delta` that makes `p^T B p / 2 + g^T p` least, for a 2 by 2 `B`.
pub(super) fn plane_step(b: [[f64; 2]; 2], g: [f64; 2], delta: f64) -> [f64; 2] {
    // The Newton step, when B is positive definite and the step stays inside.
    if b[0][0] > 0.0 {
        let l00 = b[0][0].sqrt();
        let l10 = b[0][1] / l00;
        let rest = b[1][1] - l10 * l10;
        if rest > 0.0 {
            let l11 = rest.sqrt();
            let y0 = g[0] / l00;
            let y1 = (g[1] - l10 * y0) / l11;
            let p1 = y1 / l11;
            let p0 = (y0 - l10 * p1) / l00;
            let p = [-p0, -p1];
            if p[0] * p[0] + p[1] * p[1] <= delta * delta {
                return p;
            }
        }
    }
    // Else the least point on the circle, among the stationary points of a quartic in the tangent
    // of half the angle.
    let a = b[0][0] * delta * delta;
    let off = b[0][1] * delta * delta;
    let c = b[1][1] * delta * delta;
    let d = g[0] * delta;
    let f = g[1] * delta;
    let roots = poly_roots(&[-off + d, 2.0 * (a - c + f), 6.0 * off, 2.0 * (-a + c + f), -off - d]);
    let value = |p: [f64; 2]| {
        0.5 * (p[0] * (b[0][0] * p[0] + b[0][1] * p[1]) + p[1] * (b[0][1] * p[0] + b[1][1] * p[1]))
            + g[0] * p[0]
            + g[1] * p[1]
    };
    let on_circle = |t: f64| [delta * 2.0 * t / (1.0 + t * t), delta * (1.0 - t * t) / (1.0 + t * t)];
    let real: Vec<f64> =
        roots.iter().filter(|root| root.im.abs() <= 1e-8 * (1.0 + root.re.abs())).map(|root| root.re).collect();
    // A quartic that lost its real roots to rounding still has points worth trying.
    let tries: Vec<f64> = if real.is_empty() { roots.iter().map(|root| root.re).collect() } else { real };
    // The half-angle form cannot reach the point straight down, which a vanished leading
    // coefficient stands for.
    let mut best = [0.0, -delta];
    let mut best_value = if tries.len() < 4 { value(best) } else { f64::INFINITY };
    for t in tries {
        let p = on_circle(t);
        if value(p) < best_value {
            best = p;
            best_value = value(p);
        }
    }
    best
}

/// One step of the reflective method: the trust-region step itself when it stays inside the
/// bounds, else the best of that step cut short at the bound, its reflection off the bound, and
/// a step down the gradient. Returns the step, the step in scaled variables and how much the
/// model says the cost falls.
#[allow(clippy::too_many_arguments)]
fn select_step(
    x: &[f64],
    model: &Scaled<'_>,
    mut p: Vec<f64>,
    mut p_h: Vec<f64>,
    delta: f64,
    lower: &[f64],
    upper: &[f64],
    theta: f64,
) -> (Vec<f64>, Vec<f64>, f64) {
    let n = x.len();
    let d = model.d;
    let moved: Vec<f64> = (0..n).map(|i| x[i] + p[i]).collect();
    if in_bounds(&moved, lower, upper) {
        let value = model.value(&p_h);
        return (p, p_h, -value);
    }
    let (p_stride, hits) = step_size_to_bound(x, &p, lower, upper);
    let mut r_h: Vec<f64> = (0..n).map(|i| if hits[i] != 0.0 { -p_h[i] } else { p_h[i] }).collect();
    let mut r: Vec<f64> = (0..n).map(|i| d[i] * r_h[i]).collect();
    p.iter_mut().for_each(|value| *value *= p_stride);
    p_h.iter_mut().for_each(|value| *value *= p_stride);
    let on_bound: Vec<f64> = (0..n).map(|i| x[i] + p[i]).collect();
    let to_edge = to_trust_region_edge(&p_h, &r_h, delta);
    let (to_bound, _) = step_size_to_bound(&on_bound, &r, lower, upper);
    let r_stride = to_bound.min(to_edge);
    let (r_stride_low, r_stride_high) = if r_stride > 0.0 {
        ((1.0 - theta) * p_stride / r_stride, if r_stride == to_bound { theta * to_bound } else { to_edge })
    } else {
        (0.0, -1.0)
    };
    let mut r_value = f64::INFINITY;
    if r_stride_low <= r_stride_high {
        let (a, b, c) = model.along(&r_h, Some(&p_h));
        let (stride, value) = minimize_quadratic(a, b, r_stride_low, r_stride_high, c);
        r_value = value;
        for i in 0..n {
            r_h[i] = r_h[i] * stride + p_h[i];
            r[i] = r_h[i] * d[i];
        }
    }
    p.iter_mut().for_each(|value| *value *= theta);
    p_h.iter_mut().for_each(|value| *value *= theta);
    let p_value = model.value(&p_h);
    let mut ag_h: Vec<f64> = model.g.iter().map(|value| -value).collect();
    let mut ag: Vec<f64> = (0..n).map(|i| d[i] * ag_h[i]).collect();
    let to_edge = delta / norm(&ag_h);
    let (to_bound, _) = step_size_to_bound(x, &ag, lower, upper);
    let ag_stride = if to_bound < to_edge { theta * to_bound } else { to_edge };
    let (a, b, _) = model.along(&ag_h, None);
    let (ag_stride, ag_value) = minimize_quadratic(a, b, 0.0, ag_stride, 0.0);
    ag_h.iter_mut().for_each(|value| *value *= ag_stride);
    ag.iter_mut().for_each(|value| *value *= ag_stride);
    if p_value < r_value && p_value < ag_value {
        (p, p_h, -p_value)
    } else if r_value < p_value && r_value < ag_value {
        (r, r_h, -r_value)
    } else {
        (ag, ag_h, -ag_value)
    }
}

/// The Jacobian in scaled variables with the bounds' diagonal under it, as LSMR sees it.
struct Regularized<'a> {
    jacobian: &'a Jacobian<'a>,
    d: &'a [f64],
    diag: &'a [f64],
    rows: usize,
}

impl Operator for Regularized<'_> {
    fn rows(&self) -> usize {
        self.rows + self.d.len()
    }

    fn cols(&self) -> usize {
        self.d.len()
    }

    fn apply(&self, x: &[f64], out: &mut [f64]) {
        let scaled: Vec<f64> = x.iter().zip(self.d).map(|(a, b)| a * b).collect();
        let (top, bottom) = out.split_at_mut(self.rows);
        self.jacobian.apply(&scaled, top);
        for i in 0..x.len() {
            bottom[i] = self.diag[i] * x[i];
        }
    }

    fn apply_transposed(&self, y: &[f64], out: &mut [f64]) {
        let (top, bottom) = y.split_at(self.rows);
        self.jacobian.apply_transposed(top, out);
        for i in 0..out.len() {
            out[i] = self.d[i] * out[i] + self.diag[i] * bottom[i];
        }
    }
}

/// What one outer round prepares for its trust-region steps.
enum Subproblem {
    Exact { s: Vec<f64>, v: Vec<f64>, suf: Vec<f64> },
    Plane { q1: Vec<f64>, q2: Vec<f64>, b: [[f64; 2]; 2], g: [f64; 2] },
}

pub(super) fn solve(
    fun: &mut dyn FnMut(&[f64], &mut [f64]),
    start: &[f64],
    problem: &Problem<'_>,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<Fit, Error> {
    let (lower, upper, scale) = (problem.lower, problem.upper, problem.scale);
    let n = start.len();
    let m = problem.residuals;
    let mut x = make_strictly_feasible(start, lower, upper, 1e-10);
    let mut f = vec![0.0; m];
    fun(&x, &mut f);
    let mut calls = 1;
    if !f.iter().all(|value| value.is_finite()) {
        return Err(Error::NotFinite);
    }
    let (mut jacobian, used) = estimate_jacobian(fun, &x, &f, problem);
    calls += used;
    let mut nfev = 1;
    let mut njev = 1;
    let mut cost = 0.5 * dot(&f, &f);
    let mut g = vec![0.0; n];
    jacobian.apply_transposed(&f, &mut g);
    let scale_inv: Vec<f64> = scale.iter().map(|value| 1.0 / value).collect();
    let mut v = vec![1.0; n];
    let mut dv = vec![0.0; n];
    scaling_vector(&x, &g, lower, upper, &mut v, &mut dv);
    for i in 0..n {
        if dv[i] != 0.0 {
            v[i] *= scale_inv[i];
        }
    }
    let mut delta = norm(&(0..n).map(|i| x[i] * scale_inv[i] / v[i].sqrt()).collect::<Vec<f64>>());
    if delta == 0.0 {
        delta = 1.0;
    }
    let mut alpha = 0.0;
    let mut status = None;
    let mut g_norm;
    let mut d = vec![0.0; n];
    let mut diag_h = vec![0.0; n];
    let mut g_h = vec![0.0; n];
    let mut f_new = vec![0.0; m];
    loop {
        scaling_vector(&x, &g, lower, upper, &mut v, &mut dv);
        g_norm = (0..n).map(|i| (g[i] * v[i]).abs()).fold(0.0, f64::max);
        if g_norm < GTOL {
            status = Some(Status::Gradient);
        }
        if status.is_some() || nfev >= problem.max_nfev {
            break;
        }
        if !go_on() {
            return Err(Error::Stopped);
        }
        for i in 0..n {
            if dv[i] != 0.0 {
                v[i] *= scale_inv[i];
            }
            d[i] = v[i].sqrt() * scale[i];
            diag_h[i] = g[i] * dv[i] * scale[i];
            g_h[i] = d[i] * g[i];
        }
        let subproblem = match &jacobian {
            Jacobian::Dense { values, .. } => {
                // The scaled Jacobian over the root of the bounds' diagonal, column after column.
                let tall = m + n;
                let mut augmented = vec![0.0; tall * n];
                for j in 0..n {
                    for i in 0..m {
                        augmented[j * tall + i] = values[i * n + j] * d[j];
                    }
                    augmented[j * tall + m + j] = diag_h[j].sqrt();
                }
                let mut rhs = vec![0.0; tall];
                rhs[..m].copy_from_slice(&f);
                let found = svd(augmented, tall, n, &rhs);
                Subproblem::Exact { s: found.s, v: found.v, suf: found.suf }
            }
            Jacobian::Sparse { .. } => {
                let model = Scaled { jacobian: &jacobian, d: &d, diag: &diag_h, g: &g_h, rows: m };
                let down: Vec<f64> = g_h.iter().map(|value| -value).collect();
                let (a, b, _) = model.along(&down, None);
                let to_edge = delta / norm(&g_h);
                let (_, down_value) = minimize_quadratic(a, b, 0.0, to_edge, 0.0);
                let regularization = -down_value / (delta * delta);
                let root: Vec<f64> = diag_h.iter().map(|value| (value + regularization).sqrt()).collect();
                let operator = Regularized { jacobian: &jacobian, d: &d, diag: &root, rows: m };
                let mut rhs = vec![0.0; m + n];
                rhs[..m].copy_from_slice(&f);
                let gauss_newton = lsmr_by_products(&operator, &rhs);
                let (q1, q2) = orthonormal_pair(&g_h, &gauss_newton);
                let (j1, j2) = (model.apply(&q1), model.apply(&q2));
                let with_diag = |a: &[f64], b: &[f64]| (0..n).map(|i| a[i] * diag_h[i] * b[i]).sum::<f64>();
                let b = [
                    [dot(&j1, &j1) + with_diag(&q1, &q1), dot(&j1, &j2) + with_diag(&q1, &q2)],
                    [dot(&j2, &j1) + with_diag(&q2, &q1), dot(&j2, &j2) + with_diag(&q2, &q2)],
                ];
                let g_plane = [dot(&q1, &g_h), dot(&q2, &g_h)];
                Subproblem::Plane { q1, q2, b, g: g_plane }
            }
        };
        let theta = f64::max(0.995, 1.0 - g_norm);
        let mut actual_reduction = -1.0;
        let mut x_new = x.clone();
        let mut cost_new = cost;
        while actual_reduction <= 0.0 && nfev < problem.max_nfev {
            let p_h = match &subproblem {
                Subproblem::Exact { s, v, suf } => {
                    let (p_h, ended_on) = exact_step(m, s, v, suf, delta, alpha);
                    alpha = ended_on;
                    p_h
                }
                Subproblem::Plane { q1, q2, b, g } => {
                    let p = plane_step(*b, *g, delta);
                    (0..n).map(|i| q1[i] * p[0] + q2[i] * p[1]).collect()
                }
            };
            let p: Vec<f64> = (0..n).map(|i| d[i] * p_h[i]).collect();
            let model = Scaled { jacobian: &jacobian, d: &d, diag: &diag_h, g: &g_h, rows: m };
            let (step, step_h, predicted_reduction) = select_step(&x, &model, p, p_h, delta, lower, upper, theta);
            let moved: Vec<f64> = (0..n).map(|i| x[i] + step[i]).collect();
            x_new = make_strictly_feasible(&moved, lower, upper, 0.0);
            fun(&x_new, &mut f_new);
            nfev += 1;
            calls += 1;
            let step_h_norm = norm(&step_h);
            if !f_new.iter().all(|value| value.is_finite()) {
                delta = 0.25 * step_h_norm;
                continue;
            }
            cost_new = 0.5 * dot(&f_new, &f_new);
            actual_reduction = cost - cost_new;
            let (delta_new, ratio) =
                update_radius(delta, actual_reduction, predicted_reduction, step_h_norm, step_h_norm > 0.95 * delta);
            status = check_termination(actual_reduction, cost, norm(&step), norm(&x), ratio);
            if status.is_some() {
                break;
            }
            alpha *= delta / delta_new;
            delta = delta_new;
        }
        if actual_reduction > 0.0 {
            x = x_new;
            f.copy_from_slice(&f_new);
            cost = cost_new;
            let (estimated, used) = estimate_jacobian(fun, &x, &f, problem);
            jacobian = estimated;
            calls += used;
            njev += 1;
            jacobian.apply_transposed(&f, &mut g);
        }
    }
    Ok(Fit {
        x,
        cost,
        residuals: f,
        nfev,
        njev,
        calls,
        optimality: g_norm,
        status: status.unwrap_or(Status::EvaluationLimit),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_on_a_bound_moves_just_inside() {
        let moved = make_strictly_feasible(&[0.0, 1.0, 0.5], &[0.0, 0.0, 0.0], &[1.0, 1.0, 1.0], 0.0);
        assert!(moved[0] > 0.0 && moved[0] < 1e-300);
        assert!(moved[1] < 1.0 && moved[1] > 1.0 - 1e-15);
        assert_eq!(moved[2], 0.5);
        let relative = make_strictly_feasible(&[0.0, 5.0], &[0.0, 0.0], &[1.0, 5.0], 1e-10);
        assert_eq!(relative, vec![1e-10, 5.0 - 5e-10]);
    }

    #[test]
    fn step_size_to_bound_names_the_unknown_that_hits() {
        let (least, hits) = step_size_to_bound(&[0.5, 0.5], &[1.0, -0.25], &[0.0, 0.0], &[1.0, 1.0]);
        assert_eq!(least, 0.5);
        assert_eq!(hits, vec![1.0, 0.0]);
    }

    #[test]
    fn minimize_quadratic_takes_an_end_or_the_vertex() {
        assert_eq!(minimize_quadratic(1.0, -2.0, 0.0, 3.0, 0.0), (1.0, -1.0));
        assert_eq!(minimize_quadratic(1.0, -2.0, 2.0, 3.0, 0.0), (2.0, 0.0));
        assert_eq!(minimize_quadratic(-1.0, 0.0, -1.0, 2.0, 1.0), (2.0, -3.0));
    }

    #[test]
    fn plane_step_takes_the_newton_step_when_it_fits() {
        let p = plane_step([[2.0, 0.0], [0.0, 4.0]], [-2.0, 4.0], 10.0);
        assert!((p[0] - 1.0).abs() < 1e-14 && (p[1] + 1.0).abs() < 1e-14);
    }

    #[test]
    fn plane_step_finds_the_least_point_on_the_circle() {
        let b = [[2.0, 0.5], [0.5, -1.0]];
        let g = [0.3, -0.2];
        let delta = 0.7;
        let p = plane_step(b, g, delta);
        assert!(((p[0] * p[0] + p[1] * p[1]).sqrt() - delta).abs() < 1e-12);
        let value = |p: [f64; 2]| {
            0.5 * (p[0] * (b[0][0] * p[0] + b[0][1] * p[1]) + p[1] * (b[0][1] * p[0] + b[1][1] * p[1]))
                + g[0] * p[0]
                + g[1] * p[1]
        };
        let least = (0..100_000)
            .map(|k| {
                let angle = std::f64::consts::TAU * k as f64 / 100_000.0;
                value([delta * angle.cos(), delta * angle.sin()])
            })
            .fold(f64::INFINITY, f64::min);
        assert!(value(p) <= least + 1e-9, "{} against {least}", value(p));
    }

    #[test]
    fn exact_step_stays_inside_the_radius_and_solves_its_equation() {
        // J = diag(3, 1) and f = (3, 2): the Gauss and Newton step is (-1, -2), length 2.24.
        let (s, v, suf) = (vec![3.0, 1.0], vec![1.0, 0.0, 0.0, 1.0], vec![9.0, 2.0]);
        let (inside, alpha) = exact_step(2, &s, &v, &suf, 5.0, 0.0);
        assert_eq!(alpha, 0.0);
        assert!((inside[0] + 1.0).abs() < 1e-14 && (inside[1] + 2.0).abs() < 1e-14);
        let (cut, alpha) = exact_step(2, &s, &v, &suf, 1.0, 0.0);
        assert!(alpha > 0.0);
        assert!((norm(&cut) - 1.0).abs() < 1e-12);
        // (J^T J + alpha) p = -J^T f, to the 1 percent the search stops at.
        assert!(((9.0 + alpha) * cut[0] + 9.0).abs() < 0.05 && ((1.0 + alpha) * cut[1] + 2.0).abs() < 0.05);
    }
}
