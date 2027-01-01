//! Keep and Open by clicks in the window, on the fake synth.

use std::sync::atomic::AtomicBool;

use super::*;
use crate::app::stage::tests::window::{Mic, feed};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::Role;
use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::CcTarget;
use ps3300_core::keep::Pin;
use ps3300_core::policy::Policy;
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};
use serde_json::json;

/// The app over the folder `dir`, as it is after a start, with the synth's sound coming in.
struct App {
    h: Harness<'static, Ps3300App>,
    synth: FakeSynth,
    _return: Mic,
}

impl Drop for App {
    fn drop(&mut self) {
        let engine = self.h.state().engine.clone();
        let _ = engine.panic_confirmed(Duration::from_secs(2));
        engine.shutdown();
    }
}

impl App {
    fn start(dir: &std::path::Path) -> Self {
        Self::over(dir, ProgramImage::from_patch(&Default::default()))
    }

    /// The same, over a synth that holds `home`.
    fn over(dir: &std::path::Path, home: ProgramImage) -> Self {
        let synth = FakeSynth::with_panel_response(home);
        // Find a Sound asks which synth it is.
        synth.set_identity(0xEE, 1, [0, 1, 1, 0]);
        // The tuning these tests give was measured under the curve, not under a table of a unit's pots.
        let pot_law = ps3300_core::pot_law::InUse::CURVE;
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, pot_law, ..Default::default() });
        let library = || PresetLibrary::new(dir.join("presets"));
        // The two sessions main.rs gives the window, both the person's own. While main.rs gave it one
        // like an agent's these tests passed and Open ended at once in the app.
        // Call is muted at every launch.
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let heard = feed(&hub, Role::Synth, vec![0.03125; 480], 48_000, Arc::new(AtomicBool::new(true)));
        let stage = Ps3300McpServer::with_hub(Some(dir), engine.clone(), library(), hub).window_session();
        let own = stage.window_session();
        let (e, lib) = (engine.clone(), library());
        let [w, h] = crate::app::DEFAULT_WINDOW;
        let h = Harness::builder()
            .with_size((w, h))
            .build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true).with_stage_server(stage).with_changes(own));
        let mut app = Self { h, synth, _return: heard };
        app.until("the synth is read", |a| a.h.state().engine.has_edit_buffer());
        app.click("Start here");
        app.click("Play");
        app
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < end, "{what}");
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

    fn sentence(&self) -> Option<ps3300_core::phrase::LivePhrase> {
        self.h.state().engine.policy_status().and_then(|p| p.phrase)
    }

    /// A sentence said by the window, as its own control starts one.
    fn say(&mut self, name: &str) {
        let policy = Policy::from_json(&json!({ "name": "said", "phrase": { "name": name } })).unwrap();
        let state = self.h.state();
        let rt = state.recorder.runtime_handle().unwrap();
        let _entered = rt.enter();
        state.guard_server.as_ref().unwrap().start_window_policy(policy, None::<Duration>).unwrap();
        drop(_entered);
        self.until("the sentence stands ready", |a| a.sentence().is_some());
    }

    /// Press a button once it is open to be pressed, wherever its page is scrolled to.
    fn press(&mut self, label: &str) {
        self.until(label, |a| a.h.query_by_label(label).is_some_and(|n| !n.accesskit_node().is_disabled()));
        self.h.get_by_label(label).scroll_to_me();
        self.click(label);
    }

    /// Find a Sound by a recording in `dir`, and have what it finds on the keys. Returns the recording.
    fn find_by_a_recording(&mut self, dir: &Folder) -> PathBuf {
        let recording = dir.0.join("family song.wav");
        std::fs::copy(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav"), &recording).unwrap();
        self.h.state_mut().test_reference_path(&recording);
        for label in ["Analyze path", "3   Review sound • silent", "Try on my keys"] {
            self.press(label);
        }
        recording
    }

    /// Keep a performance, and read its file.
    fn kept(&self, name: &str) -> ps3300_core::performance::Performance {
        let server = self.h.state().guard_server.as_ref().unwrap();
        server.keep_performance(name, Default::default(), false).unwrap();
        server.look_at_performance(name).unwrap().performance
    }

    fn turn_a_knob(&self) {
        let (on, cc) = (CcTarget::Panel(0), panel::DLPF_PEAK);
        self.h.state().engine.write(|s| s.edit("a knob", |p| p.set(on, cc, (p.get(on, cc) + 9) % 90)));
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        let dir = ps3300_core::test_dir::fresh(&format!("window-performances-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The whole of what a person does: a sentence plays, it is kept, the app is closed and started
/// again, and Open brings it back ready to speak.
#[test]
fn a_sentence_is_kept_the_app_restarts_and_open_brings_it_back() {
    let dir = Folder::new("restart");
    let mut app = App::start(&dir.0);
    assert!(app.shows("Play a sentence first") && !app.shows("Kept performances"));
    app.say("Black cat");
    app.h.run_steps(3);
    assert!(app.shows("the black cat slept on the chair"));
    app.h.state_mut().performances.name = "Tonight".into();
    app.click("Keep this performance");
    assert!(app.shows("Kept as Tonight") && app.shows("Kept performances"));
    drop(app);

    let mut app = App::start(&dir.0);
    assert!(app.sentence().is_none() && app.shows("Tonight"));
    app.click("Open");
    app.until("the sentence stands ready", |a| a.sentence().is_some());
    assert!(!app.sentence().unwrap().playing, "it says nothing unasked");
    app.h.run_steps(3);
    assert!(app.shows("Tonight is open. Press a key."));
    // A key pressed on screen plays it, and does not strike the patch beside it. The next frame
    // finds no key pressed and lets it go, so none is drawn while the key has to be heard.
    app.h.state_mut().hold_keys(vec![60]);
    let end = Instant::now() + Duration::from_secs(5);
    while !app.sentence().is_some_and(|p| p.playing && p.key == Some(60)) {
        assert!(Instant::now() < end, "it speaks from the key on screen");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.until("it is silent again", |a| a.sentence().is_some_and(|p| !p.playing));
    app.click("Hear it");
    app.until("it speaks by itself", |a| a.sentence().is_some_and(|p| p.playing));
    app.click("Stop");
    app.until("it has stopped", |a| a.h.state().engine.policy_status().is_none());
    app.until("the window says so", |a| a.shows("Stopped. The sound you opened is still on the synth.") && !a.shows("Tonight is open"));
    assert!(app.synth.edit_buffer().is_some());
}

/// Open while a Stage mode runs turns that mode off first, and a Stage mode chosen later ends what
/// was opened.
#[test]
fn a_stage_mode_and_an_open_performance_take_turns() {
    let dir = Folder::new("turns");
    let mut app = App::start(&dir.0);
    app.say("Fresh bread");
    app.h.state_mut().performances.name = "Bread".into();
    app.click("Keep this performance");
    app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
    app.until("the first run is over", |a| a.h.state().engine.policy_status().is_none());
    app.h.state_mut().start_stage_mode(stage_switch::StageMode::Chirp);
    app.until("Chirp runs", |a| a.h.state().stage_switch.run().is_some());
    app.click("Open");
    app.until("the sentence stands ready", |a| a.sentence().is_some());
    assert!(!app.shows("runs at a time"));
    assert_eq!(app.h.state().stage_switch.mode(), stage_switch::StageMode::Off);
    let run = app.h.state().performances.run.clone().unwrap();
    app.h.state_mut().start_stage_mode(stage_switch::StageMode::Chirp);
    let server = app.h.state().guard_server.clone().unwrap();
    app.until("the sentence is over, and its job too", |a| a.sentence().is_none() && server.window_policy_ended(&run).is_some());
    assert!(server.window_policy_ended(&run).unwrap().contains("a Stage mode was chosen"));
}

/// So do a sentence of the Saved speech page and one that was kept. The synth has values between two
/// MIDI steps, so each has an exact return to wait for before the next can start. With a key still
/// down Open says at once what to do.
#[test]
fn saved_speech_and_an_open_performance_take_turns() {
    let dir = Folder::new("both");
    let mut home = ProgramImage::from_patch(&Default::default());
    for (p, cc, value) in [(0, panel::SG_FINE, 536), (1, panel::DLPF_CUTOFF, 701)] {
        assert!(home.set_ten_bit(CcTarget::Panel(p), cc, value));
    }
    let mut app = App::over(&dir.0, home);
    app.click("Transform");
    app.click("Play from the keys");
    app.click("Black cat");
    app.click("Hear it");
    app.until("the page's own sentence speaks", |a| a.sentence().is_some_and(|p| p.playing));
    app.click("Play");
    app.h.state_mut().performances.name = "My first".into();
    app.click("Keep this performance");
    app.synth.play_key(60, true);
    app.until("the key is down", |a| !a.h.state().engine.status().keyboard_notes_seen.held.is_empty());
    let pressed = Instant::now();
    app.click("Open");
    assert!(app.shows("Lift your hands from the keys, then press Open again."), "{:?}", app.h.state().performances.said);
    assert!(pressed.elapsed() < CLOSE_WAIT, "the window stood still");
    app.synth.play_key(60, false);
    app.until("the page's own sentence is over", |a| a.h.state().stage_switch.sentence_stands() == stage_switch::Stands::Idle);

    app.click("Transform");
    app.click("Play from the keys");
    app.click("Hear it");
    app.until("it speaks again", |a| a.sentence().is_some_and(|p| p.playing));
    app.click("Play");
    app.click("Open");
    assert!(app.h.state().performances.run.is_some(), "one press opens it: {:?}", app.h.state().performances.said);
    app.until("the kept one stands ready", |a| a.sentence().is_some_and(|p| !p.playing));
    let run = app.h.state().performances.run.clone().unwrap();

    app.click("Transform");
    app.click("Play from the keys");
    app.click("Hear it");
    app.until("the page's own sentence speaks in its place", |a| {
        matches!(a.h.state().stage_switch.sentence_stands(), stage_switch::Stands::Runs(live) if live.playing)
    });
    let server = app.h.state().guard_server.clone().unwrap();
    assert!(server.window_policy_ended(&run).unwrap().contains("a Stage mode was chosen"));
}

/// Call opened over a kept sentence: silent under the key, over at the lift, and the way on is on the page.
#[test]
fn call_ends_what_was_opened_and_the_page_offers_the_way_on() {
    const OVER: &str = "It stopped: Call was opened. Mute Call, then press Open again.";
    let dir = Folder::new("call-opened");
    let mut app = App::start(&dir.0);
    app.say("Black cat");
    app.h.state_mut().performances.name = "My first".into();
    app.click("Keep this performance");
    app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
    app.until("the first run is over", |a| a.h.state().engine.policy_status().is_none());
    app.click("Open");
    app.until("the kept one stands ready", |a| a.h.state().performances.run.is_some() && a.sentence().is_some_and(|p| !p.playing));
    app.synth.play_key(60, true);
    app.until("it speaks", |a| a.sentence().is_some_and(|p| p.playing));
    let hub = app.h.state().hub.clone();
    hub.set_call_private(false);
    app.until("the page says why it is silent", |a| a.shows("Call was opened, so it went silent. Release the keys to finish."));
    assert!(!app.shows("Press a key."));
    app.synth.play_key(60, false);
    app.until("it is over", |a| a.shows(OVER));
    assert!(!hub.call_private());
    app.click("Mute Call");
    assert!(hub.call_private() && app.shows("Press Open again."), "{:?}", app.h.state().performances.said);
    app.click("Open");
    app.until("it stands ready again", |a| a.sentence().is_some_and(|p| !p.playing));
    assert!(!app.shows(OVER));

    // Opened over one that Stop ends already, Call is named too.
    app.synth.play_key(60, true);
    app.until("it speaks again", |a| a.sentence().is_some_and(|p| p.playing));
    app.click("Stop");
    app.until("it waits for the key", |a| a.shows("Release the keys to finish."));
    hub.set_call_private(false);
    app.until("the page names Call", |a| a.shows("Call is open. Release the keys, or people on the call can hear the synth."));
    app.synth.play_key(60, false);
    app.until("it has stopped", |a| a.h.state().engine.policy_status().is_none());
}

/// A dial of Saved speech turned after the sentence was over is kept as the page shows it.
#[test]
fn a_dial_turned_after_the_sentence_is_kept_too() {
    let dir = Folder::new("dial-after");
    let mut app = App::start(&dir.0);
    for label in ["Transform", "Play from the keys", "Black cat", "Hear it"] {
        app.click(label);
    }
    app.until("the sentence speaks", |a| a.sentence().is_some_and(|p| p.playing));
    app.click("Stop");
    app.until("it is over", |a| a.h.state().stage_switch.sentence_stands() == stage_switch::Stands::Idle);
    let shown = ps3300_core::phrase::PhraseControls { pitch: 0.0, ..Default::default() };
    app.h.state_mut().stage_switch.turn_sentence(shown);
    app.click("Play");
    app.h.state_mut().performances.name = "One note".into();
    app.click("Keep this performance");
    let kept = |app: &App, name: &str| {
        let look = app.h.state().guard_server.as_ref().unwrap().look_at_performance(name).unwrap();
        look.performance.policy.unwrap().phrase.unwrap().set
    };
    let set = kept(&app, "One note");
    assert_eq!((set.pitch, set.speed), (Some(0.0), Some(1.0)));

    // Once it was opened, that run is the last one, and the dials of the page are not its dials.
    app.h.state_mut().stage_switch.turn_sentence(Default::default());
    app.click("Open");
    app.until("the kept one stands ready", |a| a.sentence().is_some());
    app.click("Stop");
    app.until("it has stopped", |a| a.h.state().engine.policy_status().is_none());
    app.h.state_mut().performances.name = "Again".into();
    app.click("Keep this performance");
    assert_eq!(kept(&app, "Again").pitch, Some(0.0));
}

/// Export writes its two files beside the performance and says where.
#[test]
fn export_writes_the_files_and_says_where() {
    let dir = Folder::new("export");
    let mut app = App::start(&dir.0);
    app.h.state_mut().performances.name = "Plain".into();
    app.click("Keep this performance");
    app.click("Export");
    for file in ["Plain (export).settings.txt", "Plain (export).mid"] {
        assert!(dir.0.join("performances").join(file).is_file() && app.shows(file), "{file}: {:?}", app.h.state().performances.said);
    }
    assert!(app.shows("Wrote "));
}

/// Stop with a key down silences the sentence and leaves its run waiting for the lift. The page says so,
/// and once it is over how to get the sound from before Open.
#[test]
fn stop_asks_for_the_lift_and_then_says_how_to_go_back() {
    let dir = Folder::new("lift");
    let mut app = App::with_one_open(&dir);
    for at_once in [false, true] {
        app.synth.play_key(60, true);
        app.until("the key says it", |a| a.sentence().is_some_and(|p| p.playing));
        app.click("Stop");
        assert!(app.shows("Release the keys to finish."));
        assert!(!app.shows("Press a key") && !app.shows("Hear it"));
        assert!(app.sentence().is_some(), "it waits for the lift");
        if at_once {
            app.click("Stop now");
        } else {
            app.synth.play_key(60, false);
        }
        app.until("it is over", |a| a.shows("Stopped. The sound you opened is still on the synth. Undo brings back the one from before."));
        app.synth.play_key(60, false);
        app.click("Open");
        app.until("the sentence stands ready", |a| a.sentence().is_some());
        app.h.run_steps(3);
        assert!(app.shows("Tonight is open. Press a key."), "nothing of the stop is left");
    }
    app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
    app.until("the page says why it ended", |a| a.shows("It stopped: "));
    let (said, _) = app.h.state().performances.said.clone().unwrap();
    assert!(!said.contains("policy"), "{said}");
}

/// What the page says after Stop is so: one press of Undo brings back the sound from before Open.
#[test]
fn one_press_of_undo_after_stop_brings_back_the_sound_from_before() {
    let dir = Folder::new("undo");
    let mut app = App::with_one_open(&dir);
    app.click("Stop");
    app.until("it has stopped", |a| a.h.state().engine.policy_status().is_none());
    let mut before = ps3300_core::hardware::HardwarePatch::default();
    before.set(CcTarget::Panel(0), panel::DLPF_PEAK, 31);
    app.h.state().engine.write(|s| s.load_patch("Load preset: Mine", before.clone()));
    app.click("Open");
    app.until("the sentence stands ready", |a| a.sentence().is_some());
    app.click("Stop");
    app.until("the page says how to go back", |a| a.shows("Undo brings back the one from before."));
    assert_ne!(app.h.state().engine.live_patch(), before, "the sound it opened is still on the synth");
    app.click("Undo");
    assert_eq!(app.h.state().engine.live_patch(), before, "after one press: {:?}", app.h.state().test_notice());
}

/// A Stage mode that runs is kept with the character it performs, and opens with the Stage switch off.
#[test]
fn a_stage_mode_is_kept_with_its_character() {
    let dir = Folder::new("stage");
    let mut app = App::start(&dir.0);
    app.h.state_mut().start_stage_mode(stage_switch::StageMode::Chirp);
    app.until("Chirp runs", |a| a.h.state().stage_switch.run().is_some());
    app.h.state_mut().performances.name = "Chirp".into();
    app.click("Keep this performance");
    let kept = app.h.state().guard_server.as_ref().unwrap().look_at_performance("Chirp").unwrap().performance;
    assert_eq!(kept.assigned.stage_mode.as_deref(), Some("chirp"));
    assert!(kept.plays().unwrap().unwrap().performed_character().is_some());
    app.click("Open");
    app.until("it plays", |a| a.h.state().performances.run.is_some() && a.h.state().engine.policy_status().is_some_and(|p| p.from_window));
    assert_eq!(app.h.state().stage_switch.mode(), stage_switch::StageMode::Off);
    app.h.run_steps(3);
    assert!(app.shows("Chirp is open. Press a key.") && !app.shows("Hear it"), "it has no sentence to say");
}

/// A mode of the window's own has no name a file knows, and what stands is kept all the same.
#[test]
fn a_mode_no_file_names_is_no_reason_to_refuse() {
    let dir = Folder::new("witness");
    let mut app = App::start(&dir.0);
    app.h.state_mut().start_stage_mode(stage_switch::StageMode::Witness);
    assert_eq!(app.h.state().stage_switch.mode(), stage_switch::StageMode::Witness);
    app.h.state_mut().performances.name = "Pair".into();
    app.h.state_mut().performances.sound_only = true;
    app.click("Keep this performance");
    assert!(app.shows("Kept as Pair"));
    let kept = app.h.state().guard_server.as_ref().unwrap().look_at_performance("Pair").unwrap().performance;
    assert_eq!(kept.assigned.stage_mode, None);
    assert!(!app.h.state().performances.sound_only, "the next one is kept whole");
}

/// Measured again since it was kept: the window asks which tuning, and nothing moves before the
/// answer.
#[test]
fn another_tuning_is_asked_about() {
    let dir = Folder::new("tuning");
    let mut app = App::start(&dir.0);
    let measured = |app: &App, cents: f32| {
        let c = ps3300_core::scala::TuningCorrection { fine_cents: cents, ..Default::default() };
        app.h.state().engine.record_session_tuning([Some(c); 3], Instant::now(), None);
    };
    measured(&app, 0.0);
    app.h.state_mut().performances.name = "In tune".into();
    app.click("Keep this performance");
    let fine = |app: &App| app.h.state().engine.live_patch().panels.map(|p| p[usize::from(ps3300_core::cc::panel::SG_FINE)]);
    let kept = fine(&app);
    measured(&app, 30.0);
    app.click("Open");
    assert!(app.shows("Fitted to today") && app.shows("As saved"));
    assert_eq!(fine(&app), kept, "nothing moves before the answer");
    app.h.get_by_role_and_label(egui::accesskit::Role::Button, "Fitted to today").click();
    app.h.run_steps(3);
    assert!(app.shows("In tune is on the synth") && !app.shows("Fitted to today"));
    assert_ne!(fine(&app), kept, "FINE follows the tuning measured today");
}

/// The drift the Macros menu sets is there on purpose: a sentence put in tune by the calibration keeps it.
/// Equal Temp takes it out again. Seen failing with the button setting the pots and saying nothing of it.
#[test]
fn a_sentence_keeps_the_drift_of_the_macros_menu() {
    let dir = Folder::new("drift");
    let mut app = App::start(&dir.0);
    app.h.state().engine.record_session_tuning([Some(Default::default()); 3], Instant::now(), None);
    let drift = Temperament::Vintage1977Drift { seed: 1977, max_cents: 3.0 };
    for (button, sets, name) in [("1977 Drift", drift, "Drifting"), ("Equal Temp", Temperament::Equal, "Still")] {
        app.click("Macros");
        app.click(button);
        app.say("Black cat");
        app.h.state_mut().performances.name = name.into();
        app.click("Keep this performance");
        let look = app.h.state().guard_server.as_ref().unwrap().look_at_performance(name).unwrap();
        let meant = look.performance.made_on.sentence.keys.expect("the calibration is fresh").meant;
        for (p, apart) in meant.apart.iter().enumerate() {
            let near = apart.iter().zip(sets.offsets(2, p)).all(|(is, set)| (is - f64::from(set)).abs() < 1e-6);
            assert!(near, "{button}, panel {p}: {apart:.2?}");
        }
        app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
        app.until("the run is over", |a| a.h.state().engine.policy_status().is_none());
    }
}

impl App {
    /// A sentence kept as "Tonight", and opened.
    fn with_one_open(dir: &Folder) -> Self {
        let mut app = App::start(&dir.0);
        app.say("Black cat");
        app.h.state_mut().performances.name = "Tonight".into();
        app.click("Keep this performance");
        app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
        app.until("the first run is over", |a| a.h.state().engine.policy_status().is_none());
        app.click("Open");
        app.until("the sentence stands ready", |a| a.sentence().is_some());
        app
    }

    /// `keys` down on screen for `frames` frames of 10 ms.
    fn hold(&mut self, keys: &[u8], frames: usize) {
        for _ in 0..frames {
            self.h.state_mut().hold_keys(keys.to_vec());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Hold `key` on screen until the sentence speaks from it.
    fn speak_from(&mut self, key: u8) {
        let end = Instant::now() + Duration::from_secs(5);
        while !self.sentence().is_some_and(|p| p.playing) {
            assert!(Instant::now() < end, "it speaks from the key on screen");
            self.hold(&[key], 1);
        }
    }

    /// The notes the window itself has struck since the synth had received `from` messages.
    fn struck_since(&self, from: usize) -> Vec<Vec<u8>> {
        let of_window = |m: &Vec<u8>| m[0] & 0xf0 == 0x90 && m[2] == front_panel::KEY_VELOCITY;
        self.synth.received_since(from).into_iter().filter(of_window).collect()
    }
}

/// A finger still on the key when the run ends is no press of the patch, whether a PANIC ended it, as
/// the level guard's does, or it was stopped by name. Pressed again, it plays the patch.
#[test]
fn a_key_still_down_when_the_run_ends_strikes_nothing() {
    let dir = Folder::new("still-down");
    let mut app = App::with_one_open(&dir);
    for by_panic in [true, false] {
        app.speak_from(60);
        let from = app.synth.received().len();
        if by_panic {
            app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
        } else {
            let state = app.h.state_mut();
            state.performances.end(state.guard_server.as_ref(), "a Stage mode was chosen");
        }
        app.hold(&[60], 60);
        assert_eq!(app.struck_since(from), Vec::<Vec<u8>>::new(), "ended by a PANIC: {by_panic}");
        app.hold(&[], 3);
        app.hold(&[60], 10);
        assert!(!app.struck_since(from).is_empty(), "pressed again it plays the patch");
        app.hold(&[], 3);
        app.click("Open");
        app.until("the sentence stands ready", |a| a.sentence().is_some());
    }
}

/// It is the person's own run: it plays until Stop however long that is, takes no lease from anyone,
/// and opens again.
#[test]
fn what_is_opened_plays_until_stop_and_opens_again() {
    let dir = Folder::new("until-stop");
    let mut app = App::with_one_open(&dir);
    for again in [false, true] {
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            app.h.step();
            assert!(app.sentence().is_some(), "it ended by itself, opened again: {again}");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(app.shows("Tonight is open. Press a key."));
        assert!(app.h.state().engine.control_status().lease.is_none());
        app.click("Stop");
        app.until("it has stopped", |a| a.h.state().engine.policy_status().is_none());
        app.click("Open");
        app.until("the sentence stands ready", |a| a.sentence().is_some());
    }
}

/// With Call open a kept sentence is refused as Saved speech refuses one, with the button that mutes
/// Call. Then it opens.
#[test]
fn open_asks_for_a_muted_call_and_offers_it() {
    let dir = Folder::new("call");
    let mut app = App::with_one_open(&dir);
    app.click("Stop");
    app.until("it has stopped, and its job is over", |a| a.h.state().performances.run.is_none());
    app.h.state().hub.set_call_private(false);
    app.h.run_steps(3);
    assert!(!app.shows("Mute Call"));
    app.click("Open");
    assert!(app.shows("Mute Call first, so that nobody on a call hears this."));
    assert!(app.sentence().is_none() && app.h.state().performances.run.is_none(), "it opened into the call");
    app.click("Mute Call");
    assert!(app.h.state().hub.call_private() && app.shows("Press Open again."));
    app.click("Open");
    app.until("the sentence stands ready", |a| a.sentence().is_some());
    assert!(!app.shows("Mute Call"));
}

/// The app's own start gives the window the two sessions these tests do.
#[test]
fn main_gives_the_window_the_sessions_these_tests_do() {
    let main = include_str!("../../main.rs");
    for line in ["let stage_server = server.window_session();", "let own = self.stage_server.window_session();", ".with_stage_server(self.stage_server)", ".with_changes(own)"] {
        assert!(main.contains(line), "main.rs no longer has {line}");
    }
}

/// On Stage too the key that plays it is drawn as down, and nothing asks for it to be pressed again.
#[test]
fn stage_shows_the_key_that_plays_what_was_opened() {
    let dir = Folder::new("on-stage");
    let mut app = App::with_one_open(&dir);
    app.h.state_mut().stage = true;
    app.h.run_steps(2);
    app.hold(&[60], 1);
    app.h.step();
    let player = app.h.state().stage_page.test_player();
    assert_eq!((player.held.as_slice(), player.forgotten), ([60u8].as_slice(), false));
}

/// What cannot be opened is refused before anything ends for it.
#[test]
fn a_refused_open_leaves_what_plays() {
    let dir = Folder::new("refused");
    let mut app = App::with_one_open(&dir);
    let spec = ps3300_core::policy::stage_mode("vocoder", 0.0, ps3300_core::settings::Singing::default()).unwrap();
    let voice = ps3300_core::performance::Performance::new(Default::default(), Some(&Policy::new(spec).unwrap()), Default::default());
    app.h.state().guard_server.as_ref().unwrap().performance_store().unwrap().keep("Needs a voice", &voice).unwrap();
    app.h.state_mut().performance_pressed(Press::Look("Needs a voice".into()));
    app.h.run_steps(30);
    std::thread::sleep(Duration::from_millis(300));
    assert!(app.shows("no microphone is open"), "{:?}", app.h.state().performances.said);
    assert!(app.sentence().is_some(), "the performance that was open has ended");
    assert!(app.shows("Tonight is open. Press a key.") && !app.shows("Needs a voice is open"));
}

/// The movement a change brings takes the place of what was opened. Nothing of that stays: not a Stop
/// that waits for the keys, nor the buttons of a refusal that is no longer shown.
#[test]
fn a_movement_leaves_nothing_of_what_was_opened() {
    let mut p = Performances { name: "Ton".into(), rests: true, choosing: true, mute_call: true, let_go: vec![Pin::Panel(0)], ..Default::default() };
    p.follow("job-2".into());
    assert_eq!((p.name.as_str(), p.run.as_deref()), ("Ton", Some("job-2")), "the name being typed stays");
    assert!(!p.rests && !p.choosing && !p.mute_call && p.let_go.is_empty());
}

impl App {
    fn keep(&self, pins: &[Pin]) {
        self.h.state().engine.write(|s| pins.iter().for_each(|&pin| _ = s.keep(pin)));
    }

    fn pins(&self) -> Vec<Pin> {
        self.h.state().engine.read(|s| s.hands.pins().to_vec())
    }
}

/// What the person keeps and its sentence has to change is named before anything ends for it. One
/// button lets go of that alone, and then Open opens it.
#[test]
fn what_is_kept_in_its_way_is_named_and_one_button_lets_go_of_that_alone() {
    let dir = Folder::new("kept");
    let mut app = App::with_one_open(&dir);
    let run = app.h.state().performances.run.clone();
    let clock = Pin::Control(CcTarget::Mixer, mixer::SH_CLOCK);
    app.keep(&[Pin::Panel(0), clock]);
    app.click("Open");
    assert!(app.shows("You keep LEFT as it is, and this has to change it."), "{:?}", app.h.state().performances.said);
    assert!(app.sentence().is_some() && app.h.state().performances.run == run, "what was open plays on");
    app.click("Let go of LEFT");
    assert_eq!(app.pins(), [clock]);
    assert!(app.shows("Press Open again.") && !app.shows("You keep LEFT") && !app.shows("Let go of"));
    app.click("Open");
    app.until("it is open again", |a| a.sentence().is_some() && a.h.state().performances.run != run);
    assert!(app.shows("Tonight is open. Press a key."));
}

/// Open lays the whole of its sound first, over what is kept too. So a kept attack is in the way where
/// that sound has another one than its sentence, whatever the synth holds now.
#[test]
fn a_kept_attack_is_held_against_the_sound_that_open_lays() {
    let dir = Folder::new("kept-attack");
    let mut app = App::with_one_open(&dir);
    app.click("Stop");
    app.until("it has stopped", |a| a.h.state().performances.run.is_none() && a.h.state().engine.policy_status().is_none());
    let sentence = app.h.state().guard_server.as_ref().unwrap().look_at_performance("Tonight").unwrap().performance.plays().unwrap().unwrap();
    let engine = app.h.state().engine.clone();
    engine.write(|s| s.set_ccs_live(&sentence.setup_beside_rules(&s.live_patch)));
    app.keep(&[Pin::Attack(0), Pin::Attack(1), Pin::Attack(2)]);
    app.click("Open");
    assert!(app.shows("You keep the attack as it is, and this has to change it."), "{:?}", app.h.state().performances.said);
    app.click("Let go of the attack");
    assert_eq!(app.pins(), []);
    app.click("Open");
    app.until("it is open again", |a| a.sentence().is_some());
}

/// One press takes the synth from an agent whose kept sentence runs, waits for that run to end, and
/// opens the person's.
#[test]
fn open_over_an_agent_s_run_opens() {
    let dir = Folder::new("agent");
    let mut app = App::with_one_open(&dir);
    app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
    app.until("no job of the window runs", |a| a.h.state().performances.run.is_none() && !a.h.state().engine.policy_return().0);
    let agent = app.h.state().guard_server.as_ref().unwrap().new_session();
    let rt = app.h.state().recorder.runtime_handle().unwrap();
    {
        let _entered = rt.enter();
        agent.open_performance("Tonight", Tuning::AsSaved, Duration::from_secs(30)).unwrap();
    }
    app.until("the agent's sentence stands ready", |a| a.h.state().engine.policy_status().is_some_and(|p| !p.from_window && p.phrase.is_some()));
    app.h.state_mut().performance_pressed(Press::Look("Tonight".into()));
    let said = app.h.state().performances.said.clone();
    assert!(app.h.state().performances.run.is_some(), "the agent's run was ended, and Open says {said:?}");
    app.until("the person's own stands ready", |a| a.h.state().engine.policy_status().is_some_and(|p| p.from_window && p.phrase.is_some()));
}

/// The question is answered, so nothing on screen still asks it.
#[test]
fn as_saved_leaves_no_word_about_a_button_that_is_gone() {
    let dir = Folder::new("answered");
    let mut app = App::start(&dir.0);
    let measured = |app: &App, cents: f32| {
        let c = ps3300_core::scala::TuningCorrection { fine_cents: cents, ..Default::default() };
        app.h.state().engine.record_session_tuning([Some(c); 3], Instant::now(), None);
    };
    measured(&app, 0.0);
    app.h.state_mut().performances.name = "In tune".into();
    app.click("Keep this performance");
    // Nearer than the window asks about: it opens at once and says nothing of it.
    measured(&app, 0.3);
    app.click("Open");
    assert!(app.shows("In tune is on the synth") && !app.shows("measured again since"));
    measured(&app, 30.0);
    app.click("Open");
    assert!(app.shows("Choose \"Fitted to today\""));
    app.h.get_by_role_and_label(egui::accesskit::Role::Button, "As saved").click();
    app.h.run_steps(3);
    assert!(app.shows("In tune is on the synth") && app.shows("up to 30 cents"));
    assert!(!app.shows("Choose \"Fitted to today\""), "it still says to choose, and both buttons are gone");
}

/// A sound found by a recording names it once it is kept, and with the recording gone Open says so and
/// the sound is on the synth all the same. The sound it was found on names none, before and after, and
/// Open says nothing of one. Seen failing with Find a Sound telling nobody, and with the sound that was
/// taken back still naming it.
#[test]
fn a_sound_found_by_a_recording_names_it_and_opens_without_it() {
    let dir = Folder::new("found");
    let mut app = App::start(&dir.0);
    assert_eq!(app.kept("Plain").take, None);
    let recording = app.find_by_a_recording(&dir);
    let found = app.kept("Found");
    assert_eq!(found.take.as_deref(), Some(recording.as_path()));
    app.press("Return to original");
    assert_eq!(app.kept("Taken back").take, None);
    drop(app);

    std::fs::remove_file(&recording).unwrap();
    let mut app = App::start(&dir.0);
    let open = |app: &mut App, name: &str| {
        let row = app.h.get_by_label(name).rect().center().y;
        let button = app.h.query_all_by_label("Open").find(|b| b.rect().y_range().contains(row)).unwrap_or_else(|| panic!("no Open beside {name}"));
        button.click();
        app.h.run_steps(3);
    };
    let gone = "The private recording this came from is not on this computer.";
    open(&mut app, "Plain");
    app.until("the plain sound is opened", |a| a.shows("Plain is on the synth"));
    assert!(!app.shows("recording"));
    open(&mut app, "Found");
    app.until("the sound that was found is on the synth", |a| a.synth.edit_buffer().is_some_and(|b| b.patch().same_sound(&found.patch)));
    assert!(app.shows(gone) && app.shows("Nothing. It plays without the recording."));
    assert!(!app.shows("family song"));
}

/// A recording is named only while the sound it made is there. Once that sound was taken back, left for
/// the stored one or written over, no knob turned afterwards brings the name back. Seen failing with only
/// the very sound from before taken for one that was taken back.
#[test]
fn a_sound_that_is_gone_names_no_recording_whatever_is_turned_next() {
    type Way = (&'static str, fn(&mut App));
    let ways: [Way; 4] = [
        ("Return", |a| a.press("Return to original")),
        ("Undo", |a| drop(a.h.state().engine.write(|s| s.undo()))),
        ("A and B", |a| drop(a.h.state().engine.write(|s| s.show_stored(true, a.h.state().engine.route_generation())))),
        ("Another sound", |a| drop(a.h.state().engine.write(|s| s.edit("another", |p| p.panels.iter_mut().flatten().for_each(|v| *v = (*v + 31) % 127))))),
    ];
    let mut named = Vec::new();
    for (name, gone) in ways {
        let dir = Folder::new("gone");
        let mut app = App::start(&dir.0);
        app.find_by_a_recording(&dir);
        gone(&mut app);
        let at_once = app.kept("At once").take;
        app.turn_a_knob();
        named.extend([(name, "at once", at_once), (name, "and a knob", app.kept("My own").take)]);
    }
    named.retain(|(.., take)| take.is_some());
    assert!(named.is_empty(), "{named:?}");
}

/// An opened sound names its recording until the opening is undone, and again once that is redone. Seen
/// failing with an opened sound never taken for one that was taken back.
#[test]
fn an_opening_that_was_undone_names_no_recording() {
    let dir = Folder::new("undone");
    let mut app = App::start(&dir.0);
    let recording = app.find_by_a_recording(&dir);
    app.kept("Found");
    drop(app);
    let app = App::start(&dir.0);
    let server = app.h.state().guard_server.clone().unwrap();
    let before = app.h.state().engine.live_patch();
    server.open_performance("Found", Tuning::AsSaved, Duration::ZERO).unwrap();
    let engine = app.h.state().engine.clone();
    let named = Some(recording);
    assert_eq!(app.kept("Opened").take, named);
    app.turn_a_knob();
    assert_eq!(app.kept("Turned").take, named);
    engine.write(|s| (s.undo(), s.undo()));
    assert!(engine.live_patch().same_sound(&before));
    assert_eq!(app.kept("Undone").take, None);
    engine.write(|s| s.redo());
    assert_eq!(app.kept("Redone").take, named);
    engine.write(|s| s.undo());
    app.turn_a_knob();
    assert_eq!(app.kept("My own").take, None);
}

/// The window closing ends the run while the synth still listens, so the knobs it moved go back.
#[test]
fn closing_the_window_ends_what_was_opened() {
    let dir = Folder::new("close");
    let mut app = App::start(&dir.0);
    app.say("Fresh bread");
    app.h.state_mut().performances.name = "Bread".into();
    app.click("Keep this performance");
    let server = app.h.state().guard_server.clone().unwrap();
    app.h.state().engine.panic_confirmed(Duration::from_secs(2)).unwrap();
    app.until("the first run is over", |a| a.h.state().engine.policy_status().is_none());
    app.click("Open");
    app.until("the sentence stands ready", |a| a.sentence().is_some());
    let sound = app.h.state().engine.patch_under_run();
    app.until("the run holds knobs of its own", |a| a.h.state().engine.live_patch() != sound);
    let run = app.h.state().performances.run.clone().unwrap();
    eframe::App::on_exit(app.h.state_mut(), None);
    let why = server.window_policy_ended(&run).unwrap();
    assert!(why.contains("the window closed"), "{why}");
    assert_eq!(app.h.state().engine.live_patch(), sound, "the knobs are back");
}
