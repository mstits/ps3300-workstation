//! A change that brings a movement, by clicks in the window, on the fake synth.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ps3300_audio::{AudioHub, HubInput, Role};
use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::preset::PresetLibrary;
use ps3300_core::trajectory::{NoteSequence, TimedNote};
use ps3300_midi::{Claimant, ConnectionStatus, EngineConfig, EngineStatus, FakeSynth, ProgramImage};
use serde_json::{Value, json};

use super::super::stage_switch::{Manner, StageMode};
use super::super::{AgentNotes, DEFAULT_WINDOW, MIN_WINDOW, OwnRuns};
use super::*;

const LEFT: CcTarget = CcTarget::Panel(0);
const STOP: &str = "Stop Rising hum";
const SUGGESTED: &str = "This changes 2 controls on LEFT and CENTER, and LEFT and CENTER follow Rising hum. RIGHT stays as it is. Attack from take 1.";

/// The window over a fake synth, with its own session of the server and an assistant's.
struct App {
    h: Harness<'static, Ps3300App>,
    agent: Ps3300McpServer,
    synth: FakeSynth,
    /// Where the assistant's calls run, and what they start.
    rt: tokio::runtime::Runtime,
    dir: PathBuf,
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.agent.engine().panic_confirmed(Duration::from_secs(2));
        self.agent.engine().shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The sound at the start, set by hand: what a movement moves stands between two steps.
fn by_hand() -> ProgramImage {
    let mut sound = HardwarePatch::default();
    for p in 0..3u8 {
        sound.set(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)], 90);
        sound.set(CcTarget::Mixer, mixer::CH_ON[usize::from(p)], 127);
        sound.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 70);
    }
    let mut image = ProgramImage::from_patch(&sound);
    for p in 0..3u8 {
        let moved = [(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)]), (CcTarget::Panel(p), panel::DLPF_CUTOFF), (CcTarget::Panel(p), panel::EM_ATTACK)];
        for (target, cc) in moved {
            let x = image.ten_bit(target, cc).unwrap();
            image.set_ten_bit(target, cc, x + 3);
        }
    }
    image
}

impl App {
    fn new(tag: &str, [w, h]: [f32; 2]) -> Self {
        let dir = ps3300_core::test_dir::fresh(&format!("change-follows-{tag}-{w}"));
        std::fs::create_dir_all(&dir).unwrap();
        let synth = FakeSynth::with_panel_response(by_hand());
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, ..Default::default() });
        let library = PresetLibrary::new(dir.join("presets"));
        let agent = Ps3300McpServer::with_hub(Some(&dir), engine.clone(), library.clone(), Arc::new(AudioHub::new()));
        let (stage, own) = (agent.window_session(), agent.window_session());
        let view = Harness::builder().with_size((w, h)).with_pixels_per_point(1.0).wgpu().build_eframe(move |cc| {
            Ps3300App::new(None, cc, engine, library, 3300, true).with_stage_server(stage).with_changes(own)
        });
        let mut app = Self { h: view, agent, synth, rt: tokio::runtime::Runtime::new().unwrap(), dir };
        app.until("the synth is read", |a| a.agent.engine().image_on_synth() == Some(by_hand()));
        // The toolbar and the clock are the same in every picture.
        let status = EngineStatus {
            connection: ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() },
            midi_enabled: true,
            available_ports: vec!["PS-3300 MIDI 1".into()],
            ..app.agent.engine().status()
        };
        app.h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
        app
    }

    /// A frame every 5 ms until `done`, in 10 s at most.
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done(self) {
            assert!(Instant::now() < end, "not in 10 s: {what}. {:?}", self.h.state().test_notice());
            self.h.step();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn click(&mut self, label: &str) {
        self.h.run_steps(3);
        self.h.get_by_label(label).click();
        self.h.run_steps(3);
    }

    fn shows(&self, text: &str) -> bool {
        self.h.query_all_by_label_contains(text).next().is_some()
    }

    fn notice(&self) -> String {
        self.h.state().test_notice().unwrap_or_default()
    }

    /// `name` called by an MCP client over an in-process pipe, as an assistant calls it.
    fn call(&self, name: &'static str, args: Value) -> Result<Value, String> {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParams;
        let served = self.agent.clone();
        self.rt.block_on(async move {
            let (server_end, client_end) = tokio::io::duplex(1 << 16);
            tokio::spawn(async move {
                if let Ok(running) = served.serve(server_end).await {
                    let _ = running.waiting().await;
                }
            });
            let client = ().serve(client_end).await.unwrap();
            let r = client.call_tool(CallToolRequestParams::new(name).with_arguments(args.as_object().cloned().unwrap())).await.unwrap();
            let _ = client.cancel().await;
            let text = r.content[0].as_text().unwrap().text.clone();
            if r.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
        })
    }

    /// The notes the synth was told to start, and those it was told to end.
    fn notes(&self) -> (usize, usize) {
        let received = self.synth.received();
        let on = received.iter().filter(|m| m[0] & 0xF0 == 0x90 && m[2] > 0).count();
        (on, received.iter().filter(|m| matches!(m[0] & 0xF0, 0x80 | 0x90)).count() - on)
    }

    /// Two takes of an assistant's on LEFT and CENTER: the first comes in at once, the second slowly.
    fn two_takes(&mut self) {
        for (name, attack) in [("Quick", 0.05), ("Slow", 0.6)] {
            let before = self.notes().0;
            let on = json!({ "em_attack": attack });
            self.call("apply_semantic_patch", json!({"patch_name": name, "patch": {"panel_1": on, "panel_2": on}})).unwrap();
            self.call("audition_chord", json!({"midi_notes": [57], "hold_ms": 50})).unwrap();
            self.until("the take was played", |a| matches!(a.notes(), (on, off) if on > before && off >= on));
        }
    }

    /// The assistant shows what the whole sentence would do.
    fn suggest(&mut self) {
        let ask = json!({"patch_name": "Quick hum", "keep": "attack from take 1", "follow": "Rising hum", "leave": [3], "dry_run": true});
        self.call("apply_semantic_patch", ask).unwrap();
        self.h.run_steps(4);
    }

    fn at(&self, target: CcTarget, cc: u8) -> u8 {
        self.synth.edit_buffer().unwrap().cc(target, cc).unwrap()
    }

    /// A key held on screen until LEFT's volume has moved with it. The next frame finds no key
    /// pressed and lets it go, so none is drawn before the movement was seen.
    fn play_until_it_moves(&mut self) {
        self.h.state_mut().hold_keys(vec![60]);
        let end = Instant::now() + Duration::from_secs(10);
        while self.at(CcTarget::Mixer, mixer::CH_VOLUME[0]) == 90 {
            assert!(Instant::now() < end, "LEFT does not move");
            std::thread::sleep(Duration::from_millis(5));
        }
        self.h.state_mut().hold_keys(Vec::new());
        self.until("the key is up", |a| matches!(a.notes(), (on, off) if off >= on));
    }

    /// A key of the synth's own instead, which takes nothing from an assistant.
    fn play_the_synth_until_it_moves(&mut self) {
        self.synth.play_key(60, true);
        self.until("LEFT moves", |a| a.at(CcTarget::Mixer, mixer::CH_VOLUME[0]) != 90 && a.at(LEFT, panel::DLPF_CUTOFF) != 70);
        self.synth.play_key(60, false);
        self.until("the key is up", |a| a.agent.engine().status().keyboard_notes_seen.held.is_empty());
    }
}

/// The whole of what a person does: read what the assistant suggests, press "Do it", play a key,
/// and go back. The sound is then as it was before the assistant began, to the last bit.
fn read_followed_and_taken_back(size: [f32; 2], picture: &str) {
    let mut app = App::new("whole", size);
    app.two_takes();
    app.suggest();
    assert!(app.shows("The assistant suggests Quick hum") && app.shows(SUGGESTED));
    app.click("See them");
    assert!(app.shows("CENTER  CUTOFF") || app.shows("CENTER  VOLUME"), "what moves is listed");
    let marked = |a: &App, cc| (0..3).filter(|&p| a.h.state().changes.marks(CcTarget::Panel(p), cc)).collect::<Vec<_>>();
    assert_eq!(marked(&app, panel::EM_ATTACK), [0, 1]);
    app.h.remove_cursor();
    // The panel's lamps blink by the clock, which counts frames here.
    app.h.input_mut().time = Some(60.0);
    app.h.run_steps(4);
    app.h.snapshot(picture);
    app.h.input_mut().time = None;

    app.click("Do it");
    assert!(app.shows(STOP) && app.shows(RETURN), "{}", app.notice());
    assert!(!app.shows("Keep this sound"), "a sound is kept once it holds still");
    assert!(app.notice().contains("Changed 2 controls on LEFT and CENTER, and LEFT and CENTER follow Rising hum."), "{}", app.notice());
    app.play_until_it_moves();
    app.click(RETURN);
    assert!(app.notice().starts_with("Your sound is back.") && app.notice().contains("Rising hum was stopped, or it would move"), "{}", app.notice());
    assert_eq!(app.synth.edit_buffer(), Some(by_hand()));
    app.h.run_steps(3);
    assert!(!app.shows(STOP) && !app.shows(RETURN));
}

#[test]
fn a_suggested_movement_is_read_followed_and_taken_back() {
    read_followed_and_taken_back(DEFAULT_WINDOW, "change_strip_follow");
}

#[test]
fn a_suggested_movement_is_read_followed_and_taken_back_at_the_smallest_size() {
    read_followed_and_taken_back(MIN_WINDOW, "change_strip_follow_min");
}

/// Stop ends the movement and leaves the change. Undo ends it too and takes the change back, all in
/// one press, and a movement alone leaves the undo history as it was.
#[test]
fn stop_leaves_the_change_and_undo_takes_the_whole_request_back() {
    let mut app = App::new("steps", DEFAULT_WINDOW);
    app.two_takes();
    let slow = app.synth.edit_buffer().unwrap();
    app.suggest();
    app.click("Do it");
    app.play_until_it_moves();
    app.click(STOP);
    assert!(app.notice().contains("Rising hum stopped"), "{}", app.notice());
    app.h.run_steps(3);
    assert!(app.shows("Rising hum is over") && app.shows("Keep this sound") && !app.shows(STOP));
    assert_eq!((app.at(LEFT, panel::EM_ATTACK), app.at(CcTarget::Mixer, mixer::CH_VOLUME[0])), (6, 90), "the change stays");
    app.click("Undo");
    app.until("the attack is back", |a| a.at(LEFT, panel::EM_ATTACK) == 76);

    app.suggest();
    app.click("Do it");
    app.play_until_it_moves();
    app.click("Undo");
    assert!(app.notice().contains("Rising hum stopped") && app.notice().contains("Undo: "), "{}", app.notice());
    app.until("the attack is back", |a| a.at(LEFT, panel::EM_ATTACK) == 76);
    let volume = |i: &ProgramImage| i.ten_bit(CcTarget::Mixer, mixer::CH_VOLUME[0]);
    assert_eq!(volume(&app.synth.edit_buffer().unwrap()), volume(&slow));

    app.call("apply_semantic_patch", json!({"patch_name": "Breathe", "follow": "Rising hum", "dry_run": true})).unwrap();
    app.h.run_steps(4);
    app.click("Do it");
    app.play_until_it_moves();
    app.click("Undo");
    assert!(app.notice().contains("Rising hum stopped. The sound is as it was before it"), "{}", app.notice());
    assert_eq!(app.at(LEFT, panel::EM_ATTACK), 76, "no step was taken");
}

/// A movement the assistant started by itself, with no change: the person's way back stops it, and
/// so does "Do it" for the next one. Either way every control is where the person had it, to the
/// last bit, though taking the synth from an assistant ends what it plays on 7-bit steps.
#[test]
fn an_assistants_own_movement_ends_exactly_for_the_person() {
    for next in [false, true] {
        let mut app = App::new(if next { "theirs-next" } else { "theirs" }, DEFAULT_WINDOW);
        app.call("apply_semantic_patch", json!({"patch_name": "Hum", "follow": "Rising hum"})).unwrap();
        app.play_the_synth_until_it_moves();
        if next {
            app.call("apply_semantic_patch", json!({"patch_name": "Breathing", "follow": "Breathe", "dry_run": true})).unwrap();
            app.h.run_steps(4);
            app.click("Do it");
            assert!(app.notice().contains("follow Breathe. Rising hum was stopped for it."), "{}", app.notice());
            app.play_until_it_moves();
        }
        app.click(RETURN);
        assert!(app.notice().contains("Your sound is back. ") && app.notice().contains("was stopped, and the sound is as it was before it."), "{}", app.notice());
        assert_eq!((app.agent.follows(), app.synth.edit_buffer()), (None, Some(by_hand())), "after the next: {next}");
    }
}

/// One press of "Do it" takes the synth from an assistant whose own run plays or whose drone is held,
/// waits for that to end, and plays the movement.
#[test]
fn do_it_over_an_assistants_run_plays_on_the_first_press() {
    for (tool, args) in [
        ("hold_beating_drone", json!({"notes": [{"panel": 1, "key": 60}, {"panel": 2, "key": 60}], "target_hz": 1, "minutes": 1, "put_back": true})),
        ("run_policy", json!({"policy": {"name": "Another", "gesture": {"expression": "Breathe"}}, "duration_s": 60})),
    ] {
        let mut app = App::new(tool, DEFAULT_WINDOW);
        app.two_takes();
        // The input the drone listens to. It hears silence and holds on.
        let (input, mut writer) = HubInput::synthetic("Synthetic synth", 0, 8000);
        app.agent.hub().insert(Role::Synth, input);
        let listens = Arc::new(());
        let still = Arc::downgrade(&listens);
        std::thread::spawn(move || {
            while still.strong_count() > 0 {
                writer.push(&[0.0; 80]);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        app.call(tool, args).unwrap();
        app.until("the assistant's run plays", |a| {
            let engine = a.agent.engine();
            engine.policy_status().is_some_and(|p| !p.from_window) || engine.servo_status().is_some()
        });
        app.suggest();
        app.click("Do it");
        assert_eq!(app.agent.follows().as_deref(), Some("Rising hum"), "{tool}: {}", app.notice());
        assert!(app.notice().contains("must ask again to play") && app.notice().contains("LEFT and CENTER follow Rising hum."), "{tool}: {}", app.notice());
        app.play_until_it_moves();
        app.click(RETURN);
        assert_eq!(app.synth.edit_buffer(), Some(by_hand()), "{tool}");
        drop(listens);
    }
}

/// An assistant's MIDI file of notes alone plays on under every press here, so "Do it" with a
/// movement is refused at once: nothing was stopped that it could wait for.
#[test]
fn do_it_beside_an_assistants_file_of_notes_is_refused_and_changes_nothing() {
    let mut app = App::new("file", DEFAULT_WINDOW);
    app.two_takes();
    app.suggest();
    app.call("release_control", json!({})).unwrap();
    let slow = app.synth.edit_buffer();
    let engine = app.agent.engine().clone();
    let (player, note) = (Claimant { id: 9, label: "MCP session 9".into() }, TimedNote { start_ms: 0, hold_ms: 20_000, note: 67, velocity: 100, panel: Some(2) });
    engine.claim_control(&player, true, Duration::ZERO).unwrap();
    let song = NoteSequence { name: "song".into(), notes: vec![note], controls: vec![] };
    engine.start_playback_for(&player, || engine.play_sequence(song, 0)).unwrap().unwrap();
    let ask = app.agent.change_desk().asked().unwrap().ask;
    let pressed = Instant::now();
    app.h.state_mut().change_pressed(Press::DoIt(Box::new(ask)));
    assert!(pressed.elapsed() < super::super::performances::CLOSE_WAIT, "{:?}", pressed.elapsed());
    assert!(app.notice().contains("Rising hum cannot play: MIDI file song is playing") && app.notice().ends_with("Nothing was changed."), "{}", app.notice());
    assert_eq!((app.agent.follows(), app.synth.edit_buffer()), (None, slow));
    assert!(engine.status().midi_playback.is_some());
}

/// On Stage PATCH ends the movement as its Stop does, which that page has no room for: the change
/// stays, and every knob the movement had goes back to its last bit. A PANIC would leave those on
/// steps. A pedal that turns the mode off does the same. An assistant's own movement ends the same
/// way, and then the PANIC takes the synth from it.
#[test]
fn patch_on_stage_and_a_pedal_end_the_movement_on_its_exact_values() {
    let had = |p: u8| [(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)]), (CcTarget::Panel(p), panel::DLPF_CUTOFF), (CcTarget::Panel(p), panel::SG_FINE)];
    let values = |sound: &ProgramImage| [had(0), had(1)].concat().into_iter().map(|(target, cc)| sound.ten_bit(target, cc)).collect::<Vec<_>>();
    for (tag, theirs, pedal) in [("patch", false, false), ("pedal", false, true), ("patch-theirs", true, false)] {
        let mut app = App::new(tag, DEFAULT_WINDOW);
        app.two_takes();
        app.suggest();
        if theirs {
            app.call("apply_semantic_patch", json!({"patch_name": "Quick hum", "keep": "attack from take 1", "follow": "Rising hum", "leave": [3]})).unwrap();
        } else {
            app.click("Do it");
        }
        app.h.state_mut().stage = true;
        app.h.run_steps(2);
        app.play_the_synth_until_it_moves();
        let panics = app.agent.engine().panic_count();
        if pedal {
            app.h.state_mut().choose_stage_mode(StageMode::Off);
        } else {
            app.click("MODE PATCH");
        }
        let says = if theirs { "PANIC" } else { "Rising hum stopped. Its controls are back where they stood" };
        assert!(app.notice().contains(says), "{tag}: {}", app.notice());
        assert_eq!((app.agent.follows(), app.agent.engine().panic_count() > panics), (None, theirs), "{tag}");
        assert!(app.agent.engine().control_status().lease.is_none(), "{tag}");
        let sound = app.synth.edit_buffer().unwrap();
        assert_eq!((values(&sound), sound.cc(LEFT, panel::EM_ATTACK)), (values(&by_hand()), Some(6)), "{tag}");
    }
}

/// A Stage mode chosen in the window ends the movement the window plays, and so does its close.
#[test]
fn a_stage_mode_and_the_close_end_the_movement() {
    let mut app = App::new("ends", DEFAULT_WINDOW);
    app.two_takes();
    for close in [false, true] {
        app.suggest();
        app.click("Do it");
        assert_eq!(app.agent.follows().as_deref(), Some("Rising hum"), "{}", app.notice());
        app.play_until_it_moves();
        let state = app.h.state_mut();
        if close {
            state.performances.close(state.guard_server.as_ref());
            assert_eq!(app.agent.follows(), None);
        } else {
            // The page that starts one asks first, and is not sent to wait for what its start ends.
            state.stage_switch.draw_movement(&ps3300_core::expression::find("Breathe", None).unwrap(), &Manner::default());
            assert_eq!(state.stage_switch.movement_ready(), Ok(()));
            state.set_stage_by_hand(StageMode::Movement);
            app.until("the other one plays", |a| a.agent.follows().is_none() && a.h.state().stage_switch.movement_runs());
            app.h.state_mut().set_stage_by_hand(StageMode::Off);
        }
        app.until("its controls are back", |a| a.at(CcTarget::Mixer, mixer::CH_VOLUME[0]) == 90);
    }
}

/// How a movement ended is for the strip to say, and not for the place where an opened performance
/// says it. A window with nothing to play one on refuses before anything changes.
#[test]
fn the_strip_speaks_for_a_movement_and_for_a_window_that_cannot_play_one() {
    let mut app = App::new("speaks", DEFAULT_WINDOW);
    app.two_takes();
    app.suggest();
    app.click("Do it");
    app.play_until_it_moves();
    app.click(STOP);
    app.click("Start here");
    app.click("Play");
    assert!(app.shows("Keep it, and open it another day") && !app.shows("It stopped"));

    let mut app = App::new("mute", DEFAULT_WINDOW);
    app.two_takes();
    app.suggest();
    app.h.state_mut().recorder = super::super::recorder::Recorder::new(None);
    app.click("Do it");
    assert!(app.notice().contains("This window cannot play a movement. Nothing was changed."), "{}", app.notice());
    assert_eq!((app.at(LEFT, panel::EM_ATTACK), app.agent.follows()), (76, None));
}

/// While a movement plays and another change is suggested, every button is in reach at the smallest
/// size and none lies on another.
#[test]
fn stop_and_the_way_back_are_in_reach_at_the_smallest_size() {
    let mut app = App::new("reach", MIN_WINDOW);
    app.two_takes();
    app.suggest();
    app.click("Do it");
    app.suggest();
    let buttons = ["Do it", "Not now", "See them", "Keep a part of a take", STOP, RETURN].map(|l| (l, app.h.get_by_label(l).rect()));
    for (i, (label, at)) in buttons.iter().enumerate() {
        assert!(at.left() >= 0. && at.right() <= MIN_WINDOW[0] && at.bottom() < 260., "{label}: {at}");
        for (other, on) in &buttons[..i] {
            assert!(!at.intersects(*on), "{label} lies on {other}");
        }
    }
}
