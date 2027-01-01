//! compare_gesture's level error per band (`GestureComparison::band_level_rms_db`).
//!
//! `analyze_gesture_reports_the_level_per_band` checks that `measure::analyze_gesture`, which the
//! compare_gesture handler, search_patch's gesture objective and the session replay score all
//! call, tracks both sides with band levels, and that the figures are in the JSON those callers
//! send (each serializes the `GestureComparison` it returns).
//!
//! `saved_takes_match_band_level_py` is ignored: it reads saved takes outside the repo and runs
//! them through `analyze_gesture`, the acceptance check against band_level.py. No synth, no audio
//! device. `GESTURE_BAND_TAKES` lists the takes, separated by `;`, each
//! `ARGS_JSON|RESULT_JSON[|LOW|MID]`: the compare_gesture arguments a take was made with, the
//! result file holding its reply under `compare_gesture`, and band_level.py's low and mid figures
//! for it, which the run must match within `ACCEPT_DB`. One line per take goes to stderr:
//! `cargo test -p ps3300-mcp --test gesture_band_levels -- --ignored --nocapture`.

use std::path::Path;

use ps3300_audio::wav;
use ps3300_mcp::measure::{Clip, analyze_gesture};
use serde_json::Value;

const SR: u32 = 48_000;

/// The acceptance tolerance against band_level.py, dB.
const ACCEPT_DB: f64 = 0.6;

/// Four 100 ms blips (1 to 1.25 kHz) 100 ms apart from 0.1 s, and in each gap a sine of `gap_hz`
/// 24 dB under them.
fn blips_with_gaps(gap_hz: f32) -> Vec<f32> {
    let gap_amp = 10f32.powf(-24.0 / 20.0);
    (0..SR as usize)
        .map(|i| {
            let t = i as f32 / SR as f32;
            let k = ((t - 0.1) / 0.2).floor();
            if !(0.0..4.0).contains(&k) {
                return 0.0;
            }
            let in_blip = t - 0.1 - 0.2 * k < 0.1;
            let (hz, amp) = if in_blip { (1000.0 + 80.0 * k, 1.0) } else { (gap_hz, gap_amp) };
            0.3 * amp * (std::f32::consts::TAU * hz * t).sin()
        })
        .collect()
}

#[test]
fn analyze_gesture_reports_the_level_per_band() {
    let (reference, take) = (blips_with_gaps(2500.0), blips_with_gaps(100.0));
    fn clip(x: &[f32]) -> Clip<'_> {
        Clip { samples: x, sample_rate: SR, from_s: 0.05, to_s: 0.95 }
    }
    let c = analyze_gesture(&clip(&reference), &clip(&take), Some((600.0, 2600.0))).unwrap();
    assert!(c.level_rms_db.unwrap() < 1.0, "the full band reads the two the same: {c:?}");
    let [low, mid] = c.band_level_rms_db;
    assert!(low.is_some_and(|d| d > 10.0) && mid.is_some_and(|d| d > 10.0), "low {low:?}, mid {mid:?}: {c:?}");
    let v = serde_json::to_value(&c).unwrap();
    assert_eq!(v["level_bands_hz"], serde_json::json!([[20.0, 200.0], [400.0, 8000.0]]), "{v:#}");
    assert_eq!(v["band_level_rms_db"].as_array().map(|a| a.iter().filter(|d| d.is_f64()).count()), Some(2), "{v:#}");
}

fn read_json(path: &str) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn num(v: &Value, what: &str) -> f64 {
    v.as_f64().unwrap_or_else(|| panic!("{what} is not a number: {v}"))
}

#[test]
#[ignore = "reads saved takes outside the repo: GESTURE_BAND_TAKES"]
fn saved_takes_match_band_level_py() {
    let list = std::env::var("GESTURE_BAND_TAKES").expect("GESTURE_BAND_TAKES: ARGS_JSON|RESULT_JSON[|LOW|MID];...");
    let mut misses = Vec::new();
    for entry in list.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let parts: Vec<&str> = entry.split('|').collect();
        let (args, result) = (read_json(parts[0]), read_json(parts[1]));
        let reply = &result["compare_gesture"];
        let tool = &reply["comparison"];
        let channel = args["reference_channel"].as_u64().map(|c| u16::try_from(c - 1).unwrap());
        let reference_wav = args["reference_wav"].as_str().expect("reference_wav");
        let (r, rsr) = wav::read_mono(Path::new(reference_wav), channel).unwrap();
        let take_wav = reply["saved_wav"].as_str().expect("saved_wav");
        let (t, tsr) = wav::read_mono(Path::new(take_wav), None).unwrap();
        let band = args["pitch_band_hz"].as_array().map(|b| (num(&b[0], "band") as f32, num(&b[1], "band") as f32));
        let reference = Clip {
            samples: &r,
            sample_rate: rsr,
            from_s: num(&args["ref_start_s"], "ref_start_s") as f32,
            to_s: num(&args["ref_end_s"], "ref_end_s") as f32,
        };
        // The tool tracked the take from 50 ms before the first note, a time the result does not
        // keep, and the onset found depends on where the span starts (a sound in the gate at its
        // first frame can be skipped as a tail). The run starts k hops (5 ms) before the tool's
        // onset, so its frames fall on the tool's grid to the 1 ms the onset is rounded to, for
        // the first k from 1 to 60 that finds the tool's onset; to the end of the saved take.
        let take_onset = num(&tool["take_onset_s"], "take_onset_s") as f32;
        let take_at = |k: u32| Clip { samples: &t, sample_rate: tsr, from_s: (take_onset - 0.005 * k as f32).max(0.0), to_s: (t.len() - 1) as f32 / tsr as f32 };
        let run = |k: u32| analyze_gesture(&reference, &take_at(k), band).unwrap_or_else(|e| panic!("{entry}: {e}"));
        let found = (1..=60).find(|&k| (run(k).take_onset_s - take_onset).abs() < 0.0015);
        if found.is_none() {
            misses.push(format!("{entry}: no span start from 5 to 300 ms before the tool's onset finds it"));
        }
        let k = found.unwrap_or(20);
        let c = run(k);
        let [low, mid] = c.band_level_rms_db.map(|d| f64::from(d.expect("band levels read")));
        let name = Path::new(parts[1]).parent().and_then(|d| d.file_name()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        let take_name = Path::new(parts[1]).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let expected = (parts.len() >= 4).then(|| (parts[2].parse::<f64>().unwrap(), parts[3].parse::<f64>().unwrap()));
        eprintln!(
            "take={name}/{take_name} tool_full={} full={:.1} low={low:.1} mid={mid:.1} band_level_py={} start_hops={k} onsets tool {}/{} here {}/{} peaks tool {}/{} here {}/{} compared_s tool {} here {}",
            tool["level_rms_db"],
            c.level_rms_db.unwrap(),
            expected.map_or("none".into(), |(l, m)| format!("{l:.1}/{m:.1}")),
            tool["reference_onset_s"],
            tool["take_onset_s"],
            c.reference_onset_s,
            c.take_onset_s,
            tool["reference_peak_dbfs"],
            tool["take_peak_dbfs"],
            c.reference_peak_dbfs,
            c.take_peak_dbfs,
            tool["compared_s"],
            c.compared_s,
        );
        // The run reproduces the tool's own frames: the same full-band figure.
        if (f64::from(c.level_rms_db.unwrap()) - num(&tool["level_rms_db"], "level_rms_db")).abs() > 0.2 {
            misses.push(format!("{entry}: full band {:?} against the tool's {}", c.level_rms_db, tool["level_rms_db"]));
        }
        if let Some((l, m)) = expected
            && ((low - l).abs() > ACCEPT_DB || (mid - m).abs() > ACCEPT_DB)
        {
            misses.push(format!("{entry}: low {low:.2} mid {mid:.2} against band_level.py {l} {m}"));
        }
    }
    assert!(misses.is_empty(), "{misses:#?}");
}
