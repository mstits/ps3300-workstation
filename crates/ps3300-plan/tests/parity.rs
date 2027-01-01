//! Each stage against the Python package on its two synthetic test clips.
//!
//! `tests/reference/stage_dump.py` wrote the fixtures. A row is one measured difference and the
//! most it may be; `examples/parity.rs` prints the same rows for any clip.

mod support;

use support::{Reference, Row};

fn hold(rows: &[Row]) {
    for row in rows {
        eprintln!("{}", row.line());
    }
    let over: Vec<String> = rows.iter().filter(|row| !row.holds()).map(Row::line).collect();
    assert!(over.is_empty(), "over their bars:\n{}", over.join("\n"));
}

#[test]
fn the_analysis_of_the_synthetic_clip_is_python_s() {
    hold(&support::analysis_rows(&Reference::fixture("synthetic")));
}

#[test]
fn the_analysis_of_the_hiss_clip_is_python_s() {
    hold(&support::analysis_rows(&Reference::fixture("hiss")));
}
