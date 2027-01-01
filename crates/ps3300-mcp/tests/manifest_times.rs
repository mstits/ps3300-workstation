//! A session manifest's times are checked as it is read (`Sessions::read_manifest`), so
//! replay_session never builds a wait it cannot hold from a hand-edited file.

#[path = "../../ps3300-core/tests/props/mod.rs"]
mod props;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::select;
use ps3300_mcp::session_tools::{MANIFEST_FORMAT, MAX_SESSION_S, Sessions};
use props::{Prop, unit};
use serde_json::{Value, json};

/// The file record_session writes in each session's directory (`MANIFEST_FILE` there).
const MANIFEST_FILE: &str = "manifest.json";

fn root(tag: &str) -> PathBuf {
    let r = ps3300_core::test_dir::fresh(&format!("manifest-{tag}"));
    std::fs::create_dir_all(&r).unwrap_or_else(|e| panic!("{}: {e}", r.display()));
    r
}

/// A stopped session's manifest with these times, in the shape record_session writes.
fn manifest(name: &str, duration_s: f64, offsets: &[f64]) -> Value {
    let events: Vec<Value> = offsets
        .iter()
        .enumerate()
        .map(|(seq, &offset_s)| {
            json!({ "seq": seq, "tool": "apply_semantic_patch", "session": "s", "offset_s": offset_s, "unix_ms": 0,
                    "duration_ms": 0, "arguments": {}, "is_error": false })
        })
        .collect();
    json!({
        "format": MANIFEST_FORMAT, "version": 1, "name": name, "state": "stopped", "started_unix_ms": 0,
        "duration_s": duration_s, "recorded_by": "test", "unit": null, "firmware": null, "midi_mode": null,
        "calibration": null, "latest_calibration_age_s": null, "start_patch": {}, "end_patch": {}, "stems": [],
        "stems_note": "", "events": events,
    })
}

fn write(root: &Path, name: &str, m: &Value) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    std::fs::write(dir.join(MANIFEST_FILE), m.to_string()).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
}

/// A manifest whose `duration_s` is 1e300, negative or past a week, or with an event
/// before the start or after the end, is refused as it is read, saying which figure; one inside
/// those bounds, the edges included, reads. Seen failing with the check switched off: the 1e300
/// manifest read.
#[test]
fn a_hand_edited_duration_or_offset_is_refused() {
    let r = root("edited");
    let s = Sessions::default().with_root(r.clone());
    let week = Sessions::MAX_MANIFEST_S;
    for (name, d, offsets) in [("fine", 12.5, vec![0.0, 3.25, 12.5]), ("empty", 0.0, vec![]), ("a_week", week, vec![week])] {
        write(&r, name, &manifest(name, d, &offsets));
        if let Err(e) = s.read_manifest(name) {
            panic!("{name}: {e}");
        }
    }
    let refused = [
        ("huge", 1e300, vec![], "duration_s 1e300 is not a session length"),
        ("negative", -1.0, vec![], "duration_s -1.0"),
        ("past_a_week", week + 1.0, vec![], "duration_s 604801.0"),
        ("late_event", 10.0, vec![1.0, 1e300], "event 1 (apply_semantic_patch) has offset_s 1e300"),
        ("early_event", 10.0, vec![-0.5], "offset_s -0.5"),
        ("after_the_end", 10.0, vec![10.001], "offset_s 10.001, outside the session's 0 to 10.0 s"),
    ];
    for (name, d, offsets, says) in refused {
        write(&r, name, &manifest(name, d, &offsets));
        match s.read_manifest(name) {
            Ok((m, _)) => panic!("{name}: read, duration_s {:?}", m.duration_s),
            Err(e) => assert!(e.contains(says), "{name}: {e}"),
        }
    }
    let _ = std::fs::remove_dir_all(&r);
}

/// Times drawn from everywhere an f64 reaches: inside an hour, out past the week, tiny, negative,
/// and the edges.
#[derive(Debug)]
struct Times {
    duration_s: f64,
    offsets: Vec<f64>,
}

fn time() -> impl Strategy<Value = f64> + Clone {
    let week = Sessions::MAX_MANIFEST_S;
    prop_oneof![
        1 => select(vec![0.0, -0.0, 5e-324, -5e-324, week, week + 1e-9, MAX_SESSION_S as f64, 1.8446744073709552e19, 1e300, f64::MAX, -1.0]),
        1 => unit().prop_map(|u| -(10f64.powf(u * 20.0))),
        1 => unit().prop_map(|u| 10f64.powf(u * 310.0 - 5.0)),
        3 => unit().prop_map(|u| u * 7200.0),
    ]
}

/// A duration and up to five event offsets: about seven in ten inside the session when it has a
/// length, the rest drawn as freely as the duration.
fn times() -> impl Strategy<Value = Times> {
    (time(), vec((prop::bool::weighted(0.7), unit(), time()), 0..=5)).prop_map(|(duration_s, drawn)| {
        let inside = duration_s.is_finite() && duration_s > 0.0;
        let offsets = drawn.into_iter().map(|(within, u, free)| if within && inside { u * duration_s } else { free }).collect();
        Times { duration_s, offsets }
    })
}

/// Whatever times a manifest holds, it is either refused or every wait replay_session
/// builds from it holds: `duration_s` and each `offset_s` as a `Duration`, each added to now, the
/// whole session plus a year (a stand-in, far past the 6 s quiet wait and any calibration it adds),
/// and the take's length in whole seconds plus 5. And a manifest is refused only when a time is
/// outside the session. 10,000 cases. Seen failing with the check switched off: shrunk to a
/// `duration_s` of -1 with one event at 1.8446744073709552e19 s (2^64), which read, and no
/// `Duration` holds it.
#[test]
fn every_manifest_read_gives_waits_the_replay_can_hold() {
    let r = root("times");
    let s = Sessions::default().with_root(r.clone());
    let year = Duration::from_secs(365 * 86_400);
    props::check(Prop::new(file!(), "manifest times", 0x3A41_0001, 10_000), times(), |t: &Times| {
        let written = manifest("p", t.duration_s, &t.offsets);
        write(&r, "p", &written);
        // The times as the file reads back, which is what the check sees.
        let back: Value = serde_json::from_str(&written.to_string()).map_err(|e| format!("the file does not read: {e}"))?;
        let d = back["duration_s"].as_f64().unwrap_or(f64::NAN);
        let offsets: Vec<f64> = (0..t.offsets.len()).map(|i| back["events"][i]["offset_s"].as_f64().unwrap_or(f64::NAN)).collect();
        let inside = (0.0..=Sessions::MAX_MANIFEST_S).contains(&d) && offsets.iter().all(|o| (0.0..=d).contains(o));
        let m = match s.read_manifest("p") {
            Err(e) if inside => return Err(format!("refused times inside the session: {e}")),
            Err(_) => return Ok(()),
            Ok((m, _)) => m,
        };
        let now = Instant::now();
        let wait = |x: f64| {
            let d = Duration::try_from_secs_f64(x.max(0.0)).map_err(|e| format!("{x:?} s is no Duration: {e}"))?;
            now.checked_add(d).map(|_| d).ok_or(format!("now plus {x:?} s is no Instant"))
        };
        let whole = wait(m.duration_s)?;
        if whole.checked_add(year).and_then(|d| now.checked_add(d)).is_none() {
            return Err(format!("{:?} s plus a year is no Instant", m.duration_s));
        }
        if (m.duration_s.max(0.0) as u64).checked_add(5).is_none() {
            return Err(format!("{:?} s plus 5 overflows", m.duration_s));
        }
        for e in &m.events {
            wait(e.offset_s)?;
        }
        Ok(())
    });
    let _ = std::fs::remove_dir_all(&r);
}
