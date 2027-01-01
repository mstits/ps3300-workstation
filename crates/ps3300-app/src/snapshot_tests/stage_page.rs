//! Stage's page in the app, drawn whole: a picture of each mode at the launch size and at the smallest
//! window, of SET UP, a loop, a refusal and a wait, and what must hold in all of them. The page's own
//! states, one by one, are in `app::stage_play::tests`.

use eframe::egui::{Pos2, Rect, Shape, vec2};
use ps3300_audio::looper::{LoopState, LoopStatus};
use ps3300_midi::PolicyStatus;

use super::*;
use crate::app::stage_live::Reading;
use crate::app::stage_live::tests::{fullest, hushed, typical};
use crate::app::{DEFAULT_WINDOW, MIN_WINDOW};

/// The switch's modes that run, by the name of the run.
const MODES: [&str; 8] = ["sing", "robot", "chirp", "vocoder", "talkbox", "voice", "match", "weird"];
const BOTH: [[f32; 2]; 2] = [DEFAULT_WINDOW, MIN_WINDOW];
/// Each leaf SET UP has on the small page.
const LEAVES: [&str; 4] = ["INPUT", "MODE", "SCENES", "RECORDER"];
/// The longest name an input is likely to have.
const LONG_MIC: &str = "Universal Audio Thunderbolt Aggregate Device, channel 12";
/// The longest refusal the window can give, near enough: a start refused, with the reason in full.
const LONG_REFUSAL: &str = "Stage switch: Vocoder not started: the microphone could not be opened: The requested device is no longer \
    available. Check that Universal Audio Thunderbolt Aggregate Device is plugged in and switched on, that this app may use the \
    microphone (System Settings, Privacy & Security, Microphone), and choose another input in Settings if it is not coming back";

type Stage = Harness<'static, Ps3300App>;

fn not_the_windows() -> OwnRuns {
    OwnRuns { trajectory_started_ms: None, audition_started_ms: None }
}

/// A run the window started 42 s ago.
fn run(mode: &str) -> PolicyStatus {
    PolicyStatus {
        guard_job: None,
        name: mode.into(),
        started_ms: NOW - 42_000,
        duration_ms: None,
        pipeline_median_ms: Some(9.6),
        pipeline_p95_ms: Some(14.0),
        latency_samples: 412,
        estimate_voice_to_synth_ms: Some(33.4),
        ccs_sent: 980,
        from_window: true,
        echo: Some(ps3300_midi::EchoStatus { against_voice_db: -6.2, removing_pct: 100 }),
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: Some(4.0),
        voice_over_gate_db: Some(9.0),
        voice_spread: None,
        keys_wait_for_voice: MODES.contains(&mode) && keys_wait(mode),
        panels_off: None,
        phrase: None,
    }
}

/// The keys the usual record of `mode` is of, and the three volumes under them.
fn plays(mode: &str) -> (&'static [u8], [u8; 3]) {
    match mode {
        "chirp" => (&[90], [92, 0, 0]),
        "sing" | "robot" => (&[60], [92, 70, 78]),
        // Its voice has no hiss in it.
        "voice" => (&[60, 64], [92, 70, 0]),
        _ => (&[60, 64], [92, 70, 78]),
    }
}

/// Stage at `size` with `mode` running, or PATCH with an empty name: the keys and the volumes
/// [`plays`] gives, the microphone open and heard, and the run's record at a usual moment. SING is in
/// C major, as its record is.
fn page(size: [f32; 2], mode: &str) -> Stage {
    let mut h = page_deaf(size, mode);
    h.state_mut().test_page().test_mic("SM7dB, channel 1", true);
    if mode == "sing" {
        press(&mut h, "KEY");
    }
    says(&mut h, MODES.contains(&mode).then(|| typical(mode)));
    h
}

/// The run's record says `reading`.
fn says(h: &mut Stage, reading: Option<Reading>) {
    h.state_mut().test_page().test_live(reading);
    // What was heard a moment ago stands a second on a page: this one starts over.
    h.state_mut().test_page().test_forget();
    h.run_steps(SETTLE_STEPS);
}

/// The three volumes at 0.
fn all_shut(h: &Stage) {
    let shut = ps3300_core::cc::mixer::CH_VOLUME.map(|cc| (ps3300_core::hardware::CcTarget::Mixer, cc, 0));
    h.state().test_engine().write(|s| s.set_ccs_live(&shut));
}

/// A mode just chosen: no voice, no key and nothing sounding. The panels are shut but in VOCODER, which
/// writes no volume.
fn silent(size: [f32; 2], mode: &str) -> Stage {
    let mut h = page(size, mode);
    if mode != "vocoder" {
        all_shut(&h);
    }
    h.state_mut().set_test_state(connected(), NOW, not_the_windows(), AgentNotes::default());
    h.state_mut().test_page().test_mic("SM7dB, channel 1", false);
    says(&mut h, Some(hushed(typical(mode))));
    h
}

/// The same as [`page`] with the microphone closed and nothing recorded.
fn page_deaf(size: [f32; 2], mode: &str) -> Stage {
    use ps3300_core::cc::mixer;
    use ps3300_core::hardware::CcTarget;
    let engine = engine_with_vowels();
    let (keys, volumes) = plays(mode);
    engine.write(|s| {
        let set: Vec<_> = mixer::CH_VOLUME.into_iter().zip(volumes).map(|(cc, v)| (CcTarget::Mixer, cc, v)).collect();
        s.set_ccs_live(&set);
    });
    engine.set_policy_status((!mode.is_empty()).then(|| run(mode)));
    let mut h = harness_with((size[0], size[1]), engine);
    let status = EngineStatus { keyboard_notes_seen: keys_held(keys), ..connected() };
    h.state_mut().set_test_state(status, NOW, not_the_windows(), AgentNotes::default());
    h.state_mut().test_open_stage(Arc::new(ps3300_audio::AudioHub::new()));
    h.state_mut().test_page().test_output("MacBook Pro Speakers");
    h.run_steps(SETTLE_STEPS);
    h
}

/// Click what is called `what`, and move the pointer off it.
pub(super) fn press(h: &mut Stage, what: &str) {
    h.get_by_label(what).click();
    h.run_steps(3);
    h.remove_cursor();
    h.run_steps(3);
}

/// Open SET UP, on the small page at `leaf`. The large one shows it all.
pub(super) fn set_up(h: &mut Stage, leaf: &str) {
    if h.query_by_label("SET UP MODE").is_none() && h.query_by_label("ECHO").is_none() {
        press(h, "SET UP");
    }
    if h.query_by_label("SET UP MODE").is_some() {
        press(h, &format!("SET UP {leaf}"));
    }
}

/// Turn DISPLAY to `view` and close SET UP again.
pub(super) fn show(h: &mut Stage, view: &str) {
    set_up(h, "MODE");
    press(h, &format!("DISPLAY {view}"));
    press(h, "SET UP");
}

/// Whether some print on the page is `text`.
pub(super) fn printed(h: &Stage, text: &str) -> bool {
    prints(h).iter().any(|p| p.text == text)
}

fn name(size: [f32; 2], what: &str) -> String {
    format!("workstation_{}stage_{what}", if size == MIN_WINDOW { "min_window_" } else { "" })
}

/// Keep what differs from its picture, so that one run names them all.
fn picture(wrong: &mut Vec<String>, h: &mut Stage, size: [f32; 2], what: &str) {
    wrong.extend(h.try_snapshot(name(size, what)).err().map(|e| e.to_string()));
    wrong.extend(meetings(h, size).into_iter().map(|met| format!("{what} at {size:?}: {met}")));
}

/// A loop of three layers playing: chords, a line of short notes, and one long swell.
fn playing() -> LoopStatus {
    let sounding = vec![
        [(0.0268, 0.1437), (0.2916, 0.4145), (0.5704, 0.6394), (0.7515, 0.8977)].into(),
        [(0.0128, 0.0921), (0.1321, 0.1986), (0.2548, 0.2984), (0.4312, 0.4729), (0.5361, 0.5903), (0.6505, 0.7065), (0.7608, 0.8336), (0.88, 0.923)].into(),
        [(0.2, 0.71)].into(),
    ];
    LoopStatus { state: LoopState::Playing, length_s: 8.0, position_s: 3.2, layers: 3, undone: 1, heard_on: Some("MacBook Pro Speakers".into()), sounding, ..Default::default() }
}

/// Five scenes, the second on.
fn scenes(h: &mut Stage) {
    let desk = h.state_mut().test_set_list(false);
    let now = h.state().test_scene();
    for n in ["Intro", "Verse", "Chorus", "Singer's blues", "Storm"] {
        desk.change(|l| l.save(ps3300_core::scene::Scene { name: n.into(), mode: "sing".into(), ..now.clone() })).unwrap();
    }
    desk.set_current(Some("Verse".into()));
}

// ----- pictures ----------------------------------------------------------------

#[test]
fn snapshot_stage_voice_spread() {
    use ps3300_core::policy::{LiveSpread, SpreadPhase::*};
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page(size, "vocoder");
        for (phase, held_ms, target_cents, cue) in [
            (Waiting, 0, 0.0, "Spread · hold a steady ah"),
            (Holding, 110, 0.0, "Hold · 110 / 180 ms"),
            (Opening, 240, 3.5, "Opening · 3.5 cents each side"),
            (Open, 500, 7.0, "Spread · 7.0 cents each side"),
            (Brief, 0, 0.0, "Too short · hold the vowel"),
            (Pause, 0, 0.0, "Pause · the spread closes"),
            (PitchChanged, 10, 0.0, "Pitch moved · hold steady"),
            (NewAttack, 30, 0.0, "New note · hold steady"),
            (Missing, 0, 0.0, "Waiting for audio"),
            (Stale, 0, 0.0, "Waiting for fresh audio"),
            (Interrupted, 30, 0.0, "Gap · hold the vowel again"),
        ] {
            let voice_spread = Some(LiveSpread { phase, held_ms, target_cents });
            h.state().test_engine().set_policy_status(Some(PolicyStatus { voice_spread, ..run("vocoder") }));
            h.run_steps(3);
            assert!(printed(&h, cue), "{size:?} {cue}");
            if matches!(phase, Missing | Stale) {
                assert!(printed(&h, "NO UPDATE"));
                assert!(!printed(&h, "HEARD"));
                assert!(h.query_by_label("The voice is over the gate").is_none());
            }
            wrong.extend(meetings(&h, size));
            if phase == Open {
                picture(&mut wrong, &mut h, size, "voice_spread");
            }
        }
        h.state().test_engine().set_policy_status(Some(run("vocoder")));
        h.run_steps(3);
        assert!(printed(&h, "it says your words"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The page of each mode while it plays, and just after it is chosen, at both sizes; and PATCH.
#[test]
fn snapshot_stage_every_mode() {
    let mut wrong = Vec::new();
    for size in BOTH {
        for mode in MODES {
            picture(&mut wrong, &mut page(size, mode), size, mode);
            picture(&mut wrong, &mut silent(size, mode), size, &format!("{mode}_chosen"));
        }
        picture(&mut wrong, &mut page(size, ""), size, "patch");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The loop's picture in the face's place while three layers play, while a fourth is recorded, and
/// while the first take is, with SET UP open.
#[test]
fn snapshot_stage_loop() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page(size, "sing");
        h.state_mut().test_loop = Some(playing());
        show(&mut h, "LOOP");
        picture(&mut wrong, &mut h, size, "loop");
        // A layer on top, from the first second on.
        h.state_mut().test_loop = Some(LoopStatus { state: LoopState::Overdubbing, position_s: 5.1, take_from_s: Some(1.0), take_s: Some(4.1), ..playing() });
        h.run_steps(SETTLE_STEPS);
        picture(&mut wrong, &mut h, size, "loop_layer");
        h.state_mut().test_loop = Some(LoopStatus { state: LoopState::Recording, position_s: 21.4, ..Default::default() });
        set_up(&mut h, "SCENES");
        picture(&mut wrong, &mut h, size, "loop_first_take");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// SET UP in each mode that has more there, and its leaves on the small page.
#[test]
fn compare_keyboard_takes_from_the_recorder() {
    for size in BOTH {
        let mut h = page_deaf(size, "");
        set_up(&mut h, "RECORDER");
        assert!(h.query_by_label("COMPARE TAKES").is_some(), "No way to compare the two takes at {size:?}");
        press(&mut h, "COMPARE TAKES");
        h.get_by_label("Compare keyboard takes");
        h.get_by_label("PANIC");
        press(&mut h, "Done");
        assert!(h.query_by_label("Compare keyboard takes").is_none());
    }
}

#[test]
fn snapshot_stage_label_first_keyboard_take() {
    let mut results = egui_kittest::SnapshotResults::new();
    for size in BOTH {
        let mut h = page_deaf(size, "");
        h.state_mut().test_recorder().test_stopped_take("2026-12-27-113010");
        set_up(&mut h, "RECORDER");
        press(&mut h, "COMPARE TAKES");
        let save = "Save and open local player";
        assert!(h.query_by_label(save).is_none());
        assert!(h.query_by_label("Character A").is_some(), "cannot label the first recording at {size:?}");
        press(&mut h, "Character A");
        press(&mut h, "Bright");
        press(&mut h, "Gesture A");
        press(&mut h, "Chord size");
        h.run_steps(SETTLE_STEPS);
        let review = h.get_by_label("Compare keyboard takes").rect();
        assert!(!review.intersects(h.get_by_label("PANIC").rect()));
        for control in ["Character A", "Gesture A", "Start A in seconds", "Done"] {
            assert!(review.contains_rect(h.get_by_label(control).rect()), "{control} {size:?}");
        }
        h.snapshot(name(size, "keyboard_first"));
        results.extend(h.take_snapshot_results());
        press(&mut h, "Done");
        assert!(h.query_by_label("Compare keyboard takes").is_none());
        press(&mut h, "SET UP");
        h.state().test_engine().set_policy_status(Some(run("chirp")));
        says(&mut h, Some(typical("chirp")));
        h.get_by_label("CHANGE CHARACTER");
        set_up(&mut h, "RECORDER");
        h.state_mut().test_recorder().test_stopped_take("2026-12-27-113100");
        h.run_steps(SETTLE_STEPS);
        press(&mut h, "COMPARE TAKES");
        assert_eq!(h.query_all_by_value("Bright").count(), 1);
        assert_eq!(h.query_all_by_value("Chord size").count(), 1);
        assert_eq!(h.query_all_by_value("Synth input").count(), 1);
        press(&mut h, "Recording A");
        press(&mut h, "2026-12-27-113100");
        assert_eq!(h.query_all_by_value("Bright").count(), 0);
        press(&mut h, "Recording A");
        press(&mut h, "2026-12-27-113010");
        assert_eq!(h.query_all_by_value("Bright").count(), 1);
        assert_eq!(h.query_all_by_value("Chord size").count(), 1);
        h.get_by_label(save);
    }
}

#[test]
fn snapshot_stage_keyboard_comparison() {
    let mut results = egui_kittest::SnapshotResults::new();
    for size in BOTH {
        let mut h = page_deaf(size, "");
        h.state_mut().test_recorder().test_keyboard_takes();
        set_up(&mut h, "RECORDER");
        press(&mut h, "COMPARE TAKES");
        h.run_steps(SETTLE_STEPS);
        let save = "Save and open local player";
        for side in ["A", "B"] {
            for label in [format!("Recording {side}"), format!("Character {side}"), format!("Start {side} in seconds")] {
                h.get_by_label(&label);
            }
        }
        let panic = h.get_by_label("PANIC").rect();
        let review = h.get_by_label("Compare keyboard takes").rect();
        assert!(!review.intersects(panic) && review.bottom() < size[1], "{review:?} {panic:?}");
        assert!(h.get_by_label(save).rect().right() < size[0]);
        h.snapshot(name(size, "keyboard_comparison"));
        results.extend(h.take_snapshot_results());
        press(&mut h, "Character A");
        press(&mut h, "Chirp");
        assert!(h.query_all_by_value("Chirp").count() > 0);
        press(&mut h, "Recording B");
        press(&mut h, "2026-12-27-113010");
        h.get_by_label("Choose two different recordings.");
        press(&mut h, "Recording B");
        press(&mut h, "2026-12-27-113100");
        h.state_mut().test_recorder().test_going = Some(Default::default());
        h.run_steps(SETTLE_STEPS);
        h.get_by_label("Finish recording before opening the player.");
        h.get_by_label(save).click();
        h.run_steps(SETTLE_STEPS);
        assert!(h.query_by_label("No local recorder is available.").is_none());
        h.state_mut().test_recorder().test_going = None;
        h.run_steps(SETTLE_STEPS);
        press(&mut h, save);
        h.get_by_label("No local recorder is available.");
        press(&mut h, "SET UP");
        assert!(h.query_by_label("Compare keyboard takes").is_none());
    }
}

#[test]
fn snapshot_stage_set_up() {
    let mut wrong = Vec::new();
    for mode in ["sing", "chirp", "vocoder", ""] {
        let mut h = page(DEFAULT_WINDOW, mode);
        scenes(&mut h);
        press(&mut h, "SET UP");
        picture(&mut wrong, &mut h, DEFAULT_WINDOW, &format!("set_up_{}", if mode.is_empty() { "patch" } else { mode }));
    }
    for (mode, leaf) in [("sing", "MODE"), ("chirp", "MODE"), ("vocoder", "MODE"), ("sing", "INPUT"), ("sing", "SCENES"), ("sing", "RECORDER")] {
        let mut h = page(MIN_WINDOW, mode);
        scenes(&mut h);
        set_up(&mut h, leaf);
        let what = match leaf {
            "MODE" => mode.to_string(),
            // The guide shows this picture by the name it has had.
            "RECORDER" => "record".into(),
            _ => leaf.to_lowercase(),
        };
        picture(&mut wrong, &mut h, MIN_WINDOW, &format!("set_up_{what}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Everything at once, refused and not.
#[test]
fn snapshot_stage_crowded() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = crowded(size, "sing");
        picture(&mut wrong, &mut h, size, "crowded");
        h.state_mut().test_notices(&[(LONG_REFUSAL, true)]);
        h.state_mut().test_alarms("PANIC NOT CONFIRMED: no answer from the MIDI worker within 2 s", "SEND FAILED: the port is gone");
        h.run_steps(SETTLE_STEPS);
        picture(&mut wrong, &mut h, size, "crowded_refused");
        picture(&mut wrong, &mut crowded(size, "vocoder"), size, "crowded_vocoder");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// SING with the microphone closed: the page says so and where it is opened.
#[test]
fn snapshot_stage_mic_closed() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page_deaf(size, "sing");
        // Nothing plays: a key held would open the panels without a voice.
        all_shut(&h);
        h.state_mut().set_test_state(connected(), NOW, not_the_windows(), AgentNotes::default());
        says(&mut h, Some(hushed(typical("sing"))));
        let _ = h.get_by_label("MIC CLOSED");
        picture(&mut wrong, &mut h, size, "mic_closed");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// While the app waits for its inputs, SET UP names both, each in its own place.
#[test]
fn snapshot_stage_waiting_for_inputs() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page_deaf(size, "");
        let engine = h.state().test_engine().clone();
        super::wait_for_inputs(&engine, &format!("stage-{}", size[0]));
        set_up(&mut h, "INPUT");
        for label in ["waiting for SM7dB USB", "waiting for microAUDIO"] {
            assert!(h.query_by_label_contains(label).is_some(), "{label} at {size:?}");
        }
        picture(&mut wrong, &mut h, size, "waiting_for_inputs");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A mode that waits, one chosen with no synth, and keys held that are not heard.
#[test]
fn snapshot_stage_waiting_and_unheard() {
    let mut wrong = Vec::new();
    for size in BOTH {
        for (what, says) in [("waits", "WAITING"), ("no_synth", "NO SYNTH"), ("nothing_heard", "CHECK SYNTH AUDIO INPUT AND CABLE")] {
            let mut h = if what == "nothing_heard" { page(size, "vocoder") } else { page_deaf(size, "") };
            let app = h.state_mut();
            match what {
                "waits" => app.test_page().test_waits("chirp"),
                "no_synth" => {
                    let gone = EngineStatus { connection: ConnectionStatus::Disconnected, ..connected() };
                    app.set_test_state(gone, NOW, not_the_windows(), AgentNotes::default());
                    app.test_page().test_waits("chirp");
                }
                _ => app.test_page().test_unheard(-78.2),
            }
            h.run_steps(SETTLE_STEPS);
            assert!(h.query_by_label(says).is_some(), "{says} at {size:?}");
            picture(&mut wrong, &mut h, size, what);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A refusal at both sizes, a short one and the longest.
#[test]
fn snapshot_stage_refused() {
    let mut wrong = Vec::new();
    for size in BOTH {
        for (what, text) in [("refused", "Stage switch: Sing not started: the microphone could not be opened"), ("refused_long", LONG_REFUSAL)] {
            let mut h = page_deaf(size, "");
            h.state_mut().test_notices(&[(text, true)]);
            h.run_steps(SETTLE_STEPS);
            picture(&mut wrong, &mut h, size, what);
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// ----- what must hold in all of them ---------------------------------------------

/// Everything at once: the longest names and lines, an agent in control that holds a beat, a loop, a
/// take kept, a notice, every key held, and the face at its fullest.
fn crowded(size: [f32; 2], mode: &str) -> Stage {
    let mut h = page(size, mode);
    scenes(&mut h);
    let engine = h.state().test_engine().clone();
    let agent = ps3300_midi::Claimant { id: 3, label: "MCP session 3 (a very long name for a talkbox agent)".into() };
    engine.claim_control(&agent, true, std::time::Duration::ZERO).expect("nobody held it");
    engine.set_servo_status(Some(ps3300_midi::ServoStatus {
        panel: 1,
        against: 0,
        target_hz: 13.0,
        beat_hz: Some(12.98),
        confidence: Some(0.91),
        locked: true,
        started_ms: NOW - 75_000,
        duration_ms: 600_000,
    }));
    if !mode.is_empty() {
        engine.set_policy_status(Some(PolicyStatus { sing_key_found: Some("C# minor".into()), sing_beat: Some(4), ..run(mode) }));
    }
    let every: Vec<u8> = (0..=127).collect();
    let status = EngineStatus { keyboard_notes_seen: keys_held(&every), ..connected() };
    let app = h.state_mut();
    app.set_test_state(status, NOW, not_the_windows(), AgentNotes::default());
    app.test_page().test_mic(LONG_MIC, true);
    app.test_page().test_output("Universal Audio Thunderbolt Aggregate Device");
    app.test_loop = Some(LoopStatus { length_s: 118.4, position_s: 108.2, layers: 8, ..playing() });
    app.test_last_take(std::path::PathBuf::from("/takes/2026-12-22-171500"));
    app.test_notices(&[("The last minute is kept as 2026-12-22-171500-last-minute, beside the takes, in the recordings folder", false)]);
    says(&mut h, MODES.contains(&mode).then(|| fullest(mode)));
    h
}

/// Whether a window of `size` has the large page.
fn large(size: [f32; 2]) -> bool {
    size[0] >= 1404.0 && size[1] >= 882.0
}

/// Every place SET UP can be: closed, and open at each of its leaves.
fn places(size: [f32; 2]) -> Vec<&'static str> {
    let open = if large(size) { &["all"][..] } else { &LEAVES[..] };
    [&[""], open].concat()
}

fn open(h: &mut Stage, place: &str) {
    if !place.is_empty() {
        set_up(h, place);
    }
}

/// Everything the owner can use on Stage is there by name, in every mode, at both sizes, after two
/// presses at most, whatever stands in the face's place. Seen failing with the loop's KEEP left out of
/// SET UP.
#[test]
fn every_control_is_two_presses_away_at_most() {
    let always = [
        "PANIC", "SET UP", "LEAVE STAGE", "SENSITIVITY", "SLOPPY", "MODE PATCH", "MODE VOCODER", "MODE TALKBOX", "MODE MATCH", "MODE VOICE", "MODE SING", "MODE ROBOT",
        "MODE CHIRP", "MODE WEIRD", "Keyboard C3 to C7", "ADD LAYER", "STOP LOOP", "UNDO LAYER", "REDO LAYER", "CLEAR LOOP", "KEEP LOOP", "LEVEL", "RECORD",
        "KEEP LAST MINUTE", "SHOW FILES", "COMPARE TAKES", "MIC TRACK", "SCENE Verse", "SCENE Storm", "SAVE SCENE", "SET LIST", "SETTINGS", "ECHO AUTO", "ECHO PHONES", "ECHO DESK",
        "ECHO ROOM", "ECHO CUSTOM", "DISPLAY VOWELS", "DISPLAY KEYS", "DISPLAY FACE", "DISPLAY RINGS", "DISPLAY LOOP", "DISPLAY GLASS", "9.6 ms",
    ];
    let own = |mode: &str| -> &[&str] {
        match mode {
            "" => &["LEFT VOLUME", "CENTER VOLUME", "RIGHT VOLUME"],
            "sing" => &["KEY", "CHORDS", "PITCH", "ROOT C", "ROOT B", "METER", "TEMPO"],
            "talkbox" => &["PANELS"],
            "chirp" => &["CHANGE CHARACTER", "CHARACTER LIST"],
            "vocoder" => &["WORDS", "MACHINE", "SIZE", "CHOIR", "BREATH", "STRANGE", "VOICES", "CHANGE CHARACTER", "CHARACTER LIST", "CHANGE WHERE THE WORDS PLAY"],
            _ => &[],
        }
    };
    for size in BOTH {
        let window = Rect::from_min_size(Pos2::ZERO, size.into());
        for (mode, rings) in [&MODES[..], &[""]].concat().into_iter().flat_map(|mode| [(mode, false), (mode, true)]) {
            let mut h = page(size, mode);
            scenes(&mut h);
            h.state_mut().test_loop = Some(playing());
            h.run_steps(SETTLE_STEPS);
            // In PATCH the playing guide takes the place of the two inactive scales.
            // All eight running modes still need both working controls in both views.
            if mode.is_empty() {
                for dial in ["SLOPPY", "SENSITIVITY"] {
                    assert!(h.query_by_label(dial).is_none());
                }
                assert!(window.contains_rect(h.get_by_label("PLAYING GUIDE").rect()));
            }
            let gone = |what: &str| (mode.is_empty() && matches!(what, "9.6 ms" | "SENSITIVITY" | "SLOPPY"))
                || (rings && what.ends_with(" VOLUME"));
            let mut left: Vec<&str> = always.iter().chain(own(mode)).copied().filter(|what| !gone(what)).collect();
            if rings {
                show(&mut h, "RINGS");
                left.push("ORDER");
            }
            for place in places(size) {
                open(&mut h, place);
                left.retain(|what| !h.query_all_by_label(what).any(|n| window.contains_rect(n.rect())));
            }
            assert!(left.is_empty(), "{mode} at {size:?}, rings {rings}: {left:?}");
        }
        // The microphone is opened where the page says so.
        let mut h = page_deaf(size, "sing");
        let _ = h.get_by_label("SET UP, then OPEN MIC");
        set_up(&mut h, "INPUT");
        assert!(window.contains_rect(h.get_by_label("OPEN MICROPHONE").rect()), "{size:?}");
    }
}

/// PANIC is where the hand knows it, top right, over nothing and under nothing: at both sizes, in every
/// mode, wherever SET UP is, refused or not, and it answers there.
#[test]
fn panic_keeps_its_place() {
    let least = |size| if large(size) { vec2(240.0, 76.0) } else { vec2(148.0, 60.0) };
    for size in BOTH {
        let mut at = None;
        for mode in [&MODES[..], &[""]].concat() {
            for (refused, rings) in [(false, false), (true, false), (true, true)] {
                let mut h = page(size, mode);
                if rings {
                    show(&mut h, "RINGS");
                }
                if refused {
                    h.state_mut().test_notices(&[(LONG_REFUSAL, true)]);
                    h.state_mut().test_alarms("PANIC NOT CONFIRMED", "SEND FAILED");
                }
                for place in places(size) {
                    open(&mut h, place);
                    let r = h.get_by_label("PANIC").rect();
                    assert!(r.width() >= least(size).x - 0.1 && r.height() >= least(size).y, "{mode} {place} at {size:?}: {r:?}");
                    assert!(r.top() >= 0.0 && r.top() < 40.0 && r.right() <= size[0] && r.right() > size[0] - 80.0, "{mode} {place} at {size:?}: {r:?}");
                    assert_eq!(*at.get_or_insert(r), r, "{mode} {place} at {size:?}");
                }
                h.state_mut().test_notices(&[("nothing", false)]);
                press(&mut h, "PANIC");
                let said = h.state().test_notice().unwrap_or_default();
                assert!(said.starts_with("PANIC"), "{mode} at {size:?}: {said}");
            }
        }
    }
    // Windows of other shapes: tall, wide, and either side of where the large page begins. The panel
    // stands in the middle of the wood there, and PANIC in the panel's corner.
    for size in [[900.0, 1130.0], [900.0, 1200.0], [1300.0, 600.0], [1440.0, 847.0], [1728.0, 880.0], [1404.0, 1400.0], [2560.0, 1000.0]] {
        for mode in ["sing", ""] {
            let mut h = page(size, mode);
            for place in places(size) {
                open(&mut h, place);
                let (r, others) = (h.get_by_label("PANIC").rect(), ["LEAVE STAGE", "Keyboard C3 to C7"].map(|n| h.get_by_label(n).rect()));
                let k = if large(size) { 0.9 } else { 1.0 };
                assert!(r.width() >= least(size).x * k - 0.1 && r.height() >= least(size).y * k, "{mode} {place} at {size:?}: {r:?}");
                assert!(Rect::from_min_size(Pos2::ZERO, size.into()).contains_rect(r) && r.left() > others[0].right() && r.bottom() < others[1].top(), "{mode} {place} at {size:?}: {r:?}, {others:?}");
            }
            assert_eq!(meetings(&h, size), Vec::<String>::new(), "{mode} at {size:?}");
        }
    }
}

/// A refusal is on the page whole, last word and all, until DISMISS, which it always has, and while SET
/// UP covers it the header says how to read it. An alarm of the synth's own cannot be sent away, and
/// stands beside it.
#[test]
fn a_refusal_is_whole_until_it_is_dismissed() {
    for size in BOTH {
        let window = Rect::from_min_size(Pos2::ZERO, size.into());
        for alarm in [false, true] {
            let mut h = page_deaf(size, "sing");
            h.state_mut().test_notices(&[(LONG_REFUSAL, true)]);
            if alarm {
                h.state_mut().test_alarms("PANIC NOT CONFIRMED: no answer from the MIDI worker within 2 s", "SEND FAILED: the port is gone");
            }
            h.run_steps(SETTLE_STEPS);
            let title = if alarm { "WARNING" } else { "NOT STARTED" };
            for place in places(size).into_iter().skip(1) {
                open(&mut h, place);
                assert!(h.query_by_label_contains(&format!("{title}. Close SET UP to read why")).is_some(), "{place} at {size:?}");
            }
            press(&mut h, "SET UP");
            let _ = h.get_by_label(title);
            for line in [LONG_REFUSAL, "PANIC NOT CONFIRMED: no answer from the MIDI worker within 2 s", "SEND FAILED: the port is gone"].iter().take(if alarm { 3 } else { 1 }) {
                let named = h.get_by_label_contains(line).rect();
                assert!(window.contains_rect(named), "{size:?}: {named:?}");
                // The title says whose it is.
                let line = line.trim_start_matches("Stage switch: ");
                assert!(prints(&h).iter().any(|p| p.text.contains(line) && named.expand(2.0).contains_rect(p.rect)), "not in print at {size:?}: {line}");
            }
            press(&mut h, "DISMISS");
            assert!(h.query_by_label_contains(LONG_REFUSAL).is_none() && h.state().test_refusals().0.is_none());
            assert_eq!(h.query_by_label_contains("SEND FAILED").is_some(), alarm);
            assert!(h.query_by_label("DISMISS").is_none(), "an alarm has no such button");
        }
    }
}

/// What a hand reaches for in a song stays in reach under a refusal, in its place, and DISMISS stands
/// on none of it: pressed twice, it ends the refusal and does nothing else.
#[test]
fn a_refusal_takes_no_button_away() {
    for size in BOTH {
        for text in ["Stage switch: Sing not started: the microphone could not be opened", LONG_REFUSAL] {
            let mut h = page_deaf(size, "vocoder");
            scenes(&mut h);
            h.state_mut().test_loop = Some(playing());
            h.run_steps(SETTLE_STEPS);
            let there = |h: &Stage| -> Vec<Rect> {
                ["PANIC", "SET UP", "SENSITIVITY", "SLOPPY", "MACHINE", "CHANGE CHARACTER", "MODE PATCH", "MODE WEIRD", "ADD LAYER", "RECORD", "Keyboard C3 to C7"]
                    .map(|what| h.query_by_label(what).unwrap_or_else(|| panic!("{what} is gone at {size:?}")).rect())
                    .to_vec()
            };
            let was = there(&h);
            h.state_mut().test_notices(&[(text, true)]);
            h.run_steps(SETTLE_STEPS);
            assert_eq!(there(&h), was, "{size:?}");
            let dismiss = h.get_by_label("DISMISS").rect();
            assert!(!was.iter().any(|r| r.intersects(dismiss)), "{dismiss:?} at {size:?}");
            for _ in 0..2 {
                h.hover_at(dismiss.center());
                h.drag_at(dismiss.center());
                h.drop_at(dismiss.center());
                h.run_steps(3);
            }
            assert!(h.query_by_label(text).is_none() && there(&h) == was, "{size:?}");
            let on = h.state_mut().test_set_list(false).current();
            assert_eq!((on.as_deref(), h.state().test_notice()), (Some("Verse"), None), "{size:?}");
        }
    }
}

/// A loop is ended by the one button that began it, wherever SET UP is.
#[test]
fn a_loop_can_be_ended_with_set_up_open() {
    for size in BOTH {
        for (state, what) in [(LoopState::Recording, "CLOSE LOOP"), (LoopState::Overdubbing, "END LAYER"), (LoopState::Playing, "ADD LAYER")] {
            let mut h = page(size, "sing");
            let was = h.get_by_label("START LOOP").rect().center();
            h.state_mut().test_loop = Some(LoopStatus { state, ..playing() });
            h.run_steps(SETTLE_STEPS);
            for place in places(size) {
                open(&mut h, place);
                assert!(h.get_by_label(what).rect().center().distance(was) < 0.5, "{what} at {place}, {size:?}");
            }
        }
    }
}

/// A loop's own trouble can be sent away too. It is said again when it changes, when it comes back
/// after it was gone, and when there is a new loop.
#[test]
fn a_loops_trouble_is_said_once_it_changes() {
    let mut h = page(MIN_WINDOW, "sing");
    let mut trouble = |state: LoopState, why: &str| {
        h.state_mut().test_loop = Some(LoopStatus { state, problem: (!why.is_empty()).then(|| why.into()), ..playing() });
        h.run_steps(SETTLE_STEPS);
        let seen = !why.is_empty() && h.query_by_label(why).is_some();
        if seen {
            press(&mut h, "DISMISS");
            assert!(h.query_by_label(why).is_none(), "{why}");
        }
        seen
    };
    let (on, none) = (LoopState::Playing, LoopState::Empty);
    let mut say = |state, why, seen| assert_eq!(trouble(state, why), seen, "{state:?} {why:?}");
    say(on, "not heard here", true);
    say(on, "not heard here", false);
    say(on, "the disk is full", true);
    say(on, "", false);
    say(on, "the disk is full", true);
    say(none, "the disk is full", true);
    say(on, "the disk is full", true);
}

/// Every knob turns by the arrow keys while it has the keyboard, with the pointer elsewhere, and by a
/// screen reader's steps and values.
#[test]
fn a_knob_turns_without_the_pointer() {
    use eframe::egui::Key;
    let dials = ps3300_core::voice_mix::DIALS.map(|d| d.label);
    let knobs = [("sing", "", "SENSITIVITY"), ("sing", "", "SLOPPY"), ("sing", "MODE", "TEMPO"), ("sing", "SCENES", "LEVEL")]
        .into_iter()
        .chain(dials.into_iter().enumerate().map(|(i, d)| ("vocoder", if i < 3 { "" } else { "MODE" }, d)));
    for (mode, place, what) in knobs {
        let mut h = page(MIN_WINDOW, mode);
        open(&mut h, place);
        let reads = |h: &Stage| -> f32 {
            let text = h.get_by_label(what).value().expect("a value");
            text.trim_start_matches('+').split([' ', '%']).next().unwrap_or_default().parse().unwrap_or_else(|_| panic!("{what}: {text}"))
        };
        h.get_by_label(what).set_value_accesskit(4.0);
        h.run_steps(3);
        assert_eq!(reads(&h), if what == "TEMPO" { 40.0 } else { 4.0 }, "{what}");
        h.get_by_label(what).focus();
        h.run_steps(3);
        assert!(h.get_by_label(what).is_focused(), "{what}");
        let mut last = reads(&h);
        for (key, up) in [(Key::ArrowUp, true), (Key::ArrowRight, true), (Key::ArrowDown, false), (Key::ArrowLeft, false)] {
            h.key_press(key);
            h.run_steps(3);
            let now = reads(&h);
            assert!(if up { now > last } else { now < last }, "{what}, {key:?}: {last} to {now}");
            assert!(h.get_by_label(what).is_focused(), "{what}, {key:?}");
            last = now;
        }
        h.get_by_label(what).increment_accesskit();
        h.run_steps(3);
        assert!(reads(&h) > last, "{what} stepped up");
        h.get_by_label(what).decrement_accesskit();
        h.run_steps(3);
        assert_eq!(reads(&h), last, "{what} stepped down");
    }
}

#[test]
fn setup_keeps_focus_when_a_loop_starts_and_stops() {
    for size in BOTH {
        let mut h = page(size, "sing");
        h.get_by_label("SET UP").focus();
        h.run_steps(3);
        assert!(h.get_by_label("SET UP").is_focused());
        for state in [LoopState::Recording, LoopState::Playing, LoopState::Stopped] {
            h.state_mut().test_loop = Some(LoopStatus { state, ..playing() });
            h.run_steps(3);
            assert!(h.get_by_label("SET UP").is_focused(), "{state:?} at {size:?}");
        }
    }
}

/// The loop's button and RECORD keep the keyboard as their names change, so a second press ends what
/// the first began.
#[test]
fn a_button_keeps_the_keyboard_as_its_name_changes() {
    for size in BOTH {
        let mut h = page(size, "sing");
        let looped = |h: &mut Stage, state| {
            h.state_mut().test_loop = Some(LoopStatus { state, ..playing() });
            h.run_steps(3);
        };
        looped(&mut h, LoopState::Empty);
        h.get_by_label("START LOOP").focus();
        h.run_steps(3);
        for (state, what) in [(LoopState::Recording, "CLOSE LOOP"), (LoopState::Playing, "ADD LAYER"), (LoopState::Overdubbing, "END LAYER"), (LoopState::Stopped, "PLAY LOOP")] {
            looped(&mut h, state);
            assert!(h.get_by_label(what).is_focused(), "{what} at {size:?}");
        }
        h.get_by_label("RECORD").focus();
        h.run_steps(3);
        h.state_mut().test_recorder().test_going = Some(Default::default());
        h.run_steps(3);
        assert!(h.get_by_label("STOP RECORDING").is_focused(), "{size:?}");
    }
}

/// A line of print as it is drawn: its ink's box, and the size of its letters in points.
#[derive(Debug, Clone)]
struct Print {
    text: String,
    rect: Rect,
    px: f32,
}

fn prints(h: &Stage) -> Vec<Print> {
    fn walk(shape: &Shape, clip: Rect, all: &mut Vec<Print>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, clip, all)),
            Shape::Text(t) if t.galley.text().trim() != "" => {
                let rect = t.visual_bounding_rect();
                if rect.is_positive() && clip.intersects(rect) {
                    all.push(Print { text: t.galley.text().into(), rect, px: t.galley.job.sections[0].format.font_id.size });
                }
            }
            _ => {}
        }
    }
    let mut all = Vec::new();
    for s in &h.output().shapes {
        walk(&s.shape, s.clip_rect, &mut all);
    }
    all
}

/// The last print whose middle is in `rect`, and the size of its letters.
pub(crate) fn print_at(h: &Stage, rect: Rect) -> (String, f32) {
    prints(h).into_iter().rfind(|p| rect.contains(p.rect.center())).map(|p| (p.text, p.px)).unwrap_or_default()
}

/// Each print that meets another, leaves the window of `size`, or is under the least letters.
fn meetings(h: &Stage, size: [f32; 2]) -> Vec<String> {
    let (window, least) = (Rect::from_min_size(Pos2::ZERO, size.into()), if large(size) { 12.8 } else { 11.6 });
    let all = prints(h);
    assert!(all.len() > 20, "nothing to look at: {all:?}");
    let mut wrong = Vec::new();
    for (i, p) in all.iter().enumerate() {
        if !window.contains_rect(p.rect) {
            wrong.push(format!("off the window: {p:?}"));
        }
        if p.px < least {
            wrong.push(format!("too small: {p:?}"));
        }
        wrong.extend(all[i + 1..].iter().filter(|q| p.rect.shrink(0.5).intersects(q.rect.shrink(0.5))).map(|q| format!("{p:?} meets {q:?}")));
    }
    wrong
}

/// No print meets another, none leaves the window, and none is too small to read: in every mode,
/// wherever SET UP is, at both sizes, silent, playing and with everything at once, with a refusal and
/// without.
#[test]
fn nothing_meets_and_everything_can_be_read() {
    let mut wrong = Vec::new();
    for size in BOTH {
        for mode in [&MODES[..], &[""]].concat() {
            for (state, refusal) in [("plain", ""), ("usual", ""), ("silent", ""), ("silent", LONG_REFUSAL), ("crowded", ""), ("crowded", LONG_REFUSAL)] {
                let mut h = match state {
                    "plain" => page_deaf(size, mode),
                    "usual" => page(size, mode),
                    "silent" if mode.is_empty() => continue,
                    "silent" => silent(size, mode),
                    _ => crowded(size, mode),
                };
                if !refusal.is_empty() {
                    h.state_mut().test_notices(&[(refusal, true)]);
                    h.run_steps(SETTLE_STEPS);
                }
                for place in places(size) {
                    open(&mut h, place);
                    let seen = format!("{mode} {place} {state} {} at {size:?}", if refusal.is_empty() { "" } else { "refused" });
                    wrong.extend(meetings(&h, size).into_iter().map(|what| format!("{seen}: {what}")));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} places:\n{}", wrong.len(), wrong[..wrong.len().min(60)].join("\n"));
}

/// The same over the loop's picture, whose seconds stand at other places for each length, while a take
/// is in trouble at length.
#[test]
fn nothing_meets_over_the_loop() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page(size, "sing");
        h.state_mut().test_loop = Some(playing());
        show(&mut h, "LOOP");
        let trouble = Some("the microphone's file cannot be written: there is no space left on the disk".into());
        h.state_mut().test_recorder().test_going = Some(ps3300_mcp::session_tools::Going { trouble, ..Default::default() });
        for state in [LoopState::Playing, LoopState::Overdubbing, LoopState::Recording, LoopState::Stopped, LoopState::Empty] {
            for length in [1.3, 5.5, 9.0, 18.1, 33.5, 44.7, 57.3, 58.4, 118.4] {
                let first = state == LoopState::Recording;
                let (length_s, position_s, layers) = if first { (0.0, length, 0) } else { (length, length * 0.93, if state == LoopState::Empty { 0 } else { 3 }) };
                let on_top = (state == LoopState::Overdubbing).then_some(length * 0.4);
                h.state_mut().test_loop = Some(LoopStatus { state, length_s, position_s, layers, take_from_s: on_top, take_s: on_top, ..playing() });
                h.run_steps(SETTLE_STEPS);
                wrong.extend(meetings(&h, size).into_iter().map(|what| format!("{state:?} {length} s at {size:?}: {what}")));
            }
        }
    }
    assert!(wrong.is_empty(), "{} places:\n{}", wrong.len(), wrong[..wrong.len().min(60)].join("\n"));
}

/// The views DISPLAY opens, at both sizes: each has its notes on the (i) beside its title, and fills the
/// face's place without leaving it.
#[test]
fn each_view_opens_from_display() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let place = if large(size) { Rect::from_min_max([878.0, 148.0].into(), [1520.0, 516.0].into()) } else { Rect::from_min_max([506.0, 86.0].into(), [878.0, 300.0].into()) };
        let least = if large(size) { 12.8 } else { 11.6 };
        let mut h = page(size, "talkbox");
        h.state_mut().test_open_stage(glass_hub(220.0));
        for (view, whole) in [("VOWELS", "Vowels. "), ("KEYS", "Keys held: "), ("GLASS", "The sound of the synth on ")] {
            show(&mut h, view);
            for p in prints(&h) {
                let measured = ["F1", "F2", "INT", "model", "confidence", "dBFS"].iter().any(|word| p.text.split([' ', ',']).any(|said| said == *word));
                assert!(!measured, "{view} says {:?}", p.text);
                if !Rect::from_min_size(Pos2::ZERO, size.into()).contains_rect(p.rect) || p.px < least {
                    wrong.push(format!("{view} at {size:?}: {p:?}"));
                }
            }
            wrong.extend(h.try_snapshot(name(size, &format!("view_{}", view.to_lowercase()))).err().map(|e| e.to_string()));
            let mark = h.get_by_label("About this view").rect();
            let r = h.get_by_label_contains(whole).rect();
            assert!(place.contains_rect(r) && place.contains_rect(mark), "{view} at {size:?}: {r:?}, {mark:?}");
            // As wide as its place, and high enough to be read across a room.
            assert!(r.width() > 0.85 * place.width() && r.height() > 0.35 * place.height(), "{view} at {size:?}: {r:?}");
        }
        show(&mut h, "FACE");
        assert!(h.query_by_label("About this view").is_none());
        // With nothing of the synth's coming in, GLASS says so and what to do.
        let mut h = page(size, "talkbox");
        show(&mut h, "GLASS");
        for says in ["The synth is not plugged into the audio input.", "Connect the audio interface: it is picked up"] {
            assert!(prints(&h).iter().any(|p| p.text.contains(says)), "{says} at {size:?}: {:?}", prints(&h));
        }
        picture(&mut wrong, &mut h, size, "view_glass_unplugged");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The row under KEYS that says who holds a key stays in the view's place with its longest text: a file
/// that holds keys on every panel past the ones drawn. Seen failing with "assistant or MIDI file" on it.
#[test]
fn the_row_under_keys_stays_in_its_place() {
    for size in BOTH {
        let right = if large(size) { 1520.0 } else { 878.0 };
        let mut h = page(size, "talkbox");
        let file = TrajectoryProgress { name: "low.mid".into(), progress: 0.5, elapsed_ms: 2_000, duration_ms: 4_000, started_ms: NOW - 2_000 };
        let notes = (0..3).flat_map(|p| (30..34).map(move |n| (Some(p), n))).collect();
        h.state_mut().set_test_state(EngineStatus { midi_playback: Some(file), playback_notes: notes, ..connected() }, NOW, not_the_windows(), AgentNotes::default());
        show(&mut h, "KEYS");
        let row: Vec<Print> = prints(&h).into_iter().filter(|p| p.text.starts_with("assistant or ") || ["this window", "the synth", "+12 beyond"].contains(&p.text.as_str())).collect();
        assert_eq!(row.len(), 4, "{row:?}");
        assert!(row.iter().all(|p| p.rect.right() < right - 4.0), "{size:?}: {row:?}");
    }
}

/// HEARD is the run's own word, whatever the microphone has in it: a tone there 20 dB over the modes'
/// gate is the synth or the room where the run says so, and TALKBOX's key waits on. Seen failing with
/// the page reading the microphone itself: HEARD stood over a run that heard nothing.
#[test]
fn heard_is_what_the_run_hears() {
    use ps3300_audio::{AudioHub, HubInput, Role};
    let gate = ps3300_core::policy::SM7DB_GATE_DBFS;
    let (over_it, under_it) = ("The voice is over the gate", "The voice is under the gate");
    for (over, says, bar) in [(Some(3.0), "HEARD", over_it), (Some(-12.0), "TALK", under_it), (None, "TALK", under_it)] {
        let (input, mut w) = HubInput::synthetic("SM7dB", 0, GLASS_SR);
        let peak = 10f32.powf((gate + 20.0) / 20.0) * std::f32::consts::SQRT_2;
        let tone: Vec<f32> = (0..GLASS_SR).map(|i| peak * (std::f32::consts::TAU * 200.0 * i as f32 / GLASS_SR as f32).sin()).collect();
        w.push(&tone);
        // TALKBOX, with a key held: the line under it is of the voice too while one is heard.
        let mut h = silent(MIN_WINDOW, "talkbox");
        h.state_mut().test_page().test_no_mic();
        let keys = EngineStatus { keyboard_notes_seen: keys_held(&[60]), ..connected() };
        h.state_mut().set_test_state(keys, NOW, not_the_windows(), AgentNotes::default());
        h.state().test_engine().set_policy_status(Some(PolicyStatus { voice_over_gate_db: over, ..run("talkbox") }));
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Mic, input);
        h.state_mut().test_open_stage(hub);
        // The input reads as closed until it has had a buffer in the last half second, so it gets one
        // before every frame.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let held = if says == "HEARD" { "the patch, through your mouth" } else { "the patch, through a mouth" };
        while [says, bar, held].iter().any(|what| h.query_by_label(what).is_none()) {
            assert!(std::time::Instant::now() < until, "{over:?} dB over the gate: {:?}", prints(&h));
            w.push(&tone[..960]);
            h.step();
        }
    }
}

/// Scenes whose names begin alike are told apart in print: on two rows where both fit, and with the end
/// kept where they do not. No name meets the next.
#[test]
fn names_that_begin_alike_are_told_apart() {
    for size in BOTH {
        let mut h = page(size, "");
        let desk = h.state_mut().test_set_list(false);
        let now = h.state().test_scene();
        let names = ["Vocoder ballad, take one", "Vocoder ballad, take two", "WWWWWWWWWWWWWWWWWWWWWW 7"];
        for n in names {
            assert_eq!(n.len(), ps3300_core::scene::MAX_NAME);
            desk.change(|l| l.save(ps3300_core::scene::Scene { name: n.into(), ..now.clone() })).unwrap();
        }
        desk.set_current(Some(names[0].into()));
        set_up(&mut h, "SCENES");
        let said = prints(&h);
        for (n, end) in [(names[0], "TAKE ONE"), (names[1], "TAKE TWO"), (names[2], "7")] {
            let hit = h.get_by_label(&format!("SCENE {n}")).rect();
            let print: Vec<&str> = said.iter().filter(|p| hit.contains(p.rect.center())).map(|p| p.text.as_str()).collect();
            assert!(print.len() == 2 && print.iter().any(|row| row.ends_with(end)), "{n} at {size:?}: {print:?}");
        }
        assert_eq!(meetings(&h, size), Vec::<String>::new(), "{size:?}");
    }
}

/// With more scenes than SET UP holds, it shows the one that is on and those beside it, and turns to one
/// that is coming as soon as it is chosen.
#[test]
fn set_up_follows_the_scene_that_is_on() {
    for size in BOTH {
        let mut h = page(size, "");
        scenes(&mut h);
        let desk = h.state_mut().test_set_list(false);
        let now = h.state().test_scene();
        for i in 6..=18 {
            desk.change(|l| l.save(ps3300_core::scene::Scene { name: format!("Song {i}"), ..now.clone() })).unwrap();
        }
        set_up(&mut h, "SCENES");
        let mut at = |on: &str, coming: Option<&str>| {
            desk.set_current(Some(on.into()));
            if let Some(coming) = coming {
                h.state_mut().test_coming(coming);
            }
            h.run_steps(SETTLE_STEPS);
            ["Intro", "Song 12", "Song 18"].map(|n| h.query_by_label(&format!("SCENE {n}")).is_some())
        };
        assert_eq!(at("Song 12", None), [false, true, false], "{size:?}");
        assert_eq!(at("Intro", None), [true, false, false], "{size:?}");
        assert_eq!(at("Intro", Some("Song 18")), [false, false, true], "{size:?}");
    }
}

/// A custom performance can outlive the session's lease. Keep its title,
/// actual note routing and explicit stop visible in the whole workstation.
#[test]
fn snapshot_stage_custom_agent_after_release_control() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page_deaf(size, "");
        let engine = h.state().test_engine().clone();
        let agent = ps3300_midi::Claimant { id: 3, label: "studio agent".into() };
        engine.claim_control(&agent, true, std::time::Duration::ZERO).unwrap();
        engine.set_policy_status(Some(PolicyStatus {
            from_window: false, duration_ms: Some(120_000), ..run("slow_sweep")
        }));
        h.state_mut().test_rings().test_sent = Some([vec![], vec![67], (84..=95).collect()]);
        assert!(engine.release_control(agent.id));
        h.run_steps(SETTLE_STEPS);
        for line in ["AN ASSISTANT IS PLAYING", "0:42 / 2:00", "980 changes to the sound", "C4 E4", "G4", "12 keys"] {
            assert!(printed(&h, line), "{size:?} missing {line}");
        }
        assert!(h.query_by_label_contains("RIGHT keys C6").is_some());
        picture(&mut wrong, &mut h, size, "agent_no_lease");
        engine.set_policy_status(None);
        h.run_steps(SETTLE_STEPS);
        assert!(!printed(&h, "AN ASSISTANT IS PLAYING"));
        assert!(printed(&h, "PLAYING GUIDE"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// An agent's hand on the synth is said in full, and PATCH ends its mode.
#[test]
fn an_agents_mode_is_said_and_patch_ends_it() {
    let mut wrong = Vec::new();
    for size in BOTH {
        let mut h = page(size, "sing");
        let engine = h.state().test_engine().clone();
        let agent = ps3300_midi::Claimant { id: 3, label: "MCP session 3 (talkbox agent)".into() };
        engine.claim_control(&agent, true, std::time::Duration::ZERO).expect("nobody held it");
        engine.set_policy_status(Some(PolicyStatus { from_window: false, ..run("sing") }));
        h.run_steps(SETTLE_STEPS);
        let _ = h.get_by_label("AN ASSISTANT IS PLAYING: press PATCH to take over");
        picture(&mut wrong, &mut h, size, "agent");
        press(&mut h, "MODE PATCH");
        let said = h.state().test_notice().unwrap_or_default();
        assert!(said.contains("PANIC"), "{size:?}: {said}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The time a frame takes on the processor in each mode with its face moving every frame, laid out
/// and cut into triangles but not drawn by the graphics chip, over 200 frames at both sizes. By hand,
/// in a release build, where the median must stay under 4 ms:
/// `cargo test --release -p ps3300-app stage_frame_time -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, run by hand in a release build"]
fn stage_frame_time() {
    for size in BOTH {
        for mode in MODES {
            let mut h = page(size, mode);
            let moments = [typical(mode), fullest(mode)];
            let mut ms: Vec<f64> = (0..200)
                .map(|i| {
                    h.state_mut().test_page().test_live(Some(moments[i % 2].clone()));
                    let start = std::time::Instant::now();
                    h.step();
                    assert!(!h.ctx.tessellate(h.output().shapes.clone(), 1.0).is_empty());
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            ms.sort_by(f64::total_cmp);
            eprintln!("{mode} at {size:?}: median {:.2} ms, 99th {:.2} ms", ms[100], ms[198]);
            assert!(cfg!(debug_assertions) || ms[100] < 4.0, "{mode} at {size:?}: {:.2} ms", ms[100]);
        }
    }
}
