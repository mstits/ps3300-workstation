//! The small dense linear algebra the trust-region steps need.

use num_complex::Complex64;

pub(crate) fn dot(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub(crate) fn norm(a: &[f64]) -> f64 {
    dot(a, a).sqrt()
}

/// The same sum as [`dot`] in eight parts side by side, which the processor adds several times
/// faster. It rounds differently.
#[inline]
pub(crate) fn dot_in_lanes(a: &[f64], b: &[f64]) -> f64 {
    let mut sums = [0.0; 8];
    let ((a, a_left), (b, b_left)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (a, b) in a.iter().zip(b) {
        for k in 0..8 {
            sums[k] += a[k] * b[k];
        }
    }
    (sums[0] + sums[4]) + (sums[1] + sums[5]) + (sums[2] + sums[6]) + (sums[3] + sums[7]) + dot(a_left, b_left)
}

/// What a tall matrix's singular values, right vectors and right-hand side come to.
pub(crate) struct Svd {
    /// Singular values, largest first.
    pub s: Vec<f64>,
    /// Right singular vectors as columns, `cols` by `cols`, stored column after column.
    pub v: Vec<f64>,
    /// Each singular value times its left vector's product with the right-hand side.
    pub suf: Vec<f64>,
}

/// Singular values and right vectors of a `rows` by `cols` matrix held column after column, by
/// one-sided Jacobi rotations, and `rhs` projected on the left vectors.
///
/// The left vectors are not formed: with A V = U S, a rotated column is a left vector times its
/// singular value, which is the product the trust-region step asks for.
pub(crate) fn svd(mut a: Vec<f64>, rows: usize, cols: usize, rhs: &[f64]) -> Svd {
    let mut v = vec![0.0; cols * cols];
    for j in 0..cols {
        v[j * cols + j] = 1.0;
    }
    for _ in 0..60 {
        let mut rotated = false;
        for p in 0..cols.saturating_sub(1) {
            for q in p + 1..cols {
                let (mut app, mut aqq, mut apq) = (0.0, 0.0, 0.0);
                for i in 0..rows {
                    let (x, y) = (a[p * rows + i], a[q * rows + i]);
                    app += x * x;
                    aqq += y * y;
                    apq += x * y;
                }
                if apq == 0.0 || apq.abs() <= f64::EPSILON * (app * aqq).sqrt() {
                    continue;
                }
                rotated = true;
                let zeta = (aqq - app) / (2.0 * apq);
                let t = zeta.signum() / (zeta.abs() + (1.0 + zeta * zeta).sqrt());
                let c = 1.0 / (1.0 + t * t).sqrt();
                let s = c * t;
                for i in 0..rows {
                    let (x, y) = (a[p * rows + i], a[q * rows + i]);
                    a[p * rows + i] = c * x - s * y;
                    a[q * rows + i] = s * x + c * y;
                }
                for i in 0..cols {
                    let (x, y) = (v[p * cols + i], v[q * cols + i]);
                    v[p * cols + i] = c * x - s * y;
                    v[q * cols + i] = s * x + c * y;
                }
            }
        }
        if !rotated {
            break;
        }
    }
    let mut order: Vec<usize> = (0..cols).collect();
    let lengths: Vec<f64> = (0..cols).map(|j| norm(&a[j * rows..(j + 1) * rows])).collect();
    order.sort_by(|&i, &j| lengths[j].total_cmp(&lengths[i]));
    let mut out = Svd { s: Vec::with_capacity(cols), v: vec![0.0; cols * cols], suf: Vec::with_capacity(cols) };
    for (place, &j) in order.iter().enumerate() {
        out.s.push(lengths[j]);
        out.v[place * cols..(place + 1) * cols].copy_from_slice(&v[j * cols..(j + 1) * cols]);
        out.suf.push(dot(&a[j * rows..(j + 1) * rows], rhs));
    }
    out
}

/// An orthonormal pair spanning two vectors, by Householder reflections as LAPACK's QR takes
/// them. Two parallel vectors, or a zero one, still give an orthonormal pair.
pub(crate) fn orthonormal_pair(first: &[f64], second: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let n = first.len();
    let mut a = first.to_vec();
    let mut b = second.to_vec();
    let mut reflectors: Vec<(usize, f64, Vec<f64>)> = Vec::with_capacity(2);
    for k in 0..2.min(n) {
        let column = if k == 0 { &mut a } else { &mut b };
        let head = column[k];
        let tail = norm(&column[k + 1..]);
        let mut u = vec![0.0; n];
        u[k] = 1.0;
        let mut tau = 0.0;
        if tail != 0.0 {
            let beta = -head.signum() * head.hypot(tail);
            tau = (beta - head) / beta;
            for i in k + 1..n {
                u[i] = column[i] / (head - beta);
            }
        }
        if k == 0 && tau != 0.0 {
            let lean = tau * dot(&u, &b);
            for i in 0..n {
                b[i] -= lean * u[i];
            }
        }
        reflectors.push((k, tau, u));
    }
    let mut columns = [vec![0.0; n], vec![0.0; n]];
    for (k, column) in columns.iter_mut().enumerate() {
        if k < n {
            column[k] = 1.0;
        }
        for (_, tau, u) in reflectors.iter().rev() {
            let lean = tau * dot(u, column);
            for i in 0..n {
                column[i] -= lean * u[i];
            }
        }
    }
    let [q1, q2] = columns;
    (q1, q2)
}

/// Roots of the polynomial `c[0] x^n + c[1] x^(n-1) + ... + c[n]`, by Aberth's method.
///
/// Leading zeros are dropped and trailing zeros give roots at zero, as numpy's `roots` does.
pub(crate) fn poly_roots(coefficients: &[f64]) -> Vec<Complex64> {
    let Some(first) = coefficients.iter().position(|&c| c != 0.0) else {
        return Vec::new();
    };
    let last = coefficients.iter().rposition(|&c| c != 0.0).unwrap_or(first);
    let at_zero = coefficients.len() - 1 - last;
    let c: Vec<f64> = coefficients[first..=last].iter().map(|&x| x / coefficients[first]).collect();
    let degree = c.len() - 1;
    let mut roots = Vec::with_capacity(degree + at_zero);
    if degree > 0 {
        let radius = c[degree].abs().powf(1.0 / degree as f64);
        let mut z: Vec<Complex64> = (0..degree)
            .map(|k| Complex64::from_polar(radius, std::f64::consts::TAU * k as f64 / degree as f64 + 0.4))
            .collect();
        for _ in 0..500 {
            let mut moved = 0.0_f64;
            for k in 0..degree {
                let mut value = Complex64::new(c[0], 0.0);
                let mut slope = Complex64::new(0.0, 0.0);
                for &coefficient in &c[1..] {
                    slope = slope * z[k] + value;
                    value = value * z[k] + coefficient;
                }
                if value.norm() == 0.0 {
                    continue;
                }
                let newton = value / slope;
                let mut crowd = Complex64::new(0.0, 0.0);
                for j in 0..degree {
                    if j != k {
                        crowd += 1.0 / (z[k] - z[j]);
                    }
                }
                let step = newton / (1.0 - newton * crowd);
                if step.is_finite() {
                    z[k] -= step;
                    moved = moved.max(step.norm() / z[k].norm().max(1e-300));
                }
            }
            if moved < 4.0 * f64::EPSILON {
                break;
            }
        }
        roots = z;
    }
    roots.extend(std::iter::repeat_n(Complex64::new(0.0, 0.0), at_zero));
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svd_gives_the_singular_values_and_the_projected_right_hand_side() {
        // A = [[3, 0], [0, 4], [0, 0]] has singular values 4 and 3 on the axes, swapped.
        let a = vec![3.0, 0.0, 0.0, 0.0, 4.0, 0.0];
        let found = svd(a, 3, 2, &[1.0, 2.0, 5.0]);
        assert!((found.s[0] - 4.0).abs() < 1e-14 && (found.s[1] - 3.0).abs() < 1e-14);
        // s u^T rhs is the rotated column's product with rhs: 4 * 2 and 3 * 1.
        assert!((found.suf[0].abs() - 8.0).abs() < 1e-13 && (found.suf[1].abs() - 3.0).abs() < 1e-13);
        assert!((found.v[1].abs() - 1.0).abs() < 1e-14 && (found.v[2].abs() - 1.0).abs() < 1e-14);
    }

    #[test]
    fn svd_rebuilds_a_full_matrix() {
        let (rows, cols) = (5, 3);
        let a: Vec<f64> = (0..rows * cols).map(|k| ((k * 7 + 3) % 11) as f64 - 4.5 + 0.1 * k as f64).collect();
        let rhs: Vec<f64> = (0..rows).map(|i| 1.0 + i as f64).collect();
        let found = svd(a.clone(), rows, cols, &rhs);
        assert!(found.s.windows(2).all(|pair| pair[0] >= pair[1]));
        // A^T rhs = V (s u^T rhs).
        for i in 0..cols {
            let direct = dot(&a[i * rows..(i + 1) * rows], &rhs);
            let through: f64 = (0..cols).map(|j| found.v[j * cols + i] * found.suf[j]).sum();
            assert!((direct - through).abs() < 1e-12, "{direct} against {through}");
        }
        // A^T A = V s^2 V^T.
        for i in 0..cols {
            for k in 0..cols {
                let direct = dot(&a[i * rows..(i + 1) * rows], &a[k * rows..(k + 1) * rows]);
                let through: f64 =
                    (0..cols).map(|j| found.v[j * cols + i] * found.s[j] * found.s[j] * found.v[j * cols + k]).sum();
                assert!((direct - through).abs() < 1e-11, "{direct} against {through}");
            }
        }
    }

    #[test]
    fn orthonormal_pair_spans_its_two_vectors() {
        let a = [3.0, 4.0, 0.0, 0.0];
        let b = [1.0, 0.0, 2.0, -1.0];
        let (q1, q2) = orthonormal_pair(&a, &b);
        assert!((norm(&q1) - 1.0).abs() < 1e-14 && (norm(&q2) - 1.0).abs() < 1e-14);
        assert!(dot(&q1, &q2).abs() < 1e-14);
        // Each vector is rebuilt from its products with the pair.
        for vector in [&a, &b] {
            let (along_1, along_2) = (dot(&q1, vector), dot(&q2, vector));
            for i in 0..4 {
                assert!((along_1 * q1[i] + along_2 * q2[i] - vector[i]).abs() < 1e-13);
            }
        }
    }

    #[test]
    fn orthonormal_pair_survives_parallel_vectors() {
        let (q1, q2) = orthonormal_pair(&[1.0, 2.0, 2.0], &[2.0, 4.0, 4.0]);
        assert!((norm(&q1) - 1.0).abs() < 1e-14 && (norm(&q2) - 1.0).abs() < 1e-14);
        assert!(dot(&q1, &q2).abs() < 1e-14);
    }

    #[test]
    fn poly_roots_finds_real_and_complex_roots() {
        // (x - 1)(x - 2)(x^2 + 1)
        let mut roots = poly_roots(&[1.0, -3.0, 3.0, -3.0, 2.0]);
        roots.sort_by(|a, b| (a.re, a.im).partial_cmp(&(b.re, b.im)).unwrap());
        let want = [(0.0, -1.0), (0.0, 1.0), (1.0, 0.0), (2.0, 0.0)];
        for (root, (re, im)) in roots.iter().zip(want) {
            assert!((root.re - re).abs() < 1e-12 && (root.im - im).abs() < 1e-12, "{root} against {re} {im}");
        }
    }

    #[test]
    fn poly_roots_handles_leading_and_trailing_zeros() {
        // 0 x^3 + x^2 - 4 x + 0: roots 4 and 0.
        let roots = poly_roots(&[0.0, 1.0, -4.0, 0.0]);
        assert_eq!(roots.len(), 2);
        assert!((roots[0].re - 4.0).abs() < 1e-13 && roots[0].im.abs() < 1e-13);
        assert_eq!(roots[1], Complex64::new(0.0, 0.0));
        assert!(poly_roots(&[0.0, 0.0]).is_empty());
    }
}
