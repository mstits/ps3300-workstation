use serde_json::{Value, json};

use super::*;
use crate::cables::{JackId, VirtualCable};
use crate::phrase::{self, Meant, PhraseCharacter, PhraseControls, UnitTuning};
use crate::pot_law::InUse;
use crate::{expression, learned};

fn tmp(tag: &str) -> PathBuf {
    let d = crate::test_dir::fresh(&format!("performance-{tag}"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The app's own sentence with another key and other words, so nothing in the app can stand in
/// for it.
fn changed_phrase() -> PhraseFile {
    let mut file = phrase::find("Black cat", None).unwrap().file().clone();
    file.key = 57;
    file.says = "words of the player's own".into();
    file
}

fn saying(name: &str, files: Files) -> Policy {
    Policy::with_files(serde_json::from_value(json!({ "name": "said", "phrase": { "name": name } })).unwrap(), files).unwrap()
}

/// A sound that is not the default one, with a cord a hand has plugged in.
fn sound() -> HardwarePatch {
    let mut patch = HardwarePatch::default();
    patch.metadata.name = "Tin box".into();
    for (i, cc) in panel::TEMPERAMENT.into_iter().enumerate() {
        patch.set(CcTarget::Panel(1), cc, 60 + i as u8);
    }
    let jack = |n: usize| JackId::all().into_iter().filter(move |j| if n == 0 { j.is_output() } else { j.is_input() }).nth(n).unwrap();
    let mut cord = VirtualCable::new(jack(0), jack(1), "a wobble");
    cord.acknowledged_by_user = true;
    patch.virtual_cables.push(cord);
    patch
}

fn here() -> Here {
    Here { unit: Some(unit(1)), per_panel: true, tuning: [None; 3], laws: [PotLaw::Curve; 3], mic: false, call_muted: true, synth_unheard: None }
}

fn unit(member: u16) -> UnitIdentity {
    UnitIdentity::new(format!("Korg PS-3300 number {member}"), &[0x42], 0xEE, member, [3, 0, 1, 0])
}

fn made_here() -> MadeOn {
    MadeOn { unit: Some(unit(1)), per_panel: true, ..Default::default() }
}

fn measured(fine_cents: f32, pots: f32) -> TuningCorrection {
    TuningCorrection { fine_cents, pot_cents: std::array::from_fn(|k| pots + k as f32), ..Default::default() }
}

fn tuned(c: TuningCorrection) -> Tuned {
    Tuned::of(&PanelCorrection { correction: c, age_s: 60, source: crate::profile::CorrectionSource::Session, minutes_since_power_on: Some(50.0) }, 1_000_060)
}

/// Kept with a sentence and a patch from folders that are then deleted, and read by a fresh store:
/// it holds the same, and its first second goes out the same, value for value.
#[test]
fn its_first_second_is_the_same_once_everything_else_is_gone() {
    let (old, new) = (tmp("old"), tmp("new"));
    let text = serde_json::to_string(&changed_phrase()).unwrap();
    std::fs::write(old.join(format!("My line{}", phrase::PHRASE_EXTENSION)), text).unwrap();
    let mut policy = saying("My line", Files { phrases: Some(&phrase::Store::new(old.clone())), ..Default::default() });
    let kept = {
        let mut p = Performance::new(sound(), Some(&policy), made_here());
        p.ten_bit = vec![TenBit { on: CcTarget::Panel(1), cc: panel::TEMPERAMENT[3], value: 507 }];
        p.note_swoop = Some(NoteSwoop { semitones: 1.5, time_ms: 200, easing: Default::default() });
        // The run as the player left it: started without the dials and moved since.
        let set = json!({ "pitch": 0.4, "speed": 1.2, "tract": 0.9, "breath_db": 3.0 });
        p.set_dials(&serde_json::from_value(set.clone()).unwrap(), &GestureMove::default());
        let spec = json!({ "name": "said", "phrase": { "name": "My line", "set": set } });
        policy = Policy::with_files(serde_json::from_value(spec).unwrap(), Files { phrases: Some(&phrase::Store::new(old.clone())), ..Default::default() }).unwrap();
        // Its run had put the keys of that synth in tune.
        let sounds = std::array::from_fn(|i| std::array::from_fn(|k| 0.5 * k as f64 - 6.0 * i as f64));
        let keys = UnitTuning { sounds, meant: Meant { scale: [-13.5; 12], apart: [[0.0; 12], [2.25; 12], [0.0; 12]] } };
        p.made_on.sentence = PhraseTuning { keys: Some(keys), fine_cents: [3.25, -1.5, 0.0] };
        p
    };
    let before = rehearse(&sound(), Some(&policy), kept.made_on.sentence, 57, 5..90, 100);
    assert_ne!(rehearse(&sound(), Some(&policy), PhraseTuning::default(), 57, 5..90, 100).1, before.1);
    assert_eq!(Store::new(new.clone()).keep("Tonight", &kept).unwrap(), "Tonight");
    std::fs::remove_dir_all(&old).unwrap();

    let read = Store::new(new.clone()).load("Tonight").unwrap();
    assert_eq!(read, kept);
    let again = read.plays().unwrap().unwrap();
    let as_saved = [None, None, None];
    let after = rehearse(&read.laid(&as_saved).0, Some(&again), read.sentence(&as_saved), read.try_key(), 5..90, 100);
    let controls = before.1.iter().filter(|s| matches!(s.what, What::Control(..))).count();
    let notes = before.1.iter().filter(|s| matches!(s.what, What::Note(n) if n.panel > 0)).count();
    assert!(controls > 200 && notes > 1, "the second moves: {controls} controls, {notes} notes");
    assert_eq!(after.1, before.1);
    assert!(after.0.same_sound(&before.0));
    std::fs::remove_dir_all(&new).unwrap();
}

#[test]
fn the_copy_it_carries_plays_and_not_the_app_s_own_of_that_name() {
    let mut p = Performance::new(sound(), Some(&saying("Black cat", Files::default())), made_here());
    let own = phrase::find("Black cat", None).unwrap().home_key();
    assert_ne!(own, 57, "the two copies have to differ");
    assert_eq!(p.plays().unwrap().unwrap().performed_phrase().unwrap().home_key(), own);
    p.carried.phrases.insert("Black cat".into(), changed_phrase());
    assert_eq!((p.plays().unwrap().unwrap().performed_phrase().unwrap().home_key(), p.try_key()), (57, 57));
}

#[test]
fn a_learned_character_comes_with_it() {
    let dir = tmp("characters");
    let store = learned::Store::new(dir.clone());
    let mut mine = learned::find("chirp", None).unwrap().character.clone();
    (mine.name, mine.description) = ("mine".into(), "learned here".into());
    store.save(&mine).unwrap();
    let spec = stage_mode("chirp", 0.0, Singing { character: "mine".into(), ..Default::default() }).unwrap();
    let policy = Policy::with_files(spec, Files { characters: Some(&store), ..Default::default() }).unwrap();
    let kept = Performance::new(sound(), Some(&policy), made_here()).to_json().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let read = Performance::from_json(std::str::from_utf8(&kept).unwrap()).unwrap();
    assert_eq!(read.plays().unwrap().unwrap(), policy);
    assert_eq!(read.plays().unwrap().unwrap().performed_character().unwrap().character.description, "learned here");
}

/// The hum itself comes along, with its depth, speed and direction where the player left them. The
/// folder it was kept in is deleted, and a key still says the sentence bent the same way.
#[test]
fn a_kept_movement_comes_with_it() {
    let dir = tmp("movement");
    let store = expression::Store::new(dir.clone());
    let mut mine = (*expression::find("Rising hum", None).unwrap()).clone();
    (mine.name, mine.made_from) = ("my hum".into(), "hummed here".into());
    store.save_new(&mine).unwrap();
    let policy = |gesture: Value| {
        let spec = json!({ "name": "said", "phrase": { "name": "Black cat" }, "gesture": gesture });
        Policy::with_files(serde_json::from_value(spec).unwrap(), Files { expressions: Some(&store), ..Default::default() }).unwrap()
    };
    let begun = policy(json!({ "expression": "my hum", "lanes": ["pitch"] }));
    let left = policy(json!({ "expression": "my hum", "lanes": ["pitch"], "depth": 0.5, "speed": 2.0, "reverse": true }));
    let mut p = Performance::new(sound(), Some(&begun), made_here());
    p.set_dials(&PhraseMove::default(), &GestureMove { depth: Some(0.5), speed: Some(2.0), reverse: Some(true) });
    let text = p.to_json().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    let read = Performance::from_json(std::str::from_utf8(&text).unwrap()).unwrap();
    let again = read.plays().unwrap().unwrap();
    assert_eq!(again.performed_expression().unwrap().made_from, "hummed here");
    let sent = |policy: &Policy| rehearse(&sound(), Some(policy), PhraseTuning::default(), 57, 5..90, 100).1;
    assert_eq!(sent(&again), sent(&left));
    assert_ne!(sent(&again), sent(&begun), "the dials the player moved are in it");
}

/// Both are written out in full, so a dial added to a sentence does not build here until it is kept
/// too.
#[test]
fn every_dial_of_a_sentence_is_kept_and_it_waits_for_a_key() {
    let dials = PhraseControls { pitch: 0.3, speed: 1.4, tract: 0.95, breath_db: -4.0, character: Some(PhraseCharacter::Bright), amount: 0.6 };
    let still = serde_json::to_value(PhraseControls::default()).unwrap();
    for (dial, value) in serde_json::to_value(dials).unwrap().as_object().unwrap() {
        assert_ne!(&still[dial], value, "{dial} is not moved by this test");
    }
    let mut p = Performance::new(sound(), Some(&saying("Black cat", Files::default())), made_here());
    let moved = PhraseMove {
        pitch: Some(0.3),
        speed: Some(1.4),
        tract: Some(0.95),
        breath_db: Some(-4.0),
        character: Some(PhraseCharacter::Bright),
        amount: Some(0.6),
        say: true,
        as_it_was: false,
    };
    p.set_dials(&moved, &GestureMove::default());
    let read = Performance::from_json(std::str::from_utf8(&p.to_json().unwrap()).unwrap()).unwrap();
    assert_eq!(Runner::new(read.plays().unwrap().unwrap()).live_phrase().unwrap().controls, dials);
    let sent = rehearse(&read.patch, read.plays().unwrap().as_ref(), PhraseTuning::default(), 60, 500..501, 100).1;
    assert!(!sent.iter().any(|s| matches!(s.what, What::Note(_))), "it spoke with no key down");
}

#[test]
fn a_file_from_a_newer_app_is_refused_in_words() {
    let dir = tmp("newer");
    let p = Performance::new(sound(), None, made_here());
    let mut newer: Value = serde_json::from_slice(&p.to_json().unwrap()).unwrap();
    newer["version"] = json!(2);
    newer["something_new"] = json!(true);
    std::fs::write(dir.join(format!("Later{EXTENSION}")), newer.to_string()).unwrap();
    let said = Store::new(dir.clone()).load("Later").unwrap_err();
    assert!(said.contains("kept by a newer app") && said.contains("Update the app") && !said.contains("something_new"), "{said}");
    assert_eq!(Store::new(dir.clone()).listed()[0].kept, Err(said));
    for (text, why) in [("{", "not a performance"), (r#"{"format":"ps3300-phrase","version":1}"#, "ps3300-phrase"), (r#"{"format":"ps3300-performance","version":1}"#, "cannot be read")] {
        assert!(Performance::from_json(text).unwrap_err().contains(why), "{text}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn its_format_and_version_are_the_first_lines() {
    let text = String::from_utf8(Performance::new(sound(), None, made_here()).to_json().unwrap()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[..3], ["{", "  \"format\": \"ps3300-performance\",", "  \"version\": 1,"]);
    assert!(lines.len() < 20, "one line for each part: {}", lines.len());
}

#[test]
fn nothing_is_read_or_written_outside_its_folder() {
    let base = tmp("jail");
    let (dir, outside) = (base.join("performances"), base.join("outside.performance.json"));
    std::fs::create_dir_all(&dir).unwrap();
    let store = Store::new(dir.clone());
    let p = Performance::new(sound(), None, made_here());
    std::fs::write(&outside, p.to_json().unwrap()).unwrap();
    for name in ["../outside", "/tmp/outside", "a/b", "", ".hidden", "a.b"] {
        assert!(store.load(name).is_err() && store.keep(name, &p).is_err(), "{name:?}");
    }
    let before = std::fs::read(&outside).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, dir.join(format!("Linked{EXTENSION}"))).unwrap();
        let said = store.load("Linked").unwrap_err();
        assert!(said.contains("outside the allowed directories"), "{said}");
        assert!(store.keep("Linked", &p).is_err());
    }
    assert_eq!(std::fs::read(&outside).unwrap(), before);
    assert_eq!(std::fs::read_dir(&base).unwrap().count(), 2, "nothing new beside the folder");
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_name_in_use_gets_a_number_and_the_first_stays() {
    let dir = tmp("names");
    let store = Store::new(dir.clone());
    let first = Performance::new(sound(), None, made_here());
    let second = Performance::new(HardwarePatch::default(), None, made_here());
    let long = "a".repeat(phrase::NAME_MAX);
    for (name, next) in [("Tonight", "Tonight 2".to_owned()), (long.as_str(), format!("{} 2", "a".repeat(phrase::NAME_MAX - 2)))] {
        assert_eq!(store.keep(name, &first).unwrap(), name);
        assert_eq!(store.keep(name, &second).unwrap(), next);
        assert_eq!((store.load(name).unwrap(), store.load(&next).unwrap()), (first.clone(), second.clone()));
    }
    let said = store.load("Nobody").unwrap_err();
    assert!(said.contains("no performance is called \"Nobody\"") && said.contains("Tonight, Tonight 2"), "{said}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The two files of an export have one name, no other export's and no performance's, also once a file
/// of an earlier one was taken away.
#[test]
fn an_export_is_named_like_no_other_file() {
    let dir = tmp("exports");
    let store = Store::new(dir.clone());
    let p = Performance::new(sound(), None, made_here());
    let kept = [store.keep("Song", &p).unwrap(), store.keep("Song", &p).unwrap()];
    assert_eq!(kept, ["Song", "Song 2"]);
    let mut stems = Vec::new();
    for _ in 0..3 {
        let (text, midi) = store.export("Song", Some(b"MThd"), |shown| format!("beside {}", shown.unwrap())).unwrap();
        let midi = midi.unwrap();
        let name = |path: &std::path::Path| path.file_name().unwrap().to_str().unwrap().to_owned();
        let stem = name(&midi).strip_suffix(".mid").unwrap().to_owned();
        assert_eq!(name(&text), format!("{stem}.settings.txt"));
        assert_eq!(std::fs::read_to_string(&text).unwrap(), format!("beside {}", name(&midi)));
        assert!(!kept.contains(&stem) && !stems.contains(&stem), "{stem} again, after {stems:?}");
        stems.push(stem);
        std::fs::remove_file(&midi).unwrap();
    }
    let (_, none) = store.export("Song", None, |shown| format!("{shown:?}")).unwrap();
    assert_eq!((none, store.listed().len()), (None, 2));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Under another measurement the fitted knobs sound what the saved ones did, and the distance
/// said is how far the saved ones are off.
#[test]
fn a_fit_sounds_the_pitch_that_was_kept() {
    let (old, new) = (measured(4.0, 6.0), measured(-3.0, 18.0));
    let mut p = Performance::new(sound(), None, MadeOn { tuning: [None, Some(tuned(old)), None], ..made_here() });
    p.ten_bit.push(TenBit { on: CcTarget::Panel(1), cc: panel::SG_FINE, value: bipolar_to_ten_bit(9.0, TRIM_CENTS) });
    let now = Here { tuning: [Some(new), Some(new), None], ..here() };
    let [None, Some(fit), None] = p.fit(&now) else { panic!("only CENTER was measured both times: {:?}", p.fit(&now)) };
    assert!((fit.fine_cents - 2.0).abs() < 0.2 && fit.at_the_end.is_empty(), "{fit:?}");
    let (patch, ten) = p.laid(&[None, Some(fit.clone()), None]);
    let fitted = Performance { patch, ten_bit: ten, ..p.clone() };
    let mut off = 0f64;
    for k in 0..12 {
        let pot = |p: &Performance| p.cents(1, panel::TEMPERAMENT[k]);
        let sounds = |p: &Performance, c: &TuningCorrection| pot_sounds(PotLaw::Curve, pot(p), k, Some(c)) + f64::from(p.cents(1, panel::SG_FINE) - c.fine_cents);
        assert!((sounds(&fitted, &new) - sounds(&p, &old)).abs() < 0.3, "class {k}");
        off = off.max((sounds(&p, &new) - sounds(&p, &old)).abs());
    }
    assert!(off > 3.0 && (off - f64::from(fit.apart_cents)).abs() < 0.01, "{off} against {}", fit.apart_cents);
    let said = &check(&p, &now)[0];
    assert!(said.about == About::Tuning && said.says.contains(&format!("up to {off:.0} cents")) && !said.stops_it, "{said:?}");
    let as_saved = p.laid(&[None, None, None]);
    assert!(as_saved.0.same_sound(&p.patch) && as_saved.1 == p.ten_bit);
}

/// A sentence lays FINE at its middle and sets it itself, so the fit has to reach it another way than by the
/// player's knob. With the melody at 0 it holds the key, and that key sounds as it did, whether the run
/// had put the keys in tune or not.
#[test]
fn a_fitted_sentence_sounds_the_pitch_that_was_kept() {
    let old = [measured(4.0, 6.0), measured(-2.0, 1.0), measured(3.0, -5.0)];
    let new = [measured(-9.0, 6.0), measured(8.0, 4.0), measured(-7.0, 2.0)];
    let pots = std::array::from_fn(|i| panel::TEMPERAMENT.map(|cc| cc_to_bipolar(sound().get(CcTarget::Panel(i as u8), cc), TRIM_CENTS)));
    for keys in [None, Some(UnitTuning::new(InUse::CURVE, &pots, &old, Meant::default()))] {
        let made_on = MadeOn { tuning: old.map(|c| Some(tuned(c))), sentence: PhraseTuning { keys, ..Default::default() }, ..made_here() };
        let mut p = Performance::new(sound(), Some(&saying("Black cat", Files::default())), made_on);
        p.set_dials(&PhraseMove { pitch: Some(0.0), ..Default::default() }, &GestureMove::default());
        let p = Performance::from_json(std::str::from_utf8(&p.to_json().unwrap()).unwrap()).unwrap();
        // The cents LEFT and CENTER are off the key 60 on a synth that measures `by`.
        let sounds = |fit: &[Option<PanelFit>; 3], by: &[TuningCorrection; 3]| {
            let (patch, ten_bit) = p.laid(fit);
            let laid = Performance { patch, ten_bit, ..p.clone() };
            let (mut live, sent) = rehearse(&laid.patch, p.plays().unwrap().as_ref(), p.sentence(fit), 60, 5..60, 60);
            for s in &sent {
                if let What::Control(on, cc, value) = s.what {
                    live.set(on, cc, value);
                }
            }
            [0, 1].map(|i| {
                let knob = |cc, range| f64::from(cc_to_bipolar(live.get(CcTarget::Panel(i as u8), cc), range));
                let key = pot_sounds(PotLaw::Curve, laid.cents(i, panel::TEMPERAMENT[0]), 0, Some(&by[i])) - f64::from(by[i].fine_cents);
                key + 100.0 * knob(panel::SG_COARSE, 7.0) + knob(panel::SG_FINE, TRIM_CENTS)
            })
        };
        let as_saved = [None, None, None];
        let fit = p.fit(&Here { tuning: new.map(Some), ..here() });
        let [was, saved, fitted] = [sounds(&as_saved, &old), sounds(&as_saved, &new), sounds(&fit, &new)];
        for i in 0..2 {
            let (in_tune, side) = (keys.is_some(), PANELS[i]);
            assert!((fitted[i] - was[i]).abs() < 1.8, "in tune {in_tune}: {side} is {:.1} cents from where it was", fitted[i] - was[i]);
            assert!((saved[i] - was[i]).abs() > 5.0, "in tune {in_tune}: as saved {side} is only {:.1} cents off", saved[i] - was[i]);
            assert!(!in_tune || was[i].abs() < 1.8, "{side} was kept {:.1} cents from its key", was[i]);
        }
    }
}

#[test]
fn the_same_tuning_moves_nothing() {
    let old = measured(4.0, 6.0);
    let p = Performance::new(HardwarePatch::default(), None, MadeOn { tuning: [Some(tuned(old)); 3], ..made_here() });
    let read = Performance::from_json(std::str::from_utf8(&p.to_json().unwrap()).unwrap()).unwrap();
    assert_eq!(read.made_on.tuning[0].unwrap().measured_at_unix_s, 1_000_000);
    let now = Here { tuning: [Some(old); 3], ..here() };
    assert_eq!((read.fit(&now), check(&read, &now)), ([None, None, None], vec![]));
}

/// Nearer than [`TELL_CENTS`] nothing is asked, so nothing tells the person to choose.
#[test]
fn a_tuning_that_moved_by_less_is_not_mentioned() {
    let said = |cents: f32| {
        let p = Performance::new(HardwarePatch::default(), None, MadeOn { tuning: [Some(tuned(measured(0.0, 0.0))); 3], ..made_here() });
        let now = Here { tuning: [Some(measured(cents, 0.0)); 3], ..here() };
        assert!(p.fit(&now)[0].is_some(), "the knobs still follow it");
        check(&p, &now).len()
    };
    assert_eq!((said(TELL_CENTS * 0.6), said(TELL_CENTS * 2.0)), (0, 1));
}

/// A muted Call is asked for before anything else, and like an ear on the synth only where the synth
/// would say something.
#[test]
fn a_sentence_waits_until_call_is_muted_and_the_synth_is_heard() {
    let open = Here { call_muted: false, per_panel: false, ..here() };
    let mut p = Performance::new(HardwarePatch::default(), Some(&saying("Black cat", Files::default())), made_here());
    let first = &check(&p, &open)[0];
    assert!(first.about == About::Call && first.stops_it && first.says.contains("Mute Call first"), "{first:?}");
    assert_eq!(check(&p, &here()), vec![]);
    let deaf = Here { synth_unheard: Some("Choose the Synth audio input."), ..here() };
    let found = check(&p, &deaf);
    assert!(found.len() == 1 && found[0].about == About::SynthInput && found[0].stops_it, "{found:?}");
    p.policy = None;
    assert!(check(&p, &open).iter().all(|m| m.about != About::Call), "a sound is played from the keys, as any other");
    assert_eq!(check(&p, &deaf), vec![]);
}

/// A mode this app has no name for stops nothing, since what it played is in the file.
#[test]
fn a_stage_mode_of_another_app_is_named_and_stops_nothing() {
    let mut p = Performance::new(HardwarePatch::default(), None, made_here());
    p.assigned.stage_mode = Some("chirp".into());
    assert_eq!(check(&p, &here()), vec![]);
    p.assigned.stage_mode = Some("harp".into());
    let read = Performance::from_json(std::str::from_utf8(&p.to_json().unwrap()).unwrap()).unwrap();
    let found = check(&read, &here());
    assert!(found.len() == 1 && found[0].about == About::StageMode && found[0].says.contains("harp") && !found[0].stops_it, "{found:?}");
}

#[test]
fn what_is_missing_is_said_with_what_to_do() {
    let mut p = Performance::new(sound(), Some(&saying("Black cat", Files::default())), MadeOn { tuning: [Some(tuned(measured(1.0, 2.0))); 3], ..made_here() });
    p.take = Some("/nowhere/take.wav".into());
    let now = Here { unit: Some(unit(2)), per_panel: false, ..here() };
    let found = check(&p, &now);
    let about: Vec<About> = found.iter().map(|m| m.about).collect();
    assert_eq!(about, [About::ChannelMode, About::Synth, About::Tuning, About::Cords, About::Recording]);
    assert_eq!(found.iter().map(|m| m.stops_it).collect::<Vec<_>>(), [true, false, false, false, false], "only what cannot be played stops it");
    assert!(found.iter().all(|m| m.says.ends_with('.') && m.to_do.ends_with('.')), "{found:?}");
    assert!(found[1].says.contains("number 1") && found[2].says.contains("has not been measured"));
    let cord = &p.patch.virtual_cables[0];
    assert!(found[3].says.contains("1 patch cord,") && found[3].to_do.contains(&cord.from.label()) && found[3].to_do.contains(&cord.to.label()), "{:?}", found[3]);
    // The same sentence on the synth it was kept on needs only the cord.
    p.take = None;
    p.made_on.tuning = [None; 3];
    assert_eq!(check(&p, &here()).iter().map(|m| m.about).collect::<Vec<_>>(), [About::Cords]);
    assert!(!p.laid(&[None, None, None]).0.virtual_cables[0].acknowledged_by_user, "a cord plugged then may not be plugged now");
}

/// The Vocoder's words are the voice's, so with no microphone it does not open. Sing sounds from its
/// keys without one, and the person is told.
#[test]
fn a_voice_it_cannot_do_without_stops_it() {
    let stops = |name: &str, mic: bool| {
        let policy = Policy::new(stage_mode(name, 0.0, Singing::default()).unwrap()).unwrap();
        assert!(policy.needs_voice(), "{name}");
        let p = Performance::new(sound(), Some(&policy), made_here());
        check(&p, &Here { mic, ..here() }).into_iter().find(|m| m.about == About::Microphone).map(|m| m.stops_it)
    };
    assert_eq!((stops("vocoder", false), stops("vocoder", true)), (Some(true), None));
    assert_eq!((stops("sing", false), stops("sing", true)), (Some(false), None));
}
