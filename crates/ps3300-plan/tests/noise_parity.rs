//! The noise fit and the hiss rules against the Python package on its two synthetic test clips.
//!
//! `tests/reference/stage_dump.py` and `tests/reference/noise_dump.py` wrote the fixtures. A row is
//! one measured difference and the most it may be; `examples/noise_parity.rs` makes the same rows
//! for any clip.

mod support;
#[path = "support/noise_rows.rs"]
mod noise_rows;

use noise_rows::Solves;
use support::{Reference, Row, fixtures};

fn hold(rows: &[Row]) {
    for row in rows {
        eprintln!("{}", row.line());
    }
    let over: Vec<String> = rows.iter().filter(|row| !row.holds()).map(Row::line).collect();
    assert!(over.is_empty(), "over their bars:\n{}", over.join("\n"));
}

fn solves(name: &str) -> Solves {
    Solves::load(&fixtures().join(format!("{name}.noise.npz"))).expect("a fixture")
}

fn the_noise_fit_is_python_s(name: &str) {
    let (reference, python) = (Reference::fixture(name), solves(name));
    let mut rows = Vec::new();
    let tally = noise_rows::solve_rows(&reference, &python, &mut rows);
    eprintln!("{tally:?}");
    let tally = noise_rows::stretch_rows(&reference, &python, &mut rows);
    eprintln!("{tally:?}");
    let mut fitted = noise_rows::clip_fit(&reference);
    let tally = noise_rows::clip_rows(&reference, &fitted, &mut rows);
    eprintln!("{tally:?}");
    noise_rows::hiss_rows(&reference, &mut rows);
    noise_rows::lay_over(&reference, &mut fitted);
    let tally = noise_rows::chain_rows(&reference, &fitted, &mut rows);
    eprintln!("{tally:?}");
    hold(&rows);
}

#[test]
fn the_noise_fit_of_the_synthetic_clip_is_python_s() {
    the_noise_fit_is_python_s("synthetic");
}

#[test]
fn the_noise_fit_of_the_hiss_clip_is_python_s() {
    the_noise_fit_is_python_s("hiss");
}

#[test]
fn a_clip_may_have_one_frame_in_twenty_off_and_not_two() {
    let python = noise_rows::python_fit(&Reference::fixture("hiss"), "n_");
    let noisy: Vec<usize> = (0..python.right_on.len()).filter(|&i| python.right_on[i] || python.center_on[i]).collect();
    assert_eq!(noisy.len(), 20);
    let mut moved = python.clone();
    let mut held = Vec::new();
    for &i in noisy.iter().filter(|&&i| python.right_knobs.row(i)[0].is_finite()).take(2) {
        moved.right_knobs.row_mut(i)[0] += 0.1;
        moved.right_level_db[i] += 1.0;
        let mut rows = Vec::new();
        noise_rows::fit_rows("clip", &moved, &python, &mut rows);
        held.push(rows.iter().filter(|row| row.what.starts_with("share of frames")).map(Row::holds).collect::<Vec<bool>>());
    }
    assert_eq!(held, [[true, true], [false, false]]);
}
