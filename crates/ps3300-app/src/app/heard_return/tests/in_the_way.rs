//! What stands in the way of a press: the window's own sounds, each named with where to stop it, and the
//! wait for an assistant's sound to end. Then what a press does in each MIDI mode, and a panel that is off.

use super::*;
use crate::app::stage_switch::StageMode;

impl Rig {
    /// What the last press was refused for.
    fn refused(&self) -> Option<String> {
        match &self.h.state().heard.came {
            Some(Err(no)) => Some(no.why.clone()),
            _ => None,
        }
    }

    /// Play from the keys with Black cat, which has said itself and waits for a key.
    fn black_cat_waits(&mut self) {
        self.h.state_mut().start.show_sentence();
        self.h.run_steps(8);
        self.server.hub().set_call_private(true);
        self.click("Black cat");
        self.click("Hear it");
        self.until("it waits for a key", |r| r.engine.policy_status().and_then(|p| p.phrase).is_some_and(|l| l.phrases > 0 && !l.playing));
    }

    /// Black cat, kept as Cat and opened.
    fn cat_is_open(&mut self) {
        self.black_cat_waits();
        self.click("Play");
        self.h.get_by(|n| n.placeholder() == Some("Give it a name")).click();
        self.h.run_steps(4);
        self.h.event(egui::Event::Text("Cat".into()));
        self.h.run_steps(4);
        self.click("Keep this performance");
        self.h.state_mut().set_stage_by_hand(StageMode::Off);
        self.until("the sentence has ended", |r| r.engine.policy_status().is_none() && !r.engine.policy_return().0 && r.h.state().stage_switch.run().is_none());
        self.click("Open");
        self.until("it is open", |r| r.has("Cat is open. Press a key."));
    }

    /// Frames for `for_ms`, in which no check of the window's may start.
    fn no_check_starts(&mut self, for_ms: u64, when: &str) {
        let (end, struck) = (Instant::now() + Duration::from_millis(for_ms), self.struck());
        while Instant::now() < end {
            self.h.step();
            assert!(!self.h.state().heard.runs(), "{when}: the check plays anyway");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(self.struck(), struck, "{when}");
    }
}

/// Seen failing with one sentence for every mode: "A mode on Stage is playing."
#[test]
fn a_kept_sound_that_waits_for_a_key_is_named_with_its_stop() {
    for (tag, size) in [("check-cat", DEFAULT_WINDOW), ("check-cat-min", MIN_WINDOW)] {
        let mut r = rig(tag, size, [0.1; 3]);
        r.black_cat_waits();
        let struck = r.struck();
        r.click("Check the sound");
        let why = r.refused().expect("it is refused");
        assert!(why.contains("Play from the keys") && why.contains("Press Stop") && !why.contains("Stage"), "{why}");
        assert!(r.has(&why), "it is on the page");
        assert_eq!(r.struck(), struck);
        // The longest refusal there is leaves the page's buttons in reach too.
        for (at, why) in [("key", why), ("hum", heard::already_sounds(DEVICE, 1))] {
            r.h.state_mut().heard.came = Some(Err(CannotRun::because(why.as_str())));
            r.h.run_steps(8);
            let page = r.h.ctx.memory(|m| m.area_rect(egui::Id::unique(Some("Start here")))).unwrap();
            for button in ["Stop", "Hear it", "Melody"] {
                let place = r.h.get_by_label(button).rect();
                assert!(page.contains_rect(place), "{tag} {at}: {button} at {place:?} in {page:?}");
            }
        }
        // What it says to do is on this page, and is all it takes.
        r.click("Stop");
        r.until("the sound is back", |r| r.engine.policy_status().is_none() && !r.engine.policy_return().0 && r.h.state().stage_switch.run().is_none());
        r.click("Check the sound");
        r.until("LEFT plays", |r| r.plays("LEFT"));
        r.click("Stop");
    }
}

/// A mode that was chosen and waits has no run the server could see. Seen failing with the window's own
/// look at the switch left out: the check starts under it.
#[test]
fn a_mode_that_waits_is_named_before_it_has_a_run() {
    let mut r = rig("check-waits", DEFAULT_WINDOW, [0.1; 3]);
    for (mode, says) in [(StageMode::Voice, "Voice is on. Press PATCH on Stage"), (StageMode::Movement, "The movement you drew is still on.")] {
        let app = r.h.state_mut();
        // No frame follows the choice, so the switch has not started it.
        app.stage_switch.choose(mode, Instant::now());
        assert!(app.stage_switch.run().is_none() && app.engine.policy_status().is_none(), "it waits");
        app.check_the_sound();
        let why = r.refused().expect("it is refused");
        assert!(why.starts_with(says), "{why}");
    }
    assert_eq!(r.struck(), 0);
}

/// Seen failing with a run that ends left to the server's words: "A saved sentence is playing."
#[test]
fn a_kept_sound_that_was_stopped_is_said_to_be_ending() {
    let mut r = rig("check-ending", DEFAULT_WINDOW, [0.1; 3]);
    r.black_cat_waits();
    let app = r.h.state_mut();
    app.stage_switch.choose(StageMode::Off, Instant::now());
    assert!(app.stage_switch.run().is_some(), "no frame has seen its end");
    app.check_the_sound();
    let why = r.refused().expect("it is refused");
    assert!(why.starts_with("What played before is still ending."), "{why}");
}

/// Call ends a sentence by itself and the switch still stands on it while a key is down. The page has no
/// Stop then. Seen failing with it named as one that is on: "Press Stop on that page".
#[test]
fn a_sentence_that_call_ended_under_a_key_is_said_to_be_ending() {
    let mut r = rig("check-call-ended", DEFAULT_WINDOW, [0.1; 3]);
    r.black_cat_waits();
    r.synth.play_key(67, true);
    r.until("a key says it", |r| r.engine.policy_status().and_then(|p| p.phrase).is_some_and(|l| l.playing));
    r.server.hub().set_call_private(false);
    r.until("it waits for the lift", |r| r.h.state().stage_switch.sentence_ends_by_itself());
    let struck = r.struck();
    r.click("Check the sound");
    let why = r.refused().expect("it is refused");
    assert!(why.starts_with("What played before is still ending. Let go of the keys"), "{why}");
    assert_eq!(r.struck(), struck);
    r.synth.play_key(67, false);
}

/// Seen failing with an opened performance left to the server's words: "A saved sentence is playing."
#[test]
fn a_performance_that_is_open_is_named_with_its_stop() {
    let mut r = rig("check-opened", DEFAULT_WINDOW, [0.1; 3]);
    r.cat_is_open();
    r.click("Check the sound");
    let why = r.refused().expect("it is refused");
    assert!(why.contains("Cat is open") && why.contains("press Stop"), "{why}");
}

/// The page has Stop now and no Stop once it only waits for the lift, whether Call ended it or its own
/// Stop. Seen failing with it named as one that is on: "In Start here choose Play and press Stop".
#[test]
fn a_performance_that_waits_for_the_lift_is_said_to_be_ending() {
    for by_call in [true, false] {
        let mut r = rig("check-opened-ends", DEFAULT_WINDOW, [0.1; 3]);
        r.cat_is_open();
        r.synth.play_key(67, true);
        r.until("a key says it", |r| r.engine.policy_status().and_then(|p| p.phrase).is_some_and(|l| l.playing));
        if by_call {
            r.server.hub().set_call_private(false);
        } else {
            r.click("Stop");
        }
        r.until("it waits for the lift", |r| r.has("Stop now"));
        assert!(r.engine.policy_status().is_some_and(|p| p.from_window), "it has not ended");
        r.click("Check the sound");
        let why = r.refused().expect("it is refused");
        assert!(why.starts_with("What played before is still ending. Let go of the keys"), "by Call {by_call}: {why}");
        r.synth.play_key(67, false);
    }
}

/// Call silences a sentence with the switch still on it. Seen failing with only the player's own stop
/// looked at: "Stage: KEPT SOUND running", over a synth that is silent.
#[test]
fn the_strip_says_that_a_sentence_call_silenced_has_stopped() {
    let mut r = rig("check-strip", DEFAULT_WINDOW, [0.1; 3]);
    r.black_cat_waits();
    r.synth.play_key(67, true);
    r.until("a key says it", |r| r.engine.policy_status().and_then(|p| p.phrase).is_some_and(|l| l.playing));
    assert!(r.has(" running"), "the strip names it");
    r.server.hub().set_call_private(false);
    r.until("it waits for the lift", |r| r.h.state().stage_switch.sentence_ends_by_itself());
    r.h.run_steps(2);
    let said: Vec<String> = r.h.query_all_by_label_contains("Stage: ").filter_map(|n| n.accesskit_node().value()).collect();
    assert_eq!(said, ["Stage: KEPT SOUND stopped    Release the keys to finish"]);
    // The strip's own button, over the page's: the key stays down and the run ends.
    let strip = r.h.query_all_by_label("Stop now").min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap();
    strip.click();
    r.until("it has ended", |r| r.engine.policy_status().is_none());
    assert!(!r.engine.status().keyboard_notes_seen.held.is_empty(), "the key is still down");
    r.synth.play_key(67, false);
}

/// A press that waits for an assistant's sound to end, and `event` in that wait: it is said as `says`, and
/// nothing plays. A key on the synth is held so that the wait lasts. Each of its tests is seen failing with
/// `waits` left as it was in `end`: "the check plays anyway".
fn ends_the_wait(tag: &str, says: &str, event: impl FnOnce(&mut Rig)) {
    let mut r = rig(&format!("check-wait-{tag}"), DEFAULT_WINDOW, [0.1; 3]);
    let check = Check::prepare(&r.server.new_session()).unwrap();
    let theirs = check.stopper();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let run = rt.spawn(check.run());
    r.until("the assistant's plays", |_| theirs.playing() == Some("LEFT"));
    // No frame is drawn until the key is seen, so the wait cannot end meanwhile.
    r.h.state_mut().check_the_sound();
    r.synth.play_key(64, true);
    assert!(wait_until(|| !r.engine.status().keyboard_notes_seen.held.is_empty(), 20_000));
    assert!(r.h.state().heard.waits.is_some(), "the press waits");
    r.h.state_mut().heard.waits = Some(Instant::now() + PATIENCE);
    r.h.run_steps(2);
    assert!(r.has("Waiting for the assistant's sound to end."), "the wait is said");
    assert!(r.h.get_by_label("Check the sound").accesskit_node().is_disabled());
    event(&mut r);
    r.synth.play_key(64, false);
    assert!(wait_until(|| r.engine.status().keyboard_notes_seen.held.is_empty(), 20_000));
    r.no_check_starts(500, tag);
    assert!(r.has(&format!("{says} Nothing was played.")), "{:?}", r.refused());
    assert!(rt.block_on(run).unwrap().unwrap().ended.is_some());
}

/// Seen failing with the wait not shown too: there is no Stop to press.
#[test]
fn stop_ends_the_wait_for_an_assistant() {
    ends_the_wait("stop", "Stop was pressed.", |r| r.click("Stop"));
}

#[test]
fn panic_ends_the_wait_for_an_assistant() {
    ends_the_wait("panic", "PANIC was pressed.", |r| r.h.state_mut().panic());
}

#[test]
fn a_control_used_in_the_window_ends_the_wait_for_an_assistant() {
    ends_the_wait("touch", "Something else was used in the window: Cutoff.", |r| r.h.state_mut().touch("Cutoff"));
}

/// Seen failing with the words fixed: three notes, one on each panel.
#[test]
fn the_page_promises_as_many_notes_as_the_mode_plays() {
    for (multi_channel, says, not) in [(true, "three short notes", "one short note"), (false, "one short note", "three short notes")] {
        let dir = Dir::new(if multi_channel { "check-three" } else { "check-one" });
        std::fs::create_dir_all(&dir.0).unwrap();
        let layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel };
        let engine = Engine::start(EngineConfig { midi_enabled: false, layout, ..Default::default() });
        let _ends = Ends(engine.clone());
        let library = PresetLibrary::new(dir.0.join("presets"));
        let mut h = Harness::builder()
            .with_size((DEFAULT_WINDOW[0], DEFAULT_WINDOW[1]))
            .with_pixels_per_point(1.0)
            .wgpu()
            .build_eframe(move |cc| Ps3300App::new(None, cc, engine, library, 3300, true));
        h.state_mut().start.open = true;
        h.run_steps(8);
        assert!(h.query_all_by_label_contains(says).next().is_some(), "{says}");
        assert!(h.query_all_by_label_contains(not).next().is_none(), "{not}");
        let before = h.state().check_shown().before;
        assert!(before.contains(says) && !before.contains(not), "{before}");
    }
}

/// A person can have a panel off on purpose. Seen failing as it was: orange, and RIGHT not named.
#[test]
fn a_panel_that_is_off_is_named_and_is_no_fault() {
    let mut r = rig("check-off", MIN_WINDOW, [0.1, 0.1, 0.0]);
    r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH_ON[2], 0));
    r.click("Check the sound");
    r.until("it is done", |r| r.server.last_heard().is_some() && !r.h.state().heard.runs());
    r.h.run_steps(2);
    let Says::Came { fine, short, .. } = r.h.state().check_shown().says else { panic!("{:?}", r.h.state().check_shown()) };
    assert!(short.ends_with("LEFT and CENTER came back at a good level. RIGHT is switched off."), "{short}");
    assert!(fine && r.has(&short), "{short}");
    r.click("Show all");
    assert!(r.has(HEARS) && r.has("turn on the SIGNAL SWITCH of channel 3"));
}
