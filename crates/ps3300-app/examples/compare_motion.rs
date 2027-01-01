//! Offline paired comparison. Align synth takes by note-on in their companion send logs.
//! Keep only frames voiced in every file. Report both absolute shape error and
//! motion error after removing each band's constant bias over that same interval.
//!
//! Optional repeated comparison, with one letter per independent capture in order.
//! `compare_motion --ab ABBA reference.wav a1.wav b1.wav b2.wav a2.wav`
//! A is the standard. B is the candidate. The verdict concerns this reference only.
#[path = "../src/motion_review.rs"]
pub mod motion_review;
use motion_review::evidence::{self, Verdict};
use ps3300_audio::wav::reference_detail;
use std::{ffi::OsString, path::Path};

fn arguments(args: &[OsString]) -> Result<(Option<&str>, &[OsString]), String> {
    let (order, files) = if args.first().is_some_and(|arg| arg == "--ab") {
        let labels = args
            .get(1)
            .and_then(|s| s.to_str())
            .ok_or("Missing A/B order")?;
        (Some(labels), &args[2..])
    } else {
        (None, args)
    };
    if files.len() < 2 {
        return Err("Provide [--ab ABBA] reference.wav and one or more recorded takes".into());
    }
    if order.is_some() {
        let mut seen = std::collections::HashSet::new();
        for file in files {
            if !seen.insert(std::fs::canonicalize(file).map_err(|e| e.to_string())?) {
                return Err("Each repeat needs a separate capture".into());
            }
        }
    }
    Ok((order, files))
}

#[test]
fn repeated_paths_cannot_manufacture_independent_captures() {
    let reference = std::env::current_dir().unwrap().into_os_string();
    let take = std::env::current_exe().unwrap().into_os_string();
    let args = [
        OsString::from("--ab"),
        "ABBA".into(),
        reference,
        take.clone(),
        take.clone(),
        take.clone(),
        take,
    ];
    assert_eq!(arguments(&args[2..]).unwrap(), (None, &args[2..]));
    assert_eq!(
        arguments(&args).unwrap_err(),
        "Each repeat needs a separate capture"
    );
}

fn main() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let (order, files) = arguments(&args)?;
    let reference = reference_detail(Path::new(&files[0]))?.2;
    let takes = files[1..]
        .iter()
        .map(|path| motion_review::take(Path::new(path), None))
        .collect::<Result<Vec<_>, _>>()?;
    let report = evidence::compare(&reference, &takes, order)?;
    eprintln!(
        "{} common frames of {} voiced reference frames",
        report.common, report.voiced
    );
    for (i, (path, score)) in files[1..].iter().zip(&report.scores).enumerate() {
        if let Some(labels) = order {
            eprintln!(
                "{}   covered {}/{} voiced reference frames",
                char::from(labels.as_bytes()[i]),
                report.coverage[i],
                report.voiced
            );
        }
        eprintln!(
            "{path:?} shape {:.3} dB, motion {:.3} dB",
            score.shape, score.motion
        );
    }
    if order.is_some() {
        for (group, lost) in ['A', 'B'].into_iter().zip(report.missed) {
            eprintln!(
                "{group} missed {} frames covered by the other in at least one comparison. \
                 Missing in every take and present in all opposing takes: {}.",
                lost.any, lost.consistent
            );
        }
    }
    match report.verdict {
        Some(Verdict::CoverageLoss(_)) => {
            eprintln!("Keep A. B did not consistently cover every frame heard in A.")
        }
        Some(Verdict::Inconclusive) => eprintln!(
            "Inconclusive. Keep A. Both shape and motion must improve beyond repeat variation over at least two takes per condition."
        ),
        Some(Verdict::Better) => eprintln!(
            "B tracked this reference more closely. Both mean errors fell beyond repeat variation with no lost A frames."
        ),
        None => {}
    }
    Ok(())
}
