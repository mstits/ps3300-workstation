//! The same search for frames side by side, through the normal equations.
//!
//! [`super::trf`] follows scipy through the Jacobian `J` itself. A step only needs `J^T J`, though,
//! and the planner's fits are chains of frames: a residual reads the unknowns of one frame, or ties
//! one of them to the same one in the next frame. That leaves of `J^T J` a small block a frame and
//! a row of ties between neighbours, whose products cost far less than those of `J`.
//!
//! The steps are scipy's: the same scaling for bounds, the same reflected step, the same
//! trust-region step, the same tests to stop, and LSMR stopping where scipy's stops. Only the way
//! to a step's numbers differs, so a fit goes where scipy's goes but for rounding.

use super::linalg::dot_in_lanes as dot;
use super::lsmr::{Bidiagonal, lsmr};
use super::trf::{
    GTOL, check_termination, minimize_quadratic, plane_step, scaling_vector, to_trust_region_edge, update_radius,
};
use super::{Error, Work, check};

/// One frame's part of `J^T J`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Block<const N: usize> {
    /// Among the frame's own unknowns, both halves.
    pub own: [[f64; N]; N],
    /// Each unknown with the same one in the next frame. Not read in the last frame.
    pub tie: [f64; N],
}

impl<const N: usize> Block<N> {
    const EMPTY: Block<N> = Block { own: [[0.0; N]; N], tie: [0.0; N] };
}

/// One point's cost and normal equations.
pub(crate) struct Normal<const N: usize> {
    /// Half the summed squares of the residuals `r`.
    pub cost: f64,
    /// `J^T r`, frame after frame.
    pub gradient: Vec<f64>,
    /// `J^T J`
    pub blocks: Vec<Block<N>>,
}

impl<const N: usize> Normal<N> {
    pub(crate) fn new(frames: usize) -> Normal<N> {
        Normal { cost: 0.0, gradient: vec![0.0; frames * N], blocks: vec![Block::EMPTY; frames] }
    }
}

/// Something to fit: frames of `N` unknowns each.
///
/// Its cost and its slopes are asked for together. The voiced fit keeps eight or nine trial points
/// in ten, so slopes worked out in vain for the others cost less than reading the kept ones twice.
pub(crate) trait Model<const N: usize> {
    /// Write everything in `out` for the unknowns `x`, frame after frame.
    fn read(&mut self, x: &[f64], out: &mut Normal<N>);
}

/// Where a fit may go and when it must end.
#[derive(Clone, Copy)]
pub(crate) struct Limits<'a> {
    pub lower: &'a [f64],
    pub upper: &'a [f64],
    /// A step the solver takes as one unit, per unknown.
    pub scale: &'a [f64],
    /// The most trial points, the start included.
    pub max_nfev: usize,
}

/// A fit as it ended. The unknowns are in [`Solver::x`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Found {
    pub cost: f64,
    /// Trial points, the start included.
    pub nfev: usize,
}

impl Found {
    /// What the fit cost. A trial point takes one reading of the model, slopes and all.
    pub(crate) fn work(&self) -> Work {
        Work { solves: 1, nfev: self.nfev, calls: self.nfev }
    }
}

/// `out = A x` for the symmetric `A` of `blocks`.
fn multiply<const N: usize>(blocks: &[Block<N>], x: &[f64], out: &mut [f64]) {
    let (x, _) = x.as_chunks::<N>();
    let (out, _) = out.as_chunks_mut::<N>();
    for (i, (block, out)) in blocks.iter().zip(out).enumerate() {
        let mut sums = [0.0; N];
        for (row, at) in block.own.iter().zip(&x[i]) {
            for k in 0..N {
                sums[k] += row[k] * at;
            }
        }
        if i > 0 {
            let (tie, before) = (&blocks[i - 1].tie, &x[i - 1]);
            for k in 0..N {
                sums[k] += tie[k] * before[k];
            }
        }
        if let Some(after) = x.get(i + 1) {
            for k in 0..N {
                sums[k] += block.tie[k] * after[k];
            }
        }
        *out = sums;
    }
}

/// The triangle `L` of `L L^T = A` for one block `A`.
struct Factor<const N: usize> {
    /// Each column of `L` under its diagonal, zero elsewhere.
    under: [[f64; N]; N],
    /// 1 over the diagonal.
    inverse: [f64; N],
}

impl<const N: usize> Factor<N> {
    /// The factor of `matrix` with `shift` along its diagonal. `None` when there is none, which
    /// is when that is not positive definite.
    fn of(matrix: &[[f64; N]; N], shift: f64) -> Option<Factor<N>> {
        let mut left = *matrix;
        let mut factor = Factor { under: [[0.0; N]; N], inverse: [0.0; N] };
        for j in 0..N {
            let pivot = left[j][j] + shift;
            // Written so that a pivot that is not a number is refused too.
            let positive = pivot > 0.0;
            if !positive {
                return None;
            }
            let inverse = 1.0 / pivot.sqrt();
            let mut column = left[j];
            for (k, value) in column.iter_mut().enumerate() {
                *value = if k > j { *value * inverse } else { 0.0 };
            }
            for i in j + 1..N {
                let lean = column[i];
                for k in 0..N {
                    left[i][k] -= lean * column[k];
                }
            }
            factor.under[j] = column;
            factor.inverse[j] = inverse;
        }
        Some(factor)
    }

    /// The same, with a little more along the diagonal where rounding leaves no factor.
    fn lifted(matrix: &[[f64; N]; N], shift: f64) -> Factor<N> {
        let most = (0..N).map(|j| matrix[j][j]).fold(f64::MIN_POSITIVE, f64::max);
        let mut shift = shift;
        for _ in 0..64 {
            if let Some(factor) = Factor::of(matrix, shift) {
                return factor;
            }
            shift = (4.0 * shift).max(1e-15 * most);
        }
        // Something in the matrix is not a number. Any step will do: it is refused where it lands.
        Factor { under: [[0.0; N]; N], inverse: [1.0; N] }
    }

    /// `L^-1 b`
    fn down(&self, mut b: [f64; N]) -> [f64; N] {
        for (j, under) in self.under.iter().enumerate() {
            b[j] *= self.inverse[j];
            let at = b[j];
            for (b, under) in b.iter_mut().zip(under) {
                *b -= under * at;
            }
        }
        b
    }

    /// `L^-T b`
    fn up(&self, mut b: [f64; N]) -> [f64; N] {
        for j in (0..N).rev() {
            let sum: f64 = self.under[j].iter().zip(&b).map(|(under, b)| under * b).sum();
            b[j] = (b[j] - sum) * self.inverse[j];
        }
        b
    }

    /// `A^-1 b`, its length, and how fast that length goes with a number added along the diagonal
    /// of `A`.
    fn solve(&self, b: [f64; N]) -> ([f64; N], f64, f64) {
        let x = self.up(self.down(b));
        let length = dot(&x, &x).sqrt();
        let bent = self.down(x);
        (x, length, -dot(&bent, &bent) / length)
    }
}

/// `A` and `b` as LSMR reads them, where `A^T A` is `blocks` with `shift` along its diagonal,
/// `A^T b` is a gradient and `b` is as long as the residuals.
///
/// The two diagonals follow from Lanczos on `A^T A`, whose round `k` finds
/// `alpha_k^2 + beta_(k+1)^2` on its diagonal and `alpha_(k+1) beta_(k+1)` beside it.
struct ByNormal<'a, const N: usize> {
    blocks: &'a [Block<N>],
    shift: f64,
    gradient: &'a [f64],
    /// The length of `b`.
    length: f64,
    alpha: f64,
    beta: f64,
    before: Vec<f64>,
    product: Vec<f64>,
}

impl<const N: usize> Bidiagonal for ByNormal<'_, N> {
    fn begin(&mut self, v: &mut [f64]) -> (f64, f64) {
        let size = dot(self.gradient, self.gradient).sqrt();
        for (v, gradient) in v.iter_mut().zip(self.gradient) {
            *v = gradient / size;
        }
        // The first round has no `v` before it, so its `beta` ties it to nothing.
        (self.alpha, self.beta) = (size / self.length, 0.0);
        (self.alpha, self.length)
    }

    fn next_pair(&mut self, v: &mut [f64]) -> (f64, f64) {
        multiply(self.blocks, v, &mut self.product);
        let along = dot(v, &self.product) + self.shift;
        let (on, beside) = (self.shift - along, self.alpha * self.beta);
        for ((w, v), before) in self.product.iter_mut().zip(v.iter()).zip(&self.before) {
            *w += on * v - beside * before;
        }
        let size = dot(&self.product, &self.product).sqrt();
        self.beta = (along - self.alpha * self.alpha).max(0.0).sqrt();
        if self.beta > 0.0 && size > 0.0 {
            self.alpha = size / self.beta;
            let per_size = 1.0 / size;
            for ((w, v), before) in self.product.iter().zip(v.iter_mut()).zip(&mut self.before) {
                *before = *v;
                *v = w * per_size;
            }
        }
        (self.alpha, self.beta)
    }
}

/// A point moved off any bound it sits within `rstep` of, relative to the bound's size. With
/// `rstep` 0 a point on a bound moves to the next number inside it.
fn make_strictly_feasible(x: &mut [f64], limits: &Limits<'_>, rstep: f64) {
    for ((x, &low), &high) in x.iter_mut().zip(limits.lower).zip(limits.upper) {
        let (at_low, at_high) = if rstep == 0.0 {
            (*x <= low, *x >= high)
        } else {
            let (under, over) = (*x - low, high - *x);
            (under <= over.min(rstep * low.abs().max(1.0)), over <= under.min(rstep * high.abs().max(1.0)))
        };
        if at_high {
            *x = if rstep == 0.0 { high.next_down() } else { high - rstep * high.abs().max(1.0) };
        } else if at_low {
            *x = if rstep == 0.0 { low.next_up() } else { low + rstep * low.abs().max(1.0) };
        }
        if *x < low || *x > high {
            *x = 0.5 * (low + high);
        }
    }
}

/// How far along `s` one unknown at `x` reaches its bound.
#[inline]
fn room(x: f64, s: f64, low: f64, high: f64) -> f64 {
    if s != 0.0 { ((low - x) / s).max((high - x) / s) } else { f64::INFINITY }
}

fn least_room(x: &[f64], s: &[f64], limits: &Limits<'_>) -> f64 {
    let bounds = limits.lower.iter().zip(limits.upper);
    x.iter().zip(s).zip(bounds).map(|((&x, &s), (&low, &high))| room(x, s, low, high)).fold(f64::INFINITY, f64::min)
}

/// What one round prepared for its trust-region steps.
enum Round<const N: usize> {
    /// The step with no radius on it, its length and how fast that goes with the Levenberg and
    /// Marquardt parameter. `None` when the matrix has no inverse.
    Exact(Option<([f64; N], f64, f64)>),
    /// The model in the plane.
    Plane { b: [[f64; 2]; 2], g: [f64; 2] },
}

/// Room for fits of one size.
pub(crate) struct Solver<const N: usize> {
    /// How scipy takes a trust-region step: the best of all for a dense problem, and for a sparse
    /// one the best in the plane of the gradient and LSMR's answer.
    exact: bool,
    at: Normal<N>,
    tried: Normal<N>,
    x: Vec<f64>,
    x_new: Vec<f64>,
    /// The Coleman and Li scaling, and its derivative.
    v: Vec<f64>,
    dv: Vec<f64>,
    /// The size of each scaled variable, and the diagonal the bounds add to the model.
    d: Vec<f64>,
    diag: Vec<f64>,
    /// The model in scaled variables: its matrix, its gradient, and the product of the two.
    scaled: Vec<Block<N>>,
    g: Vec<f64>,
    hg: Vec<f64>,
    /// The step in scaled variables, its product with `scaled`, and the step itself.
    p_h: Vec<f64>,
    hp: Vec<f64>,
    p: Vec<f64>,
    /// The reflected step, in the same three forms.
    r_h: Vec<f64>,
    hr: Vec<f64>,
    r: Vec<f64>,
    /// The axes of the plane, and their products with `scaled`.
    q1: Vec<f64>,
    q2: Vec<f64>,
    hq1: Vec<f64>,
    hq2: Vec<f64>,
}

impl<const N: usize> Solver<N> {
    /// For one frame on its own.
    pub(crate) fn one_frame() -> Solver<N> {
        Solver::with(1, true)
    }

    /// For frames side by side.
    pub(crate) fn side_by_side(frames: usize) -> Solver<N> {
        Solver::with(frames, false)
    }

    fn with(frames: usize, exact: bool) -> Solver<N> {
        let vector = || vec![0.0; frames * N];
        Solver {
            exact,
            at: Normal::new(frames),
            tried: Normal::new(frames),
            x: vector(),
            x_new: vector(),
            v: vector(),
            dv: vector(),
            d: vector(),
            diag: vector(),
            scaled: vec![Block::EMPTY; frames],
            g: vector(),
            hg: vector(),
            p_h: vector(),
            hp: vector(),
            p: vector(),
            r_h: vector(),
            hr: vector(),
            r: vector(),
            q1: vector(),
            q2: vector(),
            hq1: vector(),
            hq2: vector(),
        }
    }

    /// The unknowns the last fit ended on.
    pub(crate) fn x(&self) -> &[f64] {
        &self.x
    }

    /// Fit `model` from `start`. Every unknown needs a finite bound on both sides.
    pub(crate) fn fit(
        &mut self,
        model: &mut impl Model<N>,
        start: &[f64],
        limits: &Limits<'_>,
    ) -> Result<Found, Error> {
        let n = self.x.len();
        if [start.len(), limits.lower.len(), limits.upper.len(), limits.scale.len()] != [n; 4] {
            return Err(Error::Shape);
        }
        if !limits.lower.iter().chain(limits.upper).all(|bound| bound.is_finite()) {
            return Err(Error::Bounds);
        }
        check(start, limits.lower, limits.upper, limits.scale)?;
        self.x.copy_from_slice(start);
        make_strictly_feasible(&mut self.x, limits, 1e-10);
        model.read(&self.x, &mut self.at);
        if !self.at.cost.is_finite() {
            return Err(Error::NotFinite);
        }
        let mut nfev = 1;
        self.scale_to_bounds(limits);
        let sizes = self.x.iter().zip(limits.scale).zip(&self.v).map(|((x, scale), v)| (x / scale).powi(2) / v);
        let mut delta = sizes.sum::<f64>().sqrt();
        if delta == 0.0 {
            delta = 1.0;
        }
        // The Levenberg and Marquardt parameter the last exact step ended on.
        let mut alpha = 0.0;
        let mut settled = false;
        loop {
            let g_norm = self.scale_to_bounds(limits);
            if settled || g_norm < GTOL || nfev >= limits.max_nfev {
                return Ok(Found { cost: self.at.cost, nfev });
            }
            let round = self.prepare(limits, delta);
            let theta = f64::max(0.995, 1.0 - g_norm);
            let mut fell = -1.0;
            while fell <= 0.0 && nfev < limits.max_nfev {
                match &round {
                    Round::Exact(newton) => alpha = self.exact_step(newton, delta, alpha),
                    Round::Plane { b, g } => {
                        let [on_1, on_2] = plane_step(*b, *g, delta);
                        for i in 0..n {
                            self.p_h[i] = self.q1[i] * on_1 + self.q2[i] * on_2;
                            self.hp[i] = self.hq1[i] * on_1 + self.hq2[i] * on_2;
                        }
                    }
                }
                let promised = self.select_step(limits, delta, theta);
                for i in 0..n {
                    self.x_new[i] = self.x[i] + self.p[i];
                }
                make_strictly_feasible(&mut self.x_new, limits, 0.0);
                model.read(&self.x_new, &mut self.tried);
                nfev += 1;
                let step_h_norm = dot(&self.p_h, &self.p_h).sqrt();
                if !self.tried.cost.is_finite() {
                    delta = 0.25 * step_h_norm;
                    continue;
                }
                fell = self.at.cost - self.tried.cost;
                let (delta_new, ratio) = update_radius(delta, fell, promised, step_h_norm, step_h_norm > 0.95 * delta);
                let (step, size) = (dot(&self.p, &self.p).sqrt(), dot(&self.x, &self.x).sqrt());
                settled = check_termination(fell, self.at.cost, step, size, ratio).is_some();
                if settled {
                    break;
                }
                alpha *= delta / delta_new;
                delta = delta_new;
            }
            if fell > 0.0 {
                std::mem::swap(&mut self.x, &mut self.x_new);
                std::mem::swap(&mut self.at, &mut self.tried);
            }
        }
    }

    /// The Coleman and Li scaling at the point stood on, into `v` and `dv`. Returns the largest
    /// scaled gradient component.
    fn scale_to_bounds(&mut self, limits: &Limits<'_>) -> f64 {
        let gradient = &self.at.gradient;
        scaling_vector(&self.x, gradient, limits.lower, limits.upper, &mut self.v, &mut self.dv);
        let largest = gradient.iter().zip(&self.v).map(|(g, v)| (g * v).abs()).fold(0.0, f64::max);
        for ((v, dv), scale) in self.v.iter_mut().zip(&self.dv).zip(limits.scale) {
            if *dv != 0.0 {
                *v /= scale;
            }
        }
        largest
    }

    /// What one round prepares for its steps: the model in scaled variables, and the step with no
    /// radius on it or the plane.
    fn prepare(&mut self, limits: &Limits<'_>, delta: f64) -> Round<N> {
        for i in 0..self.x.len() {
            self.d[i] = self.v[i].sqrt() * limits.scale[i];
            self.diag[i] = self.at.gradient[i] * self.dv[i] * limits.scale[i];
            self.g[i] = self.d[i] * self.at.gradient[i];
        }
        let (d, _) = self.d.as_chunks::<N>();
        let (diag, _) = self.diag.as_chunks::<N>();
        for (i, (out, block)) in self.scaled.iter_mut().zip(&self.at.blocks).enumerate() {
            for j in 0..N {
                for k in 0..N {
                    out.own[j][k] = block.own[j][k] * d[i][k] * d[i][j];
                }
                out.own[j][j] += diag[i][j];
            }
            if let Some(next) = d.get(i + 1) {
                for k in 0..N {
                    out.tie[k] = block.tie[k] * d[i][k] * next[k];
                }
            }
        }
        multiply(&self.scaled, &self.g, &mut self.hg);
        if self.exact {
            let factor = Factor::of(&self.scaled[0].own, 0.0);
            return Round::Exact(factor.map(|factor| factor.solve(self.scaled_gradient())));
        }
        let size = dot(&self.g, &self.g).sqrt();
        let (_, fall) = minimize_quadratic(0.5 * dot(&self.g, &self.hg), -size * size, 0.0, delta / size, 0.0);
        let mut system = ByNormal {
            blocks: &self.scaled,
            shift: -fall / (delta * delta),
            gradient: &self.g,
            length: (2.0 * self.at.cost).sqrt(),
            alpha: 0.0,
            beta: 0.0,
            before: vec![0.0; self.x.len()],
            product: vec![0.0; self.x.len()],
        };
        lsmr(&mut system, self.x.len(), &mut self.q2);
        // An orthonormal pair in the plane of that and the gradient.
        for (q1, g) in self.q1.iter_mut().zip(&self.g) {
            *q1 = g / size;
        }
        let whole = dot(&self.q2, &self.q2).sqrt();
        for _ in 0..2 {
            let along = dot(&self.q1, &self.q2);
            for (q2, q1) in self.q2.iter_mut().zip(&self.q1) {
                *q2 -= along * q1;
            }
        }
        let across = dot(&self.q2, &self.q2).sqrt();
        // Two vectors along one line span no plane: the second axis is then left at zero.
        let per_size = if across > 1e-14 * whole { 1.0 / across } else { 0.0 };
        self.q2.iter_mut().for_each(|value| *value *= per_size);
        multiply(&self.scaled, &self.q1, &mut self.hq1);
        multiply(&self.scaled, &self.q2, &mut self.hq2);
        let along = dot(&self.q1, &self.hq2);
        // With no second axis its curvature is set to 1, so a step in the plane keeps off it.
        let second = if per_size > 0.0 { dot(&self.q2, &self.hq2) } else { 1.0 };
        Round::Plane {
            b: [[dot(&self.q1, &self.hq1), along], [along, second]],
            g: [dot(&self.q1, &self.g), dot(&self.q2, &self.g)],
        }
    }

    /// The scaled gradient of the one frame an exact step is for.
    fn scaled_gradient(&self) -> [f64; N] {
        std::array::from_fn(|k| self.g[k])
    }

    /// The exact step within radius `delta` into `p_h`, after More, as scipy's
    /// `solve_lsq_trust_region` finds it. Returns the Levenberg and Marquardt parameter it ended
    /// on.
    fn exact_step(&mut self, newton: &Option<([f64; N], f64, f64)>, delta: f64, initial: f64) -> f64 {
        let (mut step, stretch, alpha) = self.within(newton, delta, initial);
        step.iter_mut().for_each(|value| *value *= -stretch);
        self.p_h.copy_from_slice(&step);
        multiply(&self.scaled, &self.p_h, &mut self.hp);
        alpha
    }

    /// That step uphill, what to stretch it by, and the parameter.
    fn within(&self, newton: &Option<([f64; N], f64, f64)>, delta: f64, initial: f64) -> ([f64; N], f64, f64) {
        let mut lower = 0.0;
        if let Some((step, length, slope)) = newton {
            if *length <= delta {
                return (*step, 1.0, 0.0);
            }
            lower = -(length - delta) / slope;
        }
        let mut upper = dot(&self.g, &self.g).sqrt() / delta;
        let restart = |lower: f64, upper: f64| (0.001 * upper).max((lower * upper).sqrt());
        let mut alpha = if newton.is_none() && initial == 0.0 { restart(lower, upper) } else { initial };
        let own = &self.scaled[0].own;
        for _ in 0..10 {
            if alpha < lower || alpha > upper {
                alpha = restart(lower, upper);
            }
            let (_, length, slope) = Factor::lifted(own, alpha).solve(self.scaled_gradient());
            let phi = length - delta;
            if phi < 0.0 {
                upper = alpha;
            }
            let ratio = phi / slope;
            lower = lower.max(alpha - ratio);
            alpha -= (phi + delta) * ratio / delta;
            if phi.abs() < 0.01 * delta {
                break;
            }
        }
        let factor = Factor::lifted(own, alpha);
        let step = factor.up(factor.down(self.scaled_gradient()));
        (step, delta / dot(&step, &step).sqrt(), alpha)
    }

    /// Choose among the trust-region step in `p_h`, its reflection off the bound it runs into and
    /// a step down the gradient. Leaves the choice in `p` and `p_h`, and returns how far the model
    /// says the cost falls.
    fn select_step(&mut self, limits: &Limits<'_>, delta: f64, theta: f64) -> f64 {
        let n = self.x.len();
        let (low, high) = (&limits.lower[..n], &limits.upper[..n]);
        let (x, d, g) = (&self.x[..n], &self.d[..n], &self.g[..n]);
        let (p, p_h, hp) = (&mut self.p[..n], &mut self.p_h[..n], &mut self.hp[..n]);
        let mut inside = true;
        for i in 0..n {
            p[i] = d[i] * p_h[i];
            let to = x[i] + p[i];
            inside &= to >= low[i] && to <= high[i];
        }
        if inside {
            return -(0.5 * dot(p_h, hp) + dot(p_h, g));
        }
        let p_stride = least_room(x, p, limits);
        let (r, r_h, hr) = (&mut self.r[..n], &mut self.r_h[..n], &mut self.hr[..n]);
        for i in 0..n {
            let hits = p[i] != 0.0 && room(x[i], p[i], low[i], high[i]) == p_stride;
            r_h[i] = if hits { -p_h[i] } else { p_h[i] };
            r[i] = d[i] * r_h[i];
        }
        // `hr` lends its room to the point on the bound until the reflected step needs it.
        for i in 0..n {
            p[i] *= p_stride;
            p_h[i] *= p_stride;
            hp[i] *= p_stride;
            hr[i] = x[i] + p[i];
        }
        let to_edge = to_trust_region_edge(p_h, r_h, delta);
        let to_bound = least_room(hr, r, limits);
        let r_stride = to_bound.min(to_edge);
        let (stride_low, stride_high) = if r_stride > 0.0 {
            ((1.0 - theta) * p_stride / r_stride, if r_stride == to_bound { theta * to_bound } else { to_edge })
        } else {
            (0.0, -1.0)
        };
        let mut r_value = f64::INFINITY;
        if stride_low <= stride_high {
            multiply(&self.scaled, r_h, hr);
            let a = 0.5 * dot(r_h, hr);
            let b = dot(g, r_h) + dot(r_h, hp);
            let c = 0.5 * dot(p_h, hp) + dot(g, p_h);
            let (stride, value) = minimize_quadratic(a, b, stride_low, stride_high, c);
            r_value = value;
            for i in 0..n {
                r_h[i] = r_h[i] * stride + p_h[i];
                r[i] = r_h[i] * d[i];
            }
        }
        for i in 0..n {
            p[i] *= theta;
            p_h[i] *= theta;
            hp[i] *= theta;
        }
        let p_value = 0.5 * dot(p_h, hp) + dot(g, p_h);
        // Down the gradient. `hr` lends its room again.
        let down = hr;
        for i in 0..n {
            down[i] = -d[i] * g[i];
        }
        let g_squared = dot(g, g);
        let to_edge = delta / g_squared.sqrt();
        let to_bound = least_room(x, down, limits);
        let most = if to_bound < to_edge { theta * to_bound } else { to_edge };
        let (stride, down_value) = minimize_quadratic(0.5 * dot(g, &self.hg), -g_squared, 0.0, most, 0.0);
        if p_value < r_value && p_value < down_value {
            -p_value
        } else if r_value < p_value && r_value < down_value {
            p.copy_from_slice(r);
            p_h.copy_from_slice(r_h);
            -r_value
        } else {
            for i in 0..n {
                p[i] = down[i] * stride;
                p_h[i] = -g[i] * stride;
            }
            -down_value
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::difference_steps;
    use super::super::lsmr::{lsmr_by_products, tests::Dense};
    use super::*;
    use crate::json::{self, Value};

    type Residuals = fn(&[f64], &mut [f64]);

    /// Residuals whose slopes are taken by scipy's differences, as normal equations of one frame.
    struct ByDifferences<'a> {
        residuals: Residuals,
        rows: usize,
        lower: &'a [f64],
        upper: &'a [f64],
    }

    impl<const N: usize> Model<N> for ByDifferences<'_> {
        fn read(&mut self, x: &[f64], out: &mut Normal<N>) {
            let mut at = vec![0.0; self.rows];
            (self.residuals)(x, &mut at);
            let slopes: Vec<Vec<f64>> = difference_steps(x, self.lower, self.upper)
                .into_iter()
                .enumerate()
                .map(|(j, h)| {
                    let mut moved = x.to_vec();
                    moved[j] += h;
                    let dx = moved[j] - x[j];
                    let mut to = vec![0.0; self.rows];
                    (self.residuals)(&moved, &mut to);
                    to.iter().zip(&at).map(|(to, at)| (to - at) / dx).collect()
                })
                .collect();
            out.cost = 0.5 * dot(&at, &at);
            for (gradient, slope) in out.gradient.iter_mut().zip(&slopes) {
                *gradient = dot(slope, &at);
            }
            out.blocks[0].own = std::array::from_fn(|j| std::array::from_fn(|k| dot(&slopes[j], &slopes[k])));
        }
    }

    fn rosenbrock(x: &[f64], out: &mut [f64]) {
        out[0] = 10.0 * (x[1] - x[0] * x[0]);
        out[1] = 1.0 - x[0];
    }

    fn decay(x: &[f64], out: &mut [f64]) {
        for (i, slot) in out.iter_mut().enumerate() {
            let t = i as f64 * 0.25;
            let y = 2.5 * (-1.3 * t).exp() + 0.4 + 0.05 * (7.0 * t).sin();
            *slot = x[0] * (-x[1] * t).exp() + x[2] - y;
        }
    }

    fn chain(x: &[f64], out: &mut [f64]) {
        for i in 0..x.len() {
            let beside = |at: Option<usize>| at.and_then(|at| x.get(at)).copied().unwrap_or(0.0);
            out[i] = (3.0 - 2.0 * x[i]) * x[i] - beside(i.checked_sub(1)) - 2.0 * beside(Some(i + 1)) + 1.0;
        }
    }

    /// Fit one of scipy's cases and hold it to where scipy ended.
    fn check_case<const N: usize>(case: &Value, mut solver: Solver<N>, residuals: Residuals, rows: usize) {
        let numbers = |name: &str| -> Vec<f64> { case[name].as_numbers().expect("a list of numbers") };
        let whole = |name: &str| case[name].as_i64().expect("a whole number") as usize;
        let name = case["name"].as_str().expect("a name");
        let (lower, upper, scale) = (numbers("low"), numbers("high"), numbers("scale"));
        let mut model = ByDifferences { residuals, rows, lower: &lower, upper: &upper };
        let limits = Limits { lower: &lower, upper: &upper, scale: &scale, max_nfev: whole("max_nfev") };
        let found = solver.fit(&mut model, &numbers("start"), &limits).expect("a fit");
        assert_eq!(found.nfev, whole("nfev"), "{name}: trial points");
        let apart = solver.x().iter().zip(numbers("x")).map(|(got, want)| (got - want).abs()).fold(0.0, f64::max);
        let want = case["cost"].as_f64().expect("a cost");
        assert!(apart <= 1e-8, "{name}: x off by {apart:e}");
        assert!((found.cost - want).abs() <= 2e-8 * want.max(1e-6), "{name}: cost {} against {want}", found.cost);
    }

    /// The problems `tests/reference/solver_cases.py` gave to scipy, and where scipy ended.
    #[test]
    fn it_ends_where_scipy_ends() {
        let fixture = json::parse(include_str!("../../tests/fixtures/solver_cases.json")).expect("json");
        let cases = fixture["cases"].as_list().expect("cases");
        assert_eq!(cases.len(), 10);
        for case in cases {
            match case["name"].as_str().and_then(|name| name.split(' ').next()) {
                Some("rosenbrock") => check_case::<2>(case, Solver::one_frame(), rosenbrock, 2),
                Some("decay") => check_case::<3>(case, Solver::one_frame(), decay, 12),
                Some("chain") => check_case::<12>(case, Solver::side_by_side(1), chain, 12),
                other => panic!("no residuals for {other:?}"),
            }
        }
    }

    /// Even numbers from -1 to 1, the same each run.
    fn roll(state: &mut u64) -> f64 {
        *state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*state >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }

    /// A `J` of frames side by side, seven residuals to a frame and one to a tie, and the blocks of
    /// its `J^T J`. The tie nobody may read is not a number.
    fn made_up(frames: usize, state: &mut u64) -> (Vec<Vec<f64>>, Vec<Block<4>>) {
        let mut rows = Vec::new();
        for i in 0..frames {
            for _ in 0..7 {
                let mut row = vec![0.0; frames * 4];
                row[i * 4..][..4].iter_mut().for_each(|slope| *slope = roll(state));
                rows.push(row);
            }
            for k in i * 4..(i * 4 + 4).min(frames * 4 - 4) {
                let mut row = vec![0.0; frames * 4];
                (row[k], row[k + 4]) = (roll(state), roll(state));
                rows.push(row);
            }
        }
        let product = |a: usize, b: usize| rows.iter().map(|row| row[a] * row[b]).sum::<f64>();
        let blocks = (0..frames * 4)
            .step_by(4)
            .map(|at| Block {
                own: std::array::from_fn(|j| std::array::from_fn(|k| product(at + j, at + k))),
                tie: std::array::from_fn(|k| if at + 4 < frames * 4 { product(at + k, at + 4 + k) } else { f64::NAN }),
            })
            .collect();
        (rows, blocks)
    }

    #[test]
    fn blocks_multiply_as_the_full_matrix_does() {
        let mut state = 3;
        for frames in [1, 2, 5] {
            let (rows, blocks) = made_up(frames, &mut state);
            let x: Vec<f64> = (0..frames * 4).map(|_| roll(&mut state)).collect();
            let mut got = vec![0.0; frames * 4];
            multiply(&blocks, &x, &mut got);
            for (j, got) in got.iter().enumerate() {
                let want: f64 = rows.iter().map(|row| row[j] * dot(row, &x)).sum();
                assert!((got - want).abs() < 1e-12, "{frames} frames, row {j}: {got} against {want}");
            }
        }
    }

    #[test]
    fn lsmr_gives_one_answer_from_products_and_from_blocks() {
        let mut state = 8;
        for frames in [1, 2, 5] {
            for shift in [0.0, 0.3_f64] {
                let n = frames * 4;
                let (mut rows, blocks) = made_up(frames, &mut state);
                let mut b: Vec<f64> = rows.iter().map(|_| roll(&mut state)).collect();
                let gradient: Vec<f64> = (0..n).map(|j| rows.iter().zip(&b).map(|(row, b)| row[j] * b).sum()).collect();
                let mut system = ByNormal {
                    blocks: &blocks,
                    shift,
                    gradient: &gradient,
                    length: dot(&b, &b).sqrt(),
                    alpha: 0.0,
                    beta: 0.0,
                    before: vec![0.0; n],
                    product: vec![0.0; n],
                };
                let mut got = vec![0.0; n];
                lsmr(&mut system, n, &mut got);
                // The reference hands LSMR the shift as rows of its own, with nothing to reach.
                rows.extend((0..n).map(|j| (0..n).map(|k| if j == k { shift.sqrt() } else { 0.0 }).collect()));
                b.resize(rows.len(), 0.0);
                let want = lsmr_by_products(&Dense { rows: rows.len(), cols: n, data: rows.concat() }, &b);
                for (j, (got, want)) in got.iter().zip(&want).enumerate() {
                    assert!((got - want).abs() < 1e-9, "{frames} frames, shift {shift}, {j}: {got} against {want}");
                }
            }
        }
    }

    #[test]
    fn a_factor_solves_its_block() {
        let mut state = 5;
        for shift in [0.0, 0.7] {
            let own = made_up(1, &mut state).1[0].own;
            let x: [f64; 4] = std::array::from_fn(|_| roll(&mut state));
            let b = std::array::from_fn(|j| dot(&own[j], &x) + shift * x[j]);
            let solve = |shift: f64| Factor::of(&own, shift).expect("a positive definite block").solve(b);
            let (back, length, slope) = solve(shift);
            assert!((0..4).all(|j| (back[j] - x[j]).abs() < 1e-10), "{back:?} comes back for {x:?}");
            assert!((length - dot(&x, &x).sqrt()).abs() < 1e-10);
            let step = 1e-6;
            let want = (solve(shift + step).1 - length) / step;
            assert!((slope - want).abs() < 1e-3 * want.abs(), "slope {slope} against {want}");
            // A block that bends down has no factor. Lifting it goes no further than it must, which
            // here is back to the block with next to nothing along its diagonal.
            assert!(Factor::of(&own, -100.0).is_none());
            let (back, _, _) = Factor::lifted(&own, -100.0).solve(std::array::from_fn(|j| dot(&own[j], &x)));
            assert!((0..4).all(|j| (back[j] - x[j]).abs() < 1e-9), "{back:?} comes back lifted for {x:?}");
        }
    }

    #[test]
    fn it_refuses_what_it_cannot_start_from() {
        let fit = |residuals: Residuals, start: &[f64], lower: &[f64], upper: &[f64], scale: &[f64]| {
            let mut model = ByDifferences { residuals, rows: 2, lower, upper };
            let limits = Limits { lower, upper, scale, max_nfev: 9 };
            Solver::<2>::one_frame().fit(&mut model, start, &limits).err()
        };
        let (low, high, one) = ([-1.0, -1.0], [1.0, 1.0], [1.0, 1.0]);
        assert_eq!(fit(rosenbrock, &[0.0, 0.0], &low, &high, &one), None);
        assert_eq!(fit(rosenbrock, &[0.0], &low, &high, &one), Some(Error::Shape));
        assert_eq!(fit(rosenbrock, &[0.0, 2.0], &low, &high, &one), Some(Error::StartOutOfBounds));
        assert_eq!(fit(rosenbrock, &[0.0, f64::NAN], &low, &high, &one), Some(Error::StartOutOfBounds));
        assert_eq!(fit(rosenbrock, &[0.0, 0.0], &high, &low, &one), Some(Error::Bounds));
        assert_eq!(fit(rosenbrock, &[0.0, 0.0], &low, &[1.0, f64::INFINITY], &one), Some(Error::Bounds));
        assert_eq!(fit(rosenbrock, &[0.0, 0.0], &low, &high, &[1.0, 0.0]), Some(Error::Bounds));
        assert_eq!(fit(|_, out| out.fill(f64::NAN), &[0.0, 0.0], &low, &high, &one), Some(Error::NotFinite));
    }

    /// `ln x + 3` beside `y - 0.8`: under 0 the first is not a number.
    struct Logarithm {
        /// Points read there.
        lost: usize,
    }

    impl Model<2> for Logarithm {
        fn read(&mut self, x: &[f64], out: &mut Normal<2>) {
            let (miss, slope) = ([x[0].ln() + 3.0, x[1] - 0.8], [1.0 / x[0], 1.0]);
            out.cost = 0.5 * dot(&miss, &miss);
            out.gradient = vec![slope[0] * miss[0], slope[1] * miss[1]];
            out.blocks[0].own = [[slope[0] * slope[0], 0.0], [0.0, slope[1] * slope[1]]];
            self.lost += usize::from(out.cost.is_nan());
        }
    }

    #[test]
    fn it_steps_back_from_a_point_that_is_not_a_number() {
        let (lower, upper, scale) = ([-1.0, -1.0], [1.0, 1.0], [1.0, 1.0]);
        let limits = Limits { lower: &lower, upper: &upper, scale: &scale, max_nfev: 60 };
        let mut model = Logarithm { lost: 0 };
        let mut solver = Solver::<2>::one_frame();
        let found = solver.fit(&mut model, &[0.9, 0.9], &limits).expect("a start inside its bounds");
        assert!(model.lost > 0, "no trial point ran under 0");
        let (got, want) = (solver.x(), [(-3.0_f64).exp(), 0.8]);
        assert!((0..2).all(|j| (got[j] - want[j]).abs() < 1e-6), "{got:?} against {want:?}, {found:?}");
    }
}
