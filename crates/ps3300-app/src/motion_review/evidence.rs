//! Shared offline scoring. All errors use exactly the same voiced frames.
//! An explicit order identifies the two conditions in a repeated comparison.
type Frame = (Option<[f32; 28]>, f32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score {
    pub shape: f64,
    pub motion: f64,
}

fn shape(env: [f32; 28]) -> [f64; 28] {
    let held = env.map(|v| f64::from(v.max(-35.)));
    let mean = held.iter().sum::<f64>() / 28.;
    held.map(|x| x - mean)
}

fn score(reference: &[Frame], take: &[Frame], common: &[usize]) -> Score {
    let n = common.len() as f64;
    let mut sum = [0.; 28];
    let mut sq = 0.;
    for &i in common {
        let a = shape(reference[i].0.unwrap());
        let b = shape(take[i].0.unwrap());
        for k in 0..28 {
            let d = a[k] - b[k];
            sum[k] += d;
            sq += d * d;
        }
    }
    let bias = sum.iter().map(|v| (v / n).powi(2)).sum::<f64>() / 28.;
    let mse = sq / (28. * n);
    Score {
        shape: mse.sqrt(),
        motion: (mse - bias).max(0.).sqrt(),
    }
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    CoverageLoss(usize),
    Inconclusive,
    Better,
}

/// A frame can disagree in both directions when both conditions vary.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Misses {
    pub any: usize,
    pub consistent: usize,
}

#[derive(Debug)]
pub struct Report {
    /// A/B coverage in reference time, including gaps. Empty for unlabelled takes.
    pub frames: Vec<Option<[usize; 2]>>,
    pub missed: [Misses; 2],
    pub voiced: usize,
    pub common: usize,
    pub coverage: Vec<usize>,
    pub scores: Vec<Score>,
    pub verdict: Option<Verdict>,
}

// A conservative descriptive rule for a single reference, not a significance test.
// Each mean error must fall by more than the larger within-condition range.
fn decide(order: &str, scores: &[Score], lost: usize) -> Verdict {
    if lost > 0 {
        return Verdict::CoverageLoss(lost);
    }
    let improves = |metric: fn(&Score) -> f64| {
        let stats = |group| {
            let values = order
                .bytes()
                .zip(scores)
                .filter_map(|(g, score)| (group == g).then_some(metric(score)));
            let min = values.clone().fold(f64::INFINITY, f64::min);
            let max = values.clone().fold(f64::NEG_INFINITY, f64::max);
            let mean = values.sum::<f64>() / (scores.len() / 2) as f64;
            (mean, max - min)
        };
        let (a, range_a) = stats(b'A');
        let (b, range_b) = stats(b'B');
        a - b > range_a.max(range_b)
    };
    if scores.len() >= 4 && improves(|s| s.shape) && improves(|s| s.motion) {
        Verdict::Better
    } else {
        Verdict::Inconclusive
    }
}

fn voiced_at(clip: &[Frame], i: usize) -> bool {
    clip.get(i)
        .and_then(|f| f.0.as_ref())
        .is_some_and(|env| env.iter().all(|x| x.is_finite()))
}

pub fn compare(
    reference: &[Frame],
    takes: &[Vec<Frame>],
    order: Option<&str>,
) -> Result<Report, String> {
    if let Some(labels) = order {
        let a = labels.matches('A').count();
        let b = labels.matches('B').count();
        if labels.len() != takes.len() || a + b != takes.len() || a != b || a == 0 {
            return Err("Use one A or B per take, with equal numbers of each".into());
        }
    }
    let voiced: Vec<_> = (0..reference.len())
        .filter(|&i| voiced_at(reference, i))
        .collect();
    let common: Vec<_> = voiced
        .iter()
        .copied()
        .filter(|&i| takes.iter().all(|c| voiced_at(c, i)))
        .collect();
    if common.len() < 6 {
        return Err(format!(
            "Too little overlap ({} common frames of {} voiced reference frames)",
            common.len(),
            voiced.len()
        ));
    }
    let scores: Vec<_> = takes.iter().map(|c| score(reference, c, &common)).collect();
    let coverage = takes
        .iter()
        .map(|c| voiced.iter().filter(|&&i| voiced_at(c, i)).count())
        .collect();
    let mut missed = [Misses::default(); 2];
    let mut frames = Vec::new();
    let verdict = order.map(|labels| {
        let repeats = takes.len() / 2;
        frames.resize(reference.len(), None);
        for &i in &voiced {
            let mut counts = [0usize; 2];
            for (g, c) in labels.bytes().zip(takes) {
                counts[usize::from(g == b'B')] += usize::from(voiced_at(c, i));
            }
            frames[i] = Some(counts);
            for (group, misses) in missed.iter_mut().enumerate() {
                let (here, other) = (counts[group], counts[1 - group]);
                misses.any += usize::from(here < repeats && other > 0);
                misses.consistent += usize::from(here == 0 && other == repeats);
            }
        }
        decide(labels, &scores, missed[1].any)
    });
    Ok(Report {
        frames,
        missed,
        voiced: voiced.len(),
        common: common.len(),
        coverage,
        verdict,
        scores,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Alternating band error has no fixed bias, so it affects motion as well as shape.
    fn clip(error: f32) -> Vec<Frame> {
        (0..12)
            .map(|i| {
                let d = if i % 2 == 0 { error } else { -error };
                let env = std::array::from_fn(|b| if b < 14 { -10. + d } else { -10. - d });
                (Some(env), -20.)
            })
            .collect()
    }

    #[test]
    fn coverage_preserves_reference_gaps_and_each_groups_partial_misses() {
        let mut reference = clip(0.);
        reference[1].0 = None;
        let mut takes = [0.; 6].map(clip);
        takes[0][2].0 = None;
        takes[5][3].0 = None;
        for take in &mut takes {
            take[4].0 = None;
        }
        let report = compare(&reference, &takes, Some("BAABBA")).unwrap();
        assert_eq!(report.frames.len(), reference.len());
        assert_eq!(
            &report.frames[..5],
            &[Some([3, 3]), None, Some([3, 2]), Some([2, 3]), Some([0, 0])]
        );
        assert_eq!(report.common, 8);
        assert!(compare(&reference, &takes, None).unwrap().frames.is_empty());
    }

    #[test]
    fn six_perfect_frames_must_not_hide_six_missing_ones() {
        let mut b = clip(0.);
        b.truncate(6);
        let takes = [clip(1.), b.clone(), b, clip(1.)];
        let report = compare(&clip(0.), &takes, Some("ABBA")).unwrap();
        assert_eq!((report.common, report.voiced), (6, 12));
        assert_eq!(report.coverage, [12, 6, 6, 12]);
        assert_eq!(
            report.scores[1],
            Score {
                shape: 0.,
                motion: 0.
            }
        );
        assert_eq!(report.verdict, Some(Verdict::CoverageLoss(6)));
        assert_eq!(report.missed[0], Misses::default());
        assert_eq!((report.missed[1].any, report.missed[1].consistent), (6, 6));
    }

    #[test]
    fn equal_counts_do_not_cancel_different_missing_frames() {
        let mut a = clip(1.);
        let mut b = clip(0.);
        a[0].0 = None;
        b[1].0 = None;
        let report = compare(&clip(0.), &[b.clone(), a.clone(), a, b], Some("BAAB")).unwrap();
        assert_eq!(report.coverage, [11; 4]);
        assert_eq!(
            report.missed,
            [Misses {
                any: 1,
                consistent: 1
            }; 2]
        );
        assert_eq!(report.verdict, Some(Verdict::CoverageLoss(1)));
    }

    #[test]
    fn intermittent_failures_are_counted_separately_in_both_directions() {
        let mut missing = clip(1.);
        missing[3].0 = None;
        let takes = [clip(1.), missing.clone(), clip(0.), missing];
        let report = compare(&clip(0.), &takes, Some("ABBA")).unwrap();
        assert_eq!(
            report.missed,
            [Misses {
                any: 1,
                consistent: 0
            }; 2]
        );
        assert_eq!(report.verdict, Some(Verdict::CoverageLoss(1)));
    }

    #[test]
    fn one_missing_repeat_and_nonfinite_bands_cannot_pass() {
        let mut b = clip(0.);
        b[1].0.as_mut().unwrap()[0] = f32::NAN;
        let takes = [clip(1.), b, clip(0.), clip(1.)];
        let report = compare(&clip(0.), &takes, Some("ABBA")).unwrap();
        assert_eq!(report.verdict, Some(Verdict::CoverageLoss(1)));
        assert_eq!(report.coverage, [12, 11, 12, 12]);
        assert!(compare(&clip(0.), &takes, Some("ABAA")).is_err());
    }

    #[test]
    fn a_fixed_shape_bias_is_not_a_motion_gain() {
        let a = vec![clip(1.)[0]; 12];
        let takes = [a.clone(), clip(0.), clip(0.), a];
        let report = compare(&clip(0.), &takes, Some("ABBA")).unwrap();
        assert_eq!(
            report.scores[0],
            Score {
                shape: 1.,
                motion: 0.
            }
        );
        assert_eq!(report.verdict, Some(Verdict::Inconclusive));
    }

    #[test]
    fn both_gains_must_clear_both_repeat_ranges() {
        let trial = |errors: [f32; 4]| {
            compare(&clip(0.), &errors.map(clip), Some("ABBA"))
                .unwrap()
                .verdict
        };
        assert_eq!(trial([4., 1., 1.5, 4.5]), Some(Verdict::Better));
        assert_eq!(trial([4., 3., 3., 6.]), Some(Verdict::Inconclusive));
        assert_eq!(trial([4., 1., 4., 4.]), Some(Verdict::Inconclusive));
    }

    #[test]
    fn published_shape_gains_with_worse_motion_are_inconclusive() {
        // Published group means only (docs/find-a-sound.md, "Spoken phrases on the instrument").
        // Even with repeat variation set to zero the mixed result cannot win.
        for (a, b) in [
            ((4.042, 3.773), (4.011, 3.792)),
            ((4.533, 3.819), (4.522, 3.833)),
        ] {
            let a = Score {
                shape: a.0,
                motion: a.1,
            };
            let b = Score {
                shape: b.0,
                motion: b.1,
            };
            assert_eq!(decide("ABBA", &[a, b, b, a], 0), Verdict::Inconclusive);
        }
    }

    #[test]
    fn no_unlabelled_or_unreplicated_verdict() {
        let takes = [clip(2.), clip(0.)];
        let ordinary = compare(&clip(0.), &takes, None).unwrap();
        assert_eq!(ordinary.verdict, None);
        assert_eq!(
            ordinary.scores[0],
            Score {
                shape: 2.,
                motion: 2.
            }
        );
        assert_eq!(
            compare(&clip(0.), &takes, Some("AB")).unwrap().verdict,
            Some(Verdict::Inconclusive)
        );
        for labels in ["ABA", "AX", "AA"] {
            assert!(compare(&clip(0.), &takes, Some(labels)).is_err());
        }
    }
}
