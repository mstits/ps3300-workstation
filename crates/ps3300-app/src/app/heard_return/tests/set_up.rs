//! The first launch: Set up over the app, with the synth in input 2 of the interface and the app listening on
//! input 1, where nothing is plugged in. Everything is done by clicks and keys.

use egui::accesskit::Role;
use ps3300_core::settings;
use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};

use super::*;
use crate::settings_ui::{SettingsWindow, WithSettings};

struct FirstLaunch {
    _ends: Ends,
    h: Harness<'static, WithSettings<Ps3300App>>,
    engine: Arc<Engine>,
    synth: FakeSynth,
    server: Ps3300McpServer,
    over: Arc<AtomicBool>,
    _dir: Dir,
}

impl Drop for FirstLaunch {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
    }
}

/// Input 2 opens once `there` is true.
fn first_launch(tag: &str, [w, h]: [f32; 2], there: &Arc<AtomicBool>) -> FirstLaunch {
    let (dir, synth) = (Dir::new(tag), synth());
    std::fs::create_dir_all(&dir.0).unwrap();
    let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() });
    let ends = Ends(engine.clone());
    let (hub, over) = (Arc::new(AudioHub::new()), Arc::new(AtomicBool::new(false)));
    listen_to(&hub, DEVICE, 0, &synth, [0.0; 3], &over);
    let (s, o, there) = (synth.clone(), over.clone(), there.clone());
    let open = move |_: Option<&str>, channel: u16| {
        while !there.load(Ordering::SeqCst) && !o.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(plugged_in(DEVICE, channel, &s, if channel == 1 { [0.1; 3] } else { [0.0; 3] }, &o))
    };
    let presets = dir.0.join("presets");
    let list = || vec![ps3300_audio::hub::InputDevice { name: DEVICE.into(), channels: 2 }];
    let reach = Reach { hub: hub.clone(), open: Arc::new(open), list: Arc::new(list), presets: Arc::new(move |_| presets.clone()) };
    let home = SettingsHome::load(dir.0.join(settings::FILE_NAME), &settings::Flags::default(), reach);
    attach(&engine, home.clone());
    let library = || PresetLibrary::new(dir.0.join("presets"));
    let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), library(), hub);
    let (e, lib, own, window) = (engine.clone(), library(), server.window_session(), SettingsWindow::at_launch(home, engine.clone()));
    let mut h = Harness::builder().with_size((w, h)).with_pixels_per_point(1.0).wgpu().build_eframe(move |cc| {
        let mut app = Ps3300App::new(None, cc, e, lib, 3300, true).with_stage_server(own);
        app.heard.clock = Some("14:02");
        WithSettings::new(app, window)
    });
    assert!(wait_until(|| engine.status().mode_detected && engine.has_edit_buffer(), 20_000));
    h.run_steps(8);
    FirstLaunch { _ends: ends, h, engine, synth, server, over, _dir: dir }
}

impl FirstLaunch {
    fn shut(&self, label: &str) -> bool {
        self.h.get_by_label(label).accesskit_node().is_disabled()
    }

    fn press(&mut self, label: &str) {
        assert!(!self.shut(label), "{label} is shut");
        self.h.get_by_label(label).click();
        self.h.run_steps(4);
    }

    fn has(&self, text: &str) -> bool {
        self.h.query_all_by_label_contains(text).next().is_some()
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(Instant::now() < end, "{what}");
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Click the channel beside the synth's input, type 2 and press Enter.
    fn choose_channel_2(&mut self) {
        self.h.get_by_role_and_label(Role::SpinButton, "Synth audio input").click();
        self.h.run_steps(4);
        self.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        self.h.event(egui::Event::Text("2".into()));
        self.h.key_press(egui::Key::Enter);
        self.h.step();
    }

    /// Press the button, wait for what comes back and read all of it.
    fn check(&mut self) {
        self.press("Check the sound");
        self.until("the check ends", |f| f.h.query_by_label("Close").is_some());
        if self.has("Show all") {
            self.press("Show all");
        }
    }

    fn struck(&self) -> usize {
        self.synth.received().iter().filter(|m| m[0] & 0xF0 == 0x90 && m[2] > 0).count()
    }
}

/// Seen failing with the check on the input the first press found: the second hears nothing either.
#[test]
fn a_person_with_only_the_app_gets_from_silence_to_heard() {
    let mut f = first_launch("check-first", MIN_WINDOW, &Arc::new(AtomicBool::new(true)));
    f.check();
    assert!(f.has("LEFT: not heard.") && f.has("3. The input:"));
    f.choose_channel_2();
    f.until("the app listens there", |f| !f.shut("Check the sound") && f.server.hub().input(Input::Synth).is_some_and(|i| i.channel == 1));
    f.check();
    assert!(f.has(HEARS) && !f.has("not heard"));
    assert_eq!(f.struck(), 6);
    f.press("Done");
    f.until("Set up is closed", |f| !f.has("Synth audio input"));
}

/// A choice that could not be saved: the app goes on listening on input 1 under a page that shows input 2.
/// Seen failing with the page's own reason left out: the button is lit.
#[test]
fn a_choice_that_was_not_saved_is_not_checked() {
    let mut f = first_launch("check-unsaved", DEFAULT_WINDOW, &Arc::new(AtomicBool::new(true)));
    std::fs::create_dir(f._dir.0.join(settings::FILE_NAME)).unwrap();
    f.choose_channel_2();
    f.until("the save is refused", |f| f.has("Not saved"));
    f.h.run_steps(4);
    assert!(f.shut("Check the sound"));
}

/// Seen failing with `changing_over` always empty: the check is not refused, and it would play while the
/// app still listens on input 1.
#[test]
fn a_press_before_the_new_input_is_there_plays_nothing() {
    let there = Arc::new(AtomicBool::new(false));
    let mut f = first_launch("check-early", DEFAULT_WINDOW, &there);
    assert!(!f.shut("Check the sound"));
    f.choose_channel_2();
    for _ in 0..30 {
        assert!(f.shut("Check the sound"));
        f.h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let why = Check::prepare(&f.server.window_session()).err().expect("the check is refused").why;
    assert!(why.contains("The app is changing over to") && why.contains("input 2"), "{why}");
    assert_eq!(f.struck(), 0);
    there.store(true, Ordering::SeqCst);
    f.until("the new input is there", |f| !f.shut("Check the sound"));
    assert!(f.engine.control_status().lease.is_none());
}

/// A low window answers a good check with one line, and step 1 has to say that this is no fault. The page
/// names the panels as the check does. Seen failing with step 1 as it was: a line like that was for a
/// panel "not heard or too quiet or too loud", and the panels were parts with no names.
#[test]
fn step_1_reads_a_good_check_in_a_low_window_as_good() {
    let page = include_str!("../../../../../../docs/first-five-minutes.md");
    let step = page.split("\n## ").find(|s| s.starts_with("1. ")).unwrap();
    let step = step.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut r = rig("check-low", MIN_WINDOW, [0.1; 3]);
    r.click("Check the sound");
    r.until("the check ends", |r| r.has("Show all"));
    assert!(!r.has(HEARS), "the words the page waits for are not there yet");
    let line = "all three came back at a good level";
    assert!(r.has(line), "{:?}", r.h.state().check_shown());
    let at = step.find(line).unwrap_or_else(|| panic!("step 1 does not have {line:?}"));
    let wrong = step.find("If the check says something else").unwrap();
    assert!(at < wrong && step[at..wrong].contains("**Show all**"), "the line is a good one: {step}");
    assert!(step.contains("LEFT, CENTER and RIGHT") && !step.contains("each part"), "{step}");
    r.click("Show all");
    assert!(r.has(HEARS));
}

/// The button step 1 of the page names is in Set up at both sizes, and what a check says leaves Done in
/// reach. Seen failing with the button called something else here alone.
#[test]
fn set_up_has_the_button_that_step_1_names() {
    let page = include_str!("../../../../../../docs/first-five-minutes.md");
    let step = page.split("\n## ").find(|s| s.starts_with("1. ")).unwrap();
    assert!(step.contains("**Check the sound**"));
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(DEFAULT_WINDOW, ""), (MIN_WINDOW, "_min")] {
        let mut f = first_launch(&format!("check-setup{tail}"), size, &Arc::new(AtomicBool::new(true)));
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size.into()).shrink(8.0);
        let (at, done) = (f.h.get_by_label("Check the sound").rect(), f.h.get_by_label("Done").rect());
        assert!(window.contains_rect(at) && done.bottom() < at.top(), "{at:?}");
        f.check();
        assert!(f.has("look at them in turn"));
        f.h.run_steps(8);
        let done = f.h.get_by_label("Done").rect();
        assert!(window.contains_rect(done), "{done:?}");
        f.h.remove_cursor();
        f.h.run_steps(4);
        // The lamps of the panel blink by the frame's time.
        f.h.input_mut().time = Some(1000.0);
        f.h.run_steps(2);
        f.h.snapshot(format!("setup_checked{tail}"));
        snapshots.extend(f.h.take_snapshot_results());
    }
}
