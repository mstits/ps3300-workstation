//! The solver against scipy 1.17.1 on small bounded problems.
//!
//! `tests/reference/solver_cases.py` wrote the fixture. The residual functions here are the same
//! ones in Rust.

use ps3300_plan::json::{self, Value};
use ps3300_plan::lsq::{Error, Pattern, Problem, Status, least_squares, least_squares_while};

type Residuals = fn(&[f64], &mut [f64]);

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
    let n = x.len();
    for i in 0..n {
        let left = if i > 0 { x[i - 1] } else { 0.0 };
        let right = if i + 1 < n { x[i + 1] } else { 0.0 };
        out[i] = (3.0 - 2.0 * x[i]) * x[i] - left - 2.0 * right + 1.0;
    }
}

fn chain_pattern(n: usize) -> Pattern {
    let rows: Vec<Vec<usize>> =
        (0..n).map(|i| (i.saturating_sub(1)..=(i + 1).min(n - 1)).collect()).collect();
    Pattern::from_rows(n, &rows)
}

fn floats(value: &Value) -> Vec<f64> {
    value.as_numbers().expect("a list of numbers")
}

fn status_code(status: Status) -> i64 {
    match status {
        Status::EvaluationLimit => 0,
        Status::Gradient => 1,
        Status::Cost => 2,
        Status::StepSize => 3,
        Status::CostAndStepSize => 4,
    }
}

#[test]
fn a_fit_asks_before_each_round_and_a_no_ends_it() {
    let problem =
        Problem { residuals: 12, lower: &[0.0; 3], upper: &[10.0; 3], scale: &[1.0; 3], pattern: None, max_nfev: 100 };
    // What comes of the fit when the answer is yes `yes` times and then no, and how often it asked.
    let fitted = |yes: usize| {
        let mut asked = 0;
        let fit = least_squares_while(&mut decay, &[1.0; 3], &problem, &mut || {
            asked += 1;
            asked <= yes
        });
        (fit, asked)
    };
    let alone = least_squares(&mut decay, &[1.0; 3], &problem).expect("a fit");
    let (whole, asked) = fitted(usize::MAX);
    let whole = whole.expect("a fit");
    assert_eq!((&whole.x, whole.cost, whole.nfev), (&alone.x, alone.cost, alone.nfev), "asking changes nothing");
    assert!(asked > 3, "{asked}");
    for yes in 0..asked {
        assert_eq!((fitted(yes).0.err(), fitted(yes).1), (Some(Error::Stopped), yes + 1));
    }
}

#[test]
fn the_solver_ends_where_scipy_ends() {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/solver_cases.json"))
        .expect("the fixture");
    let fixture = json::parse(&text).expect("json");
    let cases = fixture["cases"].as_list().expect("cases");
    assert_eq!(cases.len(), 10);
    for case in cases {
        let name = case["name"].as_str().expect("a name");
        let (start, low, high, scale) =
            (floats(&case["start"]), floats(&case["low"]), floats(&case["high"]), floats(&case["scale"]));
        let (fun, residuals): (Residuals, usize) = if name.starts_with("rosenbrock") {
            (rosenbrock, 2)
        } else if name.starts_with("decay") {
            (decay, 12)
        } else {
            (chain, start.len())
        };
        let pattern = case["sparse"].as_bool().expect("sparse").then(|| chain_pattern(start.len()));
        let problem = Problem {
            residuals,
            lower: &low,
            upper: &high,
            scale: &scale,
            pattern: pattern.as_ref(),
            max_nfev: case["max_nfev"].as_i64().expect("max_nfev") as usize,
        };
        let mut residual_fn = fun;
        let fit = least_squares(&mut residual_fn, &start, &problem).expect("a fit");
        let want_x = floats(&case["x"]);
        let want_cost = case["cost"].as_f64().expect("cost");
        // Same steps, so the same count of trial points and Jacobians and the same reason to stop.
        assert_eq!(fit.nfev as i64, case["nfev"].as_i64().expect("nfev"), "{name}: nfev");
        assert_eq!(fit.njev as i64, case["njev"].as_i64().expect("njev"), "{name}: njev");
        assert_eq!(status_code(fit.status), case["status"].as_i64().expect("status"), "{name}: status");
        // Measured 2026-12-30: the unknowns land within 2.2e-9 of scipy's and the cost within
        // 5.8e-9 of it, the largest gaps on the runs cut short. The bar is 1e-8 for both.
        let mut worst = 0.0_f64;
        for (got, want) in fit.x.iter().zip(&want_x) {
            worst = worst.max((got - want).abs() / want.abs().max(1.0));
        }
        let cost_gap = (fit.cost - want_cost).abs() / want_cost.max(1e-12);
        eprintln!("{name}: x off by {worst:.2e}, cost off by {cost_gap:.2e}");
        assert!(worst <= 1e-8, "{name}: x off by {worst:e}");
        assert!(cost_gap <= 1e-8, "{name}: cost {} against {want_cost}", fit.cost);
        assert!(fit.calls >= fit.nfev);
        for i in 0..fit.x.len() {
            assert!(fit.x[i] >= low[i] && fit.x[i] <= high[i], "{name}: x[{i}] left its bounds");
        }
    }
}
