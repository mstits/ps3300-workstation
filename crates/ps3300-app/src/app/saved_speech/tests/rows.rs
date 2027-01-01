//! Who says it and how it moves: the two rows under the dials, from a press on the page to the synth.

use eframe::egui::accesskit::Role as Reads;
use ps3300_core::phrase::PhraseCharacter;
use ps3300_core::play_sound::{Kind, fit};
use ps3300_core::weave;
use serde_json::{Value, json};

use super::super::rows::{on_the_panels, under_the_hands};
use super::*;

/// Slow enough that the sentence still sounds when a test has looked at it: 6.7 s in place of 1.7.
const SLOW: PhraseControls = PhraseControls { pitch: 1.0, speed: 0.25, tract: 1.0, breath_db: 0.0, character: None, amount: 0.5 };

impl Page {
    /// The page with each of `first` pressed, saying itself slowly.
    fn hearing(tag: &str, first: &[&str]) -> Self {
        let mut p = Self::open(tag);
        p.h.state_mut().stage_switch.turn_sentence(SLOW);
        for label in first {
            p.press(label);
        }
        p.press("Hear it");
        p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
        p
    }

    fn run(&self) -> String {
        self.h.state().stage_switch.run().expect("nothing runs").to_owned()
    }

    /// Where the movement of the run stands, as get_job tells it. Null for a run that has none.
    fn moves(&self) -> Value {
        self.server.job_json(&self.run()).unwrap_or_default()["live"]["gesture"].clone()
    }

    /// How often it was begun and how far it is, six ticks from now: a start asked for has come by then.
    fn place(&self) -> (u64, f32) {
        std::thread::sleep(Duration::from_millis(60));
        let now = self.live().expect("nothing runs");
        assert!(now.playing, "{now:?}");
        (now.phrases, now.progress)
    }

    /// Press on the slider `name` at its middle and let go `by` points from there.
    fn slide(&mut self, name: &str, by: f32) {
        let at = self.h.get_by_role_and_label(Reads::Slider, name).rect().center();
        self.h.hover_at(at);
        self.h.step();
        self.h.drag_at(at);
        self.h.step();
        self.h.hover_at(at + Vec2::new(by, 0.0));
        self.h.step();
        self.h.drop_at(at + Vec2::new(by, 0.0));
        self.h.step();
    }

    fn center_peak(&self) -> u8 {
        self.synth.edit_buffer().unwrap().cc(CcTarget::Panel(1), panel::DLPF_PEAK).unwrap()
    }
}

/// Bright brings PEAK up on CENTER as it says it, so the synth shows who speaks.
#[test]
fn a_character_chosen_on_the_page_reaches_the_sentence_and_plain_takes_it_off() {
    let mut p = Page::hearing("character", &["Black cat"]);
    let plain = p.center_peak();
    p.press("Bright");
    p.until("Bright says it", |p| p.live().is_some_and(|l| l.controls.character == Some(PhraseCharacter::Bright) && l.controls.amount == 0.5));
    p.slide("How much", 200.0);
    p.until("all of it", |p| p.live().is_some_and(|l| l.controls.amount == 1.0));
    p.synth.play_key(60, true);
    p.until("the synth has it", |p| p.center_peak() > plain + 20);
    p.press("Plain");
    p.until("the run is plain again", |p| p.live().is_some_and(|l| l.controls.amount == 0.0));
    p.until("so is the synth", |p| p.center_peak() == plain);
    assert_eq!(p.h.state().stage_switch.sentence_dials().amount, 1.0, "the slider stays for the next one");
    p.synth.play_key(60, false);
}

/// The slider moves the run that sounds. It is the same run, and the sentence is not begun again.
#[test]
fn the_depth_moves_a_sentence_without_starting_it_again() {
    let mut p = Page::hearing("depth", &["Black cat", "Breathe"]);
    p.until("it breathes", |p| p.moves()["name"] == "Breathe");
    let (run, (begun, at)) = (p.run(), p.place());
    p.slide("Depth", -200.0);
    p.until("the run has the depth", |p| p.moves()["depth"] == json!(0.0));
    p.slide("Depth", 0.0);
    p.until("and the next one", |p| p.moves()["depth"].as_f64().is_some_and(|d| (0.4..0.6).contains(&d)));
    let now = p.place();
    assert!(p.run() == run && now.0 == begun && now.1 > at, "{begun} at {at}, then {now:?}");
}

/// A movement chosen in the middle of a sentence moves the rest of it. None takes it off the same way.
/// A dial was turned since the start, so each swap has dials to move and could ask it to speak again.
#[test]
fn a_movement_chosen_while_it_sounds_keeps_the_place() {
    let mut p = Page::hearing("place", &["Black cat"]);
    let run = p.run();
    p.synth.play_key(60, true);
    p.until("the key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(60) && l.progress > 0.02));
    let mut said = p.place();
    for (label, name, tract) in [("Breathe", json!("Breathe"), 0.95), ("None", Value::Null, 1.05)] {
        p.h.state_mut().stage_switch.turn_sentence(PhraseControls { tract, ..SLOW });
        p.press(label);
        p.until(label, |p| p.moves()["name"] == name);
        let now = p.place();
        assert!(now.0 == said.0 && now.1 > said.1, "{label}: {said:?}, then {now:?}");
        said = now;
    }
    assert_eq!(p.run(), run);
    p.synth.play_key(60, false);
}

#[test]
fn after_stop_with_a_character_and_a_movement_on_the_sound_is_back_to_the_last_bit() {
    let mut p = Page::hearing("both", &["Black cat", "Low", "Rising hum"]);
    p.synth.play_key(64, true);
    p.until("a key says it, moved", |p| p.moves()["moving"] == json!(true) && p.live().is_some_and(|l| l.key == Some(64) && l.playing));
    assert!(p.live().unwrap().controls.character == Some(PhraseCharacter::Low) && p.synth.edit_buffer().as_ref() != Some(&p.home));
    p.press("Stop");
    p.until("it waits", |p| p.says("Release the keys to finish."));
    p.synth.play_key(64, false);
    p.until("the page says so", |p| p.says("Your own sound is back, exactly as it was."));
    p.until("to the last bit", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    assert!(p.synth.program_writes().is_empty() && p.engine.policy_status().is_none());
}

/// Three tones that die away in half a second, as a tapped glass does.
pub(super) fn glass(way: Kind) -> phrase::PhraseFile {
    let sound: Vec<f32> = (0..14_400)
        .map(|i| {
            let t = i as f32 / 24_000.0;
            let tone = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
            0.2 * 10f32.powf(-3.0 * t) * (tone(500.0) + tone(1310.0) + tone(2290.0))
        })
        .collect();
    let fitted = fit(&sound, 24_000.0, [false; 3]).unwrap();
    fitted.ways.into_iter().chain(fitted.still).find(|w| w.kind == way).unwrap().file
}

/// A sound that was played in stands apart from the sentences. One made of fixed pitches has no voice,
/// so the page says so and shuts the row, as no character would change it.
#[test]
fn a_struck_sound_stands_with_the_sounds_and_has_no_voice_to_change() {
    let mut p = Page::open("glass");
    assert!(p.says("Sentences") && p.says("None yet.") && !p.says("Broken"));
    let kept = p.server.phrases().unwrap().clone();
    kept.save_new("Glass struck", &glass(Kind::Struck)).unwrap();
    std::fs::write(kept.dir().join(format!("Torn{}", phrase::PHRASE_EXTENSION)), "{").unwrap();
    p.until("the new file is there", |p| p.says("Glass struck"));
    assert!(!p.says("None yet.") && p.says("Broken"));
    p.press("Torn");
    assert_eq!(p.h.state().stage_switch.sentence(), None, "one that cannot be played was chosen");
    p.press("Glass struck");
    p.press("Bright");
    assert!(p.says("This sound has no voice.") && p.h.state().stage_switch.sentence_dials().character.is_none());
    p.press("Hear it");
    p.until("it plays", |p| p.live().is_some_and(|l| l.name == "Glass struck" && l.phrases > 0));
    p.choose("Black cat");
    p.press("Bright");
    assert!(!p.says("This sound has no voice.") && p.h.state().stage_switch.sentence_dials().character.is_some());
}

/// The app's own sentences and each of `names` kept in each way.
pub(super) fn kept(names: &[&str]) -> Vec<Listed> {
    let ways = [Kind::Still, Kind::Breathed, Kind::Voiced, Kind::Struck].map(|way| (way, glass(way)));
    let sounds = names.iter().flat_map(|name| {
        ways.iter().map(move |(way, file)| {
            let name = format!("{name} {}", way.name());
            Listed::of(&name, false, phrase::Phrase::new(&name, phrase::PhraseFile { says: way.says().into(), ..file.clone() }))
        })
    });
    phrase::listed(None).into_iter().chain(sounds).collect()
}

/// The struck glass with the app's own breath under it, kept as `name`.
pub(super) fn woven(name: &str) -> Listed {
    let file = weave::weave(&glass(Kind::Struck), &weave::breath()).unwrap();
    Listed::of(name, false, phrase::Phrase::new(name, file))
}

/// A sentence is said and a sound is played, and a struck one is not told to stop at the lift. With a
/// movement that starts it again, or is over before the sound is, the line says so.
#[test]
fn the_words_fit_what_was_chosen() {
    let of = |name: &str| View { sentences: kept(&["Glass"]), chosen: Some(name.into()), ..view(Stands::Runs(saying())) };
    let line = |name: &str| now(&of(name)).unwrap().0;
    assert_eq!((line("Black cat").as_str(), line("Glass struck").as_str()), ("Saying it on C4.", "Playing it on C4."));
    let hands = |name: &str, movement: Option<&str>, depth: f64| {
        let view = View { movement: movement.map(str::to_owned), depth, ..of(name) };
        under_the_hands(view.row().unwrap(), view.moves())
    };
    assert!(hands("Black cat", None, 1.0).contains("Lift the key and it stops") && hands("Glass struck", None, 1.0).contains("rings to its end"));
    let mut held = of("Glass voiced").row().unwrap().clone();
    held.keyed = phrase::KeyedSound { hold: Some(phrase::Hold { from: 10, to: 20, release_from: 24 }), ..Default::default() };
    let under = |m: &str| under_the_hands(&held, View { movement: Some(m.into()), ..of("Black cat") }.moves());
    assert_eq!(under("Breathe"), under_the_hands(&held, None), "one that repeats leaves it as it was");
    assert!(under("Breathe").contains("as long as you like") && !under("Rising hum").contains("as long as you like"));
    assert_eq!(under("Rising hum"), "Hold the key and it starts again 2 times. Then it goes on without the movement.");
    assert_eq!(hands("Black cat", Some("Rising hum"), 1.0), "Hold the key and it starts again 2 times. Lift it and it stops.");
    assert!(hands("Glass struck", Some("Rising hum"), 1.0).contains("struck again 2 times"));
    assert_eq!(hands("Black cat", Some("Rising hum"), 0.0), hands("Black cat", None, 1.0), "at depth 0 there is no movement");
}

/// What the page has open for each way of playing a sound is what changes it.
#[test]
fn a_row_is_open_where_it_changes_the_sound() {
    let rows = kept(&["Glass"]);
    let has = |name: &str| rows.iter().find(|l| l.name == name).map(|l| (l.voice, l.breath)).unwrap();
    assert_eq!(["Black cat", "Glass struck", "Glass still"].map(has), [(true, true), (false, false), (false, false)]);
    assert_eq!(["Glass breathed", "Glass voiced"].map(has), [(false, true), (true, false)]);
    let woven = woven("Glass woven");
    assert_eq!((woven.voice, woven.breath), (false, true), "a tap woven with a breath has that breath to turn up");
    assert!(on_the_panels(Some(&woven)).contains("RIGHT the noise"));
}

/// Four recordings are four buttons, and the ways of the one chosen stand under them.
#[test]
fn a_recording_has_one_button_and_its_ways_under_it() {
    let sounds = ["Glass", "Door", "Kettle", "Bird"];
    let of = |name: &str| View { sentences: kept(&sounds), chosen: Some(name.into()), ..view(Stands::Runs(saying())) };
    let h = picture(crate::app::MIN_WINDOW, of("Black cat"));
    all_inside(&h, &["Glass", "Door", "Kettle", "Bird", "Plain", "None", "Details"]);
    assert!(h.query_by_label("struck").is_none(), "the ways of a sound that is not chosen");
    let mut door = of("Door voiced");
    door.sentences.push(woven("Door woven"));
    let h = picture(crate::app::MIN_WINDOW, door);
    all_inside(&h, &["Glass", "Door", "Kettle", "Bird", "struck", "woven", "breathed", "voiced", "still", "Plain", "None", "Details"]);
    let left = |label: &str| h.get_by_label(label).rect().left();
    assert_eq!(left("Glass"), left("struck"));
    assert!(left("struck") < left("woven") && left("woven") < left("breathed"));
}

/// A new player has no sounds, is not asked to choose one, and reads where they are made.
#[test]
fn with_no_sound_kept_the_page_speaks_of_sentences() {
    let of = |sentences| picture(crate::app::MIN_WINDOW, View { sentences, ..view(Stands::Idle) });
    let none = of(phrase::listed(None));
    all_inside(&none, &["None yet. Create, Match a recording makes them.", "Details"]);
    assert!(none.query_by_label_contains(NO_RECORDING).is_none() && none.query_by_label_contains(GET_ONE).is_none(), "those are under Details");
    assert!(none.query_by_label_contains("Choose a sentence. Nothing plays").is_some());
    assert!(of(kept(&["Glass"])).query_by_label_contains("Choose a sentence or a sound. Nothing plays").is_some());
}

/// The page with every row in use, the way a player meets it: nothing past the edge of its window at
/// the app's least size.
#[test]
fn the_page_with_a_character_and_a_movement_at_both_sizes() {
    let dials = PhraseControls { character: Some(PhraseCharacter::Low), amount: 0.7, ..Default::default() };
    let both = View { dials, movement: Some("Breathe".into()), depth: 0.6, ..view(Stands::Runs(saying())) };
    let struck = View { sentences: kept(&["Glass"]), chosen: Some("Glass struck".into()), ..both.clone() };
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        for (name, view) in [("play_page_both", &both), ("play_page_glass", &struck)] {
            let mut h = picture(size, view.clone());
            h.snapshot(format!("{name}{tail}"));
            snapshots.extend(h.take_snapshot_results());
            all_inside(&h, &["Hear it", "Stop", "Melody", "Breath", "Plain", "Low", "None", "Breathe", "Details"]);
        }
    }
}
