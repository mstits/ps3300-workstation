//! The phrase player against the reference player whose takes were measured on the synth.
//!
//! A fixture holds, for each 10 ms of a phrase, what the reference has every control at and which
//! of RIGHT's keys are down, for several keys and settings of the four controls. A value stands
//! only where it can be heard, while its panel sounds and on the frame before.

use std::collections::BTreeMap;
use std::path::Path;

use ps3300_core::cc::panel;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::phrase::{Hands, Phrase, PhraseControls, PhraseRun};
use ps3300_core::semantic::SemanticPatch;

#[derive(serde::Deserialize)]
struct Arm {
    arm: String,
    key: u8,
    pitch: f64,
    speed: f64,
    tract: f64,
    breath_db: f64,
    frames: usize,
    right_keys: Vec<Vec<u8>>,
    /// By "panel.cc", 0 the mixer.
    controls: BTreeMap<String, Vec<Option<u8>>>,
}

/// A tick before the key is pressed, 10 ms each, enough for the panels to stand ready.
const READY_TICKS: usize = 30;

/// Every value where the player and the reference differ, as (control, frame, reference, player),
/// and the values compared.
fn compare(phrase: &Phrase, arm: &Arm) -> (Vec<(String, usize, u8, u8)>, usize) {
    let mut live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
    let mut run = PhraseRun::default();
    run.controls = PhraseControls { pitch: arm.pitch, speed: arm.speed, tract: arm.tract, breath_db: arm.breath_db, ..Default::default() };
    let (mut wrong, mut compared) = (Vec::new(), 0);
    for tick in 0..READY_TICKS + arm.frames {
        let keys: &[u8] = if tick < READY_TICKS { &[] } else { &[arm.key] };
        let sent = run.step(phrase, tick as f64 * 0.010, Hands { keys, restruck: false }, &live, |_, volume| volume);
        for (target, cc, value) in sent {
            live.set(target, cc, value);
        }
        let Some(frame) = tick.checked_sub(READY_TICKS) else {
            assert!(run.noise_keys(phrase).is_empty(), "a key of RIGHT is down before the phrase");
            continue;
        };
        // Where two noises touch, what RIGHT's keys sound changed under them in the takes, also where
        // both have the same keys. The player has the keys up for that tick.
        let before = frame.saturating_sub(1);
        let source = |f: usize| [panel::SG_WAVEFORM, panel::SG_SCALE, panel::SG_MOD_MG1].map(|cc| arm.controls.get(&format!("3.{cc}")).and_then(|v| v[f]));
        let touch = !arm.right_keys[before].is_empty() && !arm.right_keys[frame].is_empty() && source(before) != source(frame);
        let keys = if touch { &[][..] } else { &arm.right_keys[frame] };
        assert_eq!(run.noise_keys(phrase), keys, "{} {}: RIGHT's keys at frame {frame}", phrase.name(), arm.arm);
        for (name, values) in &arm.controls {
            let (panel, cc) = name.split_once('.').unwrap();
            let target = match panel.parse::<u8>().unwrap() {
                0 => CcTarget::Mixer,
                p => CcTarget::Panel(p - 1),
            };
            let Some(want) = values[frame] else { continue };
            let got = live.get(target, cc.parse().unwrap());
            compared += 1;
            if got != want {
                wrong.push((name.clone(), frame, want, got));
            }
        }
    }
    (wrong, compared)
}

/// `least` is how many values an arm has to give at the least.
fn check(phrase: &Phrase, arms: &[Arm], least: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for arm in arms {
        let (wrong, compared) = compare(phrase, arm);
        assert!(compared >= least, "{} {}: only {compared} values compared", phrase.name(), arm.arm);
        assert!(wrong.is_empty(), "{} {}: {} of {compared} values differ, first {:?}", phrase.name(), arm.arm, wrong.len(), &wrong[..wrong.len().min(8)]);
        lines.push(format!("{} {}: {compared} values the same", phrase.name(), arm.arm));
    }
    lines
}

fn arms(path: &Path) -> Vec<Arm> {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn a_phrase_plays_what_the_measured_player_played() {
    let phrase = ps3300_core::phrase::find("Black cat", None).unwrap();
    let arms = arms(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/phrase-black-cat.expect.json"));
    assert_eq!(arms.len(), 7);
    check(&phrase, &arms, 2500);
}

/// The laws in a phrase are measured up to key 72. Past it the low-pass goes on along the last two.
#[test]
fn past_the_last_measured_key_the_low_pass_is_the_measured_players() {
    let phrase = ps3300_core::phrase::find("Black cat", None).unwrap();
    let arms = arms(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/phrase-black-cat-above-72.expect.json"));
    assert_eq!((arms.len(), arms[0].key), (1, 76));
    check(&phrase, &arms, 2500);
}

/// Every phrase of a folder of evidence kept outside the repository: `<name>.phrase.json` with its
/// `<name>.expect.json`. `PS3300_PHRASE_PARITY` names the folder, and the outcome is written there.
#[test]
#[ignore = "reads evidence outside the repository, named by PS3300_PHRASE_PARITY"]
fn every_measured_phrase_plays_the_same() {
    let dir = std::path::PathBuf::from(std::env::var("PS3300_PHRASE_PARITY").expect("PS3300_PHRASE_PARITY names a folder"));
    let store = ps3300_core::phrase::Store::new(dir.clone());
    let mut lines = Vec::new();
    for (name, ..) in store.files() {
        let phrase = store.load(&name).unwrap().unwrap();
        // With more of the melody than recorded, the reference cut its widest bends off at the end of
        // the tuning. The player fits them in, so those arms do not say what it plays.
        let mut arms = arms(&dir.join(format!("{name}.expect.json")));
        arms.retain(|a| a.pitch <= 1.0);
        lines.extend(check(&phrase, &arms, 1001));
    }
    assert!(!lines.is_empty(), "no phrase in {}", dir.display());
    std::fs::write(dir.join("parity.txt"), lines.join("\n") + "\n").unwrap();
}
