//! "Back to your sound" ends on the player's own sound and no other: through undo and redo, A/B, a
//! policy run, a gesture still playing, a glide and a panel left alone. And the words of a change
//! say all it does.

use std::time::Duration;

use ps3300_core::semantic::SemanticPatch;
use ps3300_core::trajectory::TrajectorySpec;

use super::*;

/// What stands elsewhere in `b` than in `a`, in words.
fn differ(a: &HardwarePatch, b: &HardwarePatch) -> Vec<String> {
    parts::moves(a, b).iter().map(|m| format!("{} {} to {}", m.field(), m.from, m.to)).collect()
}

impl Rig {
    /// An assistant sets `patch`.
    async fn theirs(&self, patch: Value) -> Value {
        self.call("apply_semantic_patch", json!({"patch_name": "Theirs", "patch": patch})).await.unwrap()
    }

    fn back(&self) -> Result<Change, String> {
        self.window.back_to_yours([false; 3])
    }

    fn hear_stored(&self, stored: bool) {
        let e = self.window.engine();
        e.write(|s| s.show_stored(stored, e.route_generation()));
    }
}

/// A sweep of CUTOFF and PEAK on all panels over `ms`.
fn sweep(ms: u64) -> Value {
    json!({"name": "Sweep", "duration_ms": ms, "keyframes": [
        {"time_norm": 0.0, "note_events": []},
        {"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.1, "peak": 0.5}}}
    ]})
}

async fn wait(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// An assistant's change taken back with Undo leaves no way back: what the player does next is
/// theirs, and the assistant's next change starts from it. A redo opens it again. A redo of the
/// player's own work, and an undo past their sound, do not.
#[tokio::test]
async fn an_undone_change_leaves_no_way_back_over_the_players_own_work() {
    let r = Rig::new("undone");
    r.turn(LEFT, panel::DLPF_CUTOFF, 77);
    let first = r.sound();
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    let theirs = r.sound();
    r.step(true);
    assert_eq!((r.way_back(), r.kept()), (None, false));
    r.step(false);
    assert!(r.sound().same_sound(&theirs) && r.way_back().is_some(), "redone, so there is a way back");
    r.step(true);
    r.step(true);
    assert_eq!((r.way_back(), r.kept()), (None, false), "past the player's sound, into their own earlier one");
    r.step(false);
    assert!(r.sound().same_sound(&first) && !r.kept());

    r.turn(RIGHT, panel::EM_DECAY, 5);
    r.turn(LEFT, panel::EM_SUSTAIN, 11);
    let mine = r.sound();
    assert_eq!(r.way_back(), None, "the player's own work");
    r.step(true);
    r.step(false);
    assert_eq!(r.way_back(), None, "undone and redone it is still theirs");
    r.theirs(json!({"panel_1": {"em_attack": 0.9}})).await;
    r.back().unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
}

/// An edit that changes nothing makes no step, so the undo after it takes back the change before it. The
/// player's sound is back then, and the way back is refused because there is nothing left to take back.
#[tokio::test]
async fn an_edit_that_changes_nothing_is_no_step_to_undo() {
    let r = Rig::new("nothing");
    r.turn(LEFT, panel::DLPF_CUTOFF, 77);
    let mine = r.sound();
    let undo = || r.call("undo_or_redo", json!({"direction": "undo"}));
    let restore = || r.call("undo_or_redo", json!({"direction": "restore"}));
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    let theirs = r.sound();
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    assert!(r.sound().same_sound(&theirs) && !theirs.same_sound(&mine));
    undo().await.unwrap();
    assert_eq!((differ(&mine, &r.sound()), r.way_back(), r.kept()), (Vec::new(), None, false));
    let said = restore().await.unwrap_err();
    assert!(said.contains("Nothing"), "{said}");
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
    // With a change of the assistant's still standing after an undo it goes back.
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    r.theirs(json!({"panel_1": {"em_attack": 0.9}})).await;
    undo().await.unwrap();
    assert!(r.sound().same_sound(&theirs) && r.way_back().is_some());
    restore().await.unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
}

/// A gesture of an assistant's that ends where it began leaves no way back over what the player
/// then does by hand.
#[tokio::test]
async fn a_gesture_that_came_home_leaves_no_way_back() {
    let r = Rig::new("home");
    let mine = r.sound();
    let cutoff = SemanticPatch::from_hardware(&mine).panels[0].cutoff;
    let there = json!({"name": "There and back", "duration_ms": 200, "keyframes": [
        {"time_norm": 0.0, "note_events": []},
        {"time_norm": 0.5, "patch_target": {"panel_1": {"cutoff": 0.2}}},
        {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": cutoff}}}
    ]});
    r.call("play_trajectory", json!({"trajectory": there})).await.unwrap();
    wait(500).await;
    assert_eq!(differ(&mine, &r.sound()), [""; 0], "it ended where it began");
    assert!(r.kept());
    r.window.change_desk().before_your_change(r.window.engine());
    r.turn(LEFT, panel::EM_SUSTAIN, 11);
    assert_eq!(r.way_back(), None);
}

/// A return that left RIGHT alone is no whole return, undone and redone either.
#[tokio::test]
async fn a_partial_return_undone_and_redone_keeps_the_way_back() {
    let r = Rig::new("partial");
    let mine = r.sound();
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    r.call("undo_or_redo", json!({"direction": "restore", "leave": [3]})).await.unwrap();
    assert!(r.way_back().is_some(), "RIGHT is still the assistant's");
    r.step(true);
    r.step(false);
    assert_eq!(differ(&mine, &r.sound()).len(), 1);
    assert!(r.way_back().is_some());
    r.back().unwrap();
    assert_eq!((differ(&mine, &r.sound()), r.way_back()), (Vec::new(), None));
}

/// An assistant that undoes two steps, the player's own and the return under it, leaves the way
/// back to the sound with the player's step in it.
#[tokio::test]
async fn an_assistants_undo_over_a_return_keeps_the_players_last_step() {
    let r = Rig::new("two");
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    r.back().unwrap();
    r.turn(RIGHT, panel::EM_DECAY, 5);
    let mine = r.sound();
    r.call("undo_or_redo", json!({"direction": "undo", "steps": 2})).await.unwrap();
    assert!(!r.sound().same_sound(&mine));
    r.back().unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
}

/// While A/B plays the stored sound the player's own is the one set aside. An assistant's change
/// then keeps that one, and the way back and a click in the strip are refused inside the write.
#[tokio::test]
async fn under_ab_your_sound_is_the_one_set_aside() {
    let r = Rig::new("compare");
    r.turn(LEFT, panel::DLPF_CUTOFF, 77);
    r.turn(RIGHT, panel::EM_DECAY, 5);
    let mine = r.sound();
    r.hear_stored(true);
    assert!(!r.sound().same_sound(&mine));
    r.theirs(json!({"all_panels": {"peak": 0.3}})).await;
    r.back().unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);

    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    let theirs = r.sound();
    let ask = Ask { title: "Dark".into(), patch: serde_json::from_value(json!({"all_panels": {"cutoff": 0.1}})).unwrap(), ..Default::default() };
    r.hear_stored(true);
    let heard = r.sound();
    let said = r.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap_err();
    assert!(said.contains("hearing the stored sound") && said.contains("Nothing was changed."), "{said}");
    assert_eq!(r.back().unwrap_err(), STORED);
    assert_eq!(r.window.carry_out(&ask).unwrap_err(), STORED);
    assert!(r.sound().same_sound(&heard));
    r.hear_stored(false);
    assert!(r.sound().same_sound(&theirs));
    r.back().unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
}

/// An assistant's first change while its own policy run holds controls: your sound has them where
/// the run found them, and with the knob the player turned meanwhile. (Under a run of the window's
/// an assistant's change is refused.)
#[tokio::test]
async fn a_change_during_a_run_keeps_the_sound_from_before_it() {
    let r = Rig::on("run", Some(FakeSynth::demo(filled_image(41, "Mine"))));
    wait(300).await;
    let mut mine = r.sound();
    let policy = json!({"name": "moving", "setup": {"all_panels": {"cutoff": 0.9, "em_release": 0.95}}, "rules": [{"id": "v", "input": "time_s",
        "smoothing_ms": 0, "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "peak", "panels": [1]}}]});
    let started = r.call("run_policy", json!({"policy": policy, "duration_s": 30})).await.unwrap();
    wait(500).await;
    assert!(differ(&mine, &r.agent.engine().live_patch()).len() > 5, "the run holds its setup");
    assert_eq!(differ(&mine, &r.sound()), [""; 0], "and none of it is yours");
    r.turn(RIGHT, panel::EM_DECAY, 5);
    mine.set(RIGHT, panel::EM_DECAY, 5);
    r.theirs(json!({"all_panels": {"em_attack": 0.7}})).await;
    r.call("cancel_job", json!({"job_id": started["job_id"]})).await.unwrap();
    for _ in 0..100 {
        if !r.agent.engine().read(SynthEngineState::run_going) {
            break;
        }
        wait(50).await;
    }
    assert_eq!(differ(&mine, &r.sound()).len(), 3, "the run gave its controls back, the assistant's three stay");
    r.back().unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
}

/// The way back ends a gesture or a MIDI file that moves controls, says so, and the sound stays
/// yours. A file of notes alone plays on. The assistant's tool and the window over its own gesture.
#[tokio::test]
async fn the_way_back_ends_a_gesture_that_would_write_over_it() {
    for from_window in [false, true] {
        let r = Rig::on(if from_window { "own-sweep" } else { "sweep" }, Some(FakeSynth::demo(filled_image(41, "Mine"))));
        wait(300).await;
        let mine = r.sound();
        r.theirs(json!({"all_panels": {"em_attack": 0.7}})).await;
        let says = if from_window {
            let spec: TrajectorySpec = serde_json::from_value(sweep(1500)).unwrap();
            r.window.engine().play_trajectory(&spec).unwrap();
            wait(300).await;
            r.back().unwrap().says()
        } else {
            r.call("play_trajectory", json!({"trajectory": sweep(1500)})).await.unwrap();
            wait(300).await;
            r.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap()["says"].as_str().unwrap().to_string()
        };
        assert!(says.contains("Sweep was stopped"), "{says}");
        wait(1600).await;
        assert_eq!((differ(&mine, &r.sound()), r.way_back()), (Vec::new(), None), "window's gesture: {from_window}");
    }

    for moves in [true, false] {
        let r = Rig::on(if moves { "moving-file" } else { "notes-file" }, Some(FakeSynth::demo(filled_image(41, "Mine"))));
        wait(300).await;
        let mine = r.sound();
        r.theirs(json!({"all_panels": {"em_attack": 0.7}})).await;
        // One key for 2 s: 384 ticks at 96 a beat and 120 BPM.
        let track = [0, 0x90, 60, 100, 0x83, 0, 0x80, 60, 0, 0, 0xFF, 0x2F, 0];
        let mut midi = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0\x0D".to_vec();
        midi.extend(track);
        let path = r.dir.join("note.mid");
        std::fs::write(&path, midi).unwrap();
        let mut file = json!({"path": path.display().to_string()});
        if moves {
            file["note_automation"] = json!([{"track": 0, "panel": 1, "at_onset": {"reso_1": 0.1}, "after_ms": 800, "min_hold_ms": 200, "delayed": {"reso_1": 0.4}}]);
        }
        r.call("play_midi_file", file).await.unwrap();
        wait(300).await;
        let says = r.back().unwrap().says();
        assert_eq!(says.contains("was stopped"), moves, "{says}");
        assert_eq!(r.agent.engine().status().midi_playback.is_some(), !moves, "notes alone play on");
        wait(1000).await;
        assert_eq!(differ(&mine, &r.sound()), [""; 0], "a file that moves controls: {moves}");
    }
}

/// An assistant's glide on every key comes off with the way back, set alone or before an edit, and
/// Undo, which does not reach it, leaves the way back open.
#[tokio::test]
async fn the_way_back_takes_an_assistants_glide_off() {
    let r = Rig::new("glide");
    let glide = || r.agent.engine().read(|s| s.note_swoop);
    r.turn(LEFT, panel::DLPF_CUTOFF, 77);
    r.turn(LEFT, panel::EM_SUSTAIN, 11);
    let mine = r.sound();
    r.call("set_note_swoop", json!({"semitones": -7.0})).await.unwrap();
    assert!(glide().is_some() && r.way_back().is_some());
    let says = r.back().unwrap().says();
    assert_eq!((says.as_str(), glide(), r.way_back()), ("No knob moves. The pitch glide is as you had it.", None, None));

    r.call("set_note_swoop", json!({"semitones": -7.0})).await.unwrap();
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    r.step(true);
    assert!(r.sound().same_sound(&mine) && r.way_back().is_some(), "the glide is still on");
    r.step(true);
    let earlier = r.sound();
    assert!(r.way_back().is_some(), "and over the player's earlier sound");
    r.back().unwrap();
    assert_eq!((differ(&earlier, &r.sound()), glide()), (Vec::new(), None));
}

/// The words name what a change does beside moving controls, before and after it is made: the cords
/// off the drawing, and the stored sound, which Undo does not bring back.
#[tokio::test]
async fn the_words_name_the_cords_and_the_stored_sound() {
    let r = Rig::new("words");
    r.window.engine().write(|s| {
        let cords = [JackId::ExtFreqControl(1), JackId::ExtFreqControl(2)].map(|to| VirtualCable::new(JackId::Mg1Out(1), to, "mine"));
        let ids = s.add_cables(cords.to_vec(), false).unwrap();
        s.set_cable_acknowledged(&ids[0], true);
    });
    let look = |patch: Value| r.call("apply_semantic_patch", json!({"patch_name": "A", "dry_run": true, "clear_cables": true, "store_as_reference": true, "patch": patch}));
    let beside = "2 cords leave the drawing. Pull out the one you plugged in. This becomes the stored sound, and Undo does not bring the old one back.";
    look(json!({})).await.unwrap();
    assert_eq!(r.window.change_desk().asked().unwrap().change.says(), format!("No knob moves. {beside}"), "shown though no control moves");
    look(json!({"panel_1": {"em_attack": 0.7}})).await.unwrap();
    let asked = r.window.change_desk().asked().unwrap();
    assert_eq!(asked.change.says(), format!("This changes 1 control on LEFT. {beside}"));
    assert_eq!(r.window.carry_out(&asked.ask).unwrap().says(), format!("Changed 1 control on LEFT. {beside}"));
    assert!(r.agent.engine().live_patch().virtual_cables.is_empty());
}

/// The speaker saver turns a panel left alone down when the others get loud. The words say so and
/// do not say that it stays as it is.
#[tokio::test]
async fn the_words_say_when_the_speaker_saver_turns_a_panel_down() {
    let r = Rig::new("saver");
    let loud = json!({"ch1_volume": 1.0, "ch2_volume": 1.0, "ch3_volume": 1.0});
    r.theirs(json!({"panel_3": {"peak": 0.9, "reso_intensity": 0.9}, "mixer": loud})).await;
    let before = r.sound();
    let hot = |dry: bool| r.call("apply_semantic_patch", json!({"patch_name": "Hot", "dry_run": dry, "leave": [3], "patch": {"all_panels": {"peak": 0.9, "reso_intensity": 0.9}}}));
    for dry in [true, false] {
        let v = hot(dry).await.unwrap();
        let says = v["says"].as_str().unwrap();
        assert!(says.ends_with("The speaker saver turns RIGHT down, and nothing else moves there.") && !says.contains("stays as it is"), "{says}");
    }
    let right: Vec<String> = differ(&before, &r.sound()).into_iter().filter(|m| m.contains("ch3") || m.contains("panel_3")).collect();
    assert_eq!(right.len(), 1, "{right:?}");
}

/// With no assistant anywhere the way back names the person, and a change an assistant suggested
/// and the person made names the assistant.
#[tokio::test]
async fn the_way_back_says_who_changed_the_sound() {
    let r = Rig::new("who");
    let (desk, engine) = (r.window.change_desk(), r.window.engine());
    for attack in [90, 5] {
        r.turn(LEFT, panel::EM_ATTACK, attack);
        desk.played(engine, "you", &[60], false);
    }
    r.window.carry_out(&desk.keep(&[Part::Attack], "take 1", [false; 3]).unwrap()).unwrap();
    r.step(true);
    r.step(false);
    assert_eq!((desk.asked(), r.way_back().unwrap().by), (None, "you".to_string()));

    let r = Rig::new("whose");
    r.call("apply_semantic_patch", json!({"patch_name": "Dark", "dry_run": true, "patch": {"all_panels": {"cutoff": 0.2}}})).await.unwrap();
    r.window.carry_out(&r.window.change_desk().asked().unwrap().ask).unwrap();
    assert_ne!(r.way_back().unwrap().by, "you");
}

/// The way back goes over what the person changed since too. Each text an assistant reads before it
/// takes it says so, and names the undo that leaves the person's changes.
#[tokio::test]
async fn the_way_back_says_that_it_goes_over_the_persons_own_changes() {
    let r = Rig::new("since");
    let mine = r.sound();
    r.theirs(json!({"all_panels": {"cutoff": 0.2}})).await;
    r.turn(RIGHT, panel::EM_DECAY, 5);
    let go_back = r.agent.changes_json()["your_sound"]["go_back"].as_str().unwrap().to_owned();
    let tools = Ps3300McpServer::tool_definitions();
    let undo = tools.iter().find(|t| t.name == "undo_or_redo").unwrap();
    let described = undo.description.as_deref().unwrap();
    for text in [go_back.as_str(), described] {
        assert!(text.contains("over every change since") && text.contains("the person's own too"), "{text}");
    }
    assert!(described.contains("To take back only what an assistant did, use undo with only \"assistant\""), "{described}");
    r.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0], "the person's RIGHT went with it");
}

/// An assistant that loads a whole sound leaves the way back, and so does one that loads the sound
/// that is here already.
#[tokio::test]
async fn an_assistants_load_leaves_the_way_back() {
    let r = Rig::new("loads");
    let mine = r.sound();
    let preset = ps3300_core::factory::factory_presets().into_iter().find(|(_, p)| p.trajectory.is_none()).unwrap().1.name;
    for _ in 0..2 {
        r.call("load_preset", json!({"name": preset})).await.unwrap();
        assert!(r.way_back().is_some());
    }
    r.back().unwrap();
    assert_eq!(differ(&mine, &r.sound()), [""; 0]);
}

/// A look is over once the assistant changes the sound another way. An audition leaves it, and so
/// does an assistant's change what the person asked to see.
#[tokio::test]
async fn an_assistants_look_ends_with_its_next_change() {
    let r = Rig::new("stands");
    let look = json!({"patch_name": "Look", "dry_run": true, "patch": {"all_panels": {"cutoff": 0.2}}});
    let preset = ps3300_core::factory::factory_presets().into_iter().find(|(_, p)| p.trajectory.is_none()).unwrap().1.name;
    for (tool, args) in [("load_preset", json!({"name": preset})), ("play_trajectory", json!({"trajectory": sweep(200)}))] {
        r.call("apply_semantic_patch", look.clone()).await.unwrap();
        r.call("audition_chord", json!({"midi_notes": [57], "hold_ms": 50})).await.unwrap();
        assert!(r.window.change_desk().asked().is_some_and(|a| !a.change.done), "an audition changes nothing");
        r.call(tool, args).await.unwrap();
        assert_eq!(r.window.change_desk().asked(), None, "{tool}");
        wait(300).await;
    }
    let own = Ask { title: "Mine".into(), patch: serde_json::from_value(json!({"panel_1": {"em_attack": 0.77}})).unwrap(), ..Default::default() };
    r.window.preview(&own);
    r.call("set_note_swoop", json!({"semitones": 3.0})).await.unwrap();
    assert!(r.window.change_desk().asked().is_some(), "the person's own request stands");
}
