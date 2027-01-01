//! The phrase file against the one Python writes of the same plan, apart from the fits, and in the
//! app's own reader.
//!
//! `tests/reference/phrase_dump.py` wrote the files from the plans in the archives beside them.
//! `examples/plan_parity.rs` makes the same comparison on any number of saved plans.

mod support;
#[path = "support/plans.rs"]
mod plans;

use ps3300_core::phrase::Phrase;
use ps3300_plan::json::{self, Value};
use ps3300_plan::laws::Laws;
use ps3300_plan::phrase::{self, Refusal};
use ps3300_plan::plan::Plan;
use support::Reference;

const CLIPS: [&str; 2] = ["synthetic", "hiss"];

fn saved(name: &str) -> Plan {
    plans::plan(Laws::measured(), &Reference::fixture(name))
}

fn file_of(name: &str) -> Value {
    let (says, made_by) = plans::words(name);
    phrase::phrase(Laws::measured(), &saved(name), &says, made_by).expect("a phrase")
}

fn python_s(name: &str) -> String {
    std::fs::read_to_string(support::fixtures().join(format!("{name}.phrase.json"))).expect("a fixture")
}

#[test]
fn a_saved_plan_gives_python_s_file() {
    for name in CLIPS {
        let (want, got) = (python_s(name), phrase::text(&file_of(name)).expect("every value a number"));
        assert_eq!(want.lines().count(), got.lines().count(), "{name}");
        // Byte for byte, but for the laws: CENTER's polynomials are fitted here by another road
        // than numpy's, to the same line within its last digits.
        for (want, got) in want.lines().zip(got.lines()) {
            if want.starts_with("  \"laws\": ") {
                assert!(got.starts_with("  \"laws\": "), "{name}: {got}");
            } else {
                assert_eq!(want, got, "{name}");
            }
        }
        for gap in plans::apart(&json::parse(&want).unwrap(), &json::parse(&got).unwrap()) {
            assert!(gap.at.starts_with("/laws/resonators/1/") && gap.share < 1e-13, "{name}: {gap:?}");
        }
    }
}

#[test]
fn the_app_reads_it() {
    for (name, frames, key) in [("synthetic", 51, 59), ("hiss", 51, 59)] {
        let text = phrase::text(&file_of(name)).expect("every value a number");
        let read = Phrase::from_json("From a saved plan", &text).expect("a file the app takes");
        assert_eq!((read.frames(), read.home_key(), read.says()), (frames, key, plans::words(name).0.as_str()), "{name}");
    }
}

#[test]
fn its_limits_are_the_ones_the_app_checks() {
    use ps3300_core::phrase as app;
    assert_eq!((phrase::FORMAT, phrase::VERSION), (app::PHRASE_FORMAT, i64::from(app::PHRASE_VERSION)));
    assert_eq!((phrase::MAX_FRAMES, phrase::TUNE_ST), (app::MAX_FRAMES, app::TUNE_ST));
    assert_eq!(ps3300_plan::analysis::HOP_S, app::FRAME_S);
}

#[test]
fn its_patch_and_its_laws_are_those_of_the_sentences_the_app_carries() {
    let made = json::parse(&phrase::text(&file_of("synthetic")).expect("every value a number")).unwrap();
    let folder = support::fixtures().join("../../../ps3300-core/src/phrases");
    let mut carried = 0;
    for entry in std::fs::read_dir(folder).expect("the app's own sentences") {
        let path = entry.expect("a file").path();
        let sentence = json::parse(&std::fs::read_to_string(&path).expect("a phrase file")).expect("JSON");
        // A sound the app plays from a key lies beside the sentences, on a patch of its own.
        if sentence.get("keyed").is_some() {
            continue;
        }
        for part in ["format", "version", "patch", "laws"] {
            let gaps = plans::apart(&sentence[part], &made[part]);
            assert!(gaps.iter().all(|gap| part == "laws" && gap.share < 1e-13), "{}, {part}: {gaps:?}", path.display());
        }
        carried += 1;
    }
    assert_eq!(carried, 4);
}

fn column<'a>(file: &'a Value, part: &str, name: &str) -> &'a [Value] {
    file["frames"][part][name].as_list().expect("a list of the table")
}

#[test]
fn a_clip_cut_close_to_its_voice_starts_with_quiet_frames() {
    // A press sends CENTER's note at the first frame, and the voice may open two frames on.
    let whole = file_of("synthetic");
    let cut = phrase::phrase(Laws::measured(), &plans::part_of(&saved("synthetic"), 10, 62), "", "").expect("a phrase");
    let quiet = |value: Value| [value.clone(), value];
    let classes = |file: &Value| file["frames"]["class"].as_list().unwrap().to_vec();
    assert_eq!(classes(&cut), [&quiet(Value::Int(0))[..], &classes(&whole)[7..]].concat());
    for (part, name, rest) in [
        ("left", "volume", Value::Int(0)),
        ("left", "bend", Value::Null),
        ("left", "bands", Value::Null),
        ("left", "corner_hz", Value::Null),
        ("center", "volume", Value::Int(0)),
        ("center", "mode", Value::Int(0)),
        ("center", "bend", Value::Null),
        ("center", "bands", Value::Null),
        ("center", "corner_hz", Value::Null),
        // RIGHT's keys open and shut it, so its volume may stand where the first noise wants it.
        ("right", "volume", column(&whole, "right", "volume")[7].clone()),
        ("right", "shaped", Value::Bool(false)),
    ] {
        assert_eq!(column(&cut, part, name), [&quiet(rest)[..], &column(&whole, part, name)[7..]].concat(), "{part} {name}");
    }
    assert_eq!(column(&cut, "right", "noise")[..4], [Value::Null, Value::Null, Value::Int(0), Value::Null]);
}

#[test]
fn a_plan_without_a_voice_is_refused() {
    let mut planned = saved("synthetic");
    let refused = |planned: &Plan| phrase::phrase(Laws::measured(), planned, "", "").err();
    assert_eq!(refused(&planned), None);
    planned.classes.fill(ps3300_plan::analysis::Class::Unvoiced);
    assert_eq!(refused(&planned), Some(Refusal::NoVoice));
}

#[test]
fn a_value_that_is_no_number_is_refused() {
    let mut planned = saved("synthetic");
    let made = |planned: &Plan| phrase::text(&phrase::phrase(Laws::measured(), planned, "", "").expect("a phrase"));
    assert!(made(&planned).is_some());
    let voiced = planned.voiced_frames().iter().position(|&on| on).expect("a voiced frame");
    planned.voiced.controls.row_mut(voiced)[9] = f64::NAN;
    assert_eq!(made(&planned), None);
}
