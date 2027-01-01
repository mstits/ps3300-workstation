//! The order numpy's argsort leaves equal values in, against numpy 2.5.5 itself.
//!
//! `tests/reference/argsort_cases.py` wrote the fixture: rows of up to 34 values drawn from a
//! few distinct ones, so most hold many equals.

use ps3300_plan::dsp::argsort;
use ps3300_plan::json;

#[test]
fn equal_values_come_in_numpy_s_order() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/argsort_cases.json");
    let cases = json::parse(&std::fs::read_to_string(path).expect("the fixture")).expect("json");
    let cases = cases["cases"].as_list().expect("cases");
    assert_eq!(cases.len(), 160);
    let mut with_equals = 0;
    for (number, case) in cases.iter().enumerate() {
        let values = case["values"].as_numbers().expect("values");
        let want: Vec<usize> = case["order"].as_numbers().expect("order").iter().map(|&at| at as usize).collect();
        assert_eq!(argsort(&values), want, "case {number}: {values:?}");
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        with_equals += usize::from(sorted.windows(2).any(|pair| pair[0] == pair[1]));
    }
    // Most cases must hold equal values, or the test says nothing about their order.
    assert!(with_equals > 100, "{with_equals}");
}

#[test]
fn a_number_that_is_not_one_sorts_last() {
    assert_eq!(argsort(&[2.0, f64::NAN, 1.0]), vec![2, 0, 1]);
    assert_eq!(argsort(&[]), Vec::<usize>::new());
    assert_eq!(argsort(&[5.0]), vec![0]);
}
