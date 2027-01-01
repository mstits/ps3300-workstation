//! Static LEFT/C3 estimate. No level or pitch changes.
use super::{Envelope, panel_power, rms, shape};
pub fn distance(a: Envelope, b: Envelope) -> f64 {
    rms(&shape(a.map(f64::from)), &shape(b.map(f64::from)))
}
/// Three resonators and cutoff, on the actual CC grid.
pub fn fit(v: Envelope) -> ([u8; 4], f64) {
    let goal = shape(v.map(f64::from));
    let cost = |row: [u8; 4]| {
        let [a, b, c, f] = row.map(|x| f64::from(x) / 127.);
        rms(
            &goal,
            &shape(panel_power(&[a, b, c, 0., f]).map(|x| 10. * (x + 1e-12).log10())),
        )
    };
    let mut best = ([55, 72, 95, 70], f64::INFINITY);
    for mut row in [
        [40, 75, 93, 90],
        [65, 80, 100, 60],
        [50, 65, 88, 50],
        [57, 98, 106, 80],
    ] {
        let mut err = cost(row);
        for step in [12i16, 6, 3, 1] {
            for _ in 0..5 {
                let before = row;
                for k in 0..4 {
                    let here = i16::from(row[k]);
                    for offset in [-step, step] {
                        let mut next = row;
                        next[k] = (here + offset).clamp(38, 126) as u8;
                        let e = cost(next);
                        if e < err {
                            row = next;
                            err = e;
                        }
                    }
                }
                if before == row {
                    break;
                }
            }
        }
        if err < best.1 {
            best = (row, err)
        }
    }
    best
}
#[test]
fn gain_does_not_change_fit() {
    let a = std::array::from_fn(|i| -(i as f32));
    let b = a.map(|x| x + 7.);
    assert!(distance(a, b) < 1e-6);
    assert_eq!(fit(a), fit(b));
    assert!(fit(a).0.iter().all(|v| (38..=126).contains(v)));
}
