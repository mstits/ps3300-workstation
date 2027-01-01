//! LSMR, the iterative least-squares solver of Fong and Saunders, as scipy 1.17 runs it with no
//! damping and no starting point.

use super::linalg::{dot_in_lanes, norm};

/// A matrix known only by its products.
pub(crate) trait Operator {
    fn rows(&self) -> usize;
    fn cols(&self) -> usize;
    /// `out = A x`
    fn apply(&self, x: &[f64], out: &mut [f64]);
    /// `out = A^T y`
    fn apply_transposed(&self, y: &[f64], out: &mut [f64]);
}

/// A matrix `A` and a right side `b` brought to two diagonals after Golub and Kahan, one round at
/// a time. LSMR reads nothing else of the two.
pub(crate) trait Bidiagonal {
    /// Write the first right vector and return the first `alpha`, and the length of `b`.
    fn begin(&mut self, v: &mut [f64]) -> (f64, f64);
    /// Write the next right vector over the last and return the next `alpha` and `beta`.
    fn next_pair(&mut self, v: &mut [f64]) -> (f64, f64);
}

/// The two diagonals by products with `A` and its transpose, as scipy takes them.
struct ByProducts<'a> {
    a: &'a dyn Operator,
    alpha: f64,
    u: Vec<f64>,
    product_m: Vec<f64>,
    product_n: Vec<f64>,
}

impl Bidiagonal for ByProducts<'_> {
    fn begin(&mut self, v: &mut [f64]) -> (f64, f64) {
        let beta = norm(&self.u);
        if beta > 0.0 {
            for value in &mut self.u {
                *value *= 1.0 / beta;
            }
            self.a.apply_transposed(&self.u, v);
            self.alpha = norm(v);
        }
        if self.alpha > 0.0 {
            for value in v.iter_mut() {
                *value *= 1.0 / self.alpha;
            }
        }
        (self.alpha, beta)
    }

    fn next_pair(&mut self, v: &mut [f64]) -> (f64, f64) {
        self.a.apply(v, &mut self.product_m);
        for (value, add) in self.u.iter_mut().zip(&self.product_m) {
            *value = *value * -self.alpha + add;
        }
        let beta = norm(&self.u);
        if beta > 0.0 {
            for value in &mut self.u {
                *value *= 1.0 / beta;
            }
            self.a.apply_transposed(&self.u, &mut self.product_n);
            for (value, add) in v.iter_mut().zip(&self.product_n) {
                *value = *value * -beta + add;
            }
            self.alpha = norm(v);
            if self.alpha > 0.0 {
                for value in v.iter_mut() {
                    *value *= 1.0 / self.alpha;
                }
            }
        }
        (self.alpha, beta)
    }
}

const ATOL: f64 = 1e-6;
const BTOL: f64 = 1e-6;
const CONLIM: f64 = 1e8;

/// A plane rotation that survives a zero in either place.
fn sym_ortho(a: f64, b: f64) -> (f64, f64, f64) {
    fn sign(x: f64) -> f64 {
        if x > 0.0 {
            1.0
        } else if x < 0.0 {
            -1.0
        } else {
            0.0
        }
    }
    if b == 0.0 {
        (sign(a), 0.0, a.abs())
    } else if a == 0.0 {
        (0.0, sign(b), b.abs())
    } else if b.abs() > a.abs() {
        let tau = a / b;
        let s = sign(b) / (1.0 + tau * tau).sqrt();
        (s * tau, s, b / s)
    } else {
        let tau = b / a;
        let c = sign(a) / (1.0 + tau * tau).sqrt();
        (c, c * tau, a / c)
    }
}

/// The `x` that brings `A x` nearest `b`, to scipy's default tolerances, in at most as many
/// rounds as the matrix has columns or rows.
pub(crate) fn lsmr_by_products(a: &dyn Operator, b: &[f64]) -> Vec<f64> {
    let (m, n) = (a.rows(), a.cols());
    let mut x = vec![0.0; n];
    let mut system =
        ByProducts { a, alpha: 0.0, u: b.to_vec(), product_m: vec![0.0; m], product_n: vec![0.0; n] };
    lsmr(&mut system, m.min(n), &mut x);
    x
}

/// The same `x` from the two diagonals.
pub(crate) fn lsmr(system: &mut impl Bidiagonal, max_rounds: usize, x: &mut [f64]) {
    let n = x.len();
    x.fill(0.0);
    let mut v = vec![0.0; n];
    let (alpha, norm_b) = system.begin(&mut v);
    let mut zeta_bar = alpha * norm_b;
    let mut alpha_bar = alpha;
    let mut rho = 1.0;
    let mut rho_bar = 1.0;
    let mut c_bar = 1.0;
    let mut s_bar = 0.0;
    let mut h = v.clone();
    let mut h_bar = vec![0.0; n];
    let mut beta_dd = norm_b;
    let mut beta_d = 0.0;
    let mut rho_d_old = 1.0;
    let mut tau_tilde_old = 0.0;
    let mut theta_tilde = 0.0;
    let mut zeta = 0.0;
    let mut d = 0.0;
    let mut norm_a2 = alpha * alpha;
    let mut max_r_bar = 0.0_f64;
    let mut min_r_bar = 1e100_f64;
    let c_tol = if CONLIM > 0.0 { 1.0 / CONLIM } else { 0.0 };
    if alpha * norm_b == 0.0 {
        return;
    }
    for round in 1..=max_rounds {
        let (alpha, beta) = system.next_pair(&mut v);
        // With no damping the first rotation leaves alpha_bar as it is.
        let (c_hat, s_hat, alpha_hat) = sym_ortho(alpha_bar, 0.0);
        let rho_old = rho;
        let (c, s, rho_new) = sym_ortho(alpha_hat, beta);
        rho = rho_new;
        let theta_new = s * alpha;
        alpha_bar = c * alpha;
        let rho_bar_old = rho_bar;
        let zeta_old = zeta;
        let theta_bar = s_bar * rho;
        let rho_temp = c_bar * rho;
        let (c_bar_new, s_bar_new, rho_bar_new) = sym_ortho(c_bar * rho, theta_new);
        c_bar = c_bar_new;
        s_bar = s_bar_new;
        rho_bar = rho_bar_new;
        zeta = c_bar * zeta_bar;
        zeta_bar *= -s_bar;
        let shrink_bar = -(theta_bar * rho / (rho_old * rho_bar_old));
        let grow = zeta / (rho * rho_bar);
        let shrink = -(theta_new / rho);
        for (((x, h_bar), h), v) in x.iter_mut().zip(&mut h_bar).zip(&mut h).zip(&v) {
            *h_bar = *h_bar * shrink_bar + *h;
            *x += grow * *h_bar;
            *h = *h * shrink + v;
        }
        let beta_acute = c_hat * beta_dd;
        let beta_check = -s_hat * beta_dd;
        let beta_hat = c * beta_acute;
        beta_dd = -s * beta_acute;
        let theta_tilde_old = theta_tilde;
        let (c_tilde_old, s_tilde_old, rho_tilde_old) = sym_ortho(rho_d_old, theta_bar);
        theta_tilde = s_tilde_old * rho_bar;
        rho_d_old = c_tilde_old * rho_bar;
        beta_d = -s_tilde_old * beta_d + c_tilde_old * beta_hat;
        tau_tilde_old = (zeta_old - theta_tilde_old * tau_tilde_old) / rho_tilde_old;
        let tau_d = (zeta - theta_tilde * tau_tilde_old) / rho_d_old;
        d += beta_check * beta_check;
        let norm_r = (d + (beta_d - tau_d) * (beta_d - tau_d) + beta_dd * beta_dd).sqrt();
        norm_a2 += beta * beta;
        let norm_a = norm_a2.sqrt();
        norm_a2 += alpha * alpha;
        max_r_bar = max_r_bar.max(rho_bar_old);
        if round > 1 {
            min_r_bar = min_r_bar.min(rho_bar_old);
        }
        let cond_a = max_r_bar.max(rho_temp) / min_r_bar.min(rho_temp);
        let norm_ar = zeta_bar.abs();
        let norm_x = dot_in_lanes(x, x).sqrt();
        let test_1 = norm_r / norm_b;
        let test_2 = if norm_a * norm_r != 0.0 { norm_ar / (norm_a * norm_r) } else { f64::INFINITY };
        let test_3 = 1.0 / cond_a;
        let t_1 = test_1 / (1.0 + norm_a * norm_x / norm_b);
        let r_tol = BTOL + ATOL * norm_a * norm_x / norm_b;
        let stop = 1.0 + test_3 <= 1.0
            || 1.0 + test_2 <= 1.0
            || 1.0 + t_1 <= 1.0
            || test_3 <= c_tol
            || test_2 <= ATOL
            || test_1 <= r_tol;
        if stop {
            break;
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::lsq) struct Dense {
        pub rows: usize,
        pub cols: usize,
        pub data: Vec<f64>,
    }

    impl Operator for Dense {
        fn rows(&self) -> usize {
            self.rows
        }
        fn cols(&self) -> usize {
            self.cols
        }
        fn apply(&self, x: &[f64], out: &mut [f64]) {
            for (out, row) in out.iter_mut().zip(self.data.chunks(self.cols)) {
                *out = row.iter().zip(x).map(|(a, x)| a * x).sum();
            }
        }
        fn apply_transposed(&self, y: &[f64], out: &mut [f64]) {
            for (j, out) in out.iter_mut().enumerate() {
                *out = self.data.chunks(self.cols).zip(y).map(|(row, y)| row[j] * y).sum();
            }
        }
    }

    #[test]
    fn solves_a_consistent_system() {
        let a = Dense { rows: 3, cols: 2, data: vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0] };
        // b = A [1, -1]
        let x = lsmr_by_products(&a, &[-1.0, -1.0, -1.0]);
        assert!((x[0] - 1.0).abs() < 1e-6 && (x[1] + 1.0).abs() < 1e-6, "{x:?}");
    }

    #[test]
    fn gives_the_least_squares_answer_of_an_inconsistent_system() {
        let a = Dense { rows: 3, cols: 2, data: vec![1.0, 0.0, 1.0, 1.0, 1.0, 2.0] };
        // The line through (0, 6), (1, 0), (2, 0) by least squares: intercept 5, slope -3.
        let x = lsmr_by_products(&a, &[6.0, 0.0, 0.0]);
        assert!((x[0] - 5.0).abs() < 1e-5 && (x[1] + 3.0).abs() < 1e-5, "{x:?}");
    }

    #[test]
    fn a_zero_right_hand_side_gives_zero() {
        let a = Dense { rows: 2, cols: 2, data: vec![1.0, 0.0, 0.0, 1.0] };
        assert_eq!(lsmr_by_products(&a, &[0.0, 0.0]), vec![0.0, 0.0]);
    }
}
