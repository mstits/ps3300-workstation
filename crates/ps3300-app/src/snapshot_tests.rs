//! Rendered checks of the whole window. The PNGs live in `tests/snapshots`;
//! refresh them with `UPDATE_SNAPSHOTS=1 cargo test -p ps3300-app snapshot`
//! after an intended layout change and look at the diff before keeping it.
//!
//! The first four render the offline engine at four window sizes. The rest
//! fake the engine status and freeze the clock, so states that need a synth
//! or an agent (a measurement, a MIDI file, a mode mismatch) render the same
//! on every run.

use std::sync::Arc;

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ps3300_core::factory;
use ps3300_core::preset::PresetLibrary;
use ps3300_midi::{AuditionStatus, ConnectionStatus, Engine, EngineConfig, EngineStatus, TrajectoryProgress, WireLayout};

use crate::app::Ps3300App;
use crate::app::activity::{AgentNotes, OwnRuns};

pub(crate) mod stage_page;

use stage_page as stage;

/// Frames to run before a snapshot, so layout and fonts settle.
const SETTLE_STEPS: usize = 8;
/// Frozen wall clock for the faked states (ms since the Unix epoch).
const NOW: u64 = 1_800_000_000_000;

fn engine_with_ufo() -> Arc<Engine> {
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let (_, ufo) = factory::factory_presets().into_iter().find(|(f, _)| f.contains("UFO")).expect("UFO preset");
    engine.write(|s| {
        s.load_patch("snapshot", ufo.to_hardware());
        s.assistant_banner.patch_name = ufo.name.clone();
        s.assistant_banner.rationale = ufo.description.clone();
    });
    engine
}

fn harness_with(size: (f32, f32), engine: Arc<Engine>) -> Harness<'static, Ps3300App> {
    let dir = ps3300_core::test_dir::fresh("snapshot");
    Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.0)
        .wgpu()
        .build_eframe(move |cc| Ps3300App::new(None, cc, engine, PresetLibrary::new(dir), 3300, true))
}

fn harness(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    harness_with(size, engine_with_ufo())
}

/// A synth on its port in multi-channel mode, nothing playing.
fn connected() -> EngineStatus {
    EngineStatus {
        connection: ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() },
        demo: false,
        midi_enabled: true,
        available_ports: vec!["PS-3300 MIDI 1".into()],
        port_override: None,
        trajectory: None,
        midi_playback: None,
        playback_notes: Vec::new(),
        held_notes: Vec::new(),
        held_keys: Vec::new(),
        audition: None,
        messages_sent: 0,
        messages_received: 0,
        device_identity: None,
        capabilities: None,
        layout: WireLayout { global_channel: 0, multi_channel: true },
        mode_detected: true,
        midi_input_open: None,
        mode_probe_error: None,
        last_sysex: None,
        keyboard_notes_seen: Default::default(),
        replay: None,
    }
}

fn last_tool(engine: &Engine, tool: &str, at: u64) {
    engine.write(|s| {
        s.assistant_banner.last_tool = tool.to_string();
        s.assistant_banner.last_tool_timestamp_ms = at;
    });
}

#[test]
fn a_drawn_cord_is_a_plan_until_the_player_confirms_the_hardware() {
    check_cord_plan(crate::app::DEFAULT_WINDOW, "cord_plan");
}

#[test]
fn a_drawn_cord_at_minimum_size() {
    check_cord_plan(crate::app::MIN_WINDOW, "cord_plan_min");
}

fn check_cord_plan([w, h]: [f32; 2], name: &str) {
    use ps3300_core::cables::JackId;
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    let before = engine.live_patch();
    let from = JackId::Mg1Out(1);
    let to = JackId::ExtCutoffControl(1);
    let start = app.get_by_label(&from.label()).rect().center();
    let end = app.get_by_label(&to.label()).rect().center();
    app.drag_at(start);
    app.run_steps(2);
    app.hover_at(end);
    app.run_steps(2);
    app.drop_at(end);
    app.run_steps(SETTLE_STEPS);
    let check = |confirmed| {
        let mut after = engine.live_patch();
        assert_eq!(after.virtual_cables.len(), 1);
        let cord = after.virtual_cables.pop().unwrap();
        assert_eq!((cord.from, cord.to), (from, to));
        assert_eq!(cord.acknowledged_by_user, confirmed, "drawing cannot confirm a physical connection");
        assert_eq!(after, before);
    };
    check(false);
    let _ = app.get_by_label("Hide cords");
    let _ = app.get_by_label_contains("USB cannot connect or detect jacks");
    let _ = app.get_by_label_contains("Without a cord");
    app.hover_at(eframe::egui::pos2(1.0, 1.0));
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name);
    app.get_by_label("Hide cords").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label(&to.label()).click();
    app.run_steps(SETTLE_STEPS);
    check(false);
    app.get_by_label(crate::cables_ui::PLUGGED_LABEL).click();
    app.run_steps(SETTLE_STEPS);
    check(true);
    let _ = app.get_by_label("1 cord marked");
    app.get_by_label(&from.label()).click_secondary();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(engine.live_patch(), before);
    engine.shutdown();
}

#[test]
fn cord_review_on_a_crowded_panel() {
    check_cord_review(crate::app::DEFAULT_WINDOW, "cord_review");
}

#[test]
fn cord_review_on_a_crowded_panel_at_minimum_size() {
    check_cord_review(crate::app::MIN_WINDOW, "cord_review_min");
}

fn check_cord_review([w, h]: [f32; 2], name: &str) {
    use ps3300_core::cables::{JackId::*, VirtualCable};
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let mut patch = engine.live_patch();
    // The oldest entry sits below the fold. An earlier window gave a drag both
    // this purpose and this tick, even when nobody had touched the instrument.
    let mut old = VirtualCable::new(Mg1Out(1), ExtCutoffControl(2), "Patched by hand");
    old.acknowledged_by_user = true;
    patch.virtual_cables.push(old);
    for n in 1..=3 {
        patch.virtual_cables.push(VirtualCable::new(Mg2Out(n), ExtPeakFreqControl(n), "Slow movement"));
        patch.virtual_cables.push(VirtualCable::new(GegOut(n), ExtFreqControl(n), "Pitch envelope"));
    }
    engine.write(|s| s.load_patch("Prior drawing", patch));
    let before = engine.live_patch();
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    app.get_by_label(&ExtCutoffControl(2).label()).click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.query_all_by_label(crate::cables_ui::PLUGGED_LABEL).count(), 0, "unrelated rows took over the checklist");
    let _ = app.get_by_label_contains("Older versions");
    let _ = app.get_by_label(&crate::cables_ui::cable_route(&before.virtual_cables[0]));
    assert!(app.query_by_label_contains("Patched by hand").is_none());
    assert!(app.query_by_label_contains("Without a cord").is_none());
    assert_eq!(engine.live_patch(), before);
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name);
    app.get_by_label("Marked").click();
    app.run_steps(SETTLE_STEPS);
    let mut expected = before;
    expected.virtual_cables[0].acknowledged_by_user = false;
    assert_eq!(engine.live_patch(), expected);
    app.get_by_label("All cords").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("GEG OUT 3 -> RIGHT EXT FREQUENCY CONTROL");
    app.get_by_label(&Mg1Out(1).label()).click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label(crate::cables_ui::PLUGGED_LABEL).click();
    app.run_steps(SETTLE_STEPS);
    expected.virtual_cables[0].acknowledged_by_user = true;
    assert_eq!(engine.live_patch(), expected);
    engine.shutdown();
}

#[test]
fn cord_review_cannot_mark_a_replacement_on_mouse_up() {
    use ps3300_core::cables::{JackId::*, VirtualCable};
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let cord = VirtualCable::new(Mg1Out(1), ExtFreqControl(1), "");
    engine.write(|s| s.add_cables(vec![cord], false)).unwrap();
    let mut app = harness_with((900.0, 600.0), engine.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Show cords").click();
    app.run_steps(SETTLE_STEPS);
    let tick = app.get_by_label(crate::cables_ui::PLUGGED_LABEL).rect().center();
    app.hover_at(tick);
    app.drag_at(tick);
    app.run_steps(2);
    let mut next = engine.live_patch();
    next.virtual_cables[0].from = Mg1Out(2);
    engine.write(|s| s.load_patch("Other route, same id", next.clone()));
    app.drop_at(tick);
    app.run_steps(SETTLE_STEPS);
    assert!(!engine.live_patch().virtual_cables[0].acknowledged_by_user, "tick followed a reused row");
    // A confirmation in progress cannot undo somebody else's decision to
    // uncheck that very same row, even when the endpoints didn't change.
    app.hover_at(tick);
    app.drag_at(tick);
    app.run_steps(2);
    engine.write(|s| {
        s.set_cable_acknowledged(&next.virtual_cables[0].id, true);
        s.set_cable_acknowledged(&next.virtual_cables[0].id, false);
    });
    app.drop_at(tick);
    app.run_steps(SETTLE_STEPS);
    assert!(!engine.live_patch().virtual_cables[0].acknowledged_by_user, "old click undid another player's untick");
    app.get_by_label(crate::cables_ui::PLUGGED_LABEL).click();
    app.run_steps(SETTLE_STEPS);
    next.virtual_cables[0].acknowledged_by_user = true;
    assert_eq!(engine.live_patch(), next);
    engine.shutdown();
}

/// The driver strip's label while nothing but the person plays. Nothing is drawn for it.
const NOBODY_ELSE: &str = "Nothing else is playing the synth.";

/// Every text the window drew in its last frame.
fn drawn_words(h: &Harness<'static, Ps3300App>) -> Vec<String> {
    fn words(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(all) => all.iter().for_each(|s| words(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|s| words(&s.shape, &mut out));
    out
}

/// The driver strip names the assistant only while it plays. Seen failing with "AGENT idle" drawn
/// there again.
#[test]
fn the_driver_strip_is_empty_while_nothing_else_plays() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    let words = drawn_words(&h);
    assert!(words.iter().any(|t| t == "PANIC"), "the window's words are read: {words:?}");
    assert!(!words.iter().any(|t| ["AGENT", "ASSISTANT", "idle", NOBODY_ELSE].contains(&t.as_str())), "{words:?}");
}

/// The window at its launch size with the UFO preset loaded and MIDI off.
#[test]
fn snapshot_default_window() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    for label in ["PANIC", "PULL", "SEND", "WRITE", "PROG 16", "Keyboard C3 to C7", "Program A-01", "LEFT  CH 1", "MIXER  CH 1"] {
        let _ = h.get_by_label(label);
    }
    let _ = h.get_by_label(NOBODY_ELSE);
    // The cords fold to one line; opened, each cord row says the step is done by hand.
    let _ = h.get_by_label("2 cords to patch");
    assert_eq!(h.query_all_by_label(crate::cables_ui::PLUGGED_LABEL).count(), 0);
    h.snapshot("workstation_default_window");
    h.get_by_label("Show cords").click();
    h.run_steps(2);
    assert_eq!(h.get_all_by_label(crate::cables_ui::PLUGGED_LABEL).count(), 2);
}

/// A real first launch at `size`: no synth found, nothing loaded, the INIT PATCH. The amber line
/// says what to do. Seen failing with the HUD reading the mode mismatch alone: the line was not
/// there. Start here and Find a Sound are there without a synth, whole, while what a synth is
/// needed for is not. Seen failing with both held back until a synth is connected.
fn first_launch(size: [f32; 2], name: &str) {
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    // As a launch with MIDI on and the synth off reads: MIDI enabled, no port connected.
    let mut st = engine.status();
    st.midi_enabled = true;
    st.connection = ConnectionStatus::Disconnected;
    st.mode_detected = false;
    let mut h = harness_with((size[0], size[1]), engine.clone());
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::default());
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("INIT PATCH");
    let _ = h.get_by_label("No synth found. Turn on the PS-3300 and connect USB. You can edit and draw sounds without one. Checking every 2 s.");
    assert!(h.query_by_label("Play the demo synth").is_none());
    for label in ["Start here", "Find a Sound"] {
        let at = h.get_by_label(label).rect();
        assert!(at.right() <= size[0] - 4.0, "{label} at {at:?}");
    }
    assert!(h.query_by_label("My PS-3300").is_none(), "needs a synth");
    let _ = h.get_by_label(NOBODY_ELSE);
    h.snapshot(name);
    engine.shutdown();
}

/// The left end of the toolbar is the program's own mark, its three keys in their order, with the
/// instrument's number beside it and no maker's name. Seen failing with the orange word block drawn
/// there again: no key was found.
#[test]
fn the_toolbar_starts_with_the_program_s_own_mark() {
    use crate::widgets::{KORG_ORANGE, LED_AMBER, VFD_CYAN};
    use eframe::egui::Shape;
    for [w, h0] in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let mut h = harness((w, h0));
        h.run_steps(SETTLE_STEPS);
        let badge = h.get_by_label("PS-3300 Workstation").rect().expand(1.0);
        let (mut keys, mut words) = (Vec::new(), Vec::new());
        for drawn in h.output().shapes.iter().filter(|s| badge.contains_rect(s.shape.visual_bounding_rect())) {
            match &drawn.shape {
                Shape::Path(p) if [KORG_ORANGE, LED_AMBER, VFD_CYAN].contains(&p.fill) => keys.push((p.fill, p.visual_bounding_rect().center().x)),
                Shape::Text(t) => words.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        keys.dedup_by_key(|k| k.0);
        assert_eq!(keys.iter().map(|k| k.0).collect::<Vec<_>>(), [KORG_ORANGE, LED_AMBER, VFD_CYAN], "the keys at {w} wide");
        assert!(keys.windows(2).all(|k| k[0].1 < k[1].1), "left to right: {keys:?}");
        assert_eq!(words, ["PS-3300"], "the words at {w} wide");
    }
}

/// A knob shows its value in a tag above its own dial: held by the pointer at the launch size,
/// turned with an arrow key at the smallest window, where the knob is about ten points across.
#[test]
fn snapshot_knob_value() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    let knob = h.get_by_label("LEFT CUT OFF FREQ").rect().center();
    h.drag_at(knob);
    h.run_steps(2);
    h.hover_at(knob - eframe::egui::Vec2::new(0.0, 30.0));
    h.run_steps(2);
    h.snapshot("workstation_knob_value");
    h.drop_at(knob - eframe::egui::Vec2::new(0.0, 30.0));
    h.run_steps(2);
}

#[test]
fn snapshot_min_window_knob_value() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    let knob = h.get_by_label("LEFT CUT OFF FREQ").rect().center();
    h.hover_at(knob);
    h.run_steps(2);
    h.key_press(eframe::egui::Key::ArrowUp);
    h.run_steps(2);
    h.snapshot("workstation_min_window_knob_value");
}

/// The notice history, opened from the button beside the patch name: newest first, a refusal
/// in red.
fn notice_history(size: [f32; 2], name: &str) {
    let mut h = harness((size[0], size[1]));
    h.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    h.state_mut().test_notices(&[("Loaded Classic UFO Hover FX", false), ("Cable refused: that jack is already patched", true), ("Speaker saver on", false)]);
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Notice history").click();
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("Notices");
    let _ = h.get_by_label("Loaded Classic UFO Hover FX");
    h.snapshot(name);
}

#[test]
fn snapshot_notice_history() {
    notice_history(crate::app::DEFAULT_WINDOW, "workstation_notice_history");
}

#[test]
fn snapshot_min_window_notice_history() {
    notice_history(crate::app::MIN_WINDOW, "workstation_min_window_notice_history");
}

/// Five status lines at once: two alarms, a refusal, the mode mismatch and the cords.
fn crowded_hud(size: [f32; 2]) -> Harness<'static, Ps3300App> {
    let mut h = harness((size[0], size[1]));
    let mut st = connected();
    st.connection = ConnectionStatus::SingleChannelWarning { port_name: "PS-3300 MIDI 1".into() };
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::default());
    h.state_mut().test_alarms("PANIC not confirmed: the worker did not answer", "Send refused: the worker is busy");
    h.state_mut().test_notices(&[("Cable refused: that jack is already patched", true)]);
    h.run_steps(SETTLE_STEPS);
    h
}

const MISMATCH: &str = "MIDI MODE MISMATCH";

/// The HUD shows the three most urgent lines and a toggle for the rest; opened, it shows them
/// all. Seen failing with the cap off: the mismatch and the cords showed from the start.
#[test]
fn the_hud_shows_three_lines_and_a_toggle() {
    let mut h = crowded_hud(crate::app::DEFAULT_WINDOW);
    let _ = h.get_by_label("PANIC not confirmed: the worker did not answer");
    let _ = h.get_by_label("Send refused: the worker is busy");
    assert_eq!(h.get_all_by_label("Cable refused: that jack is already patched").count(), 2, "the HUD line and the notice");
    assert!(h.query_by_label_contains(MISMATCH).is_none(), "the fourth line waits behind the toggle");
    assert!(h.query_by_label("2 cords to patch").is_none(), "and the fifth");
    h.snapshot("workstation_hud_three_lines");
    h.get_by_label("Show all (5)").click();
    h.run_steps(2);
    let _ = h.get_by_label_contains(MISMATCH);
    let _ = h.get_by_label("2 cords to patch");
    h.get_by_label("Show fewer").click();
    h.run_steps(2);
    assert!(h.query_by_label_contains(MISMATCH).is_none());
    let _ = h.get_by_label("Show all (5)");
}

#[test]
fn snapshot_min_window_hud_three_lines() {
    let mut h = crowded_hud(crate::app::MIN_WINDOW);
    let _ = h.get_by_label("Show all (5)");
    h.snapshot("workstation_min_window_hud_three_lines");
    h.get_by_label("Show all (5)").click();
    h.run_steps(SETTLE_STEPS);
    h.snapshot("workstation_min_window_hud_all_lines");
}

/// A refusal stays in red after the notice beside the toolbar fades, until its dismiss button
/// is pressed or the next action goes through; news fades with the notice. Seen failing with
/// the refusal kept out of the HUD: it went when the notice faded.
#[test]
fn a_refusal_stays_until_dismissed() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    let refused = "Cable refused: that jack is already patched";
    h.state_mut().test_notices(&[(refused, true)]);
    h.run_steps(2);
    assert_eq!(h.get_all_by_label(refused).count(), 2, "the notice and the HUD line");
    h.state_mut().test_set_now(NOW + 60_000);
    h.run_steps(2);
    assert_eq!(h.get_all_by_label(refused).count(), 1, "the notice faded; the refusal stands");
    h.get_by_label("x").click();
    h.run_steps(2);
    assert!(h.query_by_label(refused).is_none(), "dismissed");
    assert_eq!(h.state().test_refusals().1.first(), Some(&(true, refused.to_string())), "the history keeps it");
    // A new refusal, then an action that goes through: the refusal is out of date.
    h.state_mut().test_notices(&[(refused, true)]);
    h.run_steps(2);
    let _ = h.get_by_label("x");
    h.state_mut().test_notices(&[("Loaded Classic UFO Hover FX", false)]);
    h.run_steps(2);
    assert!(h.query_by_label(refused).is_none() && h.query_by_label("x").is_none());
    // News fades with the notice and leaves nothing standing.
    h.state_mut().test_set_now(NOW + 120_000);
    h.run_steps(2);
    assert!(h.query_by_label("Loaded Classic UFO Hover FX").is_none());
}

/// STOP on the driver strip says what it stops. Seen failing with the old text, which named
/// trajectories and MIDI files only.
#[test]
fn the_stop_tooltip_says_it_stops_everything() {
    let engine = engine_with_ufo();
    last_tool(&engine, "measure", NOW - 7_000);
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness_with((w, h0), engine);
    let mut st = connected();
    st.audition = Some(AuditionStatus { notes: vec![60], panel: Some(1), started_ms: NOW - 300, until_ms: NOW + 900 });
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::preset(NOW - 7_000, NOW - 300, 3));
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("STOP (PANIC)").hover();
    h.run_steps(60);
    let _ = h.get_by_label("Stops everything: all notes off, the measurement, the trajectory and the MIDI file.");
}

/// Each view's notes sit on an (i) in its title bar, beside the title, and read on hover. Seen
/// failing with the mark back on the view's first row: it sat below the title bar.
#[test]
fn each_view_has_its_notes_on_an_i_beside_its_title() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness_with((w, h0), engine_with_vowels());
    h.state_mut().test_views(true, true);
    h.state_mut().test_glass(Arc::new(ps3300_audio::AudioHub::new()));
    h.run_steps(SETTLE_STEPS);
    let marks: Vec<_> = h.get_all_by_label("About this view").map(|n| n.rect()).collect();
    assert_eq!(marks.len(), 3, "{marks:?}");
    for (title, about) in [
        ("Vowel chart", "The last voice take's F1/F2 path"),
        ("Voice Field", "A model of the voices, not a measurement"),
        ("Listening Glass", "The bands are a model, not the audio"),
    ] {
        // The window carries the title (the toolbar's toggle of the same name is narrow); its
        // close button marks the title bar's row.
        let window = h.get_all_by_label(title).map(|n| n.rect()).filter(|r| r.width() >= 200.0).max_by(|a, b| a.height().total_cmp(&b.height())).expect("the window");
        // The windows overlap, so its close button is the one at its own top right corner.
        let close = h
            .get_all_by_label("Close window")
            .map(|n| n.rect())
            .find(|r| (window.right() - 20.0..=window.right()).contains(&r.right()) && (window.top()..window.top() + 30.0).contains(&r.top()))
            .expect("its close button");
        let row = close.top()..=close.bottom();
        let mark = *marks
            .iter()
            .find(|m| row.contains(&m.center().y) && (window.left()..=window.right()).contains(&m.center().x))
            .unwrap_or_else(|| panic!("no mark on the {title} title row {close:?}: {marks:?}"));
        // Right of the centred title and clear of the close button.
        assert!(mark.left() > window.center().x && mark.right() < close.left() - 4.0, "{title}: {mark:?} in {window:?}");
        h.hover_at(mark.center());
        h.run_steps(60);
        let _ = h.get_by_label_contains(about);
        h.hover_at(eframe::egui::Pos2::new(5.0, 5.0));
        h.run_steps(4);
    }
}

#[test]
fn disconnected_keys_do_not_offer_a_software_synth() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    h.get_by_label_contains("Edits stay local and the keys are silent");
    assert!(h.query_by_label("Play the demo synth").is_none());
}

#[test]
fn snapshot_first_launch() {
    first_launch(crate::app::DEFAULT_WINDOW, "workstation_first_launch");
}

#[test]
fn snapshot_min_window_first_launch() {
    first_launch(crate::app::MIN_WINDOW, "workstation_min_window_first_launch");
}

/// The smallest window the app allows: still the whole case, just smaller.
#[test]
fn snapshot_min_window() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    h.snapshot("workstation_min_window");
}

/// A machine with no audio input, on which the settings name the microphone "SM7dB USB": `engine`
/// is given a settings home that waits for it and for the synth input.
pub(crate) fn wait_for_inputs(engine: &Arc<Engine>, tag: &str) -> Arc<ps3300_mcp::settings_tools::SettingsHome> {
    use ps3300_core::settings::{FILE_NAME, Flags};
    use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach, inputs::AtLaunch};
    let dir = ps3300_core::test_dir::fresh(&format!("snapshot-waiting-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(FILE_NAME), r#"{"mic_input": {"device": "SM7dB USB", "channel": 1}}"#).unwrap();
    let presets = dir.clone();
    let reach = Reach {
        hub: Arc::new(ps3300_audio::AudioHub::new()),
        open: Arc::new(|_: Option<&str>, _: u16| Err("no devices in tests".to_string())),
        list: Arc::new(Vec::new),
        presets: Arc::new(move |_: Option<&std::path::Path>| presets.clone()),
    };
    let home = SettingsHome::load(dir.join(FILE_NAME), &Flags::default(), reach);
    // No output either, and a door of its own: this machine's stands closed while another test waits for its audio.
    home.set_door(ps3300_audio::door::Door::new(ps3300_audio::door::PATIENCE));
    home.set_call_devices(Arc::new(ps3300_audio::call::CallDevices {
        list: Box::new(Vec::new),
        open: Box::new(|_, _, _, _| Err("no devices in tests".into())),
        watch: false,
        installed: || true,
        default: || None,
    }));
    home.start_inputs(AtLaunch { mic: true, call_output: false });
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while home.waiting().len() < 2 {
        assert!(std::time::Instant::now() < until, "both inputs are waited for");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    attach(engine, home.clone());
    let _ = std::fs::remove_dir_all(&dir);
    home
}

/// The window names the inputs it waits for at the end of the patch's own row, in the driver strip, and
/// everything under that row stands where it did. Seen failing with the wait left out of the strip.
fn waiting_for_inputs(size: [f32; 2], name: &str) {
    let place = |h: &Harness<'static, Ps3300App>| h.get_by_label("Show cords").rect();
    let mut plain = harness((size[0], size[1]));
    plain.run_steps(SETTLE_STEPS);
    let engine = engine_with_ufo();
    wait_for_inputs(&engine, name);
    let mut h = harness_with((size[0], size[1]), engine);
    h.run_steps(SETTLE_STEPS);
    let wait = h.get_by_label_contains("Waiting for inputs microAUDIO (22 or 722) and SM7dB USB").rect();
    let agent = h.get_by_label(NOBODY_ELSE).rect();
    assert!(wait.right() <= size[0] - 8.0 && (wait.center().y - agent.center().y).abs() < 4.0, "{wait:?} beside {agent:?}");
    assert_eq!(place(&h), place(&plain), "it takes no height");
    h.snapshot(name);
    h.hover_at(wait.center());
    h.run_steps(60);
    let _ = h.get_by_label_contains("macOS lists no audio inputs. It opens by itself when it is there.");
}

#[test]
fn snapshot_min_window_waiting_for_inputs() {
    waiting_for_inputs(crate::app::MIN_WINDOW, "workstation_min_window_waiting_for_inputs");
}

#[test]
fn snapshot_waiting_for_inputs() {
    waiting_for_inputs(crate::app::DEFAULT_WINDOW, "workstation_waiting_for_inputs");
}

/// The largest window a 14 inch MacBook Pro gives at the default display
/// setting. Fit zoom must show the whole case, both cheeks included.
#[test]
fn snapshot_laptop_window() {
    let mut h = harness((1512.0, 945.0));
    h.run_steps(SETTLE_STEPS);
    h.snapshot("workstation_1512x945");
}

/// A canvas big enough for the whole case, to check the layout end to end.
#[test]
fn snapshot_full_case() {
    let mut h = harness((2600.0, 1300.0));
    h.run_steps(SETTLE_STEPS);
    h.snapshot("workstation_full_case");
}

/// An agent's measure run auditioning its third note on the CENTER
/// panel: amber strip, amber outline on that panel, cyan key.
#[test]
fn snapshot_agent_measuring() {
    let engine = engine_with_ufo();
    last_tool(&engine, "measure", NOW - 7_000);
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness_with((w, h0), engine);
    let mut st = connected();
    st.audition = Some(AuditionStatus { notes: vec![60], panel: Some(1), started_ms: NOW - 300, until_ms: NOW + 900 });
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::preset(NOW - 7_000, NOW - 300, 3));
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label_contains("Assistant: Recording: hands off  measuring  note 3 (C4) on CENTER");
    let _ = h.get_by_label("STOP (PANIC)");
    let _ = h.get_by_label_contains("MCP :3300 active: measure");
    h.snapshot("workstation_agent_measuring");
}

/// A MIDI file an agent started, playing parts on LEFT and RIGHT, at the
/// laptop size.
#[test]
fn snapshot_agent_midi_file() {
    let engine = engine_with_ufo();
    last_tool(&engine, "get_synth_status_and_patch", NOW - 2_000);
    let mut h = harness_with((1512.0, 945.0), engine);
    let mut st = connected();
    st.midi_playback =
        Some(TrajectoryProgress { name: "invention_4.mid".into(), progress: 72.0 / 220.0, elapsed_ms: 72_000, duration_ms: 220_000, started_ms: NOW - 75_000 });
    st.playback_notes = vec![(Some(0), 50), (Some(0), 57), (Some(2), 74), (Some(2), 77)];
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::default());
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label_contains("Assistant: MIDI FILE  01:12.0 / 03:40.0 | invention_4.mid");
    h.snapshot("workstation_agent_midi_file");
}

/// Mode mismatch on a single-channel synth, speaker saver off, a stale
/// speaker saver notice and a notice line.
#[test]
fn snapshot_single_channel_warning() {
    let engine = engine_with_ufo();
    engine.write(|s| {
        s.limiter.speaker_saver = false;
        s.assistant_banner.safety_warnings = vec!["CH-2 volume capped at 100: PEAK and RESONANCE extreme on panel 2".into()];
    });
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness_with((w, h0), engine);
    let mut st = connected();
    st.connection = ConnectionStatus::SingleChannelWarning { port_name: "PS-3300 MIDI 1".into() };
    st.layout = WireLayout { global_channel: 0, multi_channel: false };
    st.mode_detected = false;
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::default());
    h.state_mut().test_ui(false, false, Some("Speaker saver OFF: mixer volumes are no longer capped when PEAK and RESONANCE are extreme"));
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("SPEAKER SAVER OFF");
    let _ = h.get_by_label("LEFT  shared CH 1");
    let _ = h.get_by_label_contains("MIDI MODE MISMATCH");
    h.snapshot("workstation_single_channel_warning");
}

/// A trajectory this window started (not an agent's), the XY pad open and
/// WRITE armed: the strip stays idle and the keys light orange.
#[test]
fn snapshot_own_trajectory_xy_write_armed() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    let mut st = connected();
    st.trajectory = Some(TrajectoryProgress { name: "Cluster to Chord".into(), progress: 0.4, elapsed_ms: 4_200, duration_ms: 10_500, started_ms: 77 });
    st.held_notes = vec![62, 66, 69];
    h.state_mut().set_test_state(st, NOW, OwnRuns { trajectory_started_ms: Some(77), audition_started_ms: None }, AgentNotes::default());
    h.state_mut().test_ui(true, true, None);
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("This window: TRAJECTORY  00:04.2 / 00:10.5 | Cluster to Chord");
    h.snapshot("workstation_own_trajectory_xy_write_armed");
}

/// Open the preset picker and check the category headers are there. The
/// harness library is an empty directory, so the picker lists the factory set.
fn picker_open(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    let mut h = harness(size);
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Preset").click();
    h.run_steps(SETTLE_STEPS);
    let counts = ps3300_core::preset::group_by_category(&factory::factory_summaries())
        .into_iter()
        .map(|(c, rows)| format!("{}  {}", c.to_uppercase(), rows.len()))
        .collect::<Vec<_>>();
    for header in counts.iter().take(4) {
        let _ = h.get_by_label(header);
    }
    h
}

/// The preset picker open at the launch size: each preset under its category.
#[test]
fn snapshot_preset_picker() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = picker_open((w, h0));
    h.snapshot("workstation_preset_picker");
}

/// The picker at the smallest window: it scrolls inside the window instead of
/// running off the bottom.
#[test]
fn snapshot_min_window_preset_picker() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = picker_open((w, h0));
    h.snapshot("workstation_min_window_preset_picker");
}

/// Hovering a preset shows its description, tags and file.
#[test]
fn snapshot_min_window_preset_tooltip() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = picker_open((w, h0));
    h.get_by_label("Mellow Swell Brass").hover();
    h.run_steps(60);
    let _ = h.get_by_label_contains("Tags: polysynth, vibrato, 80s");
    h.snapshot("workstation_min_window_preset_tooltip");
}

/// UFO with LEFT's resonators set to "ah", CENTER's to "ee" and RIGHT's to "oo" at a low
/// intensity, and a sung "ah" gliding into "ee" as the last voice take.
fn engine_with_vowels() -> Arc<Engine> {
    use ps3300_audio::voice::synthetic::{AH, EE, OO, voice};
    use ps3300_core::cc::panel as pn;
    use ps3300_core::codec::unit_to_cc;
    use ps3300_core::hardware::CcTarget;
    use ps3300_mcp::voice_map;

    let engine = engine_with_ufo();
    let sr = 16_000;
    let glide = |t: f32| {
        let u = ((t - 0.4) / 0.8).clamp(0.0, 1.0);
        AH.iter().zip(EE).map(|(a, e)| (a.0 * (e.0 / a.0).powf(u), a.1 + (e.1 - a.1) * u)).collect::<Vec<_>>()
    };
    let x = voice(sr, 1.6, |_| Some(50.0), |t| (t / 0.03).min(1.0), glide, None);
    let trail = voice_map::voice_trail(&ps3300_audio::voice::analyze(&x, sr), "voice-ah-ee.wav");
    assert!(trail.points.len() > 80, "the glide reads as formants: {}", trail.note);
    engine.write(|s| {
        s.voice_trail = Some(Arc::new(trail));
        s.edit("vowels", |hw| {
            for (p, vowel, int) in [(0u8, AH, 0.85), (1, EE, 0.85), (2, OO, 0.4)] {
                let t = CcTarget::Panel(p);
                for (band, cc) in [pn::RESO_1, pn::RESO_2, pn::RESO_3].into_iter().enumerate() {
                    hw.set(t, cc, unit_to_cc(voice_map::reso_knob(band, vowel[band].0).value));
                }
                hw.set(t, pn::RESO_INT, unit_to_cc(int));
            }
        });
    });
    engine
}

fn vowel_chart_open(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    let mut h = harness_with(size, engine_with_vowels());
    h.state_mut().test_views(true, false);
    h.run_steps(SETTLE_STEPS);
    // A toggle on the wide toolbar; on the narrow one the views share a menu.
    let _ = h.get_by_label(if size.0 >= 1200.0 { "Vowels" } else { "Talk / Views" });
    // The caption line, and the plot's description that repeats it.
    assert_eq!(h.get_all_by_label_contains("voice-ah-ee.wav, 1.6 s: F1").count(), 2);
    let _ = h.get_by_label_contains("LEFT F1 7");
    h
}

/// The vowel chart at the launch size: the take's path from "ah" to "ee", each panel's
/// resonators as a dot (RIGHT a ring: its intensity is low) and the bands in Hz below.
#[test]
fn snapshot_vowel_chart() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = vowel_chart_open((w, h0));
    h.snapshot("workstation_vowel_chart");
}

/// The vowel chart at the smallest window: the plot sits at its floor width and the whole
/// window stays below the toolbar.
#[test]
fn snapshot_min_window_vowel_chart() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = vowel_chart_open((w, h0));
    h.snapshot("workstation_min_window_vowel_chart");
}

/// An agent's sung line holding keys on all three panels (a black key on CENTER, one key
/// below C3 on RIGHT) while this window auditions a key on every panel.
fn voice_field_open(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    let engine = engine_with_ufo();
    last_tool(&engine, "voice_to_trajectory", NOW - 2_000);
    let mut h = harness_with(size, engine);
    let mut st = connected();
    st.trajectory = Some(TrajectoryProgress { name: "Voice line".into(), progress: 0.3, elapsed_ms: 1_200, duration_ms: 4_000, started_ms: NOW - 1_200 });
    st.held_keys = vec![(Some(0), 57), (Some(0), 64), (Some(1), 60), (Some(1), 63), (Some(1), 67), (Some(2), 40), (Some(2), 84)];
    st.held_notes = vec![57, 64, 60, 63, 67, 40, 84];
    st.audition = Some(AuditionStatus { notes: vec![72], panel: None, started_ms: NOW - 100, until_ms: NOW + 500 });
    h.state_mut().set_test_state(st, NOW, OwnRuns { trajectory_started_ms: None, audition_started_ms: Some(NOW - 100) }, AgentNotes::default());
    h.state_mut().test_views(false, true);
    h.run_steps(SETTLE_STEPS);
    // The window's title, and on the wide toolbar its toggle.
    assert_eq!(h.get_all_by_label("Voice Field").count(), if size.0 >= 1200.0 { 2 } else { 1 });
    let _ = h.get_by_label("Voice Field model: LEFT A3 E4 C5; CENTER C4 D#4 G4 C5; RIGHT C5 C6 (+1 outside C3 to C7)");
    h
}

#[test]
fn snapshot_voice_field() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = voice_field_open((w, h0));
    h.snapshot("workstation_voice_field");
}

/// The Voice Field at the smallest window: each key at its 7 point floor.
#[test]
fn snapshot_min_window_voice_field() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = voice_field_open((w, h0));
    h.snapshot("workstation_min_window_voice_field");
}

/// The views open from the toolbar: straight from their toggles on the wide toolbar, through
/// the Views menu on the narrow one.
#[test]
fn the_toolbar_opens_the_views() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label("Vowel chart").is_none());
    h.get_by_label("Vowels").click();
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("Vowel chart");
    assert_eq!(h.get_all_by_label_contains("No voice take yet").count(), 2, "the caption and the plot's description");
    assert!(h.query_by_label("Listening Glass").is_none());
    h.get_by_label("Glass").click();
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("Listening Glass");
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label("Voice Field").is_none(), "inside the closed menu");
    h.get_by_label("Talk / Views").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Voice Field").click();
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label_contains("Voice Field model: LEFT none; CENTER none; RIGHT none");
    h.get_by_label("Talk / Views").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Glass").click();
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("Listening Glass");
}

/// The sample rate of the synthetic synth input, Hz.
const GLASS_SR: u32 = 48_000;

/// A synthetic synth input: 2 s of silence, then 4 s of a sawtooth-like note at `f0` with 20
/// harmonics, the input's last 6 s when the snapshot is taken.
fn glass_hub(f0: f32) -> Arc<ps3300_audio::AudioHub> {
    use ps3300_audio::{AudioHub, HubInput, Role};
    let sr = GLASS_SR as f32;
    let x: Vec<f32> = (0..6 * GLASS_SR as usize)
        .map(|i| {
            let t = i as f32 / sr - 2.0;
            if t < 0.0 {
                return 0.0;
            }
            let attack = (t / 0.01).min(1.0);
            attack * (1..=20).map(|k| 0.25 / k as f32 * (std::f32::consts::TAU * f0 * k as f32 * t).sin()).sum::<f32>()
        })
        .collect();
    let (input, mut w) = HubInput::synthetic("microAUDIO 722 (synthetic)", 0, GLASS_SR);
    for chunk in x.chunks(512) {
        w.push(chunk);
    }
    // An input with no buffer for 500 ms reads as stalled, and the glass says so. Empty
    // callbacks keep it live for the test without adding a sample.
    std::thread::spawn(move || {
        for _ in 0..500 {
            w.push(&[]);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    });
    let hub = Arc::new(AudioHub::new());
    hub.insert(Role::Synth, input);
    hub
}

/// The Listening Glass over a synthetic synth input. This window auditioned A3 on CENTER 4 s
/// ago, the moment the input's note starts, and LEFT's RESONATOR 1 moved from 0.45 to 0.7
/// 3 s ago, so its band steps up halfway along.
fn glass_open(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    use ps3300_core::cc::panel as pn;
    use ps3300_core::codec::unit_to_cc;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::semantic::SemanticPatch;

    let engine = engine_with_ufo();
    let set_left_reso_1 = |v: f32| engine.write(|s| s.edit("reso", |hw| hw.set(CcTarget::Panel(0), pn::RESO_1, unit_to_cc(v))));
    set_left_reso_1(0.45);
    let offset = ps3300_mcp::measure::sounding_offset(&SemanticPatch::from_hardware(&engine.live_patch()), Some(1));
    let f0 = ps3300_audio::analysis::midi_to_hz(57.0 + offset);
    let mut h = harness_with(size, engine.clone());
    let mut st = connected();
    st.audition = Some(AuditionStatus { notes: vec![57], panel: Some(1), started_ms: NOW - 4_000, until_ms: NOW + 500 });
    let own = OwnRuns { trajectory_started_ms: None, audition_started_ms: Some(NOW - 4_000) };
    h.state_mut().set_test_state(st, NOW - 6_000, own, AgentNotes::default());
    h.state_mut().test_glass(glass_hub(f0));
    h.run_steps(2);
    h.state_mut().test_set_now(NOW - 3_000);
    set_left_reso_1(0.7);
    h.run_steps(2);
    h.state_mut().test_set_now(NOW);
    h.run_steps(SETTLE_STEPS);
    // The window's title, and on the wide toolbar its toggle is "Glass".
    let _ = h.get_by_label("Listening Glass");
    let _ = h.get_by_label_contains("Listening Glass: microAUDIO 722 (synthetic) channel 1, 48000 Hz, last 6 s. Bands (a model from the knobs, Hz): LEFT ");
    let _ = h.get_by_label_contains(&format!("comb A3 on CENTER, h1 {f0:.1} Hz"));
    h
}

/// The glass at the launch size: the note's harmonics from its onset with the comb over them,
/// nine resonator bands in three colours, LEFT's first band stepping up 3 s ago.
#[test]
fn snapshot_listening_glass() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = glass_open((w, h0));
    h.snapshot("workstation_listening_glass");
}

/// The glass at the smallest window: the plot at its 320 point floor, below the toolbar.
#[test]
fn snapshot_min_window_listening_glass() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = glass_open((w, h0));
    h.snapshot("workstation_min_window_listening_glass");
}

/// No synth input in the hub: the glass says so instead of showing a black picture.
#[test]
fn snapshot_min_window_listening_glass_without_input() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.state_mut().test_glass(Arc::new(ps3300_audio::AudioHub::new()));
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label("Listening Glass: no synth input in the audio hub");
    let _ = h.get_by_label("No synth input");
    h.snapshot("workstation_min_window_listening_glass_without_input");
}

/// Stage Mode during a talkbox run: the policy 42 s into 2 minutes with its timed latency, a
/// beat servo locked at 2.98 Hz for 3 Hz, CENTER against LEFT, an agent session holding the synth, and
/// a chord an agent's trajectory holds.
fn stage_open(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    stage_running(size, "talkbox")
}

/// Whether keys held with no voice stay silent under the Stage mode called `mode`, read from the
/// policy itself as a run's status reads it.
pub(crate) fn keys_wait(mode: &str) -> bool {
    use ps3300_core::policy::{Policy, STAGE_SENSITIVITY_DB, stage_mode};
    let spec = stage_mode(mode, STAGE_SENSITIVITY_DB, ps3300_core::settings::SingChords::Steady).unwrap_or_else(|| panic!("no Stage mode {mode}"));
    Policy::new(spec).unwrap_or_else(|e| panic!("{mode}: {e}")).keys_wait_for_voice()
}

/// `stage_open` with the run called `mode`, so that mode is the one lit. The synth's keyboard has
/// sent nothing.
fn stage_running(size: (f32, f32), mode: &str) -> Harness<'static, Ps3300App> {
    stage_with_keys(size, mode, Default::default(), false)
}

/// What Stage says whatever DISPLAY shows, while `stage_with_keys`'s run goes on.
fn stage_lines(h: &Harness<'static, Ps3300App>, mode: &str) {
    // CHIRP's character has the mode's own name at first.
    assert!(h.query_all_by_label(&mode.to_uppercase()).count() > 0);
    let _ = h.get_by_label("AN ASSISTANT IS PLAYING: press PATCH to take over");
    let _ = h.get_by_label("PANIC");
    assert!(h.query_by_label("PULL").is_none(), "the toolbar gives way to the stage");
}

/// `stage_running` with what the synth's keyboard has sent (`keys`). With `waits` the run is an agent's
/// own, `mode` with its key voice taken out, since no Stage mode's keys wait for the voice: with a key
/// held the three mixer volumes stand at 0, as it leaves them with no voice.
fn stage_with_keys(size: (f32, f32), mode: &str, keys: ps3300_midi::KeyboardNotesSeen, waits: bool) -> Harness<'static, Ps3300App> {
    use ps3300_midi::{Claimant, PolicyStatus};
    let engine = engine_with_vowels();
    let waits = waits || keys_wait(mode);
    if waits && !keys.held.is_empty() {
        engine.write(|s| {
            let shut: Vec<_> = ps3300_core::cc::mixer::CH_VOLUME.iter().map(|&cc| (ps3300_core::hardware::CcTarget::Mixer, cc, 0)).collect();
            s.set_ccs_live(&shut);
        });
    }
    let agent = Claimant { id: 3, label: "MCP session 3 (talkbox agent)".into() };
    engine.claim_control(&agent, true, std::time::Duration::ZERO).expect("nobody held it");
    engine.set_policy_status(Some(PolicyStatus {
        guard_job: None,
        name: mode.into(),
        started_ms: NOW - 42_000,
        duration_ms: Some(120_000),
        pipeline_median_ms: Some(9.6),
        pipeline_p95_ms: Some(14.0),
        latency_samples: 412,
        estimate_voice_to_synth_ms: Some(33.4),
        ccs_sent: 980,
        from_window: false,
        echo: Some(ps3300_midi::EchoStatus { against_voice_db: -6.2, removing_pct: 100 }),
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: Some(22.0),
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: waits,
        panels_off: None,
        phrase: None,
    }));
    engine.set_servo_status(Some(ps3300_midi::ServoStatus {
        panel: 1,
        against: 0,
        target_hz: 3.0,
        beat_hz: Some(2.98),
        confidence: Some(0.91),
        locked: true,
        started_ms: NOW - 75_000,
        duration_ms: 600_000,
    }));
    last_tool(&engine, "run_policy", NOW - 42_000);
    let live = engine.live_patch();
    let mut h = harness_with(size, engine);
    let mut st = connected();
    st.trajectory = Some(TrajectoryProgress { name: "Chord bed".into(), progress: 0.3, elapsed_ms: 1_200, duration_ms: 4_000, started_ms: NOW - 1_200 });
    st.held_keys = vec![(Some(0), 57), (Some(0), 64), (Some(2), 69)];
    st.held_notes = vec![57, 64, 69];
    st.audition = Some(AuditionStatus { notes: vec![57], panel: Some(1), started_ms: NOW - 4_000, until_ms: NOW + 500 });
    st.keyboard_notes_seen = keys;
    let own = OwnRuns { trajectory_started_ms: None, audition_started_ms: Some(NOW - 4_000) };
    h.state_mut().set_test_state(st, NOW, own, AgentNotes::default());
    // The note the comb marks is LEFT's A3, the newest key; the input plays it at the pitch the comb expects.
    let offset = ps3300_mcp::measure::sounding_offset(&ps3300_core::semantic::SemanticPatch::from_hardware(&live), Some(0));
    h.state_mut().test_open_stage(glass_hub(ps3300_audio::analysis::midi_to_hz(57.0 + offset)));
    h.run_steps(SETTLE_STEPS);
    stage_lines(&h, mode);
    h
}

/// Stage Mode at the launch size.
#[test]
fn snapshot_stage() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = stage_open((w, h0));
    h.snapshot("workstation_stage");
}

/// Stage Mode at the smallest window: every header line still reads and PANIC stays whole.
#[test]
fn snapshot_min_window_stage() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = stage_open((w, h0));
    let panic = h.get_by_label("PANIC").rect();
    assert!(panic.right() <= w && panic.width() >= 148.0 && panic.height() >= 60.0, "{panic:?}");
    h.snapshot("workstation_min_window_stage");
}

/// What the synth's keyboard has sent when `held` keys are down, the newest 0.3 s ago.
fn keys_held(held: &[u8]) -> ps3300_midi::KeyboardNotesSeen {
    let last = held.last().map(|&note| ps3300_midi::KeyboardNote { channel: 1, note, velocity: 64, on: true, received_ms: NOW - 300 });
    ps3300_midi::KeyboardNotesSeen { held: held.to_vec(), last, ..Default::default() }
}

/// SET UP's KEYS in every state it has, at both sizes, on its row and inside the window, and beside it
/// what else is said of the run: how far it is, and the beat an agent holds. It counts from the
/// window's own clock: a last note 12.4 s before the frame reads "last 0:12 ago". Keys held in a mode
/// read as held and nothing more, with every key there is held too; under an agent's talkbox that only a
/// voice opens they wait for the voice. Seen failing with the readout given 0 for the time: no "last
/// 0:12 ago" stood on Stage.
#[test]
fn set_up_reads_the_keys_and_the_run() {
    let last = ps3300_midi::KeyboardNote { channel: 1, note: 60, velocity: 0, on: false, received_ms: NOW - 12_400 };
    let let_go = ps3300_midi::KeyboardNotesSeen { last: Some(last), ..Default::default() };
    let every: Vec<u8> = (0..=127).collect();
    for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        for (mode, keys, reads) in [
            ("talkbox", Default::default(), "none yet"),
            ("talkbox", let_go.clone(), "last 0:12 ago"),
            ("talkbox", keys_held(&every), "128 held, waiting for your voice"),
            ("talkbox", keys_held(&[57, 64]), "2 held, waiting for your voice"),
            ("talkbox", keys_held(&every), "128 held"),
            ("chirp", keys_held(&[57, 64]), "2 held"),
        ] {
            let mut h = stage_with_keys((size[0], size[1]), mode, keys, reads.ends_with("waiting for your voice"));
            stage::set_up(&mut h, "RECORDER");
            for says in [reads, &format!("{}, 0:42 / 2:00", mode.to_uppercase()), "9.6 ms", "CENTER against LEFT, 2.98 of 3.00 Hz, locked"] {
                let r = h.get_by_label(says).rect();
                assert!(r.left() > 0.0 && r.right() <= size[0] && r.bottom() <= size[1], "{says} at {size:?}: {r:?}");
            }
        }
    }
}

/// The keys the workstation sends each panel in the RINGS snapshots.
const RINGS_KEYS: [&[u8]; 3] = [&[57, 64], &[57, 60], &[60, 69]];

/// Stage with DISPLAY turned to the rings at `size`. LEFT and CENTER are at 4' and
/// 24 cents apart by FINE, both calibrated 12 minutes ago; RIGHT is at 8' on a just scale in A and
/// was not calibrated. `held` sends `RINGS_KEYS` and holds E4 on the synth; without it nothing is
/// held and no servo runs. The rings have been open 1.5 s, drawn every 50 ms.
///
/// Talkbox runs, so its name and controls stand. The rings are in its face's place, with their words
/// beside them.
fn stage_rings(size: [f32; 2], held: bool) -> Harness<'static, Ps3300App> {
    use ps3300_core::cc::{mixer, panel as pn};
    use ps3300_core::codec::{OctaveFootage, SelectorEnum, bipolar_to_cc, selector_to_cc, unit_to_cc};
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::scala::TuningCorrection;
    let keys = if held { keys_held(&[64]) } else { Default::default() };
    let mut h = stage_with_keys((size[0], size[1]), "talkbox", keys, false);
    let engine = h.state().test_engine().clone();
    engine.write(|s| {
        s.edit("rings", |hw| {
            let footage = |f: OctaveFootage| selector_to_cc(f.index(), OctaveFootage::ALL.len() as u8);
            for (p, (scale, fine, volume)) in [(OctaveFootage::Ft4, 0.0, 100), (OctaveFootage::Ft4, 24.0, 64), (OctaveFootage::Ft8, 0.0, 44)].into_iter().enumerate() {
                let t = CcTarget::Panel(p as u8);
                hw.set(t, pn::SG_SCALE, footage(scale));
                hw.set(t, pn::SG_FINE, bipolar_to_cc(fine, 100.0));
                hw.set(t, pn::SG_COARSE, 64);
                hw.set(t, pn::EM_SUSTAIN, unit_to_cc(1.0));
                hw.set(t, pn::SG_MOD_ON, 0);
                hw.set(CcTarget::Mixer, mixer::CH_VOLUME[p], volume);
                hw.set(CcTarget::Mixer, [mixer::CH1_ON, mixer::CH2_ON, mixer::CH3_ON][p], 127);
                // Just intonation on A, C to B.
                let just = [15.6, -13.7, -2.0, -9.8, 2.0, 13.7, -15.6, 17.6, -11.7, 0.0, 11.7, 3.9];
                for (cc, cents) in pn::TEMPERAMENT.into_iter().zip(just) {
                    hw.set(t, cc, bipolar_to_cc(if p == 2 { cents } else { 0.0 }, 100.0));
                }
            }
        })
    });
    let measured = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(12 * 60 + 5)).expect("the machine has been up 12 minutes");
    engine.record_session_tuning([Some(TuningCorrection::default()), Some(TuningCorrection::default()), None], measured, None);
    if held {
        h.state_mut().test_rings().test_sent = Some(RINGS_KEYS.map(<[u8]>::to_vec));
    } else {
        h.state_mut().test_rings().test_sent = Some(Default::default());
        engine.set_servo_status(None);
    }
    h.run_steps(SETTLE_STEPS);
    h.state_mut().test_set_now(NOW - 1_500);
    stage::show(&mut h, "RINGS");
    rings_run(&mut h, NOW - 1_450, NOW);

    stage_lines(&h, "talkbox");
    rings_in_their_place(&h, size);
    h
}

/// The rings stand at the left of the face's place, as high as it is but for its margin.
fn rings_in_their_place(h: &Harness<'static, Ps3300App>, size: [f32; 2]) {
    let (x, y, r) = if size == crate::app::MIN_WINDOW { (613.3, 193.0, 97.0) } else { (1056.7, 327.0, 169.0) };
    let (figure, place) = (h.get_by_label_contains("Rings: ").rect(), eframe::egui::Rect::from_center_size([x, y].into(), [2.0 * r; 2].into()));
    assert!(figure.min.distance(place.min) < 0.5 && figure.max.distance(place.max) < 0.5, "{figure:?} for {place:?}");
}

/// Draw the rings every 50 ms from `from` to `to`.
fn rings_run(h: &mut Harness<'static, Ps3300App>, from: u64, to: u64) {
    for now in (from..=to).step_by(50) {
        h.state_mut().test_set_now(now);
        h.step();
    }
}

/// Stage's rings with every panel at 4' with no pot turned, `fine` cents each, all three calibrated,
/// CENTER switched on or not, and `keys` sent to all of them. Nothing else plays.
fn rings_set(size: [f32; 2], fine: [f32; 3], center_on: bool, keys: &[u8]) -> Harness<'static, Ps3300App> {
    use ps3300_core::cc::{mixer, panel as pn};
    use ps3300_core::codec::{OctaveFootage, SelectorEnum, bipolar_to_cc, selector_to_cc};
    use ps3300_core::hardware::CcTarget;
    let mut h = stage_rings(size, false);
    let engine = h.state().test_engine().clone();
    engine.write(|s| {
        s.edit("rings", |hw| {
            for (p, fine) in fine.into_iter().enumerate() {
                let t = CcTarget::Panel(p as u8);
                hw.set(t, pn::SG_SCALE, selector_to_cc(OctaveFootage::Ft4.index(), OctaveFootage::ALL.len() as u8));
                hw.set(t, pn::SG_FINE, bipolar_to_cc(fine, 100.0));
                hw.set(CcTarget::Mixer, mixer::CH_VOLUME[p], 100);
                for cc in pn::TEMPERAMENT {
                    hw.set(t, cc, 64);
                }
            }
            hw.set(CcTarget::Mixer, mixer::CH2_ON, if center_on { 127 } else { 0 });
        })
    });
    engine.record_session_tuning([Some(Default::default()); 3], std::time::Instant::now(), None);
    h.state_mut().test_rings().test_sent = Some([keys.to_vec(), keys.to_vec(), keys.to_vec()]);
    rings_run(&mut h, NOW + 50, NOW + 1_600);
    h
}

/// The rings at the smallest window while Talkbox runs.
#[test]
fn snapshot_min_window_stage_rings() {
    let mut h = stage_rings(crate::app::MIN_WINDOW, true);
    h.snapshot("workstation_min_window_stage_rings");
}

/// The rings at the launch size beside the controls of the mode that runs.
#[test]
fn snapshot_stage_rings() {
    let mut h = stage_rings(crate::app::DEFAULT_WINDOW, true);
    h.snapshot("workstation_stage_rings");
}

/// Nothing held: every bar grey and leaning by its tuning.
#[test]
fn snapshot_min_window_stage_rings_rest() {
    let mut h = stage_rings(crate::app::MIN_WINDOW, false);
    h.snapshot("workstation_min_window_stage_rings_rest");
}

#[test]
fn snapshot_stage_rings_rest() {
    let mut h = stage_rings(crate::app::DEFAULT_WINDOW, false);
    h.snapshot("workstation_stage_rings_rest");
}

/// A loop takes nothing from the figure in the smallest window, and its time stands under its button.
#[test]
fn snapshot_min_window_stage_rings_loop() {
    use ps3300_audio::looper::{LoopState, LoopStatus};
    let mut h = stage_rings(crate::app::MIN_WINDOW, true);
    h.state_mut().test_loop = Some(LoopStatus { state: LoopState::Playing, length_s: 8.0, position_s: 3.2, layers: 3, ..Default::default() });
    h.run_steps(SETTLE_STEPS);
    h.snapshot("workstation_min_window_stage_rings_loop");
    let _ = h.get_by_label("ADD LAYER");
    let _ = h.get_by_label("3.2 of 8.0");
    rings_in_their_place(&h, crate::app::MIN_WINDOW);
}

/// FIFTHS turns the notes and their bars with them: A minor's three notes stand within five places.
#[test]
fn snapshot_min_window_stage_rings_fifths() {
    let mut h = stage_rings(crate::app::MIN_WINDOW, true);
    stage::set_up(&mut h, "MODE");
    stage::press(&mut h, "ORDER");
    stage::press(&mut h, "SET UP");
    h.snapshot("workstation_min_window_stage_rings_fifths");
    assert_eq!(h.state_mut().test_rings().order, crate::app::NoteOrder::Fifths);
    stage::set_up(&mut h, "MODE");
    stage::press(&mut h, "ORDER");
    assert_eq!(h.state_mut().test_rings().order, crate::app::NoteOrder::Semitones);
}

/// CENTER switched off under a C major chord: its ring has no wide bar.
#[test]
fn snapshot_min_window_stage_rings_center_off() {
    let mut h = rings_set(crate::app::MIN_WINDOW, [0.0, 4.0, -4.0], false, &[60, 64, 67]);
    h.snapshot("workstation_min_window_stage_rings_center_off");
}

/// A sounding bar swells to white and fades to grey in the window itself, from one frame to the next,
/// and an idle bar beside it does not change.
#[test]
fn the_bars_of_a_beating_note_pulse_in_the_window() {
    let mut h = rings_set(crate::app::DEFAULT_WINDOW, [0.0, 4.0, -4.0], true, &[60, 64, 67]);
    let r = h.get_by_label_contains("Rings: ").rect();
    // The middles of LEFT's bars on C, at the top, and on D#, at three o'clock.
    let out = 0.628 * r.width() / 2.0;
    let places = [r.center() - eframe::egui::vec2(0.0, out), r.center() + eframe::egui::vec2(out, 0.0)];
    let mut seen = [(255, 0); 2];
    for step in 1..=40 {
        rings_run(&mut h, NOW + 1_600 + 50 * step, NOW + 1_600 + 50 * step);
        let image = h.render().expect("the window renders");
        for (at, (least, most)) in places.iter().zip(&mut seen) {
            let grey = image.get_pixel(at.x as u32, at.y as u32).0[1];
            (*least, *most) = (grey.min(*least), grey.max(*most));
        }
    }
    let [sounding, idle] = seen;
    assert!(sounding.0 < 140 && sounding.1 > 230, "{sounding:?}");
    assert!(idle.0 == idle.1 && idle.1 < 100, "{idle:?}");
}

/// What the pointer reads on a bar: its cents, its pot, the keys that hold it and its level. Seen
/// failing with the synth's own keys not told apart: no "Held: E4 on the synth".
#[test]
fn a_bar_of_the_rings_says_what_it_is() {
    let mut h = stage_rings(crate::app::DEFAULT_WINDOW, true);
    let r = h.get_by_label_contains("Rings: ").rect();
    // LEFT's E, 120 degrees round.
    let (sin, cos) = 120.0f32.to_radians().sin_cos();
    h.hover_at(r.center() + eframe::egui::vec2(sin, -cos) * (0.628 * r.width() / 2.0));
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label_contains("LEFT E, key E: +0.0 cents");
    let _ = h.get_by_label_contains("Held: E4 on the synth");
}

/// The corrections come from a file, so they are read when the rings open and not once a frame;
/// and Stage asks for the full frame rate only while something on the rings moves. Seen
/// failing with the file read each frame (27 reads), with the full rate always (50 ms at a unison)
/// and with the pulses not asking for it (100 ms with one moving).
///
/// At a unison it still asks for the full rate while something else Stage shows is running. Seen
/// failing with each of those left out in turn: 100 ms with it running. A mode counts by what it moves
/// on the page, not by running.
#[test]
fn the_rings_read_the_file_once_and_rest_when_nothing_moves() {
    use ps3300_audio::looper::{LoopState, LoopStatus};
    use ps3300_core::cc::{mixer, panel as pn};
    use ps3300_core::hardware::CcTarget;
    let (w, h0) = (crate::app::MIN_WINDOW[0], crate::app::MIN_WINDOW[1]);
    let mut h = harness_with((w, h0), engine_with_ufo());
    let engine = h.state().test_engine().clone();
    // The edits below happen between simulated frames. Deliver their repaint
    // immediately so the relay thread cannot land it four frames later,
    // when we measure the idle timer. Never call egui on the MIDI worker.
    let owner = std::thread::current().id();
    let ctx = h.ctx.clone();
    engine.set_repaint_callback(move || {
        if std::thread::current().id() == owner {
            ctx.request_repaint();
        }
    });
    let fine = |center: u8| {
        engine.write(|s| {
            s.edit("rings", |hw| {
                for p in 0..3u8 {
                    let t = CcTarget::Panel(p);
                    hw.set(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)], 100);
                    for (cc, v) in [(pn::SG_SCALE, 64), (pn::SG_COARSE, 64), (pn::SG_FINE, if p == 1 { center } else { 64 }), (pn::SG_MOD_ON, 0)] {
                        hw.set(t, cc, v);
                    }
                    for cc in pn::TEMPERAMENT {
                        hw.set(t, cc, 64);
                    }
                }
                for cc in [mixer::CH1_ON, mixer::CH2_ON, mixer::CH3_ON] {
                    hw.set(CcTarget::Mixer, cc, 127);
                }
            })
        })
    };
    fine(64);
    h.state_mut().set_test_state(connected(), NOW, OwnRuns { trajectory_started_ms: None, audition_started_ms: None }, AgentNotes::default());
    h.state_mut().test_open_stage(Arc::new(ps3300_audio::AudioHub::new()));
    h.run_steps(SETTLE_STEPS);
    let delay = |h: &Harness<'static, Ps3300App>| h.output().viewport_output[&eframe::egui::ViewportId::ROOT].repaint_delay.as_millis();
    let frame = |h: &mut Harness<'static, Ps3300App>, i: u64| {
        h.state_mut().test_set_now(NOW + 50 * i);
        h.step();
    };
    assert_eq!(delay(&h), 100, "a figure at rest");
    stage::show(&mut h, "GLASS");
    assert_eq!(delay(&h), 50, "the glass scrolls");
    stage::show(&mut h, "RINGS");
    for i in 0..20 {
        frame(&mut h, i);
    }
    assert_eq!(h.state_mut().test_rings().correction_reads, 1, "one read over 20 frames");
    let _ = h.get_by_label_contains("Rings: UNISON.");
    assert_eq!(delay(&h), 100, "a unison with nothing running");

    // Each thing that runs, alone, and at rest again after it, read a few frames on.
    const SETTLED: usize = 4;
    let status = |h: &mut Harness<'static, Ps3300App>, st: EngineStatus| {
        h.state_mut().set_test_state(st, NOW + 1_000, OwnRuns { trajectory_started_ms: None, audition_started_ms: None }, AgentNotes::default());
        h.run_steps(SETTLED);
    };
    let progress = || Some(TrajectoryProgress { name: "Chord bed".into(), progress: 0.3, elapsed_ms: 1_200, duration_ms: 4_000, started_ms: NOW });
    let replay = Some(ps3300_midi::ReplayStatus { session: "take".into(), started_ms: NOW, duration_ms: 60_000 });
    for (what, st) in [
        ("a trajectory", EngineStatus { trajectory: progress(), ..connected() }),
        ("a MIDI file", EngineStatus { midi_playback: progress(), ..connected() }),
        ("a replay", EngineStatus { replay, ..connected() }),
    ] {
        status(&mut h, st);
        assert_eq!(delay(&h), 50, "{what}");
        status(&mut h, connected());
        assert_eq!(delay(&h), 100, "after {what}");
    }
    engine.set_policy_status(Some(ps3300_midi::PolicyStatus {
        guard_job: None,
        name: "talkbox".into(),
        started_ms: NOW,
        duration_ms: Some(120_000),
        pipeline_median_ms: None,
        pipeline_p95_ms: None,
        latency_samples: 0,
        estimate_voice_to_synth_ms: None,
        ccs_sent: 0,
        from_window: false,
        echo: None,
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: None,
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: false,
        panels_off: None,
        phrase: None,
    }));
    h.run_steps(SETTLED);
    assert_eq!(delay(&h), 100, "a policy that hears nothing moves nothing");
    engine.set_policy_status(None);
    // The loop's bar turns in its own view; beside another its seconds are printed to a tenth.
    for (view, going) in [("RINGS", 100), ("LOOP", 50)] {
        stage::show(&mut h, view);
        for (state, ms) in [(LoopState::Recording, going), (LoopState::Playing, going), (LoopState::Overdubbing, going), (LoopState::Stopped, 100), (LoopState::Empty, 100)] {
            h.state_mut().test_loop = Some(LoopStatus { state, length_s: 8.0, ..Default::default() });
            h.run_steps(SETTLED);
            assert_eq!(delay(&h), ms, "a loop in {view}, {state:?}");
        }
    }
    stage::show(&mut h, "RINGS");
    h.state_mut().test_recorder().test_going = Some(Default::default());
    h.run_steps(SETTLED);
    assert_eq!(delay(&h), 50, "a take");
    h.state_mut().test_recorder().test_going = None;
    let work = h.state_mut().test_recorder().test_busy();
    h.run_steps(SETTLED);
    assert_eq!(delay(&h), 50, "the recorder at work");
    drop(work);
    h.run_steps(SETTLED);
    assert_eq!(delay(&h), 100, "all of it over");

    fine(67);
    for i in 21..25 {
        frame(&mut h, i);
    }
    assert_eq!(delay(&h), 100, "detuned, and no key held");
    h.state_mut().test_rings().test_sent = Some([vec![60], vec![60], vec![60]]);
    for i in 25..29 {
        frame(&mut h, i);
    }
    assert_eq!(delay(&h), 50, "a note pulses");
}

/// The time a frame of Stage takes on the processor at the launch size, laid out and cut into
/// triangles but not drawn by the graphics chip, and the first frame of the glass, where it catches
/// up. By hand, in a release build:
/// `cargo test --release -p ps3300-app rings_frame_time -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement, run by hand in a release build"]
fn rings_frame_time() {
    let mut h = stage_rings(crate::app::DEFAULT_WINDOW, true);
    let frames = |h: &mut Harness<'static, Ps3300App>, n: u64| {
        let mut ms: Vec<f64> = (0..n)
            .map(|i| {
                h.state_mut().test_set_now(NOW + 50 * i);
                let start = std::time::Instant::now();
                h.step();
                let triangles = h.ctx.tessellate(h.output().shapes.clone(), 1.0);
                assert!(!triangles.is_empty());
                start.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        let first = ms[0];
        ms.sort_by(f64::total_cmp);
        (first, ms[ms.len() / 2], ms[ms.len() * 99 / 100])
    };
    let rings = frames(&mut h, 200);
    stage::show(&mut h, "GLASS");
    let glass = frames(&mut h, 200);
    eprintln!("ms, first / median / 99th of 200: rings {rings:.2?}, glass {glass:.2?}");
}

/// While Talkbox runs the page has PANELS, at all three by default; a press goes on to 1, which is what
/// the next Talkbox plays on, and another to 2.
#[test]
fn stage_talkbox_panels_switch_sets_the_panels() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = stage_open((w, h0));
    assert_eq!(h.get_by_label("PANELS").value().as_deref(), Some("3"));
    stage::press(&mut h, "PANELS");
    assert_eq!((h.get_by_label("PANELS").value().as_deref(), h.state().test_talkbox_panels()), (Some("1"), 1));
    stage::press(&mut h, "PANELS");
    assert_eq!(h.state().test_talkbox_panels(), 2);
}

/// SLOPPY is one knob, off at first. Turned up it is on at what it reads; at 0 it is off, reads OFF and
/// keeps the amount it had for what asks by its switch alone.
#[test]
fn stage_sloppy_is_one_knob_and_off_at_nothing() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = stage_open((w, h0));
    let reads = |h: &Harness<'static, Ps3300App>| h.get_by_label("SLOPPY").value().unwrap_or_default();
    assert!(!h.state().test_sloppy().on && reads(&h) == "OFF", "{}", reads(&h));
    let at = h.get_by_label("SLOPPY").rect().center();
    let far = at - eframe::egui::vec2(0.0, 60.0);
    h.hover_at(at);
    h.run_steps(2);
    h.drag_at(at);
    h.run_steps(2);
    h.hover_at(far);
    h.run_steps(2);
    h.drop_at(far);
    h.run_steps(SETTLE_STEPS);
    let moved = h.state().test_sloppy();
    assert!(moved.on && moved.amount_pct > 5 && reads(&h) == moved.amount_pct.to_string(), "{moved:?} reads {}", reads(&h));
    h.get_by_label("SLOPPY").set_value_accesskit(0.0);
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().test_sloppy(), ps3300_core::strike::Sloppy { on: false, ..moved });
    assert_eq!(reads(&h), "OFF");
}

/// While Chirp runs, Stage names its character in a window of `size`, and CHANGE goes on to the next.
/// SET UP has them all in a list, each with its syllables on hover; and with the file of the one chosen
/// removed the page reads "chirp, not whale" while the setting stands.
fn stage_character([w, h0]: [f32; 2], name: &str) {
    use crate::app::cast::tests::{short, store_with};
    let store = store_with(name, &["chirper"], 40);
    let mut h = stage_running((w, h0), "chirp");
    h.state_mut().test_characters(store.clone());
    h.run_steps(SETTLE_STEPS);
    assert!(stage::printed(&h, "CHIRP"), "the character is named on the page");
    for next in ["Bright", "Low", "Bramble", "chirper"] {
        stage::press(&mut h, "CHANGE CHARACTER");
        assert_eq!(h.state().test_character(), next);
        assert!(stage::printed(&h, &next.to_uppercase()), "{next}");
        if ["Bright", "Low"].contains(&next) {
            h.remove_cursor();
            h.run_steps(SETTLE_STEPS);
            h.snapshot(format!("{name}_{}", next.to_lowercase()));
        }
    }
    for more in ["whale", "grandfather-clock"] {
        store.save(&short(more, 40)).unwrap();
    }
    h.state_mut().test_characters(store.clone());
    stage::set_up(&mut h, "MODE");
    h.get_by_label("CHARACTER LIST").click();
    h.run_steps(4);
    let window = eframe::egui::Rect::from_min_size(Default::default(), eframe::egui::vec2(w, h0));
    let least = if w < 1000.0 { 13.0 } else { 14.5 };
    for listed in ["chirp", "Bright", "Low", "Bramble", "chirper", "whale", "grandfather-clock"] {
        let r = h.get_by_label(listed).rect();
        assert!(window.contains_rect(r), "{listed}: {r:?}");
        let (text, px) = stage::print_at(&h, r);
        assert!(text == listed && px >= least, "{listed}: {text} at {px} points");
    }
    h.snapshot(format!("{name}_open"));
    h.get_by_label("whale").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().test_character(), "whale");
    // Its file removed: a new look at the folder, and the page reads chirp while the setting stands.
    std::fs::remove_file(store.dir().join("whale.json")).unwrap();
    h.state_mut().test_characters(store.clone());
    h.remove_cursor();
    stage::press(&mut h, "SET UP");
    h.run_steps(SETTLE_STEPS);
    h.snapshot(format!("{name}_gone"));
    // In one row or in two.
    assert!(stage::printed(&h, "CHIRP, NOT WHALE") || stage::printed(&h, "CHIRP, NOT") && stage::printed(&h, "WHALE"));
    assert_eq!(h.state().test_character(), "whale");
    let _ = std::fs::remove_dir_all(store.dir());
}

/// Chirp's characters at the smallest window.
#[test]
fn snapshot_min_window_stage_chirp_character() {
    stage_character(crate::app::MIN_WINDOW, "workstation_min_window_stage_chirp_character");
}

/// Chirp's characters at the launch size.
#[test]
fn snapshot_stage_chirp_character() {
    stage_character(crate::app::DEFAULT_WINDOW, "workstation_stage_chirp_character");
}

/// A set of scenes on Stage in a window of `size`: SET UP with the scene that plays lit, and the
/// Set list with its pedals, all of it inside the window and clear of PANIC.
fn set_list([w, h0]: [f32; 2], name: &str) {
    use ps3300_core::scene::{Action, Trigger};
    let mut h = stage_open((w, h0));
    let desk = h.state_mut().test_set_list(true);
    let off = h.state().test_scene();
    for (n, mode) in [("Intro", "off"), ("Verse", "vocoder"), ("Chorus", "sing"), ("Singer's blues", "robot"), ("Storm", "weird")] {
        desk.change(|l| l.save(ps3300_core::scene::Scene { name: n.into(), mode: mode.into(), ..off.clone() })).unwrap();
    }
    for (on, does) in [
        (Trigger::Cc { channel: 1, cc: 80 }, Action::Next),
        (Trigger::Note { channel: 10, note: 36 }, Action::Scene("Storm".into())),
        (Trigger::Cc { channel: 1, cc: 21 }, Action::Dial("machine".into())),
    ] {
        desk.change(|l| l.bind(on, does)).unwrap();
    }
    desk.set_current(Some("Verse".into()));
    h.run_steps(SETTLE_STEPS);
    let set = h.get_by_label("CC 80, channel 1").rect();
    assert!(set.right() <= w && set.bottom() <= h0, "{set:?}");
    // The Set list has a line called PANIC too; the button is the tall one.
    let panic = h.get_all_by_label("PANIC").map(|n| n.rect()).find(|r| r.height() > 50.0).expect("the PANIC button");
    let title = h.get_by_label("1. Intro").rect();
    assert!(title.top() > panic.bottom(), "{title:?} {panic:?}");
    h.snapshot(name);
    h.state_mut().test_set_list(false);
    stage::set_up(&mut h, "SCENES");
    for n in ["SCENE Intro", "SCENE Verse", "SCENE Chorus", "SCENE Storm"] {
        let r = h.get_by_label(n).rect();
        assert!(r.top() > panic.bottom() && r.right() <= w && r.bottom() <= h0, "{n} {r:?}");
    }
}

#[test]
fn snapshot_stage_set_list() {
    set_list(crate::app::DEFAULT_WINDOW, "workstation_stage_set_list");
}

#[test]
fn snapshot_min_window_stage_set_list() {
    set_list(crate::app::MIN_WINDOW, "workstation_min_window_stage_set_list");
}

/// While Vocoder runs the smallest window has its voice: each character with its dials, by CHANGE and
/// from SET UP's list, a voice of the owner's own, one like the voice in a recording, and the words sent
/// to calls alone. The loop's button stays under the finger through every state the loop is in.
#[test]
fn snapshot_min_window_stage_vocoder_voices() {
    let [w, h0] = crate::app::MIN_WINDOW;
    let engine = engine_with_vowels();
    engine.set_policy_status(Some(ps3300_midi::PolicyStatus {
        guard_job: None,
        name: "vocoder".into(),
        started_ms: NOW - 42_000,
        duration_ms: None,
        pipeline_median_ms: Some(9.0),
        pipeline_p95_ms: Some(14.0),
        latency_samples: 412,
        estimate_voice_to_synth_ms: Some(33.4),
        ccs_sent: 980,
        from_window: true,
        echo: None,
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: Some(12.0),
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: keys_wait("vocoder"),
        panels_off: None,
        phrase: None,
    }));
    let mut h = harness_with((w, h0), engine);
    h.state_mut().set_test_state(connected(), NOW, OwnRuns { trajectory_started_ms: None, audition_started_ms: None }, AgentNotes::default());
    h.state_mut().test_open_stage(glass_hub(220.0));
    h.run_steps(SETTLE_STEPS);
    use ps3300_audio::looper::{LoopState, LoopStatus};
    let button = h.get_by_label("START LOOP").rect();
    let recording = LoopStatus { state: LoopState::Recording, position_s: 3.2, ..Default::default() };
    let playing = LoopStatus { state: LoopState::Playing, length_s: 8.0, position_s: 3.2, layers: 3, undone: 1, heard_on: Some("MacBook Pro Speakers".into()), ..Default::default() };
    let deaf = LoopStatus { state: LoopState::Overdubbing, problem: Some("not heard here: this computer has no output to play on".into()), heard_on: None, ..playing.clone() };
    for (s, next) in [(recording, "CLOSE LOOP"), (deaf, "END LAYER"), (playing, "ADD LAYER")] {
        h.state_mut().test_loop = Some(s);
        h.run_steps(SETTLE_STEPS);
        // Its name may be wider, so its box is; the button is in the middle of both.
        assert!(h.get_by_label(next).rect().center().distance(button.center()) < 0.5, "{next} stands where LOOP did");
        if next == "END LAYER" {
            h.snapshot("workstation_min_window_stage_loop_problem");
        }
    }
    h.state_mut().test_loop = None;
    use ps3300_core::settings::VocoderCharacter;
    assert!(h.state().test_hear() && h.state().test_scene().voice == VocoderCharacter::default().mix());
    stage::press(&mut h, "CHANGE WHERE THE WORDS PLAY");
    assert!(!h.state().test_hear() && stage::printed(&h, "LOCAL OFF"), "switching off local listening promises no Call audio");
    // MACHINE is a character's name too.
    let knob = eframe::egui::accesskit::Role::Slider;
    let dial = |h: &Harness<'static, Ps3300App>, name: &str| h.get_by_role_and_label(knob, name).value().unwrap_or_default();
    let is = |h: &Harness<'static, Ps3300App>, who: VocoderCharacter| {
        assert_eq!(h.state().test_scene().voice, who.mix(), "{}", who.label());
        assert_eq!(dial(h, "MACHINE"), who.mix().values()[2].to_string(), "{}", who.label());
        let name = if who == VocoderCharacter::Clear { "CLEAR VOICE".into() } else { who.label().to_uppercase() };
        assert!(stage::printed(h, &name), "{name} is named beside the title");
    };
    // CHANGE goes through them all and comes round.
    let first = VocoderCharacter::ALL.iter().position(|c| *c == VocoderCharacter::default()).unwrap();
    for i in 1..=VocoderCharacter::ALL.len() {
        stage::press(&mut h, "CHANGE CHARACTER");
        is(&h, VocoderCharacter::ALL[(first + i) % VocoderCharacter::ALL.len()]);
    }
    for who in VocoderCharacter::ALL.into_iter().rev() {
        stage::set_up(&mut h, "MODE");
        h.get_by_label("CHARACTER LIST").click();
        h.run_steps(4);
        h.get_by_label(who.label()).click();
        h.run_steps(SETTLE_STEPS);
        stage::press(&mut h, "SET UP");
        is(&h, who);
    }
    // One dial turned makes a voice of its own, which VOICES says and keeps.
    let was = dial(&h, "MACHINE");
    let on_the_dial = h.get_by_role_and_label(knob, "MACHINE").rect().center();
    h.hover_at(on_the_dial);
    h.run_steps(2);
    h.drag_at(on_the_dial);
    h.run_steps(2);
    h.hover_at(on_the_dial - eframe::egui::vec2(0.0, 40.0));
    h.run_steps(2);
    h.drop_at(on_the_dial - eframe::egui::vec2(0.0, 40.0));
    h.run_steps(SETTLE_STEPS);
    assert_ne!(dial(&h, "MACHINE"), was);
    assert!(stage::printed(&h, "YOUR OWN"));
    stage::set_up(&mut h, "MODE");
    stage::press(&mut h, "VOICES");
    let _ = h.get_by_label("A voice of your own");
    h.snapshot("workstation_min_window_stage_voices");
    // A recording dropped on the window gives the voice its tone, a dial of its own and a name to
    // keep it by; one with too little voice is refused, saying so, and changes nothing.
    let dir = std::env::temp_dir().join(format!("ps3300-stage-recording-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut seed = 1u32;
    let hiss: Vec<f32> = (0..48_000 * 6)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.2 * (seed as f32 / u32::MAX as f32 - 0.5)
        })
        .collect();
    let mut drop_on_it = |name: &str, x: &[f32], says: &str| {
        let path = dir.join(name);
        ps3300_audio::wav::write_mono(&path, x, 48_000).unwrap();
        h.input_mut().dropped_files = vec![std::sync::Arc::new(Dropped(path))];
        h.run_steps(1);
        h.input_mut().dropped_files.clear();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while h.query_all_by_label_contains(says).next().is_none() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
            h.run_steps(1);
        }
        h.run_steps(SETTLE_STEPS);
        let found: Vec<_> = h.query_all_by_label_contains(says).map(|n| n.rect()).collect();
        assert!(!found.is_empty() && found.iter().all(|r| r.right() <= w && r.left() >= 0.0), "{says}: {found:?}");
    };
    drop_on_it("Grandpa.wav", &hiss, "RECORDING");
    drop_on_it("Cough.wav", &hiss[..48_000], "Close SET UP to read why");
    assert!(h.state().test_refusals().0.is_some_and(|r| r.starts_with("Recording not used: ")), "what the page has to say then");
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(h.state().test_scene().voice.values()[2].to_string(), was, "the voice stands as it was");
    assert!(h.state().test_scene().voice.like.is_some_and(|l| l.pct == 100) && h.query_all_by_label("RECORDING").count() > 0);
    assert!(h.query_all_by_value("Grandpa").count() > 0, "the file's name is offered");
    h.snapshot("workstation_min_window_stage_recording");
    h.get_by_label("CHARACTER LIST").click();
    h.run_steps(4);
    h.get_by_label(VocoderCharacter::default().label()).click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_all_by_label("RECORDING").count() == 0 && h.state().test_scene().voice.like.is_none(), "a built-in voice has the speaker's own tone");
}

/// A file dropped on the window.
#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl eframe::egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("the window reads it by its path".into())
    }
}

/// While Sing runs the page has its key, chords and pitch, and SET UP its root, meter and tempo, and
/// each control is what the switch then has. ROOT turns only with a key of the owner's own. With
/// Talkbox running none of them is there.
#[test]
fn sings_controls_set_what_they_say() {
    use ps3300_core::settings::{SingChords, SingPitch, SingScale, Tonic};
    for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        let mut h = stage_running((size[0], size[1]), "sing");
        let turn = |h: &mut Harness<'static, Ps3300App>, what: &str, to: &str| {
            for _ in 0..6 {
                if h.get_by_label(what).value().as_deref() == Some(to) {
                    return;
                }
                stage::press(h, what);
            }
            panic!("{what} has no {to}");
        };
        stage::press(&mut h, "CHORDS");
        stage::press(&mut h, "PITCH");
        turn(&mut h, "KEY", "MINOR");
        stage::set_up(&mut h, "MODE");
        for _ in 0..6 {
            if h.state().test_scene().meter.beats != 3 {
                stage::press(&mut h, "METER");
            }
        }
        stage::press(&mut h, "ROOT D");
        let set = h.state().test_scene();
        assert_eq!((set.chords, set.pitch, set.meter.beats), (SingChords::Quick, SingPitch::Corrected, 3), "at {size:?}");
        assert_eq!((set.key.scale, set.key.tonic), (SingScale::Minor, Tonic::D), "at {size:?}");
        let tempo = h.get_by_label("TEMPO").rect().center();
        h.hover_at(tempo);
        h.run_steps(2);
        h.drag_at(tempo);
        h.run_steps(2);
        h.hover_at(tempo - eframe::egui::vec2(0.0, 40.0));
        h.run_steps(2);
        h.drop_at(tempo - eframe::egui::vec2(0.0, 40.0));
        h.run_steps(2);
        h.remove_cursor();
        assert!(h.state().test_scene().meter.bpm > set.meter.bpm, "at {size:?}");
        stage::press(&mut h, "SET UP");
        turn(&mut h, "KEY", "AUTO");
        stage::set_up(&mut h, "MODE");
        h.get_by_label("ROOT").click();
        h.run_steps(SETTLE_STEPS);
        assert_eq!(h.state().test_scene().key.tonic, Tonic::D, "under AUTO there is no root to pick");
        let mut other = stage_open((size[0], size[1]));
        assert!(other.query_by_label("CHORDS").is_none() && other.query_by_label("KEY").is_none());
        stage::set_up(&mut other, "MODE");
        assert!(other.query_by_label("METER").is_none() && other.query_by_label("ROOT").is_none());
    }
}

/// Sing running with its key on Auto at `size`: the page reads the key the run has found, inside the
/// window, and none before there is one.
fn stage_sing_auto_key(size: [f32; 2], name: &str) {
    {
        let [w, h0] = size;
        let sing = |found: Option<&str>| {
            let engine = engine_with_vowels();
            engine.set_policy_status(Some(ps3300_midi::PolicyStatus {
                guard_job: None,
                name: "sing".into(),
                started_ms: NOW - 42_000,
                duration_ms: Some(120_000),
                pipeline_median_ms: Some(9.0),
                pipeline_p95_ms: Some(14.0),
                latency_samples: 412,
                estimate_voice_to_synth_ms: Some(33.4),
                ccs_sent: 980,
                from_window: true,
                echo: None,
                sing_key_found: found.map(str::to_string),
                sing_beat: None,
                voice_trim_db: Some(0.0),
                voice_over_gate_db: None,
                voice_spread: None,
                keys_wait_for_voice: keys_wait("sing"),
                panels_off: None,
                phrase: None,
            }));
            let mut h = harness_with((w, h0), engine);
            h.state_mut().set_test_state(connected(), NOW, OwnRuns { trajectory_started_ms: None, audition_started_ms: None }, AgentNotes::default());
            h.state_mut().test_open_stage(glass_hub(220.0));
            h.run_steps(SETTLE_STEPS);
            h.state_mut().test_page().test_mic("SM7dB, channel 1", true);
            while h.get_by_label("KEY").value().as_deref() != Some("AUTO") {
                stage::press(&mut h, "KEY");
            }
            h
        };
        let mut h = sing(Some("D minor"));
        let r = h.get_by_label_contains("in D minor").rect();
        assert!(r.right() <= w, "{name}: {r:?}");
        h.snapshot(name);
        let none = sing(None);
        assert!(none.query_by_label_contains("in D").is_none());
    }
}

/// Sing on Auto at the launch size.
#[test]
fn snapshot_stage_sing_auto_key() {
    stage_sing_auto_key(crate::app::DEFAULT_WINDOW, "workstation_stage_sing_auto_key");
}

/// Sing on Auto at the smallest window.
#[test]
fn snapshot_min_window_stage_sing_auto_key() {
    stage_sing_auto_key(crate::app::MIN_WINDOW, "workstation_min_window_stage_sing_auto_key");
}

/// Sing running at the launch size with SET UP open: METER reads OFF until it is pressed, and with it on
/// the beat the run is on stands in COUNT.
#[test]
fn snapshot_stage_sing_meter() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let engine = engine_with_vowels();
    engine.set_policy_status(Some(ps3300_midi::PolicyStatus {
        guard_job: None,
        name: "sing".into(),
        started_ms: NOW - 42_000,
        duration_ms: Some(120_000),
        pipeline_median_ms: Some(9.0),
        pipeline_p95_ms: Some(14.0),
        latency_samples: 412,
        estimate_voice_to_synth_ms: Some(33.4),
        ccs_sent: 980,
        from_window: true,
        echo: None,
        sing_key_found: None,
        sing_beat: Some(1),
        voice_trim_db: None,
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: keys_wait("sing"),
        panels_off: None,
        phrase: None,
    }));
    let mut h = harness_with((w, h0), engine);
    h.state_mut().set_test_state(connected(), NOW, OwnRuns { trajectory_started_ms: None, audition_started_ms: None }, AgentNotes::default());
    h.state_mut().test_open_stage(glass_hub(220.0));
    h.run_steps(SETTLE_STEPS);
    stage::set_up(&mut h, "MODE");
    assert!(stage::printed(&h, "METER OFF") && h.query_by_label_contains("1 of ").is_none());
    while h.state().test_scene().meter.beats != 3 {
        stage::press(&mut h, "METER");
    }
    let r = h.get_by_label("1 of 3").rect();
    assert!(r.right() <= w && r.bottom() <= h0, "{r:?}");
    h.snapshot("workstation_stage_sing_meter");
}

/// Echo cancelling's CUSTOM, picked in Stage, is what the switch then has; its three values are in the
/// Settings window, which SETTINGS beside it asks for.
#[test]
fn stage_picks_custom_echo_and_settings_has_its_values() {
    for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        let mut h = stage_open((size[0], size[1]));
        stage::set_up(&mut h, "INPUT");
        assert_eq!(h.get_by_label("ECHO").value().as_deref(), Some("AUTO"));
        stage::press(&mut h, "ECHO CUSTOM");
        assert_eq!(h.get_by_label("ECHO").value().as_deref(), Some("CUSTOM"));
        assert!(!crate::settings_ui::asked(&h.ctx));
        stage::press(&mut h, "SETTINGS");
        assert!(crate::settings_ui::asked(&h.ctx), "SETTINGS asks for the window at {size:?}");
    }
}

/// The Stage toggle and its key both switch Stage Mode, PANIC there stops everything, and LEAVE
/// STAGE goes back to the panel. This engine deliberately disables MIDI.
#[test]
fn stage_mode_opens_from_the_toolbar_and_the_key_and_panics() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Talk / Stage").click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.state().test_stage());
    h.get_by_label("OFFLINE");
    h.get_by_label("MIDI is off in this window");
    assert!(h.query_by_label_contains("CONTROL").is_none(),"nothing said while no agent has control");
    h.get_by_label("PANIC").click();
    h.run_steps(2);
    assert!(h.state().test_notice().unwrap_or_default().starts_with("PANIC"), "{:?}", h.state().test_notice());
    stage::press(&mut h, "LEAVE STAGE");
    h.run_steps(SETTLE_STEPS);
    assert!(!h.state().test_stage());
    let _ = h.get_by_label("PULL");
    use eframe::egui::{Key, Modifiers};
    let shortcut = Modifiers { command: true, shift: true, ..Default::default() };
    h.key_press_modifiers(shortcut, Key::F);
    h.run_steps(2);
    assert!(h.state().test_stage(), "Cmd/Ctrl+Shift+F opens it");
    h.key_press_modifiers(shortcut, Key::F);
    h.run_steps(2);
    assert!(!h.state().test_stage(), "and closes it");
    // On the narrow toolbar the toggle sits in the Views menu.
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Talk / Views").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Talk / Stage").click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.state().test_stage());
}

fn editor_appearances(mut check: impl FnMut(&mut Harness<'static, Ps3300App>, bool)) {
    use eframe::egui::Theme;
    for [w, h] in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        for theme in [Theme::Light, Theme::Dark] {
            let mut view = harness((w, h));
            view.input_mut().system_theme = Some(theme);
            view.run_steps(SETTLE_STEPS);
            assert_eq!(view.ctx.system_theme(), Some(theme));
            check(&mut view, w == crate::app::MIN_WINDOW[0]);
        }
    }
}

#[test]
fn the_preset_menu_owns_escape_and_patch_shortcuts() {
    use eframe::egui::{Key, Modifiers};
    let engine = engine_with_ufo();
    let mut view = harness_with((900., 600.), engine.clone());
    view.run_steps(SETTLE_STEPS);
    let panics = engine.panic_count();
    for (key, modifiers) in [(Key::Z, Modifiers::COMMAND), (Key::F, Modifiers::COMMAND | Modifiers::SHIFT), (Key::Escape, Modifiers::NONE)] {
        if !view.ctx.any_popup_open() {
            view.get_by_label("Preset").click();
            view.run_steps(SETTLE_STEPS);
        }
        assert!(view.ctx.any_popup_open());
        let before = view.state().test_notice();
        view.key_press_modifiers(modifiers, key);
        view.run_steps(3);
        assert!(!view.state().test_stage());
        assert_eq!(engine.panic_count(), panics);
        assert_eq!(view.state().test_notice(), before, "{key:?}");
    }
    assert!(!view.ctx.any_popup_open());
}

#[test]
fn find_by_keyboard_opens_offline_without_switching_stage_or_losing_a_draft() {
    use eframe::egui::{Key, Modifiers};
    editor_appearances(|view, _| {
        view.key_press_modifiers(Modifiers::COMMAND, Key::F);
        view.run_steps(SETTLE_STEPS);
        assert!(!view.state().test_stage());
        view.get_by_label("Close Find");
        view.get_by_label("WAV").click();
        view.run_steps(3);
        view.key_press_modifiers(Modifiers::COMMAND, Key::F);
        view.run_steps(3);
        view.get_by_label_contains("Choose a WAV or paste its path");
        view.get_by_label("Close Find").click();
        view.run_steps(SETTLE_STEPS);
        assert!(view.query_by_label("Close Find").is_none(), "closed before opening the picker");
        view.get_by_label("Preset").click();
        view.run_steps(SETTLE_STEPS);
        assert!(view.ctx.any_popup_open(), "preset list is open");
        view.key_press_modifiers(Modifiers::COMMAND, Key::F);
        view.run_steps(2);
        assert!(view.query_by_label("Close Find").is_none());
    });
}

#[test]
fn linked_panels_stay_visible_and_can_be_separated_from_the_panel() {
    editor_appearances(|view, small| {
        view.get_by_label("Macros").click();
        view.run_steps(3);
        view.get_by_label("Link LEFT, CENTER and RIGHT").click();
        view.run_steps(3);
        if view.ctx.any_popup_open() {
            view.get_by_label("Macros").click();
        }
        view.remove_cursor();
        view.run_steps(SETTLE_STEPS);
        assert!(!view.ctx.any_popup_open());
        view.get_by_label("Editing LEFT, CENTER and RIGHT together");
        view.try_snapshot(if small { "linked_panels_min" } else { "linked_panels" }).unwrap();
        view.get_by_label("Unlink panels").click();
        view.run_steps(3);
        assert!(view.query_by_label("Unlink panels").is_none());
    });
}

/// The last control on each toolbar layout stays inside the window, at both ends of each
/// band: a button added to a row must not push Speaker saver off the right edge. Seen failing with two
/// rows from 1200 points of room, as it was: at 1399 the views stood in the toolbar.
#[test]
fn the_toolbar_fits_at_both_ends_of_each_band() {
    use egui_kittest::kittest::NodeT;
    for (w, rows) in [(crate::app::MIN_WINDOW[0], 3), (1399.0, 3), (1400.0, 2), (crate::app::DEFAULT_WINDOW[0], 2)] {
        let mut h = harness((w, 700.0));
        h.run_steps(SETTLE_STEPS);
        assert_eq!(h.query_by_label("Vowels").is_some(), rows == 2, "at {w} px the views stand in the toolbar in two rows alone");
        let right = h.get_by_label("Speaker saver").rect().right();
        assert!(right <= w - 4.0, "at {w} px Speaker saver ends at {right}");
        // Its question takes the same place for 4 s. Seen failing with "Speaker saver: click again for
        // OFF": at 900 it ended at 972.
        h.get_by_label("Speaker saver").click();
        h.run_steps(SETTLE_STEPS);
        // Found by its box and "aver", in both wordings: the notice beside it says "Saver OFF?" too.
        let boxes = h.get_all_by_role(egui::accesskit::Role::CheckBox);
        let asks = boxes.filter(|n| n.accesskit_node().label().is_some_and(|l| l.contains("aver"))).map(|n| n.rect().right()).next().unwrap();
        assert!(asks <= right, "at {w} px its question ends at {asks}, past {right}");
    }
}

/// One click on Speaker saver, at the narrowest window with two toolbar rows and at the smallest: the
/// whole question stands in the window.
#[test]
fn snapshot_speaker_saver_asks() {
    let [w, h0] = crate::app::MIN_WINDOW;
    for (size, name) in [((1400.0, 700.0), "workstation_saver_asks_1400"), ((w, h0), "workstation_min_window_saver_asks")] {
        let mut h = harness(size);
        h.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
        h.run_steps(SETTLE_STEPS);
        h.get_by_label("Speaker saver").click();
        h.run_steps(SETTLE_STEPS);
        let _ = h.get_by_label("Saver OFF?");
        h.try_snapshot(name).unwrap();
    }
}

/// An agent trajectory at the smallest window: the strip must still read.
#[test]
fn snapshot_min_window_agent_trajectory() {
    let engine = engine_with_ufo();
    last_tool(&engine, "play_trajectory", NOW - 3_000);
    let [w, h0] = crate::app::MIN_WINDOW;
    let mut h = harness_with((w, h0), engine);
    let mut st = connected();
    st.trajectory = Some(TrajectoryProgress { name: "Glissando Cloud".into(), progress: 0.6, elapsed_ms: 3_000, duration_ms: 5_000, started_ms: NOW - 3_000 });
    st.held_notes = vec![48, 60];
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::default());
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label_contains("Assistant: TRAJECTORY");
    h.snapshot("workstation_min_window_agent_trajectory");
}

/// A replay_session take playing a MIDI file with a long name, from a session with a long name.
/// The strip must still say hands off the keys and knobs at both window sizes.
fn replay_long_names(size: (f32, f32)) -> Harness<'static, Ps3300App> {
    let engine = engine_with_ufo();
    last_tool(&engine, "play_midi_file", NOW - 20_000);
    let mut h = harness_with(size, engine);
    let mut st = connected();
    st.replay = Some(ps3300_midi::ReplayStatus {
        session: "thirty_six_strings_20261210_2130_second_take_after_recalibration".into(),
        started_ms: NOW - 95_000,
        duration_ms: 904_000,
    });
    st.midi_playback = Some(TrajectoryProgress {
        name: "thirty_six_strings_rotation_adaptive_ji_7_limit".into(),
        progress: 0.2,
        elapsed_ms: 20_000,
        duration_ms: 100_000,
        started_ms: NOW - 20_000,
    });
    h.state_mut().set_test_state(st, NOW, OwnRuns::default(), AgentNotes::default());
    h.run_steps(SETTLE_STEPS);
    let _ = h.get_by_label_contains("Assistant: Recording: hands off  replaying a session");
    let _ = h.get_by_label("STOP (PANIC)");
    h
}

#[test]
fn snapshot_agent_replay_long_names() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    replay_long_names((w, h0)).snapshot("workstation_agent_replay_long_names");
}

#[test]
fn snapshot_min_window_agent_replay_long_names() {
    let [w, h0] = crate::app::MIN_WINDOW;
    replay_long_names((w, h0)).snapshot("workstation_min_window_agent_replay_long_names");
}

#[test]
fn write_requires_a_separate_named_action_and_expires() {
    editor_appearances(|view, small| {
        let state = |view: &mut Harness<'static, Ps3300App>, now| {
            view.state_mut().set_test_state(connected(), now, OwnRuns::default(), AgentNotes::default());
            view.run_steps(3);
        };
        state(view, NOW);
        view.get_by_label("WRITE").click();
        view.run_steps(3);
        view.get_by_label("WRITE").click();
        view.remove_cursor();
        view.run_steps(SETTLE_STEPS);
        assert!(!view.state().test_write_state().0);
        let replace = view.get_by_label("Replace A-01").rect();
        assert!(!replace.intersects(view.get_by_label("WRITE").rect()));
        view.get_by_label_contains("Undo cannot restore");
        view.try_snapshot(if small { "confirm_program_min" } else { "confirm_program" }).unwrap();
        view.get_by_label("Cancel write").click();
        view.run_steps(3);
        assert!(view.query_by_label("Replace A-01").is_none());
        for cancel in ["PANIC", ">", "timeout"] {
            view.get_by_label("WRITE").click();
            view.run_steps(3);
            view.get_by_label("Cancel write");
            if cancel == "timeout" {
                state(view, NOW + 4000);
            } else {
                view.get_by_label(cancel).click();
                view.run_steps(3);
            }
            assert!(view.query_by_label("Cancel write").is_none(), "{cancel}");
            assert!(!view.state().test_write_state().0);
        }
    });
}

/// WRITE from the window, against a fake synth: the slot keeps its own name
/// and unmapped bytes, only the edited field moves, and the notice reports
/// the read-back. No snapshot; nothing on screen changes.
#[test]
fn write_sends_the_slots_own_image_and_reports_the_read_back() {
    use ps3300_core::cc::panel;
    use ps3300_core::hardware::{CcTarget, ProgramSlot};
    use ps3300_midi::FakeSynth;
    use std::time::{Duration, Instant};

    let fake = FakeSynth::new();
    let slot = ProgramSlot::new(1, 4);
    let original = ps3300_midi::fake_synth::filled_image(21, "Choir");
    fake.set_program(slot, original.clone());
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    let mut live = original.patch();
    let attack = live.get(CcTarget::Panel(2), panel::EM_ATTACK);
    live.set(CcTarget::Panel(2), panel::EM_ATTACK, (attack + 20) % 128);
    engine.write(|s| s.live_patch = live);

    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness_with((w, h0), engine.clone());
    h.run_steps(2);
    let dir = std::env::temp_dir().join(format!("ps3300-gui-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    h.state_mut().test_write(slot, dir.clone());
    h.run_steps(2);
    h.get_by_label("WRITE").click();
    h.run_steps(4);
    assert!(fake.program_writes().is_empty());
    h.get_by_label("Replace B-05").click();
    h.run_steps(2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.state().test_write_state().0 && Instant::now() < deadline {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let (busy, notice) = h.state().test_write_state();
    assert!(!busy, "the write finished");
    let notice = notice.unwrap_or_default();
    assert!(notice.contains("Wrote B-05") && notice.contains("matches all 640 bytes"), "{notice}");

    let writes = fake.program_writes();
    assert_eq!(writes.len(), 1, "one program dump");
    let (to, sent) = &writes[0];
    assert_eq!(*to, slot);
    // RIGHT is the first panel block (64); EM ATTACK sits at 64 in it.
    let moved = sent.diff(&original);
    assert!(!moved.is_empty() && moved.iter().all(|&o| o == 128 || o == 129), "only RIGHT EM ATTACK moves: {moved:?}");
    assert_eq!(sent.name(), "Choir");
    assert_eq!(std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0), 1, "one backup file");
    h.get_by_label("WRITE").click();
    h.run_steps(4);
    assert_eq!(fake.program_writes().len(), 1, "review alone cannot restore");
    h.get_by_label("Restore B-05 from backup").click();
    h.run_steps(2);
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.state().test_write_state().0 && Instant::now() < deadline {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!h.state().test_write_state().0);
    assert_eq!(fake.program_writes().len(), 2);
    assert_eq!(fake.program(slot), Some(original));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "restoring also saves a backup");
    assert_eq!(engine.recent_writes()[0].outcome, "verified");
    engine.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The window wins: clicking Undo while an agent has control ends the
/// agent's lease, and the notice says whose. No snapshot; the notice line is
/// the only thing on screen that changes.
#[test]
fn a_click_in_the_window_ends_an_agents_control_with_a_notice() {
    use ps3300_midi::Claimant;
    use std::time::Duration;

    let engine = engine_with_ufo();
    let agent = Claimant { id: 77, label: "MCP session 77 (test agent)".into() };
    engine.claim_control(&agent, false, Duration::ZERO).expect("nobody held it");
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness_with((w, h0), engine.clone());
    h.run_steps(2);
    assert!(engine.control_status().lease.is_some(), "drawing the window takes nothing");
    h.get_by_label("Undo").click();
    h.run_steps(2);
    assert!(engine.control_status().lease.is_none(), "the click ended the agent's control");
    let takeover = engine.control_status().last_window_takeover.expect("recorded");
    assert_eq!((takeover.from.as_str(), takeover.what.as_str()), ("MCP session 77 (test agent)", "Undo"));
    let notice = h.state().test_notice().unwrap_or_default();
    assert!(notice.starts_with("You took the synth from MCP session 77 (test agent)") && notice.contains("Undo:"), "{notice}");
    assert!(engine.check_control(&agent, false).is_err(), "the agent must ask again");
    engine.shutdown();
}

fn workflow_entry([w, h]: [f32; 2], button: &str, expected: &str, name: &str) {
    let mut app = harness((w, h));
    if button == "Find a Sound" {
        // The saved pictures show the optional survey choice. Supply it in memory.
        app.state_mut().test_paired_survey();
    }
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    let before = app.state().test_engine().live_patch();
    app.get_by_label(button).click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label(expected);
    if button == "Start here" {
        let _ = app.get_by_label("PS-3300 connected");
    } else if button == "Find a Sound" {
        use egui_kittest::kittest::NodeT;
        let choice = app.get_by_label("Use my synth").accesskit_node().toggled();
        assert_eq!(choice, Some(eframe::egui::accesskit::Toggled::False));
    }
    assert_eq!(app.state().test_engine().live_patch(), before);
    app.snapshot(name);
}

#[test]
fn private_replay_explains_why_the_mic_check_waits_and_returns_the_controls() {
    preview_private_voice(crate::app::DEFAULT_WINDOW, "private_replay", PrivateSource::Replay);
}

#[test]
fn private_replay_min() {
    preview_private_voice(crate::app::MIN_WINDOW, "private_replay_min", PrivateSource::Replay);
}

#[test]
fn private_instrument_shows_return_instead_of_mix() {
    preview_private_voice(crate::app::DEFAULT_WINDOW, "private_instrument", PrivateSource::Instrument);
}

#[test]
fn private_instrument_min() {
    preview_private_voice(crate::app::MIN_WINDOW, "private_instrument_min", PrivateSource::Instrument);
}

#[test]
fn private_loop_mix() {
    preview_private_voice(crate::app::DEFAULT_WINDOW, "private_loop", PrivateSource::Loop);
}

#[test]
fn private_loop_mix_min() {
    preview_private_voice(crate::app::MIN_WINDOW, "private_loop_min", PrivateSource::Loop);
}

enum PrivateSource { Instrument, Replay, Loop }

fn preview_private_voice([w, h]: [f32; 2], name: &str, source: PrivateSource) {
    use ps3300_audio::{AudioHub, HubInput, Role, call::{CallConfig, CallDevices, CallOutput, OutputDevice}};
    use ps3300_core::cc::{mixer, panel};
    let mut app = harness((w, h));
    let hub = Arc::new(AudioHub::new());
    let (mic, mut mw) = HubInput::synthetic("Test Mic", 0, 48_000);
    let (synth, mut sw) = HubInput::synthetic("Test Synth", 0, 48_000);
    let (replay, mut rw) = HubInput::replay_voice("private-source.wav", 48_000);
    sw.push(&[0.; 480]);
    mw.push(&[0.; 480]);
    rw.push(&[0.; 480]);
    hub.insert(Role::Synth, synth);
    hub.insert(Role::Mic, mic.clone());
    hub.set_call_private(true);
    let devs = Arc::new(CallDevices {
        list: Box::new(|| vec![OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
        open: Box::new(|name, synth, voice, levels| {
            let output = CallOutput::synthetic(name, synth, voice, levels);
            output.mark_callback();
            Ok(output)
        }),
        watch: false, installed: || false, default: || None,
    });
    hub.start_call(&CallConfig { device: None, voice_mix: 0.5, level: 1. }, devs.clone()).unwrap();
    app.state_mut().test_start_hub(hub.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    for label in ["Start here", "Transform", "Private call check"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    let _ = app.get_by_label("Check my voice");
    if matches!(source, PrivateSource::Loop) {
        let looper = hub.start_looper(ps3300_audio::looper::LoopHear {
            hear: ps3300_audio::vocoder::Hear::plain(devs, false),
            level_db: Box::new(|| 0.), delay_ms: Box::new(|_| 0.),
        }).unwrap();
        sw.push(&[0.; 480]);
        looper.press(std::time::Instant::now()).unwrap();
        hub.check_call().unwrap();
        looper.clear();
        let out = hub.call_output().unwrap();
        let mut refresh = |app: &mut Harness<'_, Ps3300App>| {
            for _ in 0..SETTLE_STEPS {
                sw.push(&[0.; 480]);
                mw.push(&[0.; 480]);
                out.mark_callback();
                app.step();
            }
        };
        app.remove_cursor();
        refresh(&mut app);
        assert!(hub.call_private());
        assert!(app.query_by_label_contains("recorded speech").is_some(), "loop was not disclosed");
        assert!(app.query_by_label_contains("Wait for GO").is_none(), "loop mix cannot be calibrated");
        assert!(app.query_by_label("Check my voice").is_none());
        app.get_by_label_contains("Direct mic 50%");
        let disclose = "I understand the call will include the loop mix";
        app.get_by_label(disclose);
        assert!(app.query_by_label_contains("Unmute").is_none());
        app.snapshot(name);
        refresh(&mut app);
        app.get_by_label(disclose).click();
        refresh(&mut app);
        assert!(hub.call_private());
        let unmute = "Unmute loop mix with direct mic";
        let bounds = app.get_by_label(unmute).rect();
        assert!(bounds.right() < w && bounds.bottom() < h);
        app.remove_cursor();
        refresh(&mut app);
        app.snapshot(format!("{name}_reviewed"));
        let (temp, _w) = HubInput::replay_voice("test", 48_000);
        let prev = hub.try_swap_replay_mic(temp.clone()).unwrap();
        assert!(hub.restore_replay_mic(&temp, prev));
        refresh(&mut app);
        assert!(app.query_by_label_contains("Unmute").is_none(), "old loop check survived replay");
        app.get_by_label(disclose).click();
        refresh(&mut app);
        app.get_by_label(unmute).click();
        refresh(&mut app);
        assert!(!hub.call_private());
        app.get_by_label("Mute loop mix");
        hub.set_call_private(true);
        return;
    }
    if matches!(source, PrivateSource::Instrument) {
        sw.push(&[0.125; 7200]);
        mw.push(&[0.8; 7200]);
        let guard = hub.private_instrument(&mic).unwrap();
        let performance = guard.bind_performance(|| true).unwrap();
        hub.check_call().unwrap();
        let refresh = |app: &mut Harness<'_, Ps3300App>, mw: &mut ps3300_audio::hub::Writer, sw: &mut ps3300_audio::hub::Writer| {
            for _ in 0..SETTLE_STEPS {
                mw.push(&[0.8; 480]);
                sw.push(&[0.125; 480]);
                hub.call_output().unwrap().mark_callback();
                app.step();
            }
        };
        app.remove_cursor();
        refresh(&mut app, &mut mw, &mut sw);
        let _ = app.get_by_label("Analog speech · Call muted");
        let send = "Send instrument only";
        let bounds = app.get_by_label(send).rect();
        assert!(bounds.right() < w && bounds.bottom() < h);
        let _ = app.get_by_label_contains("Test Synth · input 1");
        let _ = app.get_by_label_contains("-18 dBFS");
        for label in ["Check my voice", "Unmute", "Mix before mute", "Test Mic"] {
            assert!(app.query_by_label_contains(label).is_none(), "{label}");
        }
        app.snapshot(name);
        refresh(&mut app, &mut mw, &mut sw);
        app.get_by_label(send).click();
        refresh(&mut app, &mut mw, &mut sw);
        assert!(hub.sending_instrument());
        app.get_by_label("Sending synth to Call");
        assert!(app.query_by_label("Private call check").is_none());
        app.remove_cursor();
        refresh(&mut app, &mut mw, &mut sw);
        let bounds = app.get_by_label("Mute instrument").rect();
        assert!(bounds.right() < w && bounds.bottom() < h);
        app.snapshot(format!("{name}_sending"));
        refresh(&mut app, &mut mw, &mut sw);
        app.get_by_label("Mute instrument").click();
        refresh(&mut app, &mut mw, &mut sw);
        assert!(hub.call_private());
        drop(performance);
        drop(guard);
        hub.check_call().unwrap();
        hub.call_output().unwrap().mark_callback();
        app.run_steps(SETTLE_STEPS);
        let _ = app.get_by_label("Check my voice");
        assert!(hub.call_private());
        return;
    }
    hub.insert(Role::Mic, replay);
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("Saved voice playing");
    // Move different controls after opening the window to catch stale
    // readouts and panels accidentally reading another panel's CCs.
    app.state().test_engine().write(|s| {
        for (i, level) in [31, 18, 7].into_iter().enumerate() {
            s.live_patch.mixer[mixer::CH_VOLUME[i] as usize] = level;
            s.live_patch.panels[i][panel::RESO_1 as usize] = [11, 28, 104][i];
            s.live_patch.panels[i][panel::RESO_2 as usize] = [23, 37, 115][i];
            s.live_patch.panels[i][panel::RESO_3 as usize] = [32, 49, 127][i];
        }
        s.live_patch.mixer[mixer::CH_ON[2] as usize] = 0;
    });
    app.run_steps(SETTLE_STEPS);
    for label in ["LEFT · Mixer 31", "CENTER · Mixer 18", "RIGHT · Mixer off"] {
        let _ = app.get_by_label(label);
    }
    for label in ["Check my voice", "Unmute", "private-source.wav", "Check the route"] {
        assert!(app.query_by_label_contains(label).is_none(), "{label}");
    }
    app.snapshot(name);
    hub.insert(Role::Mic, mic);
    hub.call_output().unwrap().mark_callback();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label("Check my voice");
    assert!(app.query_by_label_contains("Saved voice playing").is_none());
    assert!(hub.call_private());

    // Replay can complete during a single button press with no intervening
    // frame. Release over the same label must not unmute the returning mic.
    use eframe::egui::{Event, PointerButton};
    let out = hub.call_output().unwrap();
    let button = "Unmute mix with direct mic";
    let pos = app.get_by_label(button).rect().center();
    let pointer = |pressed| Event::PointerButton {
        pos, pressed, button: PointerButton::Primary, modifiers: Default::default(),
    };
    out.mark_callback();
    app.hover_at(pos);
    app.event(pointer(true));
    app.run_steps(2);
    let (file, _writer) = HubInput::replay_voice("hidden.wav", 48000);
    let previous = hub.try_swap_replay_mic(file.clone()).unwrap();
    assert!(hub.restore_replay_mic(&file, previous));
    out.mark_callback();
    app.event(pointer(false));
    app.run_steps(3);
    assert!(hub.call_private(), "a press survived the replay");
    assert_eq!(out.mixer().next(32), &[0.; 32]);
    out.mark_callback();
    app.get_by_label(button).click();
    app.run_steps(3);
    assert!(!hub.call_private(), "fresh click did not open the reviewed fake stream");
    hub.set_call_private(true);
}

#[test]
fn transform_wav_tone_opens_silent_analysis() {
    let [w, h] = crate::app::MIN_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    let before = app.state().test_engine().live_patch();
    for label in ["Start here", "Transform"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    let button = "Match a WAV's tone";
    app.get_by_label(button).scroll_to_me();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label("Find a Sound analyzes the file without playing it.");
    app.get_by_label(button).click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("Choose a WAV or paste its path");
    let _ = app.get_by_label("Analyze path");
    assert!(app.query_by_label("Play with your voice").is_none());
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().policy_status().is_none());
    assert!(app.state().test_engine().status().replay.is_none());
}

fn preview_analog_speech([w, h]: [f32; 2], name: &str) {
    let mut app = harness((w, h));
    let offline = app.state().test_engine().status();
    // The connected toolbar opens Start here. Losing the connection
    // while choosing a variation must leave the controls in preview.
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    let before = app.state().test_engine().live_patch();
    for label in ["Start here", "Transform", "Harmonics", "5 cent spread"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    let _ = app.get_by_label("Start analog speech on Stage");
    let _ = app.get_by_label_contains("an octave above LEFT");
    app.get_by_label("Shared voice").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("LEFT and CENTER sing the same note");
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().policy_status().is_none());
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name.replace("independent_vowel", "shared_voice"));
    app.get_by_label("Bright air").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("RIGHT follows the hiss");
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().policy_status().is_none());
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name.replace("independent_vowel", "bright_air"));
    app.get_by_label("Quick speech").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("six red roses");
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().policy_status().is_none());
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name.replace("independent_vowel", "quick_speech"));
    app.get_by_label("Raise CENTER one octave").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("Try a low phrase");
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().policy_status().is_none());
    app.get_by_label("Independent vowel").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("CENTER holds one key");
    app.state_mut().set_test_state(offline, NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label("Check MIDI connection");
    let _ = app.get_by_label_contains("Check tuning after stopping.");
    assert!(app.state().test_engine().policy_status().is_none());
    assert_eq!(app.state().test_engine().live_patch(), before);
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name);
}

#[test]
fn analog_speech_tuning_is_a_preview_until_start() {
    preview_analog_speech(crate::app::DEFAULT_WINDOW, "independent_vowel");
}

#[test]
fn analog_speech_preview_in_the_small_window() {
    preview_analog_speech(crate::app::MIN_WINDOW, "independent_vowel_min");
}

#[test]
fn stronger_speech_preview_warns_before_start_at_both_sizes() {
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for ([w, h], name) in [(crate::app::DEFAULT_WINDOW, "stronger_speech"), (crate::app::MIN_WINDOW, "stronger_speech_min")] {
        let mut app = harness((w, h));
        app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
        app.run_steps(SETTLE_STEPS);
        let before = app.state().test_engine().live_patch();
        for label in ["Start here", "Transform", "Shared voice", "Stronger speech"] {
            app.get_by_label(label).click();
            app.run_steps(SETTLE_STEPS);
        }
        let warning = app.get_by_label_contains("Lower the listening volume first").rect();
        let start = app.get_by_label("Start analog speech on Stage").rect();
        assert!(warning.bottom() < start.top() && start.bottom() < h);
        assert_eq!(app.state().test_engine().live_patch(), before);
        assert!(app.state().test_engine().policy_status().is_none());
        app.remove_cursor();
        app.run_steps(SETTLE_STEPS);
        app.snapshot(name);
        snapshots.extend(app.take_snapshot_results());
    }
}

fn teach_dial_preview([w, h]: [f32; 2], name: &str) {
    let mut app = harness((w, h));
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.state().test_engine().write(|s| {
        use ps3300_core::cc::mixer;
        for (i, (on, level)) in [(127, 64), (0, 45), (127, 0)].into_iter().enumerate() {
            s.live_patch.mixer[mixer::CH_ON[i] as usize] = on;
            s.live_patch.mixer[mixer::CH_VOLUME[i] as usize] = level;
        }
    });
    let before = app.state().test_engine().live_patch();
    app.run_steps(SETTLE_STEPS);
    for label in ["Start here", "Play", "Teach a dial", "Mark A", "Sketch B"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    for label in ["Play movement", "Save movement", "Reset marks", "PANIC"] {
        assert!(app.query_all_by_label(label).next().is_some(), "{name} {label}");
    }
    assert_eq!(before, app.state().test_engine().live_patch());
    assert!(app.state().test_engine().status().trajectory.is_none());
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name);
    for (label, row) in [("Follow", 0), ("Opposite", 1)] {
        app.get_all_by_label(label).nth(row).unwrap().click();
        app.run_steps(SETTLE_STEPS);
    }
    assert!(app.query_by_label("70 to 46 and back").is_some());
    assert!(app.query_by_label("70 to 94 and back").is_some());
    assert!(app.query_by_label_contains("CENTER off").is_some());
    assert!(app.query_by_label_contains("RIGHT level 0").is_some());
    assert_eq!(before, app.state().test_engine().live_patch());
    assert!(app.state().test_engine().status().trajectory.is_none());
    assert!(app.get_by_label("Play movement").rect().bottom() < h);
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(format!("{name}_together"));
    app.get_by_label("Reset marks").click();
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_all_by_label("Opposite").next().is_none());
}

#[test]
fn snapshot_teach_dial() {
    teach_dial_preview(crate::app::DEFAULT_WINDOW, "teach_dial");
}

#[test]
fn snapshot_teach_dial_min() {
    teach_dial_preview(crate::app::MIN_WINDOW, "teach_dial_min");
}

/// Start here opens clear of the toolbar's last row, whole in the window, on every one of its tabs,
/// and its title bar drags it. Seen failing with the window anchored to the middle: at 900 by 600
/// its top stood above the last row's bottom, and a drag left it where it was.
#[test]
fn start_here_stands_clear_of_the_toolbar_and_can_be_dragged() {
    let mut pictures = egui_kittest::SnapshotResults::new();
    for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        // No synth is connected.
        let mut h = harness((size[0], size[1]));
        h.run_steps(SETTLE_STEPS);
        h.get_by_label("Start here").click();
        h.run_steps(SETTLE_STEPS);
        let toolbar = h.get_by_label("Speaker saver").rect().bottom();
        let at = |h: &Harness<'static, Ps3300App>| {
            h.ctx.memory(|m| m.area_rect(egui::Id::unique(Some("Start here")))).expect("the window is open")
        };
        for tab in ["Transform", "Play", "Discover", "Learn", "Create"] {
            h.get_by_label(tab).click();
            h.run_steps(SETTLE_STEPS);
            let window = at(&h);
            assert!(window.top() >= toolbar && window.bottom() <= size[1], "{tab} at {size:?}: {window:?} under {toolbar}");
        }
        assert!(h.query_by_label("Check MIDI connection").is_some());
        h.remove_cursor();
        h.run_steps(SETTLE_STEPS);
        h.snapshot(if size == crate::app::MIN_WINDOW { "start_here_no_synth_min" } else { "start_here_no_synth" });
        pictures.extend_harness(&mut h);
        let from = at(&h);
        let grip = egui::pos2(from.left() + 60.0, from.top() + 14.0);
        let by = egui::vec2(-120.0, 0.0);
        h.drag_at(grip);
        h.run_steps(2);
        h.hover_at(grip + by);
        h.run_steps(2);
        h.drop_at(grip + by);
        h.run_steps(2);
        let moved = at(&h).left() - from.left();
        assert!((moved + 120.0).abs() < 12.0, "{size:?}: dragged 120 to the left, it moved {moved}");
    }
}

/// A notice is shown without the code's own name for Stage's modes, in the toolbar, in red under it
/// and in the list of notices. What is kept has it, since the pages look their mode's trouble up by
/// it. Seen failing with `in_plain_words` returning the notice as it is.
#[test]
fn a_notice_leaves_out_the_word_stage_switch() {
    const KEPT: &str = "Stage switch: Sing not started: the microphone could not be opened";
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.run_steps(SETTLE_STEPS);
    h.state_mut().test_notices(&[(KEPT, true)]);
    h.run_steps(2);
    h.get_by_label("Notice history").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.query_all_by_label("Sing not started: the microphone could not be opened").count(), 3, "the toolbar, the red line and the list");
    assert_eq!(h.query_all_by_label_contains("Stage switch").count(), 0);
    assert_eq!(h.state().test_refusals().0.as_deref(), Some(KEPT));
}

/// The synth's reply reads as it came, with no "Synth:" before it. Seen failing with the word put
/// back before it.
#[test]
fn the_synth_s_reply_is_shown_as_it_came() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    h.run_steps(SETTLE_STEPS);
    let reply = "The synth took the sound.";
    h.state_mut().set_test_state(EngineStatus { last_sysex: Some(reply.into()), ..connected() }, NOW, OwnRuns::default(), AgentNotes::default());
    h.run_steps(2);
    let _ = h.get_by_label(reply);
    assert_eq!(h.query_all_by_label_contains("Synth: ").count(), 0);
}

/// The large keys light while a mode speaks: the keys it sends stand in no part of the status, and
/// the Voice Field shows them too. Seen failing with the front panel reading the status alone: the
/// picture was the same with and without them.
#[test]
fn the_front_panel_s_keys_light_while_the_synth_speaks() {
    let [w, h0] = crate::app::DEFAULT_WINDOW;
    let mut h = harness((w, h0));
    h.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    h.state_mut().test_rings().test_sent = Some(Default::default());
    h.run_steps(SETTLE_STEPS);
    let keys = h.get_by_label("Keyboard C3 to C7").rect();
    let quiet = h.render().unwrap();
    h.state_mut().test_rings().test_sent = Some([vec![60], vec![60], vec![67]]);
    h.run_steps(2);
    let speaks = h.render().unwrap();
    // The white keys are 29 across the 49 keys; the foot of each is clear of the black ones.
    let foot = |white: f32| ((keys.left() + keys.width() * (white + 0.5) / 29.0) as u32, (keys.bottom() - keys.height() * 0.3) as u32);
    for (white, lit) in [(7.0, true), (8.0, false), (11.0, true)] {
        let (x, y) = foot(white);
        assert_eq!(quiet.get_pixel(x, y) != speaks.get_pixel(x, y), lit, "white key {white} at {x}, {y}");
    }
}

#[test]
fn snapshot_workflow_start_here() {
    workflow_entry(crate::app::DEFAULT_WINDOW, "Start here", "Create", "start_here");
}

#[test]
fn snapshot_workflow_start_here_min() {
    workflow_entry(crate::app::MIN_WINDOW, "Start here", "Create", "start_here_min");
}

#[test]
fn snapshot_workflow_find_a_sound() {
    workflow_entry(crate::app::DEFAULT_WINDOW, "Find a Sound", "Describe", "find_a_sound");
}

#[test]
fn snapshot_workflow_find_a_sound_min() {
    workflow_entry(crate::app::MIN_WINDOW, "Find a Sound", "Describe", "find_a_sound_min");
}

#[test]
fn find_without_a_paired_survey_keeps_standard_sounds_available() {
    editor_appearances(|view, _| {
        let path = std::env::temp_dir().join(format!("ps3300-no-survey-{}.json", std::process::id()));
        assert!(!path.exists());
        view.state_mut().test_survey_path(&path);
        view.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
        view.run_steps(SETTLE_STEPS);
        let engine = view.state().test_engine().clone();
        let before = engine.live_patch();
        view.get_by_label("Find a Sound").click();
        view.run_steps(SETTLE_STEPS);
        assert!(view.query_by_label("Use my synth").is_none());
        view.get_by_label("Show three ideas");
        for name in ["My synth", "My measurements"] {
            survey_click(view, name);
        }
        view.get_by_label_contains("No paired survey");
        view.get_by_label_contains("Standard sounds remain available");
        survey_click(view, "Describe");
        assert!(view.query_by_label("Use my synth").is_none());
        survey_click(view, "Show three ideas");
        for sound in ["Peep", "Quack", "Honk"] {
            view.get_by_label(sound);
        }
        assert!(engine.status().held_notes.is_empty());
        assert!(engine.status().audition.is_none());
        assert!(!path.exists());
        assert_eq!(engine.live_patch(), before);
    });
}

#[test]
fn find_xy_returns_to_the_selected_measurements_without_playing() {
    use eframe::egui::{Key, Modifiers};
    use egui_kittest::kittest::NodeT;
    let mut screenshots = egui_kittest::SnapshotResults::default();
    editor_appearances(|view, small| {
        let engine = view.state().test_engine().clone();
        let before = engine.live_patch();
        let sent = engine.status().messages_sent;
        let revision = engine.read(|s| (s.history.revision(), s.corner_generation()));
        view.key_press_modifiers(Modifiers::COMMAND, Key::F);
        view.run_steps(SETTLE_STEPS);
        for label in ["My synth", "Filter timing & scans", "Full keyboard · 45 s"] {
            view.get_by_label(label).click();
            view.run_steps(SETTLE_STEPS);
        }
        view.get_by_label("Review 45 s survey");
        assert!(view.query_by_label("Perform").is_none());
        let first = view.get_by_label("Tuning & drift").rect();
        let last = view.get_by_label("Ask via MCP").rect();
        assert_eq!(first.center().y, last.center().y, "keep the four choices together");
        view.get_by_label("Set up XY").click();
        view.run_steps(SETTLE_STEPS);
        view.get_by_label("XY MORPH   /   SILENT LAYOUT");
        assert!(view.get_by_label("Find").accesskit_node().is_disabled());
        assert!(view.query_by_label("Back to ideas").is_none());
        view.remove_cursor();
        view.run_steps(SETTLE_STEPS);
        view.snapshot(if small { "find_xy_layout_min" } else { "find_xy_layout" });
        screenshots.extend_harness(view);
        for label in ["Explore XY", "Back to layout", "Back to My synth"] {
            view.get_by_label(label).click();
            view.run_steps(SETTLE_STEPS);
        }
        view.get_by_label("Review 45 s survey");
        view.get_by_label("Close Find");
        assert_eq!(engine.read(|s| (s.history.revision(), s.corner_generation())), revision);
        assert_eq!(engine.live_patch(), before);
        assert_eq!(engine.read(|s| s.xy_pos), None);
        assert_eq!(engine.status().messages_sent, sent);
        assert!(engine.status().held_notes.is_empty());
    });
}

#[test]
fn find_xy_distinguishes_closing_the_layout_from_opening_a_sound_idea() {
    use eframe::egui::{Key, Modifiers};
    editor_appearances(|view, _| {
        let engine = view.state().test_engine().clone();
        let before = engine.live_patch();
        view.key_press_modifiers(Modifiers::COMMAND, Key::F);
        view.run_steps(SETTLE_STEPS);
        for name in ["My synth", "My measurements", "Set up XY", "Close window", "Macros", "Sound Lab…"] {
            view.get_by_label(name).click();
            view.run_steps(SETTLE_STEPS);
        }
        view.get_by_label("My measurements");
        view.get_by_label("Reload");
        for name in ["Set up XY", "Open Sound idea", "Pin idea", "Pins to XY"] {
            survey_click(view, name);
        }
        assert!(view.query_by_label("Back to My synth").is_none());
        survey_click(view, "Back to ideas");
        view.get_by_label("Unpin idea");
        for name in ["Find", "Set up XY", "Stage selected corners"] {
            survey_click(view, name);
        }
        view.get_by_label("Leaving this layout ends Undo staging.");
        assert!(engine.read(|s| s.corner_patches.iter().any(Option::is_some)));
        survey_click(view, "Undo staging");
        survey_click(view, "Back to My synth");
        view.get_by_label("My measurements");
        assert_eq!(engine.live_patch(), before);
        assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    });
}

#[test]
fn find_dashboard_keeps_panel_protection_in_the_mcp_draft() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let engine = engine_with_ufo();
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    for label in ["Find a Sound", "Bloom", "My synth", "Ask via MCP"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    app.get_by_label("Protected in Find");
    engine.shutdown();
}

fn taste_comparison([w, h]: [f32; 2], name: &str) {
    use ps3300_core::{atlas::AtlasStore, cc::panel as pn};
    let dir = ps3300_core::test_dir::fresh(name);
    std::fs::create_dir(&dir).unwrap();
    let engine = engine_with_ufo();
    let before = engine.live_patch();
    let library = PresetLibrary::new(dir.join("presets"));
    let store = AtlasStore::new(Some(dir.join("atlas")));
    for (group, offset) in [0, 3].into_iter().enumerate() {
        for (i, mut entry) in layer_fixture(&engine).entries.into_iter().enumerate() {
            let n = i + offset;
            let cut = 0.125 * (n + 1) as f32;
            entry.knobs.panels[1].cutoff = cut;
            let point = entry.explored.as_mut().unwrap();
            point.moved.insert("panel_2.cutoff".into(), f64::from(cut));
            point.take += group as u32 * 3;
            point.descriptors.centroid_hz = Some(800. + 100. * n as f32);
            store.append(None, &mut entry, 1003).unwrap();
        }
    }
    let server = ps3300_mcp::Ps3300McpServer::with_hub(Some(&dir), engine.clone(), library.clone(), Arc::new(ps3300_audio::AudioHub::new()));
    let ratings = dir.join("atlas/taste-v1.json");
    let mut app = Harness::builder().with_size((w, h)).with_pixels_per_point(1.).wgpu().build_eframe(move |cc| {
        Ps3300App::new(None, cc, engine, library, 3300, true).with_stage_server(server)
    });
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    for label in ["Find a Sound", "My synth", "My tastes"] {
        survey_click(&mut app, label);
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.query_by_label("Next set").is_none() && std::time::Instant::now() < until {
        app.step();
    }
    survey_click(&mut app, "Next set");
    let sent = app.state().test_engine().status().messages_sent;
    let rows = |app: &Harness<'_, Ps3300App>, action: &str| {
        for (i, hz) in [1000, 900, 800].into_iter().enumerate() {
            let text = format!("{hz} Hz   60 ms");
            let row = app.query_by_label(&text).unwrap_or_else(|| panic!("{action} displaced {hz} Hz on page two"));
            let hear = app.get_all_by_label("Hear").nth(i).unwrap();
            assert!((row.rect().center().y - hear.rect().center().y).abs() < 3.);
        }
    };
    rows(&app, "Next set");
    for (label, liked) in [("Less", false), ("More", true)] {
        let center = app.get_by_label("900 Hz   60 ms").rect().center().y;
        app.get_all_by_label(label).find(|x| (x.rect().center().y - center).abs() < 3.).unwrap().click();
        app.run_steps(SETTLE_STEPS);
        let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&ratings).unwrap()).unwrap();
        assert_eq!(saved.as_array().unwrap().len(), 1);
        assert_eq!(saved[0]["shape"][0], 32);
        assert_eq!(saved[0]["like"], liked);
        rows(&app, label);
    }
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(name);
    let kept = std::fs::read(&ratings).unwrap();
    let reset = app.get_by_label("Reset ratings").rect();
    survey_click(&mut app, "Reset ratings");
    assert_eq!(std::fs::read(&ratings).unwrap(), kept, "one click erased every vote");
    assert!(!reset.intersects(app.get_by_label("Clear all ratings").rect()), "a double click can erase all votes");
    survey_click(&mut app, "Keep ratings");
    assert_eq!(std::fs::read(&ratings).unwrap(), kept);
    rows(&app, "Cancel reset");
    if name == "taste_comparison_min" {
        survey_click(&mut app, "Show new picks");
        for (i, hz) in [1000, 800, 1100].into_iter().enumerate() {
            let y = app.get_by_label(&format!("{hz} Hz   60 ms")).rect().center().y;
            assert!((app.get_all_by_label("Hear").nth(i).unwrap().rect().center().y - y).abs() < 3.);
        }
        survey_click(&mut app, "Reset ratings");
        survey_click(&mut app, "Clear all ratings");
        assert_eq!(std::fs::read(&ratings).unwrap(), b"[]");
        survey_click(&mut app, "Show newest");
        app.get_by_label("1300 Hz   60 ms");
        survey_click(&mut app, "Next set");
        rows(&app, "Next after reset");
    }
    survey_click(&mut app, "Review on panels");
    survey_click(&mut app, "C");
    let engine = app.state().test_engine();
    let staged = engine.read(|s| s.corner_patches[2].clone()).expect("three measured layers");
    for (i, cutoff) in [48, 32, 16].into_iter().enumerate() {
        assert_eq!(staged.panels[i][pn::DLPF_CUTOFF as usize], cutoff);
    }
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn taste_comparison_default() {
    taste_comparison(crate::app::DEFAULT_WINDOW, "taste_comparison");
}

#[test]
fn taste_comparison_min() {
    taste_comparison(crate::app::MIN_WINDOW, "taste_comparison_min");
}

#[test]
fn taste_comparison_plays_the_rated_panel_then_restores() {
    use ps3300_audio::{AudioHub, HubInput, Role};
    use ps3300_core::{atlas::AtlasStore, cc::panel as pn, hardware::{CcTarget, HardwarePatch}};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    use std::time::{Duration, Instant};
    for [w, h] in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let dir = std::env::temp_dir().join(format!("ps3300-hear-rating-{w}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let mut home = ProgramImage::from_patch(&HardwarePatch::default());
        home.set_ten_bit(CcTarget::Panel(0), pn::EM_ATTACK, 517);
        let fake = FakeSynth::with_panel_response(home.clone());
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let engine = Engine::start(EngineConfig {
            midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()), ..Default::default()
        });
        let deadline = Instant::now() + Duration::from_secs(4);
        // The mode is visible before the end of the worker tick that publishes
        // the restored probe image. Start the comparison from the exact buffer.
        while (!engine.status().mode_detected || engine.image_on_synth().as_ref() != Some(&home)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(engine.status().mode_detected);
        assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
        let baseline = engine.live_patch();
        let store = AtlasStore::new(Some(dir.join("atlas")));
        for mut entry in layer_fixture(&engine).entries {
            // Borrow the measured shape from RIGHT but audition on CENTER.
            let p = entry.explored.as_mut().unwrap();
            let cut = p.moved.remove("panel_2.cutoff").unwrap();
            p.moved.insert("panel_3.cutoff".into(), cut);
            entry.knobs.panels[2].cutoff = cut as f32;
            entry.knobs.panels[2].em_attack = 37. / 127.;
            entry.knobs.panels[1].cutoff = 0.1;
            store.append(None, &mut entry, 1003).unwrap();
        }
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let (input, mut writer) = HubInput::synthetic("Quiet test return", 0, 48_000);
        writer.push(&[0.001; 9600]);
        hub.insert(Role::Synth, input);
        let (stop, until_stop) = std::sync::mpsc::channel::<()>();
        let feed = std::thread::spawn(move || {
            while matches!(until_stop.recv_timeout(Duration::from_millis(10)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                writer.push(&[0.001; 480]);
            }
        });
        let library = PresetLibrary::new(dir.join("presets"));
        let server = ps3300_mcp::Ps3300McpServer::with_hub(Some(&dir), engine.clone(), library.clone(), hub.clone());
        let mut app = Harness::builder().with_size((w, h)).build_eframe(|cc| {
            Ps3300App::new(None, cc, engine.clone(), library, 3300, true).with_stage_server(server)
        });
        app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
        app.run_steps(SETTLE_STEPS);
        for label in ["Find a Sound", "My synth", "My tastes"] {
            survey_click(&mut app, label);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while app.query_all_by_label("Hear").count() != 3 && Instant::now() < deadline {
            app.step();
        }
        app.get_all_by_label("Less").nth(1).unwrap().click();
        app.run_steps(SETTLE_STEPS);
        let start = fake.received().len();
        app.get_all_by_label("Hear").nth(1).unwrap().click();
        app.run_steps(SETTLE_STEPS);
        let deadline = Instant::now() + Duration::from_secs(6);
        while (engine.status().trajectory.is_some() || fake.edit_buffer().as_ref() != Some(&home))
            && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(stop);
        feed.join().unwrap();
        let wire = fake.received_since(start);
        let notes: Vec<_> = wire.iter().filter(|m| m.len() == 3 && matches!(m[0] & 0xf0, 0x80 | 0x90)).cloned().collect();
        assert_eq!(notes, [vec![0x91, 60, 48], vec![0x81, 60, 0]], "{wire:?}");
        let start_note = wire.iter().position(|m| m == &notes[0]).unwrap();
        let stop_note = wire.iter().position(|m| m == &notes[1]).unwrap();
        for (cc, expected) in [(pn::DLPF_CUTOFF, 64), (pn::EM_ATTACK, 37)] {
            let last = wire[..start_note].iter().rev().find(|m| m.starts_with(&[0xb1, cc]));
            assert_eq!(last, Some(&vec![0xb1, cc, expected]), "{cc} at note on");
            assert!(wire[stop_note + 1..].contains(&vec![0xb1, cc, baseline.panels[1][cc as usize]]));
        }
        assert!(engine.status().held_notes.is_empty());
        assert!(engine.status().trajectory.is_none() && hub.call_private());
        assert_eq!(engine.live_patch(), baseline);
        assert_eq!(fake.edit_buffer().unwrap().diff(&home), Vec::<usize>::new());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn find_my_tastes_loads_an_empty_atlas_on_first_visit() {
    let dir = std::env::temp_dir().join(format!("ps3300-first-tastes-{}", std::process::id()));
    let engine = engine_with_ufo();
    let library = PresetLibrary::new(dir.join("presets"));
    let server = ps3300_mcp::Ps3300McpServer::new(Some(&dir), engine.clone(), library.clone());
    let mut app = Harness::builder().with_size(crate::app::DEFAULT_WINDOW).build_eframe(move |cc| {
        Ps3300App::new(None, cc, engine, library, 3300, true).with_stage_server(server)
    });
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    for label in ["Find a Sound", "My synth", "My tastes"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    let _ = app.get_by_label("Refresh takes");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while app.query_by_label("0 local ratings").is_none() && std::time::Instant::now() < deadline {
        app.step();
    }
    let _ = app.get_by_label("0 local ratings");
    let _ = app.get_by_label("Play my current sound");
}

/// The window as it stands, with its clock held at `at` seconds, later than any frame so far. The panel's
/// lamps blink by that clock, which goes on a quarter of a second each time the window is drawn. A window over
/// a synth that answers is drawn once more now and then, by the frame that the answer comes in.
fn picture_at(app: &mut Harness<'_, Ps3300App>, at: f64, name: impl Into<String>) {
    app.input_mut().time = Some(at);
    app.step();
    app.snapshot(name);
    app.input_mut().time = None;
}

/// Its pictures were seen failing with one frame more before the first press, and not with a wait 3 s longer.
fn live_find([w, h]: [f32; 2], name: &str) {
    use egui_kittest::kittest::NodeT;
    use ps3300_core::{cc::panel, hardware::{CcTarget, HardwarePatch}};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    home.set_ten_bit(CcTarget::Panel(1), panel::EM_ATTACK, 517);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()), ..Default::default()
    });
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().test_paired_survey();
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    let wait = |done: &dyn Fn() -> bool| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while !done() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(done());
    };
    wait(&|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home));
    let base = engine.live_patch();
    let before = engine.read(|s| s.history.len().0);
    app.run_steps(SETTLE_STEPS);
    for label in ["Find a Sound", "Bloom", "Show three ideas", "Try on my keys"] {
        app.get_by_label(label).scroll_to_me();
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    let sent = |attack| fake.edit_buffer().is_some_and(|i| {
        i.holds(CcTarget::Panel(0), panel::EM_ATTACK, attack)
            && i.ten_bit(CcTarget::Panel(1), panel::EM_ATTACK) == Some(517)
    });
    wait(&|| sent(29));
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    let dewdrop = app.get_by_label("Try Dewdrop").rect();
    let afterglow = app.get_by_label("Try Afterglow").rect();
    let restore = app.get_by_label("Return to original").rect();
    picture_at(&mut app, 1000.0, name);
    fake.play_key(60, true);
    wait(&|| !engine.status().keyboard_notes_seen.held.is_empty());
    app.run_steps(SETTLE_STEPS);
    assert!(app.get_by_label("Try Afterglow").accesskit_node().is_disabled());
    assert_eq!(app.get_by_label("Try Afterglow").rect(), afterglow, "playing a key moved a live target");
    assert_eq!(app.get_by_label("Return to original").rect(), restore);
    app.get_by_label("Try Afterglow").click();
    app.run_steps(SETTLE_STEPS);
    fake.play_key(60, false);
    wait(&|| engine.status().keyboard_notes_seen.held.is_empty());
    app.run_steps(SETTLE_STEPS);
    assert!(sent(29), "releasing the key must never apply a deferred choice");
    for (label, attack) in [("Try Afterglow", 34), ("Try Dewdrop", 26), ("Try Blossom", 29)] {
        let prior = engine.live_patch();
        let from = fake.received().len();
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
        wait(&|| sent(attack));
        app.run_steps(SETTLE_STEPS);
        let expected = engine.live_patch();
        wait(&|| fake.edit_buffer().is_some_and(|image| expected.diff(&prior).all(|(t, c, v)| image.holds(t, c, v))));
        let mut wanted: Vec<_> = expected.diff(&prior).map(|(t, c, v)| {
            assert_eq!(t, CcTarget::Panel(0));
            vec![0xb0, c, v]
        }).collect();
        let mut wire: Vec<_> = fake.received().into_iter().skip(from)
            .filter(|m| m.len() == 3 && m[0] & 0xf0 == 0xb0).collect();
        wanted.sort();
        wire.sort();
        assert_eq!(wire, wanted, "only the direct change may reach the port");
        assert_eq!(engine.read(|s| s.history.len().0), before + 1);
        if attack != 26 {
            assert_eq!(app.get_by_label("Try Dewdrop").rect(), dewdrop);
        }
        if attack != 34 {
            assert_eq!(app.get_by_label("Try Afterglow").rect(), afterglow);
        }
    }
    // Only the wider toolbar fits My PS-3300. Exercise the Sound idea shortcut at minimum size.
    let switch_page = |app: &mut Harness<'_, Ps3300App>| {
        if [w, h] == crate::app::DEFAULT_WINDOW {
            app.get_by_label("My PS-3300").click();
        } else {
            use eframe::egui::{Key, Modifiers};
            app.key_press_modifiers(Modifiers { command: true, shift: true, ..Default::default() }, Key::I);
        }
        app.run_steps(SETTLE_STEPS);
    };
    let trial = engine.live_patch();
    switch_page(&mut app);
    assert!(app.query_by_label("Keep edit").is_some(), "leaving Find hid a live choice");
    assert_eq!(engine.live_patch(), trial);
    assert!(sent(29));
    app.get_by_label("Return to original").click();
    app.run_steps(SETTLE_STEPS);
    wait(&|| fake.edit_buffer().as_ref() == Some(&home));
    assert_eq!(engine.live_patch(), base);
    assert_eq!(engine.read(|s| s.history.len().0), before);
    // Keep the second choice, then use the toolbar instead of the trial's Return button.
    app.get_by_label("Try on my keys").scroll_to_me();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Try on my keys").click();
    app.run_steps(SETTLE_STEPS);
    wait(&|| sent(29));
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Try Afterglow").click();
    app.run_steps(SETTLE_STEPS);
    wait(&|| sent(34));
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Keep edit").click();
    app.run_steps(SETTLE_STEPS);
    let named = app.query_by_label("Afterglow in editor").is_some();
    app.get_by_label("Undo").click();
    app.run_steps(SETTLE_STEPS);
    wait(&|| fake.edit_buffer().as_ref() == Some(&home));
    assert_eq!(engine.live_patch(), base);
    assert_eq!(engine.read(|s| s.history.len().0), before);
    assert!(app.query_by_label_contains("Kept in the editor").is_none(), "Find still says Kept after Undo");
    assert!(named && app.query_by_label("Afterglow in editor").is_none());
    app.get_by_label("Original in editor");
    app.get_by_label_contains("Redo brings back Afterglow");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    picture_at(&mut app, 2000.0, format!("{name}_undone"));
    app.get_by_label("Redo").click();
    app.run_steps(SETTLE_STEPS);
    wait(&|| sent(34));
    app.get_by_label("Afterglow in editor");
    assert!(app.query_by_label("Original in editor").is_none());
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    picture_at(&mut app, 3000.0, format!("{name}_kept"));
    app.get_by_label("Undo").click();
    app.run_steps(SETTLE_STEPS);
    wait(&|| fake.edit_buffer().as_ref() == Some(&home));
    app.get_by_label("Original in editor");
    assert_eq!(engine.read(|s| s.history.len().0), before);
    switch_page(&mut app);
    app.get_by_label("Panels");
    assert!(app.query_by_label("Close Find").is_none());
    assert!(fake.program_writes().is_empty());
    assert!(fake.received().iter().all(|m| m.len() != 3 || m[0] & 0xf0 != 0x90 || m[2] == 0));
    engine.shutdown();
}

#[test]
fn find_live_switch_on_my_keys() {
    live_find(crate::app::DEFAULT_WINDOW, "find_live");
}

#[test]
fn find_live_switch_on_my_keys_min() {
    live_find(crate::app::MIN_WINDOW, "find_live_min");
}

fn find_fine_attack([w, h]: [f32; 2], name: &str) {
    use egui_kittest::kittest::NodeT;
    use ps3300_core::{cc::panel, hardware::{CcTarget, HardwarePatch}};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    home.set_ten_bit(CcTarget::Panel(0), panel::EM_ATTACK, 517);
    home.set_ten_bit(CcTarget::Panel(1), panel::EM_ATTACK, 301);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()), ..Default::default()
    });
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().test_paired_survey();
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while engine.image_on_synth().is_none() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
    app.run_steps(SETTLE_STEPS);
    let before = fake.received().len();
    let click = |app: &mut Harness<'_, Ps3300App>, label: &str| {
        app.get_by_label(label).scroll_to_me();
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    };
    for label in ["Find a Sound", "Bloom", "Show three ideas"] {
        click(&mut app, label);
    }
    app.get_by_label_contains("fine setting of 517/1023");
    let action = "Edit LEFT Attack in 10-bit";
    app.get_by_label(action).scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    picture_at(&mut app, 1000.0, name);
    click(&mut app, action);
    let slider = eframe::egui::accesskit::Role::Slider;
    app.get_by_role_and_label(slider, "LEFT   Attack   517 to 517 / 1023");
    assert!(app.get_by_label("Try exact edit").accesskit_node().is_disabled());
    click(&mut app, "+1");
    app.get_by_role_and_label(slider, "LEFT   Attack   517 to 518 / 1023");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    picture_at(&mut app, 2000.0, format!("{name}_draft"));
    assert!(fake.received_since(before).is_empty(), "draft sent MIDI");

    // A direct return resumes the expert's draft. The Learn exercise
    // starts with Cutoff and still lets the player return to that draft.
    let revision = engine.read(|s| s.history.revision());
    for label in ["Close Find", "Find a Sound"] {
        click(&mut app, label);
    }
    app.get_by_role_and_label(slider, "LEFT   Attack   517 to 518 / 1023");
    for label in ["Close Find", "Start here", "Learn", "Hear what one dial does"] {
        click(&mut app, label);
    }
    assert!(app.query_by_label("Try exact edit").is_none(), "Learn reopened the Attack draft");
    app.get_by_label("Show three ideas");
    use eframe::egui::accesskit::Role::{ComboBox, SpinButton};
    for (role, label) in [(ComboBox, "Dial"), (SpinButton, "Low CC"), (SpinButton, "High CC")] {
        let bounds = app.get_by_role_and_label(role, label).rect();
        assert!(bounds.right() <= w, "{label} at {bounds:?} outside the {w} pt window");
    }
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    picture_at(&mut app, 3000.0, if [w, h] == crate::app::MIN_WINDOW { "find_cutoff_min" } else { "find_cutoff" });
    click(&mut app, "Show three ideas");
    app.get_by_label_contains("Lower cutoff removes high frequencies");
    app.get_by_label("Hear idea");
    click(&mut app, "10-bit");
    app.get_by_role_and_label(slider, "LEFT   Attack   517 to 518 / 1023");
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert_eq!(engine.live_patch(), home.patch());
    assert_eq!(fake.edit_buffer().as_ref(), Some(&home));
    assert!(fake.received_since(before).is_empty(), "navigation sent MIDI");

    click(&mut app, "Try exact edit");
    let wait = |app: &mut Harness<'_, Ps3300App>, label: &str| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
        while app.query_by_label_contains(label).is_none() && std::time::Instant::now() < until {
            app.run_steps(2);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.get_by_label_contains(label);
    };
    wait(&mut app, "Return to original");
    let mut idea = home.clone();
    idea.set_ten_bit(CcTarget::Panel(0), panel::EM_ATTACK, 518);
    assert_eq!(fake.edit_buffer(), Some(idea));
    click(&mut app, "Return to original");
    wait(&mut app, "Original sound restored and verified");
    assert_eq!(fake.edit_buffer(), Some(home));
    assert!(fake.program_writes().is_empty());
    assert!(fake.received().iter().all(|m| m.len() != 3 || m[0] & 0xf0 != 0x90 || m[2] == 0));
    engine.shutdown();
}

#[test]
fn find_blocked_attack() {
    find_fine_attack(crate::app::DEFAULT_WINDOW, "find_blocked_attack");
}

#[test]
fn find_blocked_attack_min() {
    find_fine_attack(crate::app::MIN_WINDOW, "find_blocked_attack_min");
}

fn shared_pitch_review([w, h]: [f32; 2], name: &str) {
    use ps3300_core::{cc::panel, codec::{Codec, OctaveFootage, ParamValue}, hardware::HardwarePatch};
    let mut app = harness((w, h));
    let mut before = HardwarePatch::default();
    for (i, scale) in [OctaveFootage::Ft8, OctaveFootage::Ft4, OctaveFootage::Ft2].into_iter().enumerate() {
        before.panels[i][panel::SG_SCALE as usize] = scale.encode(Codec::Selector(4));
    }
    before.panels[0][panel::SG_COARSE as usize] = 127;
    app.state().test_engine().write(|s| s.load_patch("three registers", before.clone()));
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.state_mut().test_pitch_reference();
    app.run_steps(SETTLE_STEPS);
    for label in ["Allow all three panels for review", "3   Review sound • silent", "Use C4 on all three"] {
        app.get_by_label(label).scroll_to_me();
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    app.get_by_label("Save movement A").scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("LEFT 65");
    let _ = app.get_by_label_contains("CENTER 60");
    let _ = app.get_by_label_contains("RIGHT 48");
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().status().trajectory.is_none());
    app.snapshot(name);
}

#[test]
fn shared_pitch_three_panel_review() {
    shared_pitch_review(crate::app::DEFAULT_WINDOW, "shared_pitch");
}

#[test]
fn shared_pitch_three_panel_review_min() {
    shared_pitch_review(crate::app::MIN_WINDOW, "shared_pitch_min");
}

fn survey_window([w, h]: [f32; 2]) -> (Harness<'static, Ps3300App>, ps3300_core::hardware::HardwarePatch) {
    use ps3300_core::{cc::panel, codec::{Codec, OctaveFootage, ParamValue}, hardware::HardwarePatch};
    let mut app = harness((w, h));
    let mut before = HardwarePatch::default();
    for (i, scale) in [OctaveFootage::Ft4, OctaveFootage::Ft8, OctaveFootage::Ft4].into_iter().enumerate() {
        before.panels[i][panel::SG_SCALE as usize] = scale.encode(Codec::Selector(4));
    }
    app.state().test_engine().write(|s| s.load_patch("survey test", before.clone()));
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    (app, before)
}

fn survey_click(app: &mut Harness<'_, Ps3300App>, label: &str) {
    app.get_by_label(label).scroll_to_me();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label(label).click();
    app.run_steps(SETTLE_STEPS);
}

fn inspect_sieve([w, h]: [f32; 2], name: &str) {
    use ps3300_core::{
        cc::panel as pn,
        hardware::{CcTarget, HardwarePatch},
    };
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    use std::time::{Duration, Instant};

    let mut patch = HardwarePatch::default();
    for (i, wave) in [0, 51, 102].into_iter().enumerate() {
        let p = &mut patch.panels[i];
        p[pn::MG1_WAVEFORM as usize] = wave;
        p[pn::AMP_MOD_ON as usize] = if i == 1 { 0 } else { 127 };
        p[pn::AMP_MOD as usize] = 42;
        p[pn::SG_MOD_ON as usize] = 127;
        p[pn::DLPF_MOD_ON as usize] = 127;
        p[pn::RESO_MG2_MOD as usize] = if i == 2 { 127 } else { 0 };
    }
    let mut home = ProgramImage::from_patch(&patch);
    let left = CcTarget::Panel(0);
    // All three depths disappear in the seven-bit view.
    for cc in [pn::AMP_MOD, pn::SG_MOD_MG1, pn::DLPF_MOD_MG1] {
        assert!(home.set_ten_bit(left, cc, 1));
    }
    assert!(home.set_ten_bit(CcTarget::Panel(1), pn::MG1_FREQ, 495));
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    let until = Instant::now() + Duration::from_secs(4);
    while (!engine.status().mode_detected || engine.image_on_synth().is_none()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
    app.run_steps(SETTLE_STEPS);
    let before = fake.received().len();
    let history = engine.read(|s| s.history.revision());
    let patch = engine.live_patch();
    for action in ["Find a Sound", "Vowel Sieve"] {
        survey_click(&mut app, action);
    }
    for label in ["VOWEL SIEVE", "10.01", "Noise", "Off", "0.1%", "57 · 7.02", "61 · 9.66", "65 · 13.29"] {
        app.get_by_label(label);
    }
    app.get_by_label_contains("1 of 3");
    app.get_by_label_contains("10-bit");
    assert!(app.query_by_label("Show three ideas").is_none());
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    for paths in [false, true] {
        if paths {
            survey_click(&mut app, "Signal paths");
            app.get_by_label("Pitch + filter");
            app.get_by_label("PINK");
            app.get_by_label_contains("MG2 sweeps");
        }
        app.remove_cursor();
        app.run_steps(SETTLE_STEPS);
        app.input_mut().time = Some(if paths { 90.0 } else { 60.0 });
        app.step();
        app.snapshot(if paths { format!("{name}_paths") } else { name.to_string() });
    }
    survey_click(&mut app, "Examples");
    for label in ["8.91", "100.0%"] {
        app.get_by_label(label);
    }
    app.get_by_label_contains("Trance Sixteenth Gate Pad");
    assert!(app.query_by_label("61 · 9.66").is_none());
    assert_eq!(app.query_all_by_label("Yours").count(), 1);
    assert_eq!(app.query_all_by_label("Factory").count(), 1);
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(110.);
    app.step();
    app.snapshot(format!("{name}_examples"));
    survey_click(&mut app, "Pulse rates");
    app.get_by_label("10.01");
    survey_click(&mut app, "Pressure Lock");
    app.get_by_label("PRESSURE LOCK");
    assert_eq!(app.query_all_by_label("Protected").count(), 2);
    survey_click(&mut app, "Vowel Sieve");
    app.get_by_label("10.01");
    survey_click(&mut app, "Duck quack");
    app.get_by_label("Show three ideas");
    assert!(app.query_by_label("Signal paths").is_none());
    assert_eq!(fake.received().len(), before);
    assert!(fake.program_writes().is_empty());
    assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
    assert_eq!(engine.live_patch(), patch);
    assert_eq!(engine.read(|s| s.history.revision()), history);
    engine.shutdown();
}

#[test]
fn vowel_sieve() {
    inspect_sieve(crate::app::DEFAULT_WINDOW, "vowel_sieve");
}

#[test]
fn vowel_sieve_min() {
    inspect_sieve(crate::app::MIN_WINDOW, "vowel_sieve_min");
}

#[test]
fn vowel_sieve_follows_editor_changes_and_keeps_cords_read_only() {
    use ps3300_core::{
        cables::{JackId, VirtualCable},
        cc::{mixer, panel as pn},
        hardware::HardwarePatch,
    };
    let (mut app, _) = survey_window(crate::app::MIN_WINDOW);
    let mut patch = HardwarePatch::default();
    for p in &mut patch.panels {
        p[pn::AMP_MOD_ON as usize] = 127;
        p[pn::AMP_MOD as usize] = 60;
    }
    patch.mixer[mixer::CH2_ON as usize] = 0;
    patch.virtual_cables.push(VirtualCable::new(JackId::Mg1Out(1), JackId::ExtMg1FreqControl(2), ""));
    let engine = app.state().test_engine().clone();
    engine.write(|s| s.load_patch("Sieve", patch.clone()));
    // Loading assigns a stable ID to the new cord.
    patch = engine.live_patch();
    app.run_steps(SETTLE_STEPS);
    for action in ["Find a Sound", "Vowel Sieve"] {
        survey_click(&mut app, action);
    }
    app.get_by_label_contains("Editor CC only");
    app.get_by_label_contains("3 of 3");
    app.get_by_label_contains("CENTER off");
    app.get_by_label_contains("Planned · LEFT MG1 OUT to CENTER EXT MG1 FREQ CONTROL");
    app.get_by_label("Check CV");
    app.get_by_label_contains("external control");
    assert_eq!(engine.live_patch(), patch);
    survey_click(&mut app, "Examples");
    app.get_by_label("Check CV");
    app.get_by_label_contains("CENTER off");
    app.get_by_label_contains("external control");

    patch.virtual_cables[0].acknowledged_by_user = true;
    patch.panels[0][pn::AMP_MOD as usize] = 0;
    engine.write(|s| s.load_patch("Sieve", patch.clone()));
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("2 of 3");
    app.get_by_label_contains("Marked · check both plugs");
    assert!(app.query_by_label_contains("Planned ·").is_none());
    survey_click(&mut app, "Pulse rates");
    app.get_by_label("Zero depth");
    patch.virtual_cables.clear();
    engine.write(|s| s.load_patch("Sieve", patch.clone()));
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Matching MG1 settings");
    assert!(app.query_by_label("Check CV").is_none());
    assert!(app.query_by_label_contains("Marked · check both plugs").is_none());
    assert_eq!(engine.live_patch(), patch);
    assert!(engine.status().trajectory.is_none());
}

fn pressure_review([w, h]: [f32; 2], name: &str) {
    use egui_kittest::kittest::NodeT;
    use ps3300_core::{
        cc::panel::EM_RELEASE,
        hardware::{CcTarget, HardwarePatch},
    };
    use ps3300_midi::{Claimant, FakeSynth, sysex::ProgramImage};
    use std::time::{Duration, Instant};
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    for (i, raw) in [717, 517, 931].into_iter().enumerate() {
        home.set_ten_bit(CcTarget::Panel(i as u8), EM_RELEASE, raw);
    }
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut()
        .set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    let until = Instant::now() + Duration::from_secs(4);
    while (!engine.status().mode_detected || engine.image_on_synth().is_none())
        && Instant::now() < until
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
    app.run_steps(SETTLE_STEPS);
    let before = fake.received().len();
    let history = engine.read(|s| s.history.revision());
    for action in ["Find a Sound", "Pressure Lock"] {
        survey_click(&mut app, action);
    }
    assert_eq!(app.query_all_by_label("Protected").count(), 2);
    survey_click(&mut app, "Allow all three panels for review");
    app.get_by_label("307");
    app.get_by_label("614");
    app.get_by_label("716");
    app.get_by_label_contains("shared curve");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(60.0);
    app.step();
    app.snapshot(name);
    survey_click(&mut app, "Current");
    app.get_by_label("Outside curve");
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    survey_click(&mut app, "Tight");
    app.get_by_label("205");
    survey_click(&mut app, "Reverse");
    app.state_mut().test_survey_path(std::path::Path::new(""));
    survey_click(&mut app, "Resonator 2");
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    survey_click(&mut app, "Release");
    assert_eq!(fake.received().len(), before);
    app.get_by_role_and_label(eframe::egui::accesskit::Role::CheckBox, "CENTER")
        .click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Protected");
    engine
        .claim_control(
            &Claimant {
                id: 9,
                label: "Another player".into(),
            },
            true,
            Duration::ZERO,
        )
        .unwrap();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Finish the current session");
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    assert!(engine.release_control(9));
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, "Open 10-bit draft");
    let slider = eframe::egui::accesskit::Role::Slider;
    app.get_by_role_and_label(slider, "LEFT   Release   717 to 716 / 1023");
    app.get_by_role_and_label(slider, "RIGHT   Release   931 to 307 / 1023");
    assert!(app.query_by_label_contains("CENTER   Release").is_none());
    // An agent can take control after the draft opened. Try must recheck.
    engine
        .claim_control(
            &Claimant {
                id: 9,
                label: "Another player".into(),
            },
            true,
            Duration::ZERO,
        )
        .unwrap();
    survey_click(&mut app, "Try exact edit");
    app.get_by_label_contains("Finish the current session");
    assert!(engine.release_control(9));
    let player_key = |down: bool| {
        fake.play_key(60, down);
        let until = Instant::now() + Duration::from_secs(3);
        while engine.status().keyboard_notes_seen.held.is_empty() == down && Instant::now() < until
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(engine.status().keyboard_notes_seen.held.is_empty(), down);
    };
    player_key(true);
    survey_click(&mut app, "Try exact edit");
    app.get_by_label_contains("Release the keys and finish playback");
    player_key(false);
    app.run_steps(SETTLE_STEPS);
    assert_eq!(fake.received().len(), before);
    assert_eq!(engine.read(|s| s.history.revision()), history);
    assert_eq!(fake.edit_buffer().as_ref(), Some(&home));
    let wait = |app: &mut Harness<'_, Ps3300App>, label: &str| {
        let until = Instant::now() + Duration::from_secs(4);
        while app.query_by_label_contains(label).is_none() && Instant::now() < until {
            app.run_steps(2);
        }
        app.get_by_label_contains(label);
    };
    survey_click(&mut app, "Try exact edit");
    wait(&mut app, "Return to original");
    let mut idea = home.clone();
    idea.set_ten_bit(CcTarget::Panel(0), EM_RELEASE, 716);
    idea.set_ten_bit(CcTarget::Panel(2), EM_RELEASE, 307);
    assert_eq!(fake.edit_buffer().as_ref(), Some(&idea));
    // A refused return must not steal the key, schedule a later change
    // or strand the draft without a return button.
    player_key(true);
    let prior = fake.received().len();
    survey_click(&mut app, "Return to original");
    app.get_by_label_contains("Release the keys and finish playback");
    player_key(false);
    app.run_steps(SETTLE_STEPS);
    assert_eq!(fake.received().len(), prior);
    assert_eq!(fake.edit_buffer().as_ref(), Some(&idea));
    survey_click(&mut app, "Return to original");
    wait(&mut app, "Original sound restored and verified");
    assert_eq!(fake.edit_buffer().as_ref(), Some(&home));
    // A fresh draft on the very same patch must still expire on a stop or reroute.
    for action in ["Describe", "Pressure Lock", "Open 10-bit draft"] {
        survey_click(&mut app, action);
    }
    assert!(
        !app.get_by_label("Try exact edit")
            .accesskit_node()
            .is_disabled()
    );
    if [w, h] == crate::app::MIN_WINDOW {
        let route = engine.route_generation();
        engine.set_global_channel(1).unwrap();
        let until = Instant::now() + Duration::from_secs(3);
        while engine.route_generation() == route && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(route, engine.route_generation());
    } else {
        engine.stop_and_panic();
    }
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Review the new starting values");
    assert!(
        app.get_by_label("Try exact edit")
            .accesskit_node()
            .is_disabled()
    );
    assert_eq!(fake.edit_buffer().as_ref(), Some(&home));
    assert!(fake.program_writes().is_empty());
    assert!(
        fake.received()
            .iter()
            .all(|m| m.len() != 3 || m[0] & 0xf0 != 0x90 || m[2] == 0)
    );
    engine.shutdown();
}

#[test]
fn pressure_lock() {
    pressure_review(crate::app::DEFAULT_WINDOW, "pressure_lock");
}

#[test]
fn pressure_lock_min() {
    pressure_review(crate::app::MIN_WINDOW, "pressure_lock_min");
}

#[test]
fn pressure_lock_without_an_image_stays_a_silent_sketch() {
    let (mut app, before) = survey_window(crate::app::MIN_WINDOW);
    app.run_steps(SETTLE_STEPS);
    for action in [
        "Find a Sound",
        "Pressure Lock",
        "Allow all three panels for review",
        "Reverse",
    ] {
        survey_click(&mut app, action);
    }
    app.get_by_label_contains("Connect and sync");
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    assert!(app.query_by_label("Try exact edit").is_none());
    assert!(app.query_by_label("Show three ideas").is_none());
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().status().trajectory.is_none());
}

fn pressure_resonators_review(size: [f32; 2], name: &str) {
    let (mut app, before) = survey_window(size);
    let dir = ps3300_core::test_dir::fresh(name);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("unit-survey.json");
    let mut survey = app.state_mut().test_survey_path(&path);
    let revision = app.state().test_engine().read(|s| s.history.revision());
    for (i, panel) in survey["panels"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        let reference = [48, 48, 72][i];
        panel["reference"] = reference.into();
        for (j, key) in panel["keys"].as_array_mut().unwrap().iter_mut().enumerate() {
            let n = 96 + j - reference;
            key["hz"] = (440. * 2_f64.powf((n as f64 - 69.) / 12.)).into();
            key["spread"] = 0.0.into();
        }
        for (k, hz) in [654.1, 1308.1, 2485.4].into_iter().enumerate() {
            let gain = [-1.55, 2.33, 3.27][i] + k as f64 * 0.1;
            panel["bands"][3 + k] = serde_json::json!([hz, gain]);
            panel["repeat"][3 + k] = serde_json::json!([hz, gain + 0.03]);
        }
    }
    app.run_steps(SETTLE_STEPS);
    for action in ["Find a Sound", "Pressure Lock", "Resonator 2"] {
        survey_click(&mut app, action);
    }
    app.get_by_label_contains("No paired survey");
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload survey");
    assert_eq!(app.query_all_by_label_contains("INT unknown").count(), 3);
    app.get_by_label_contains("654.1  -1.55");
    app.get_by_label_contains("1308.1  +2.46");
    app.get_by_label_contains("2485.4  +3.47");
    app.get_by_label_contains("H5 weaker");
    app.get_by_label_contains("72 · 16'");
    assert!(app.get_by_label_contains("2485.4  +3.50").rect().bottom() < size[1]);
    assert!(
        app.get_by_label_contains("no tail measurement")
            .rect()
            .bottom()
            < size[1]
    );
    assert!(app.query_by_label("Open 10-bit draft").is_none());
    assert!(app.query_by_label("Protected").is_none());
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(60.0);
    app.step();
    app.snapshot(name);
    survey_click(&mut app, "Low 58");
    app.get_by_label_contains("654.1  +3.27");
    survey_click(&mut app, "Mid 76");
    app.get_by_label_contains("1308.1  -1.45");
    survey_click(&mut app, "High 94");
    app.get_by_label_contains("2485.4  +2.53");
    survey_click(&mut app, "Split");
    survey["panels"][0]["r2_intensity_cc"] = serde_json::json!([89, 89]);
    survey["panels"][1]["r2_intensity_cc"] = serde_json::json!([108, 89]);
    survey["panels"][2]["repeat"][5] = serde_json::json!([2616.3, 3.60]);
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload survey");
    app.get_by_label_contains("INT 89");
    app.get_by_label_contains("INT changed");
    app.get_by_label_contains("H19 / H20");
    app.get_by_label_contains("2616.3  +3.60");
    assert!(app.query_by_label_contains("H19 stronger").is_none());
    survey["panels"][1]["repeat"][4] = serde_json::json!([1271.0, 3.02]);
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload survey");
    app.get_by_label_contains("Check CENTER Resonator 2");
    assert!(app.query_by_label_contains("2616.3").is_none());
    survey["panels"][2]["sources"][0] = survey["panels"][0]["sources"][0].clone();
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload survey");
    app.get_by_label_contains("RIGHT reuses a recording");
    assert!(app.query_by_label_contains("2616.3").is_none());
    survey_click(&mut app, "Release");
    assert_eq!(app.query_all_by_label("Protected").count(), 2);
    let e = app.state().test_engine();
    assert_eq!(e.live_patch(), before);
    assert_eq!(e.read(|s| s.history.revision()), revision);
    assert!(e.status().trajectory.is_none());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn pressure_lock_r2() {
    pressure_resonators_review(crate::app::DEFAULT_WINDOW, "pressure_lock_r2");
}

#[test]
fn pressure_lock_r2_min() {
    pressure_resonators_review(crate::app::MIN_WINDOW, "pressure_lock_r2_min");
}

fn gridfall_review([w, h]: [f32; 2], name: &str) {
    use ps3300_core::{cc::panel, hardware::{CcTarget, HardwarePatch}};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    use std::time::{Duration, Instant};

    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    assert!(home.set_ten_bit(CcTarget::Panel(1), panel::MG1_FREQ, 495));
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    let mut app = harness_with((w, h), engine.clone());
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    let until = Instant::now() + Duration::from_secs(4);
    while (!engine.status().mode_detected || engine.image_on_synth().is_none()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
    let dir = ps3300_core::test_dir::fresh(name);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("unit-survey.json");
    let mut survey = app.state_mut().test_survey_path(&path);
    let unison = survey.clone();
    survey["panels"][2]["reference"] = 72.into();
    for k in survey["panels"][2]["keys"].as_array_mut().unwrap() {
        k["hz"] = (k["hz"].as_f64().unwrap() / 4.).into();
    }
    app.run_steps(SETTLE_STEPS);
    let before = fake.received().len();
    let history = engine.read(|s| s.history.revision());
    let patch = engine.live_patch();
    for label in ["Find a Sound", "My synth", "My measurements", "Gridfall"] {
        survey_click(&mut app, label);
    }
    app.get_by_label_contains("No paired survey");
    assert!(app.query_by_label("Same keys").is_none());
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload");
    app.get_by_label("GRIDFALL");
    assert_eq!(app.query_all_by_label("60 + 67").count(), 3);
    app.get_by_label("Overlap");
    survey_click(&mut app, "CENTER down");
    app.get_by_label("48 + 55");
    app.get_by_label("C3 + G3");
    app.get_by_label("130.81 / 196.00");
    app.get_by_label("RIGHT   499 cents   CENTER   499 cents   LEFT");
    assert_eq!(app.query_all_by_label("499 cents gap").count(), 2);
    assert_eq!(app.query_all_by_label("60 + 67").count(), 2);
    app.get_by_label_contains("SCALE differs");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(60.);
    app.step();
    app.snapshot(name);
    survey_click(&mut app, "Choose a fifth");
    survey_click(&mut app, "C3 and G3");
    app.get_by_label_contains("CENTER would need C2");
    assert!(app.query_by_label("48 + 55").is_none());
    survey_click(&mut app, "LEFT up");
    app.get_by_label("60 + 67");
    assert_eq!(app.query_all_by_label("48 + 55").count(), 2);
    survey_click(&mut app, "Choose a fifth");
    survey_click(&mut app, "F6 and C7");
    app.get_by_label_contains("LEFT would need C8");
    survey_click(&mut app, "Same keys");
    assert_eq!(app.query_all_by_label("89 + 96").count(), 3);
    // A different register at the same path invalidates all previous estimates.
    std::fs::write(&path, unison.to_string()).unwrap();
    survey_click(&mut app, "Reload");
    assert_eq!(app.query_all_by_label("60 + 67").count(), 3);
    assert_eq!(app.query_all_by_label("Overlap").count(), 3);
    app.get_by_label("All three panels share a register.");
    assert!(app.query_by_label_contains("cents gap").is_none());
    std::fs::write(&path, "{}").unwrap();
    survey_click(&mut app, "Reload");
    assert!(app.query_by_label("GRIDFALL").is_none());
    assert!(app.query_by_label("60 + 67").is_none());
    assert!(fake.received_since(before).is_empty());
    assert!(fake.program_writes().is_empty());
    assert_eq!(engine.image_on_synth().as_ref(), Some(&home));
    assert_eq!(engine.live_patch(), patch);
    assert_eq!(engine.read(|s| s.history.revision()), history);
    engine.shutdown();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn gridfall() {
    gridfall_review(crate::app::DEFAULT_WINDOW, "gridfall");
}

#[test]
fn gridfall_min() {
    gridfall_review(crate::app::MIN_WINDOW, "gridfall_min");
}

fn twin_moon_review(size: [f32; 2], name: &str) {
    let (mut app, before) = survey_window(size);
    let dir = ps3300_core::test_dir::fresh(name);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("unit-survey.json");
    let mut survey = app.state_mut().test_missing_survey(&path);
    // Synthetic, with RIGHT two octaves lower and the editor deliberately mismatched.
    for (i, panel) in survey["panels"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        let reference = [48, 48, 72][i];
        panel["reference"] = reference.into();
        for (j, key) in panel["keys"].as_array_mut().unwrap().iter_mut().enumerate() {
            let n = 96 + j - reference;
            let base = 440. * 2_f64.powf((n as f64 - 69.) / 12.);
            let hz = match n {
                65 => [350., 353., 351.][i],
                59 => [246., 248.7, 247.][i],
                _ => base,
            };
            key["hz"] = hz.into();
            key["cents"] = (1200. * (hz / base).log2()).into();
        }
    }
    std::fs::write(&path, survey.to_string()).unwrap();
    let revision = app.state().test_engine().read(|s| s.history.revision());
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, "My synth");
    survey_click(&mut app, "My measurements");
    survey_click(&mut app, "Reload");
    survey_click(&mut app, "Twin Moon");
    app.get_by_label("Closest F4");
    app.get_by_label("Next B3");
    app.get_by_label("F6");
    app.get_by_label_contains("SCALE differs");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(60.0);
    app.step();
    app.snapshot(name);
    survey_click(&mut app, "Next B3");
    app.get_by_label("B5");
    assert!(app.query_by_label("F6").is_none());
    survey_click(&mut app, "Set up XY");
    survey_click(&mut app, "Back to My synth");
    app.get_by_label("B5");
    assert!(app.query_by_label("F6").is_none());
    survey_click(&mut app, "Compare shared pitches");
    survey_click(&mut app, "C3    3.00 Hz off");
    app.get_by_label_contains("Outside target");
    survey_click(&mut app, "Closest F4");
    app.get_by_label("F6");
    // Recompute on a replacement even if the path and route stay the same.
    survey["panels"][0]["keys"][17]["spread"] = 12.0.into();
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload");
    app.get_by_label("Closest B3");
    app.get_by_label("B5");
    assert!(app.query_by_label("Closest F4").is_none());
    // An unreadable replacement must also clear the previous estimates.
    survey["panels"][2]["sources"][0] = survey["panels"][0]["sources"][0].clone();
    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload");
    app.get_by_label_contains("RIGHT reuses a recording");
    assert!(app.query_by_label_contains("Closest ").is_none());
    assert!(app.query_by_label_contains("TWIN MOON SONAR").is_none());
    let e = app.state().test_engine();
    assert_eq!(e.live_patch(), before);
    assert_eq!(e.read(|s| s.history.revision()), revision);
    assert!(e.status().trajectory.is_none());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn twin_moon() {
    twin_moon_review(crate::app::DEFAULT_WINDOW, "twin_moon");
}

#[test]
fn twin_moon_min() {
    twin_moon_review(crate::app::MIN_WINDOW, "twin_moon_min");
}

fn survey_recovery(size: [f32; 2], name: &str) {
    use egui_kittest::kittest::NodeT;
    let (mut app, before) = survey_window(size);
    let dir = ps3300_core::test_dir::fresh(name);
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("unit-survey.json");
    let survey = app.state_mut().test_missing_survey(&path);
    let revision = app.state().test_engine().read(|s| s.history.revision());
    let review = "3   Review sound • silent";
    let (a, b) = ("A   Play standard", "B   Play my synth");
    let inspect = |app: &Harness<'_, Ps3300App>, selected| {
        assert_eq!(app.state().test_wav_choice(), ("paired_A.wav", selected));
        let e = app.state().test_engine();
        assert_eq!(e.live_patch(), before);
        assert_eq!(e.read(|s| s.history.revision()), revision);
        assert!(e.status().trajectory.is_none());
    };
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, "Allow all three panels for review");
    survey_click(&mut app, review);
    inspect(&app, false);
    assert!(!app.get_by_label(a).accesskit_node().is_disabled());
    assert!(app.get_by_label(b).accesskit_node().is_disabled());
    assert!(app.query_by_label_contains("No paired survey").is_some(), "B is disabled without explaining the missing survey");
    app.get_by_label("Open folder");
    assert!(app.get_by_label("Use my synth").accesskit_node().is_disabled());
    let mut bad = survey.clone();
    bad["panels"][1]["sources"][1] = bad["panels"][0]["sources"][0].clone();
    std::fs::write(&path, bad.to_string()).unwrap();
    survey_click(&mut app, "Reload survey");
    assert!(app.query_by_label(a).is_none());
    survey_click(&mut app, review);
    app.get_by_label(b).scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("CENTER reuses a recording");
    assert!(!app.get_by_label(a).accesskit_node().is_disabled());
    assert!(app.get_by_label(b).accesskit_node().is_disabled());
    inspect(&app, false);
    app.snapshot(name);

    std::fs::write(&path, survey.to_string()).unwrap();
    survey_click(&mut app, "Reload survey");
    inspect(&app, false);
    assert!(app.query_by_label(b).is_none());
    assert!(app.query_by_label_contains("reuses a recording").is_none());
    assert!(app.query_by_label("Open folder").is_none());
    app.get_by_label_contains("only if you measured");
    survey_click(&mut app, review);
    assert!(app.get_by_label(b).accesskit_node().is_disabled());
    survey_click(&mut app, "Use my synth");
    assert!(app.query_by_label(b).is_none());
    survey_click(&mut app, review);
    assert!(!app.get_by_label(b).accesskit_node().is_disabled());
    app.get_by_label_contains("Survey adjusts R1");
    inspect(&app, true);
    // Even the same report on the same route requires fresh permission.
    survey_click(&mut app, "Reload survey");
    assert!(app.query_by_label(b).is_none());
    inspect(&app, false);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
fn wav_survey_recovery() {
    survey_recovery(crate::app::DEFAULT_WINDOW, "wav_survey_recovery");
}

#[test]
fn wav_survey_recovery_min() {
    survey_recovery(crate::app::MIN_WINDOW, "wav_survey_recovery_min");
}

/// Open B's guide, follow the cyan control on the main panel and check
/// a fresh review. Do it with B unavailable at first and mixer issues too.
fn tuning_guide_window(size: [f32; 2], name: &str) {
    use eframe::egui;
    use egui_kittest::kittest::NodeT;
    use ps3300_core::{cc::{panel, mixer}, codec::{Codec, OctaveFootage, ParamValue}};
    let (mut app, mut before) = survey_window(size);
    before.panels[0][panel::SG_SCALE as usize] = OctaveFootage::Ft8.encode(Codec::Selector(4));
    // Even at the measured register the second panel would need FINE.
    before.panels[1][panel::SG_FINE as usize] = 48;
    let e = app.state().test_engine().clone();
    e.write(|s| s.load_patch("survey in another octave", before.clone()));
    app.state_mut().test_survey_reference();
    app.run_steps(SETTLE_STEPS);
    let revision = e.read(|s| s.history.revision());
    let review = "3   Review sound • silent";
    let guide = "Check tuning for B";
    let b = "B   Play my synth";
    for control in ["Use my synth", "Allow all three panels for review", review] {
        survey_click(&mut app, control);
    }
    assert!(app.get_by_label(b).accesskit_node().is_disabled());
    assert!(!app.get_by_label("A   Play standard").accesskit_node().is_disabled());
    assert!(app.query_by_label(guide).is_some(), "No path from a mismatched survey to B");
    survey_click(&mut app, guide);
    app.get_by_label_contains("Review again").scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    let marked = |h: &Harness<'_, Ps3300App>, panel: usize, control| {
        let center = h.get_by_label(&format!("{} {control}", ["LEFT", "CENTER", "RIGHT"][panel - 1])).rect().center();
        h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c)
            if c.stroke.color == crate::widgets::VFD_CYAN && c.center.distance(center) < 1.))
    };
    app.get_by_label_contains("LEFT   SCALE 8' to 4'");
    app.get_by_label_contains("CENTER   SCALE 8' to 4'");
    app.get_by_label_contains("CC 64");
    app.get_by_label_contains("RIGHT   No change for this clip");
    assert!(marked(&app, 1, "SCALE") && !marked(&app, 1, "FINE"));
    assert!(marked(&app, 2, "SCALE") && marked(&app, 2, "FINE"));
    let scale = app.get_by_label("CENTER SCALE").rect();
    assert!(app.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c)
        if c.stroke.color == crate::widgets::VFD_CYAN && c.center.distance(scale.center()) < 1.
            && c.radius < 0.44 * scale.width())), "keep the ring inside the four SCALE labels");
    assert!(!marked(&app, 3, "SCALE") && !marked(&app, 3, "FINE"));
    assert_eq!(app.state().test_wav_choice(), ("paired_A.wav", true));
    assert_eq!(e.live_patch(), before);
    assert_eq!(e.read(|s| s.history.revision()), revision);
    assert!(e.status().trajectory.is_none());
    app.snapshot(name);
    // The player moves one control. The app must not apply any other suggestion.
    app.get_by_label("LEFT SCALE").click();
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label(b).is_none());
    assert!(!marked(&app, 2, "SCALE"));
    let mut changed = before.clone();
    changed.panels[0][panel::SG_SCALE as usize] = OctaveFootage::Ft4.encode(Codec::Selector(4));
    assert_eq!(e.live_patch(), changed);
    survey_click(&mut app, review);
    assert!(!app.get_by_label(b).accesskit_node().is_disabled());
    app.get_by_label_contains("Survey adjusts R1");
    assert!(!marked(&app, 1, "SCALE"));
    assert_eq!(e.live_patch(), changed);
    // Follow the other panel's suggestion too. Every edit still belongs
    // to the musician, and all must be reversible with ordinary Undo.
    app.get_by_label("CENTER SCALE").click();
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, review);
    assert!(marked(&app, 2, "FINE") && !marked(&app, 2, "SCALE"));
    let fine = app.get_by_label("CENTER FINE").rect().center();
    app.hover_at(fine);
    app.run_steps(2);
    for _ in 0..2 {
        app.key_press(egui::Key::ArrowUp);
        app.run_steps(SETTLE_STEPS);
    }
    changed.panels[1][panel::SG_FINE as usize] = 64;
    changed.panels[1][panel::SG_SCALE as usize] = OctaveFootage::Ft4.encode(Codec::Selector(4));
    assert_eq!(e.live_patch(), changed);
    survey_click(&mut app, review);
    assert!(app.query_by_label(guide).is_none());
    assert_eq!(app.get_all_by_label_contains("Survey adjusts R1").count(), 2);
    assert!(!app.get_by_label(b).accesskit_node().is_disabled());
    assert!(e.status().trajectory.is_none());
    for _ in 0..3 {
        app.get_by_label("Undo").click();
        app.run_steps(SETTLE_STEPS);
    }
    app.get_by_label("Undo").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(e.live_patch(), before);
    before.mixer[mixer::CH_ON[1] as usize] = 0;
    e.write(|s| s.load_patch("quiet mixer", before.clone()));
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, review);
    app.get_by_label(guide);
    assert!(app.get_by_label(b).accesskit_node().is_disabled());
    assert!(app.get_by_label("A   Play standard").accesskit_node().is_disabled());
    assert!(e.status().trajectory.is_none());
    assert_eq!(e.live_patch(), before);
    survey_click(&mut app, "Use my synth");
    survey_click(&mut app, review);
    assert!(app.query_by_label(guide).is_none());
    assert!(!marked(&app, 1, "SCALE"));
}

#[test]
fn wav_tuning_guide() {
    tuning_guide_window(crate::app::DEFAULT_WINDOW, "wav_tuning_guide");
}

#[test]
fn wav_tuning_guide_min() {
    tuning_guide_window(crate::app::MIN_WINDOW, "wav_tuning_guide_min");
}

#[test]
fn compare_saved_takes_starts_unmeasured() {
    let (mut app, before) = survey_window(crate::app::MIN_WINDOW);
    app.state_mut().test_pitch_reference();
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, "Compare takes");
    app.get_by_label_contains("Unmeasured");
    assert!(app.query_by_label("3   Review sound • silent").is_none());
    survey_click(&mut app, "Back to draft");
    app.get_by_label("3   Review sound • silent");
    assert_eq!(app.state().test_engine().live_patch(), before);
}

fn saved_takes_window(size: [f32; 2], name: &str) {
    use eframe::egui::accesskit::Role;
    let (mut app, before) = survey_window(size);
    let engine = app.state().test_engine().clone();
    let revision = engine.read(|s| s.history.revision());
    app.state_mut().test_pitch_reference();
    app.run_steps(SETTLE_STEPS);
    survey_click(&mut app, "Compare takes");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.snapshot(format!("{name}_choose"));

    struct Files(std::path::PathBuf);
    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = ps3300_core::test_dir::fresh(name);
    std::fs::create_dir(&dir).unwrap();
    let dir = Files(dir);
    let paths = app.state().test_write_comparison(&dir.0);
    let editor = Role::MultilineTextInput;
    app.get_by_role(editor).focus();
    app.step();
    app.get_by_role(editor).type_text(&paths);
    app.run_steps(SETTLE_STEPS);
    let check = |app: &mut Harness<'_, Ps3300App>| {
        survey_click(app, "Check paths");
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while app.query_by_label("Next gap").is_none() {
            assert!(app.query_by_label("Check paths").is_none(), "comparison rejected");
            assert!(std::time::Instant::now() < until, "comparison stalled");
            std::thread::sleep(std::time::Duration::from_millis(20));
            app.run_steps(2);
        }
        app.get_by_label_contains("B missed some frames");
    };
    check(&mut app);
    survey_click(&mut app, "Next gap");
    app.get_by_label_contains("A 2/2   B 1/2");
    app.get_by_label("Back to draft").scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(60.);
    app.step();
    app.snapshot(name);
    survey_click(&mut app, "Notes and evidence");
    app.get_by_label_contains("Accepted keys   LEFT 48   CENTER 48   RIGHT 72");
    survey_click(&mut app, "Back to draft");
    app.get_by_label("3   Review sound • silent");
    survey_click(&mut app, "Compare takes");
    app.get_by_label_contains("Unmeasured");
    assert!(app.query_by_label("Next gap").is_none());

    // A native selection replaces the old pasted list. A cancelled
    // selection leaves it alone, and a moved file can be put back and
    // checked again without selecting every WAV a second time.
    app.get_by_role(editor).focus();
    app.step();
    app.get_by_role(editor).type_text("old.wav");
    app.run_steps(SETTLE_STEPS);
    let selected: Vec<_> = paths.lines().map(std::path::PathBuf::from).collect();
    let short = paths.lines().take(3).collect::<Vec<_>>().join("\n");
    app.state_mut().test_take_selection(Some(selected[..3].to_vec()));
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Selected 3 files");
    assert_eq!(app.get_by_role(editor).value().as_deref(), Some(short.as_str()));
    app.state_mut().test_take_selection(None);
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.get_by_role(editor).value().as_deref(), Some(short.as_str()));
    let moved = dir.0.join("moved.wav");
    std::fs::rename(&selected[0], &moved).unwrap();
    app.state_mut().test_take_selection(Some(selected.clone()));
    let wait = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.query_by_label_contains("take-1700000000000000000.wav").is_none() {
        assert!(std::time::Instant::now() < wait, "missing file was not reported");
        app.run_steps(2);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.get_by_role(editor).value().as_deref(), Some(paths.as_str()));
    let why = app.get_by_label("Can’t find take-1700000000000000000.wav.").rect();
    let retry = app.get_by_label("Check paths").rect();
    assert!(why.bottom().max(retry.bottom()) < size[1], "{why:?}, {retry:?}");
    std::fs::rename(moved, &selected[0]).unwrap();
    check(&mut app);
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert!(engine.status().trajectory.is_none());
}

#[test]
fn compare_saved_takes_window() {
    saved_takes_window(crate::app::DEFAULT_WINDOW, "phrase_coverage");
}

#[test]
fn compare_saved_takes_window_min() {
    saved_takes_window(crate::app::MIN_WINDOW, "phrase_coverage_min");
}

/// Use the original private archive explicitly. Both sources have the same
/// duration and panel keys. Neither may be substituted for the other.
#[test]
#[ignore = "needs the player's original Motion37 recordings and VocalSet sources"]
fn check_saved_motion37_in_window() {
    use eframe::egui::accesskit::Role;
    use std::{path::PathBuf, time::{Duration, Instant}};
    let path = |name| PathBuf::from(std::env::var_os(name).expect("Set both local archive paths"));
    let takes = path("PS3300_MOTION37_DIR");
    let full = path("PS3300_VOCALSET_FULL");
    let wait = |app: &mut Harness<'_, Ps3300App>, label: &str| {
        let until = Instant::now() + Duration::from_secs(120);
        while app.query_by_label_contains(label).is_none() {
            assert!(Instant::now() < until, "waiting for {label}");
            std::thread::sleep(Duration::from_millis(75));
            app.step();
        }
        app.run_steps(SETTLE_STEPS);
    };
    let captures = |group| {
        let mut files = std::fs::read_dir(&takes).unwrap().filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|path| path.extension().is_some_and(|e| e == "wav")
                && path.file_name().unwrap().to_string_lossy().starts_with(&format!("Motion37-{group}37")))
            .collect::<Vec<_>>();
        files.sort();
        assert_eq!(files.len(), 6);
        files.iter().map(|p| p.to_str().unwrap()).collect::<Vec<_>>().join("\n")
    };
    for (source, own, other, size, totals) in [
        ("female1/excerpts/spoken/f1_row_spoken.wav", 'F', 'M', crate::app::DEFAULT_WINDOW, "69/117 voiced frames in all takes  ·  37 missed by all"),
        ("male1/excerpts/spoken/m1_row_spoken.wav", 'M', 'F', crate::app::MIN_WINDOW, "141/149 voiced frames in all takes  ·  4 missed by all"),
    ] {
        let (mut app, before) = survey_window(size);
        app.state_mut().test_reference_path(&full.join(source));
        app.run_steps(SETTLE_STEPS);
        survey_click(&mut app, "Analyze path");
        wait(&mut app, "Compare takes");
        for group in [other, own] {
            survey_click(&mut app, "Compare takes");
            let editor = Role::MultilineTextInput;
            app.get_by_role(editor).focus();
            app.step();
            app.get_by_role(editor).type_text(&captures(group));
            app.run_steps(SETTLE_STEPS);
            survey_click(&mut app, "Check paths");
            if group == other {
                wait(&mut app, "cutoff differs");
                assert!(app.query_by_label("Next gap").is_none());
            } else {
                wait(&mut app, totals);
                app.get_by_label_contains("B missed some frames");
                survey_click(&mut app, "Next gap");
                app.get_by_label("Back to draft").scroll_to_me();
                app.remove_cursor();
                app.run_steps(SETTLE_STEPS);
                if let Some(dir) = std::env::var_os("PS3300_REVIEW_PNG_DIR") {
                    let image = PathBuf::from(dir).join(format!("coverage-{own}.png"));
                    assert!(!image.exists());
                    app.render().unwrap().save(image).unwrap();
                }
                survey_click(&mut app, "Notes and evidence");
                app.get_by_label_contains("Accepted keys   LEFT 48   CENTER 48   RIGHT 72");
            }
            survey_click(&mut app, "Back to draft");
        }
        assert_eq!(app.state().test_engine().live_patch(), before);
    }
}

fn recover_missing_wav(size: [f32; 2], name: &str) {
    use eframe::egui::accesskit::Role;
    use std::time::{Duration, Instant};

    let (mut app, before) = survey_window(size);
    let engine = app.state().test_engine().clone();
    let revision = engine.read(|s| s.history.revision());
    let missing = "../../corpus/voice/Vocal take.wav";
    app.state_mut().test_reference_path(std::path::Path::new(missing));
    let survey = ps3300_core::test_dir::fresh(name);
    app.state_mut().test_survey_path(&survey);
    app.run_steps(SETTLE_STEPS);
    let analyze = |app: &mut Harness<'_, Ps3300App>| {
        survey_click(app, "Analyze path");
        let until = Instant::now() + Duration::from_secs(25);
        while app.query_by_label("Analyze path").is_none() {
            assert!(Instant::now() < until, "waiting for WAV analysis");
            std::thread::sleep(Duration::from_millis(20));
            app.run_steps(2);
        }
        app.run_steps(SETTLE_STEPS);
    };
    analyze(&mut app);
    let review = "3   Review sound • silent";
    assert!(app.query_by_label(review).is_none());
    assert!(app.query_by_label_contains("WAV not found").is_some(), "missing WAV has no recovery guidance");
    app.get_by_label("Paste the new path, then click Analyze path.");
    app.get_by_label("Replace path").scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.input_mut().time = Some(60.);
    app.step();
    app.snapshot(name);

    survey_click(&mut app, "Replace path");
    let field = app.get_by_role_and_label(Role::TextInput, "Reference WAV path");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some(missing));
    let replacement = "../../corpus/voice/paired_A.wav";
    field.type_text(replacement);
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.get_by_label("Reference WAV path").value().as_deref(), Some(replacement));
    assert!(app.query_by_label("Replace path").is_none());
    assert!(app.query_by_label_contains("WAV not found").is_none());
    assert!(app.query_by_label(review).is_none());
    analyze(&mut app);
    app.get_by_label_contains("voiced frames");
    survey_click(&mut app, review);
    app.get_by_label("Compare three ideas");
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
}

#[test]
fn find_missing_wav() {
    recover_missing_wav(crate::app::DEFAULT_WINDOW, "find_missing_wav");
}

#[test]
fn find_missing_wav_min() {
    recover_missing_wav(crate::app::MIN_WINDOW, "find_missing_wav_min");
}

fn find_late_vowel(size: [f32; 2], name: &str) {
    use egui_kittest::kittest::NodeT;
    let (mut app, before) = survey_window(size);
    let e = app.state().test_engine().clone();
    let revision = e.read(|s| s.history.revision());
    let src = std::path::Path::new("../../corpus/voice/sing1.wav");
    app.state_mut().test_reference_path(src);
    // Use a fixed empty survey location so the owner's profile never reaches the snapshot.
    let temp = ps3300_core::test_dir::fresh(name);
    app.state_mut().test_survey_path(&temp);
    app.run_steps(SETTLE_STEPS);
    let wait = |app: &mut Harness<'_, Ps3300App>, label: &str| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(25);
        loop {
            app.run_steps(2);
            if app.query_by_label_contains(label).is_some() { break; }
            assert!(app.query_by_label_contains("No steady").is_none() || label == "No steady",
                "missed the late vowel");
            assert!(std::time::Instant::now() < until, "waiting for {label}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        app.run_steps(SETTLE_STEPS);
    };
    survey_click(&mut app, "Analyze path");
    wait(&mut app, "voiced frames");
    let section = "11.0 to 25.0 s";
    app.get_by_label(section);
    assert!(app.query_by_label_contains("First pitch near 18.6 s").is_some(),
        "the section starts at 11 s, but the voice comes in much later");
    assert!(app.get_by_label("Later section").accesskit_node().is_disabled());
    survey_click(&mut app, "Allow all three panels for review");
    survey_click(&mut app, "3   Review sound • silent");
    app.get_by_label_contains("4000 ms from first voiced sound");
    app.get_by_label("A   Play standard");
    survey_click(&mut app, "Earlier section");
    assert!(app.query_by_label("A   Play standard").is_none());
    wait(&mut app, "No steady");
    app.get_by_label("0.0 to 15.0 s");
    assert!(app.query_by_label_contains("First pitch near").is_none());
    assert!(app.get_by_label("Earlier section").accesskit_node().is_disabled());
    assert!(app.query_by_label("3   Review sound • silent").is_none());
    survey_click(&mut app, "Later section");
    wait(&mut app, "voiced frames");
    assert!(app.query_by_label("A   Play standard").is_none());
    assert!(app.query_by_label_contains("No steady").is_none());
    assert!(app.query_by_label("Allow all three panels for review").is_none());
    app.get_by_label(section).scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    // The analysis worker takes a variable number of frames. Photograph
    // all seven front-panel modulation lamps at the same phase every run.
    app.input_mut().time = Some(60.0);
    app.step();
    assert_eq!(e.live_patch(), before);
    assert_eq!(e.read(|s| s.history.revision()), revision);
    assert!(e.status().trajectory.is_none());
    app.snapshot(name);
}

#[test]
fn find_a_late_vowel() {
    find_late_vowel(crate::app::DEFAULT_WINDOW, "find_a_late_vowel");
}

#[test]
fn find_a_late_vowel_min() {
    find_late_vowel(crate::app::MIN_WINDOW, "find_a_late_vowel_min");
}

fn find_survey_keys([w, h]: [f32; 2], name: &str) {
    use eframe::egui;
    use egui_kittest::kittest::NodeT;
    let (mut app, before) = survey_window([w, h]);
    app.state_mut().test_survey_reference();
    app.run_steps(SETTLE_STEPS);
    let click = survey_click;
    for label in ["Use my synth", "Allow all three panels for review", "3   Review sound • silent"] {
        click(&mut app, label);
    }
    app.get_by_label("B   Play my synth").scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    for row in ["LEFT 48 (C3)", "CENTER 60 (C4)", "RIGHT 48 (C3)", "Survey adjusts R1",
                "Standard · surveyed at MIDI 48", "Standard · same targets"] {
        assert!(app.query_by_label_contains(row).is_some(), "missing {row} in the silent review");
    }
    assert!(!app.get_by_label("B   Play my synth").accesskit_node().is_disabled());
    app.get_by_label("Static sound · play your own keys");
    assert!(app.query_by_label_contains("and short decay where measured").is_none());
    app.snapshot(name);
    // Recreate a change at the mixer. Both blockers must be visible at once.
    use ps3300_core::cc::mixer;
    let mut blocked = before.clone();
    blocked.mixer[mixer::CH_ON[1] as usize] = 0;
    blocked.mixer[mixer::CH_VOLUME[2] as usize] = 0;
    app.state().test_engine().write(|s| s.load_patch("quiet mixer", blocked.clone()));
    app.run_steps(SETTLE_STEPS);
    click(&mut app, "3   Review sound • silent");
    let reason = "CENTER off · RIGHT below 10%";
    assert!(app.query_by_label_contains(reason).is_some(), "missing {reason}");
    let rings = |h: &Harness<'_, Ps3300App>| {
        ["CH-1 SIGNAL", "CH-1 VOLUME", "CH-2 SIGNAL", "CH-2 VOLUME", "CH-3 SIGNAL", "CH-3 VOLUME"]
            .map(|name| {
                let center = h.get_by_label(&format!("PSU-3302 {name}")).rect().center();
                h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c)
                    if c.stroke.color == crate::widgets::VFD_CYAN && c.center.distance(center) < 1.))
            })
    };
    app.get_by_label_contains("CH-2 SIGNAL · CH-3 VOLUME");
    assert_eq!(rings(&app), [false, false, true, false, false, true]);
    app.get_by_label_contains(reason).scroll_to_me();
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    for action in ["A   Play standard", "B   Play my synth"] {
        assert!(app.get_by_label(action).accesskit_node().is_disabled());
    }
    click(&mut app, "Mixer close-up");
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    let zoom_switch = app.get_by_label("Mixer close-up CH-2 SIGNAL").rect();
    assert!(zoom_switch.width() >= 24. && zoom_switch.height() >= 36.);
    let knob = app.get_by_label("Mixer close-up CH-3 VOLUME").rect();
    assert!(knob.width() >= 64.);
    // A 21-point skirt and ticks starting four points outside it. Keep the
    // cue inside those ticks so it never runs through the printed numerals.
    assert!(app.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c)
        if c.stroke.color == crate::widgets::VFD_CYAN && c.center.distance(knob.center()) < 1.
            && (22.0..=24.0).contains(&c.radius))), "the enlarged ring must clear the numerals");
    assert!(zoom_switch.bottom() < h && zoom_switch.top() > 0.);
    app.snapshot(format!("{name}_mixer"));
    assert_eq!(app.state().test_engine().live_patch(), blocked);
    // Fix one channel using the actual switch. The old review must be revoked,
    // but the remaining level cue must stay while the musician adjusts it.
    app.get_by_label("Mixer close-up CH-2 SIGNAL").click();
    app.run_steps(SETTLE_STEPS);
    blocked.mixer[mixer::CH_ON[1] as usize] = 127;
    assert_eq!(app.state().test_engine().live_patch(), blocked);
    assert!(app.query_by_label("A   Play standard").is_none());
    app.get_by_label_contains("RIGHT below 10%");
    assert!(app.query_by_label_contains("CENTER off").is_none());
    assert_eq!(rings(&app), [false, false, false, false, false, true]);
    let at = app.get_by_label("Mixer close-up CH-3 VOLUME").rect().center();
    app.hover_at(at);
    app.run_steps(2);
    for value in [8, 16] {
        app.key_press(egui::Key::ArrowUp);
        app.run_steps(SETTLE_STEPS);
        blocked.mixer[mixer::CH_VOLUME[2] as usize] = value;
        assert_eq!(app.state().test_engine().live_patch(), blocked);
        assert_eq!(rings(&app), [false, false, false, false, false, value == 8]);
    }
    assert!(app.query_by_label_contains("RIGHT below 10%").is_none());
    assert_eq!(app.get_by_label("Mixer close-up CH-3 VOLUME").rect().center(), at);
    click(&mut app, "Close mixer");
    assert!(app.query_by_label("Mixer close-up CH-2 SIGNAL").is_none());
    click(&mut app, "3   Review sound • silent");
    assert!(!app.get_by_label("A   Play standard").accesskit_node().is_disabled());
    assert!(!app.get_by_label("B   Play my synth").accesskit_node().is_disabled());
    assert_eq!(app.state().test_engine().live_patch(), blocked);
    assert!(app.state().test_engine().status().trajectory.is_none());
    app.state().test_engine().write(|s| s.load_patch("survey test", before.clone()));
    app.run_steps(SETTLE_STEPS);
    click(&mut app, "Use my synth");
    click(&mut app, "3   Review sound • silent");
    assert!(app.query_by_label_contains("Survey adjusts").is_none());
    assert!(app.get_by_label("B   Play my synth").accesskit_node().is_disabled());
    assert_eq!(app.state().test_engine().live_patch(), before);
    assert!(app.state().test_engine().status().trajectory.is_none());
}

#[test]
fn find_survey_key_review() {
    find_survey_keys(crate::app::DEFAULT_WINDOW, "find_survey_keys");
}

#[test]
fn find_survey_key_review_min() {
    find_survey_keys(crate::app::MIN_WINDOW, "find_survey_keys_min");
}

fn release_review([w, h]: [f32; 2], name: &str) {
    let mut app = harness((w, h));
    app.state_mut().test_paired_survey();
    app.state_mut().set_test_state(connected(), NOW, OwnRuns::default(), AgentNotes::default());
    app.run_steps(SETTLE_STEPS);
    let before = app.state().test_engine().live_patch();
    for action in ["Find a Sound", "Linger", "Show three ideas", "Gentle fade"] {
        app.get_by_label(action).click();
        app.run_steps(SETTLE_STEPS);
        assert_eq!(app.state().test_engine().live_patch(), before);
    }
    let _ = app.get_by_label("Keyboard C3 to C7");
    let _ = app.get_by_label("Close Find");
    app.snapshot(name);
    app.get_by_label("Close Find").click();
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label("Close Find").is_none());
    assert_eq!(app.state().test_engine().live_patch(), before);
}

#[test]
fn snapshot_workflow_release() {
    release_review(crate::app::DEFAULT_WINDOW, "find_release");
}

#[test]
fn snapshot_workflow_release_min() {
    release_review(crate::app::MIN_WINDOW, "find_release_min");
}

#[test]
fn snapshot_sound_lab() {
    lab_snapshot(crate::app::DEFAULT_WINDOW, "sound_lab");
}

#[test]
fn snapshot_sound_lab_minimum() {
    lab_snapshot(crate::app::MIN_WINDOW, "sound_lab_min");
}

fn lab_snapshot([w, h]: [f32; 2], name: &str) {
    let mut app = harness((w,h));
    app.run_steps(SETTLE_STEPS);
    let before = app.state().test_engine().live_patch();
    app.get_by_label("Macros").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Sound Lab…").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label("Apply offline");
    assert_eq!(app.state().test_engine().live_patch(), before);
    app.snapshot(name);
}

#[test]
fn sound_lab_drag_preview_apply_and_undo() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.run_steps(SETTLE_STEPS);
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    app.get_by_label("Macros").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Sound Lab…").click();
    app.run_steps(SETTLE_STEPS);
    let knob = app.get_by_label("DETUNE").rect().center();
    let up = knob - eframe::egui::vec2(0., 60.);
    app.drag_at(knob);
    app.run_steps(2);
    app.hover_at(up);
    app.run_steps(2);
    app.drop_at(up);
    app.run_steps(SETTLE_STEPS);
    assert_eq!(engine.live_patch(), before);
    app.get_by_label("Apply offline").click();
    app.run_steps(SETTLE_STEPS);
    let after = engine.live_patch();
    assert_ne!(after.panels[0], before.panels[0]);
    assert_ne!(after.panels[2], before.panels[2]);
    assert_eq!(after.panels[1], before.panels[1]);
    assert_eq!(after.mixer, before.mixer);
    app.get_by_label("Undo").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(engine.live_patch(), before);
}

#[test]
fn sound_map_offers_a_silent_way_forward_without_matches() {
    editor_appearances(|view, small| {
        let engine = view.state().test_engine().clone();
        let before = engine.live_patch();
        let sent = engine.status().messages_sent;
        view.state_mut().test_lab_atlas(Default::default());
        view.run_steps(SETTLE_STEPS);
        view.get_by_label("Sound map").click();
        view.run_steps(SETTLE_STEPS);
        view.get_by_label("Review measurement");
        view.remove_cursor();
        view.run_steps(SETTLE_STEPS);
        view.try_snapshot(if small { "empty_map_min" } else { "empty_map" }).unwrap();
        view.get_by_label("Review measurement").click();
        view.run_steps(SETTLE_STEPS);
        view.get_by_label_contains("MEASURE A REGION");
        assert!(engine.status().audition.is_none());
        assert_eq!(before, engine.live_patch());
        assert_eq!(sent, engine.status().messages_sent);
    });
}

#[test]
fn sound_map_can_clear_an_unmatched_region() {
    editor_appearances(|view, _| {
        let engine = view.state().test_engine().clone();
        view.state_mut().test_lab_atlas(layer_fixture(&engine));
        view.run_steps(SETTLE_STEPS);
        view.get_by_label("Sound map").click();
        view.run_steps(SETTLE_STEPS);
        view.get_by_label_contains("3 matching takes");
        view.get_by_label("Region").click();
        view.run_steps(2);
        view.event(eframe::egui::Event::Text("other".to_owned()));
        view.run_steps(3);
        view.get_by_label("Clear filters").click();
        view.run_steps(3);
        view.get_by_label_contains("3 matching takes");
        assert!(engine.status().audition.is_none());
    });
}

#[test]
fn snapshot_sound_lab_map_stages_a_take_without_playing_or_editing() {
    use ps3300_core::atlas::{AtlasEntry, AtlasRead, Descriptors, Explored};
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let mut knobs = engine.read(|s| s.semantic());
    knobs.panels[1].cutoff = 0.25;
    let mut atlas = AtlasRead::default();
    for i in 0..64 {
        let (hz, ms) = if i == 0 {
            (800., 60.)
        } else {
            (85. * 1.075f32.powi(i), 2. * 1.11f32.powi((i * 17) % 64))
        };
        let point = Explored {
            region: "Fixture".into(), run_started_unix_ms: 1, take: i as u32 + 1, key: 60, hold_ms: 500,
            moved: [("panel_2.cutoff".into(), 0.25)].into(),
            descriptors: Descriptors {
                verdict: "ok".into(), centroid_hz: Some(hz), attack_ms: Some(ms), ..Default::default()
            },
        };
        atlas.entries.push(AtlasEntry::explored(point, "Pad", knobs, None, [None; 3], 1003).unwrap());
    }
    app.state_mut().test_lab_atlas(atlas);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Sound map").click();
    app.run_steps(SETTLE_STEPS);
    app.snapshot("sound_lab_map");
    app.get_by_label("Fixture  ·  1  ·  key 60  ·  800 Hz  /  60 ms").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("A").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches[0].clone()).expect("staged a preview");
    assert_eq!(staged.panels[0], before.panels[0]);
    assert_ne!(staged.panels[1], before.panels[1]);
    assert_eq!(engine.live_patch(), before);
}

#[test]
fn sound_lab_mark_and_clear_are_local_at_minimum_size() {
    let [w, h] = crate::app::MIN_WINDOW;
    let mut app = harness((w, h));
    app.run_steps(SETTLE_STEPS);
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    for action in ["Macros", "Sound Lab…", "Monitor", "Mark now"] {
        app.get_by_label(action).click();
        app.run_steps(SETTLE_STEPS);
    }
    let _ = app.get_by_label_contains("SINCE MARK");
    let _ = app.get_by_label_contains("In playback");
    app.get_by_label("Clear mark").click();
    app.run_steps(SETTLE_STEPS);
    let _ = app.get_by_label_contains("MIDI SINCE LAUNCH");
    assert!(app.query_by_label("Clear mark").is_none());
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
}

#[test]
fn snapshot_sound_lab_quick_entry_preserves_pending_reply_and_xy_review() {
    use eframe::egui::{Key, Modifiers};
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let shortcut = Modifiers { command: true, shift: true, ..Default::default() };
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Macros").click();
    app.run_steps(SETTLE_STEPS);
    app.snapshot("sound_lab_quick_entry");
    app.get_by_label_contains("Sound idea…").click();
    app.run_steps(SETTLE_STEPS);
    let brief = copy_idea_invitation(&mut app);
    app.key_press_modifiers(shortcut, Key::I);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Cancel invitation");
    send_idea_reply(&mut app, &brief, true);
    app.run_steps(SETTLE_STEPS);
    app.key_press_modifiers(shortcut, Key::I);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Discard reply").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Try 3").click();
    app.run_steps(SETTLE_STEPS);
    app.key_press_modifiers(shortcut, Key::I);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("XY MORPH   /   THREE WAYS");
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    assert_eq!(before, engine.live_patch());
}

#[test]
fn sound_lab_shortcut_types_a_phrase_and_enter_only_previews() {
    use eframe::egui::{Event, Key, Modifiers};
    let [w, h] = crate::app::MIN_WINDOW;
    let mut app = harness((w, h));
    app.run_steps(SETTLE_STEPS);
    let engine = app.state().test_engine().clone();
    let live = engine.live_patch();
    let sent = engine.status().messages_sent;
    let shortcut = Modifiers { command: true, shift: true, ..Default::default() };
    app.key_press_modifiers(shortcut, Key::I);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Try 3");
    app.event(Event::Text("fog brass wide".into()));
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Local controls   fog · brass · wide");
    app.key_press(Key::Enter);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Idea · fog · brass · wide");
    assert_eq!(engine.live_patch(), live);
    assert_eq!(engine.status().messages_sent, sent);
    assert!(engine.status().held_notes.is_empty());
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
}

#[test]
fn snapshot_sound_lab_idea_and_stage_keep_the_live_panel_untouched() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    for label in ["Macros", "Sound Lab…", "Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    app.snapshot("sound_lab_idea");
    app.get_by_label("Reverse colors").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Preview on panels").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(engine.live_patch(), before);
    app.snapshot("sound_lab_idea_preview");
    app.get_by_label("B").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches[1].clone()).expect("staged idea");
    assert_ne!(staged, before);
    assert_eq!(staged.mixer, before.mixer);
    assert_eq!(engine.live_patch(), before);
    assert!(engine.status().audition.is_none());
}

// Capture egui's copy command without touching the system clipboard. Use the same
// in-memory transport as the MCP session tests, with no listener or audio device.
pub(crate) fn copy_idea_invitation(app: &mut Harness<'_, Ps3300App>) -> String {
    let brief = copy_lab_text(app, "Invite reply");
    app.get_by_label("Cancel invitation");
    brief
}

fn copy_lab_text(app: &mut Harness<'_, Ps3300App>, button: &str) -> String {
    app.get_by_label(button).click();
    let mut copied = None;
    for _ in 0..SETTLE_STEPS {
        app.step();
        for command in &app.output().platform_output.commands {
            if let eframe::egui::OutputCommand::CopyText(text) = command {
                assert!(copied.replace(text.clone()).is_none());
            }
        }
    }
    copied.expect("copy a single brief")
}

pub(crate) fn send_idea_reply(app: &mut Harness<'_, Ps3300App>, brief: &str, expected: bool) {
    use rmcp::{ServiceExt, model::CallToolRequestParams};
    let instruction = brief.lines().nth(2).unwrap();
    let ticket = instruction.strip_prefix("Use propose_sound_idea once with ticket ").unwrap().split_once('.').unwrap().0;
    assert_eq!(ticket.len(), 32);
    let server = app.state().test_idea_session();
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let (server_end, client_end) = tokio::io::duplex(1 << 18);
            let task = tokio::spawn(async move {
                let running = server.serve(server_end).await.unwrap();
                let _ = running.waiting().await;
            });
            let client = ().serve(client_end).await.unwrap();
            let tools = client.list_all_tools().await.unwrap();
            assert!(tools.iter().any(|t| t.name == "propose_sound_idea"));
            let submit = |attack| {
                let args = serde_json::json!({
                    "ticket": ticket, "listen": "A glass edge dissolves into a low velvet swell.",
                    "cutoff_hz": [7000, 2700, 800], "attack_ms": [attack, 160, 740],
                    "decay_ms": [400, 850, 1600], "sustain": [0.1, 0.32, 0.71],
                    "release_ms": [150, 380, 1300]
                });
                client.call_tool(CallToolRequestParams::new("propose_sound_idea").with_arguments(args.as_object().unwrap().clone()))
            };
            assert_eq!(submit(0).await.unwrap().is_error, Some(true));
            let response = submit(18).await.unwrap();
            assert_eq!(response.is_error != Some(true), expected);
            if expected {
                let receipt: serde_json::Value = serde_json::from_str(&response.content[0].as_text().unwrap().text).unwrap();
                assert_eq!(receipt["delivered_for_review"], true);
                assert_eq!(receipt["applied"], false);
            }
            assert_eq!(submit(18).await.unwrap().is_error, Some(true));
            client.cancel().await.unwrap();
            task.await.unwrap();
        }).await.expect("in-memory idea exchange timed out");
    });
    let marked = app.state().test_engine().read(|s| {
        assert_eq!(s.assistant_banner.last_tool, "propose_sound_idea");
        s.assistant_banner.last_tool_timestamp_ms
    });
    app.state_mut().test_set_now(marked + 2_000);
}

#[test]
fn sound_lab_preview_shows_all_three_panels_before_applying() {
    for [w, h] in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        let mut app = harness((w, h));
        let engine = app.state().test_engine().clone();
        let before = engine.live_patch();
        for label in ["Macros", "Sound Lab…", "Sound idea", "Preview on panels"] {
            app.run_steps(SETTLE_STEPS);
            app.get_by_label(label).click();
        }
        app.run_steps(SETTLE_STEPS);
        let bounds = app.get_by_label("Sound Lab").rect();
        let heading = app.get_by_label_contains("LIVE → PREVIEW").rect();
        app.get_by_label("PREVIEW     15 control changes");
        let actions = app.get_by_label("One undo step. Leaves program memory untouched.").rect();
        assert!(bounds.contains_rect(heading));
        for control in ["CUTOFF", "ATTACK", "DECAY", "SUSTAIN", "RELEASE"] {
            let row = app.get_by_label_contains(&format!("{control}  ")).rect();
            assert!(bounds.contains_rect(row) && row.top() >= heading.bottom() && row.bottom() <= actions.top(),
                "{control} at {row:?} outside preview between {heading:?} and {actions:?}");
        }
        if [w, h] == crate::app::MIN_WINDOW {
            app.snapshot("sound_lab_panel_changes_min");
        }
        assert_eq!(before, engine.live_patch());
    }
}

#[test]
fn snapshot_sound_lab_route_change_blocks_a_held_apply_and_preserves_the_sketch() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    for label in ["Macros", "Sound Lab…", "Sound idea", "Preview on panels"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let at = app.get_by_label("Apply offline").rect().center();
    app.drag_at(at);
    app.run_steps(2);
    let route = engine.route_generation();
    engine.set_demo(Some(ps3300_midi::FakeSynth::demo(ps3300_midi::ProgramImage::from_patch(&engine.live_patch())))).unwrap();
    engine.set_demo(None).unwrap();
    assert!(!engine.connection_status().is_connected());
    assert_ne!(engine.route_generation(), route);
    let live = engine.live_patch();
    app.drop_at(at);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("MIDI destination changed");
    assert!(app.query_by_label("Apply offline").is_none());
    assert!(app.query_by_label("Stage in empty XY corner").is_none());
    app.snapshot("sound_lab_route_review");
    app.get_by_label("Review here").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Apply offline");
    assert_eq!(engine.live_patch(), live);
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    engine.set_demo(Some(ps3300_midi::FakeSynth::demo(ps3300_midi::ProgramImage::from_patch(&engine.live_patch())))).unwrap();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("New action   /   Apply to test device");
}

#[test]
fn sound_lab_reply_is_revoked_on_same_destination_reconnect() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    for label in ["Macros", "Sound Lab…", "Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let brief = copy_idea_invitation(&mut app);
    engine.set_demo(Some(ps3300_midi::FakeSynth::demo(ps3300_midi::ProgramImage::from_patch(&engine.live_patch())))).unwrap();
    engine.set_demo(None).unwrap();
    assert!(!engine.connection_status().is_connected());
    send_idea_reply(&mut app, &brief, false);
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label("Cancel invitation").is_none());
    assert!(app.query_by_label("Review on panels").is_none());
}

#[test]
fn snapshot_sound_lab_trio_preserves_pins_and_only_stages_after_review() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    for name in ["Macros", "Sound Lab…", "Sound idea", "Pin idea", "Wood into fog", "RIGHT"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    let old = copy_idea_invitation(&mut app);
    app.get_by_label("Try 3").click();
    app.run_steps(SETTLE_STEPS);
    send_idea_reply(&mut app, &old, false);
    app.remove_cursor();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("XY MORPH   /   THREE WAYS");
    app.get_by_label_contains("Temporary ideas.");
    app.input_mut().time = Some(60.0);
    app.step();
    app.snapshot("sound_lab_trio");
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    app.get_by_label("Stage selected corners").click();
    app.run_steps(SETTLE_STEPS);
    let corners = engine.read(|s| s.corner_patches.clone());
    assert_eq!(corners[0].as_ref(), Some(&before));
    for patch in &corners[1..] {
        assert_eq!(patch.as_ref().unwrap().panels[2], before.panels[2]);
    }
    for name in ["Undo staging", "Back to ideas", "Pin 1"] {
        app.get_by_label(name).click();
        app.run_steps(SETTLE_STEPS);
    }
    app.get_by_label("Unpin idea");
    app.get_by_label_contains("Local controls   Glass · velvet");
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    assert_eq!(engine.live_patch(), before);
    assert!(engine.status().held_notes.is_empty());
}

#[test]
fn snapshot_sound_lab_anchor_survives_a_pin_and_a_three_panel_reply() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    for label in ["Macros", "Sound Lab…", "Sound idea", "Shadow brass wide"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let old = copy_idea_invitation(&mut app);
    app.get_by_label("LEFT").click();
    app.run_steps(SETTLE_STEPS);
    send_idea_reply(&mut app, &old, false);
    for label in ["Pin idea", "None", "Pin 1"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Detune   RIGHT +5 cents");
    app.get_by_label("Live → CENTER → RIGHT");
    app.snapshot("sound_lab_anchor");
    let brief = copy_idea_invitation(&mut app);
    let data: serde_json::Value = serde_json::from_str(brief.lines().nth(1).unwrap()).unwrap();
    assert_eq!(data["keep_live_panel"], "LEFT");
    assert!(brief.contains("Keep LEFT unchanged."));
    assert!(data["estimates"][0].as_str().unwrap().ends_with("Live panel unchanged"));
    send_idea_reply(&mut app, &brief, true);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Anchor · live");
    assert_eq!(app.query_all_by_label("Assistant").count(), 2);
    app.snapshot("sound_lab_anchor_reply");
    app.get_by_label("Review on panels").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("LEFT live");
    app.get_by_label("B").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches[1].clone()).unwrap();
    assert_eq!(staged.panels[0], before.panels[0]);
    assert_ne!(staged.panels[1], before.panels[1]);
    assert_ne!(staged.panels[2], before.panels[2]);
    assert_eq!(engine.live_patch(), before);
    assert_eq!(staged.mixer, before.mixer);
}

#[test]
fn snapshot_sound_lab_remix_reuses_one_reply_across_two_silent_corners() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let live = engine.live_patch();
    let sent = engine.status().messages_sent;
    for name in ["Macros", "Sound Lab…", "Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    let brief = copy_idea_invitation(&mut app);
    send_idea_reply(&mut app, &brief, true);
    app.run_steps(SETTLE_STEPS);
    app.query_all_by_label("Keep live").next().unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Review on panels").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Live / Assistant / Assistant");
    app.snapshot("sound_lab_remix");
    for name in ["B", "Remix reply"] {
        app.get_by_label(name).click();
        app.run_steps(SETTLE_STEPS);
    }
    let first = engine.read(|s| s.corner_patches[1].clone().unwrap());
    send_idea_reply(&mut app, &brief, false);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Live panel unchanged");
    app.query_all_by_label("My sketch").nth(1).unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Review on panels").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Live / Sketch / Assistant");
    app.get_by_label("C").click();
    app.run_steps(SETTLE_STEPS);
    let second = engine.read(|s| s.corner_patches[2].clone().unwrap());
    assert_eq!(first.panels[0], live.panels[0]);
    assert_eq!(second.panels[0], live.panels[0]);
    assert_ne!(first.panels[1], second.panels[1]);
    assert_eq!(first.panels[2], second.panels[2]);
    assert_eq!(engine.live_patch(), live);
    assert_eq!(engine.status().messages_sent, sent);
    app.get_by_label("Remix reply").click();
    app.run_steps(SETTLE_STEPS);
    engine.stop_and_panic();
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label("Review on panels").is_none());
    assert!(app.query_by_label("Cancel invitation").is_none());
    assert!(engine.read(|s| s.corner_patches == [None, Some(first), Some(second), None]));
    assert_eq!(engine.live_patch(), live);
}

#[test]
fn snapshot_sound_lab_reply_requires_review_and_expires_on_panic() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    for label in ["Macros", "Sound Lab…", "Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let brief = copy_idea_invitation(&mut app);
    send_idea_reply(&mut app, &brief, true);
    app.run_steps(SETTLE_STEPS);
    app.snapshot("sound_lab_reply");
    app.get_by_label("Review on panels").click();
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label("PREVIEW     0 control changes").is_none());
    assert_eq!(engine.live_patch(), before);
    engine.stop_and_panic();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("PREVIEW     0 control changes");
    assert_eq!(engine.live_patch(), before);
    assert!(engine.read(|s| s.corner_patches[1].is_none()));
}

#[test]
fn snapshot_sound_lab_reply_combines_live_sketch_and_agent_without_playing() {
    use ps3300_core::cc::panel as pn;
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    for label in ["Macros", "Sound Lab…", "Sound idea", "Layer"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let brief = copy_idea_invitation(&mut app);
    send_idea_reply(&mut app, &brief, true);
    app.run_steps(SETTLE_STEPS);
    app.query_all_by_label("Keep live").next().unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.query_all_by_label("My sketch").nth(1).unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.snapshot("sound_lab_hybrid");
    app.get_by_label("Review on panels").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Live / Sketch / Assistant");
    app.get_by_label("B").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches[1].clone()).expect("staged hybrid");
    assert_eq!(staged.panels[0], before.panels[0]);
    assert_ne!(staged.panels[1], before.panels[1]);
    for cc in [pn::EM_DECAY, pn::EM_SUSTAIN] {
        assert_eq!(staged.panels[1][usize::from(cc)], before.panels[1][usize::from(cc)]);
    }
    assert_eq!(staged.panels[2][usize::from(pn::EM_SUSTAIN)], 90);
    for i in 0..3 {
        assert_eq!(staged.panels[i][usize::from(pn::SG_FINE)], before.panels[i][usize::from(pn::SG_FINE)]);
    }
    assert_eq!(staged.mixer, before.mixer);
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
    assert!(engine.status().held_notes.is_empty());
}

fn layer_fixture(engine: &ps3300_midi::Engine) -> ps3300_core::atlas::AtlasRead {
    use ps3300_core::atlas::{AtlasEntry, AtlasRead, Descriptors, Explored};
    let mut atlas = AtlasRead::default();
    for i in 0..3 {
        let mut knobs = engine.read(|s| s.semantic());
        let cut = [0.25, 0.50, 0.75][i];
        knobs.panels[1].cutoff = cut;
        knobs.panels[1].fine_cents = 70.;
        knobs.panels[1].peak = 0.8;
        let point = Explored {
            region: "Glass".into(), run_started_unix_ms: 1, take: i as u32 + 1, key: 60, hold_ms: 500,
            moved: [("panel_2.cutoff".into(), f64::from(cut))].into(),
            descriptors: Descriptors {
                verdict: "ok".into(), centroid_hz: Some(800. + i as f32 * 100.), attack_ms: Some(60.), ..Default::default()
            },
        };
        let mut entry = AtlasEntry::explored(point, "Pad", knobs, None, [None; 3], 1003).unwrap();
        entry.id = format!("fixture-{i}");
        atlas.entries.push(entry);
    }
    atlas
}

#[test]
fn snapshot_sound_lab_map_fill_preserves_manual_choices_and_shares_only_on_request() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    let live = engine.live_patch();
    let sent = engine.status().messages_sent;
    let mut atlas = layer_fixture(&engine);
    for (entry, ms) in atlas.entries.iter_mut().zip([150., 60., 12.]) {
        entry.explored.as_mut().unwrap().descriptors.attack_ms = Some(ms);
    }
    app.state_mut().test_lab_atlas(atlas);
    for name in ["Sound map", "Build layers", "Glass  ·  2  ·  key 60  ·  900 Hz  /  60 ms", "Fill gaps"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("+ ← CENTER #3");
    app.get_by_label_contains("+ ← CENTER #1");
    app.snapshot("sound_lab_map_fill");
    app.get_by_label("Undo fill").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.query_all_by_label("Remove").count(), 1);
    app.get_by_label_contains("← CENTER #2");
    for name in ["Fill gaps", "Open Sound idea"] {
        app.get_by_label(name).click();
        app.run_steps(SETTLE_STEPS);
    }
    assert!(app.state().test_measurement_brief().get("historical_takes").is_none());
    app.get_by_label("Include selected map readings in brief").click();
    app.run_steps(SETTLE_STEPS);
    let brief = app.state().test_measurement_brief();
    let readings = brief["historical_takes"].as_array().unwrap();
    assert_eq!(readings.len(), 3);
    for (i, attack) in [60., 12., 150.].into_iter().enumerate() {
        assert_eq!(readings[i]["attack_ms"], attack);
        assert_eq!(readings[i]["destination"], ["LEFT", "CENTER", "RIGHT"][i]);
    }
    assert_eq!(engine.live_patch(), live);
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    assert_eq!(engine.status().messages_sent, sent);
}

#[test]
fn snapshot_sound_lab_map_combines_saved_layers_in_a_silent_corner() {
    use ps3300_core::cc::panel as pn;
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    let atlas = layer_fixture(&engine);
    app.state_mut().test_lab_atlas(atlas);
    for action in ["Sound map", "Build layers", "Glass  ·  1  ·  key 60  ·  800 Hz  /  60 ms",
        "Glass  ·  3  ·  key 60  ·  1000 Hz  /  60 ms", "Glass  ·  2  ·  key 60  ·  900 Hz  /  60 ms"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(action).click();
    }
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Choose a destination");
    app.snapshot("sound_lab_layers");
    app.get_by_label("Review layers").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("C").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches[2].clone()).expect("staged layers");
    for (i, cutoff) in [32, 95, 64].into_iter().enumerate() {
        assert_eq!(staged.panels[i][usize::from(pn::DLPF_CUTOFF)], cutoff);
        for cc in [pn::DLPF_PEAK, pn::SG_FINE, pn::RESO_INT] {
            assert_eq!(staged.panels[i][usize::from(cc)], before.panels[i][usize::from(cc)]);
        }
    }
    assert_eq!(staged.mixer, before.mixer);
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
}

#[test]
fn snapshot_sound_lab_map_brief_shares_only_selected_numbers_and_stages_a_hybrid() {
    use ps3300_core::cc::panel as pn;
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    app.state_mut().test_lab_atlas(layer_fixture(&engine));
    for name in ["Sound map", "Build layers", "Glass  ·  1  ·  key 60  ·  800 Hz  /  60 ms", "Open Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    assert!(app.state().test_measurement_brief().get("historical_takes").is_none());
    app.get_by_label("Include selected map readings in brief").click();
    app.run_steps(SETTLE_STEPS);
    let brief = app.state().test_measurement_brief();
    assert_eq!(brief["historical_takes"], serde_json::json!([{
        "destination":"LEFT", "varied_panel":"CENTER", "key":60, "hold_ms":500,
        "centroid_hz":800., "attack_ms":60.
    }]));
    assert!(!brief.to_string().contains("fixture-"));
    assert!(!brief.to_string().contains("Pad"));
    app.snapshot("sound_lab_map_brief");
    let copied = copy_idea_invitation(&mut app);
    let data: serde_json::Value = serde_json::from_str(copied.lines().nth(1).unwrap()).unwrap();
    assert_eq!(data["historical_takes"], brief["historical_takes"]);
    send_idea_reply(&mut app, &copied, true);
    app.run_steps(SETTLE_STEPS);
    app.query_all_by_label("Map").next().unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.query_all_by_label("My sketch").nth(1).unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.snapshot("sound_lab_map_reply");
    app.get_by_label("Review on panels").click();
    app.run_steps(SETTLE_STEPS);
    assert!(app.state().test_measurement_brief().get("historical_takes").is_none());
    app.get_by_label_contains("Map / Sketch / Assistant");
    app.get_by_label("B").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches[1].clone()).expect("staged hybrid");
    assert_eq!(staged.panels[0][usize::from(pn::DLPF_CUTOFF)], 32);
    assert_eq!(staged.panels[0][usize::from(pn::DLPF_PEAK)], before.panels[0][usize::from(pn::DLPF_PEAK)]);
    assert_eq!(staged.panels[1][usize::from(pn::EM_SUSTAIN)], 36);
    assert_eq!(staged.panels[2][usize::from(pn::EM_SUSTAIN)], 90);
    assert_eq!(staged.mixer, before.mixer);
    app.get_by_label("Remix reply");
    for label in ["Sound map", "Clear layers", "Panels"] {
        app.get_by_label(label).click();
        app.run_steps(SETTLE_STEPS);
    }
    assert!(app.query_by_label("Remix reply").is_none());
    app.get_by_label_contains("Map / Sketch / Assistant");
    assert_eq!(engine.read(|s| s.corner_patches[1].clone()), Some(staged));
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
}

#[test]
fn sound_lab_map_share_resets_on_cancel_edit_and_page_exit() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    app.state_mut().test_lab_atlas(layer_fixture(&engine));
    for action in ["Sound map", "Build layers", "Glass  ·  1  ·  key 60  ·  800 Hz  /  60 ms", "Open Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(action).click();
    }
    for action in ["Cancel invitation", "Reverse colors", "Sound map"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label("Include selected map readings in brief").click();
        app.run_steps(SETTLE_STEPS);
        let copied = copy_idea_invitation(&mut app);
        app.get_by_label(action).click();
        app.run_steps(SETTLE_STEPS);
        send_idea_reply(&mut app, &copied, false);
        app.run_steps(SETTLE_STEPS);
        assert!(app.query_by_label("Review on panels").is_none());
        assert!(app.state().test_measurement_brief().get("historical_takes").is_none());
        assert!(app.query_by_label("Cancel invitation").is_none());
    }
    assert_eq!(engine.live_patch(), before);
}

#[test]
fn snapshot_sound_lab_timing_changes_revoke_old_replies_and_reach_the_next_brief() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    for label in ["Macros", "Sound Lab…", "Sound idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let old = copy_idea_invitation(&mut app);
    app.get_by_label("Rotate timing").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Flip timing").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("LEFT → RIGHT → CENTER");
    let new = copy_idea_invitation(&mut app);
    let data: serde_json::Value = serde_json::from_str(new.lines().nth(1).unwrap()).unwrap();
    assert_eq!(data["handoff_order"], serde_json::json!(["LEFT", "RIGHT", "CENTER"]));
    app.snapshot("sound_lab_timing");
    send_idea_reply(&mut app, &old, false);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Cancel invitation");
    send_idea_reply(&mut app, &new, true);
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Discard reply").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("LEFT → RIGHT → CENTER");
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
}

#[test]
fn snapshot_sound_lab_pins_recall_drafts_silently_at_minimum_size() {
    let [w, h] = crate::app::MIN_WINDOW;
    let mut app = harness((w, h));
    app.state_mut().test_idea_inbox();
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    for label in ["Macros", "Sound Lab…", "Sound idea", "Rotate timing", "Pin idea", "Wood into fog", "Layer", "Pin idea", "Shadow brass wide", "Reverse colors", "Pin idea"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(label).click();
    }
    app.run_steps(SETTLE_STEPS);
    let third = app.state().test_measurement_brief();
    assert_eq!(third["idea"], "Shadow brass wide");
    assert_eq!(third["reverse"], true);
    let old = copy_idea_invitation(&mut app);
    app.get_by_label("Pin 1").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.state().test_measurement_brief()["idea"], "Glass into velvet");
    app.get_by_label("CENTER → RIGHT → LEFT");
    app.get_by_label("Invite reply");
    app.snapshot("sound_lab_pins_min");
    send_idea_reply(&mut app, &old, false);
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label("Review on panels").is_none());
    app.get_by_label("Swap back").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.state().test_measurement_brief(), third);
    app.get_by_label("Pin 2").click();
    app.run_steps(SETTLE_STEPS);
    let second = app.state().test_measurement_brief();
    assert_eq!(second["idea"], "Wood into fog");
    assert_eq!(second["layering"], "layer");
    app.get_by_label("Unpin idea").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(app.state().test_measurement_brief(), second);
    app.get_by_label("Preview on panels").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Idea · Wood");
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
}

#[test]
fn snapshot_sound_lab_xy_pins_stage_and_undo_only_the_reviewed_corners() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    engine.write(|s| s.capture_corner(2));
    let before = engine.live_patch();
    let corners = engine.read(|s| s.corner_patches.clone());
    let sent = engine.status().messages_sent;
    for name in ["Macros", "Sound Lab…", "Sound idea", "Pin idea", "Wood into fog", "Flip timing", "Pin idea", "Pins to XY"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Occupied · kept");
    app.snapshot("sound_lab_xy_pins");
    app.get_by_label("Explore XY").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("X  50%    Y  50%");
    app.snapshot("sound_lab_xy_inspect");
    app.get_by_label("B").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("X 100%    Y   0%");
    app.get_by_label("Back to layout").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(engine.read(|s| s.corner_patches.clone()), corners);
    assert_eq!(engine.read(|s| s.xy_pos), None);
    assert_eq!(engine.live_patch(), before);
    app.get_by_label("Stage selected corners").click();
    app.run_steps(SETTLE_STEPS);
    let staged = engine.read(|s| s.corner_patches.clone());
    assert_eq!(staged[0].as_ref(), Some(&before));
    assert_eq!(staged[2], corners[2]);
    for i in [1, 3] {
        let patch = staged[i].as_ref().unwrap();
        assert_ne!(*patch, before);
        assert_eq!(patch.mixer, before.mixer);
        assert_eq!(patch.virtual_cables, before.virtual_cables);
    }
    assert_ne!(staged[1], staged[3]);
    app.get_by_label("Undo staging").click();
    app.run_steps(SETTLE_STEPS);
    assert_eq!(engine.read(|s| s.corner_patches.clone()), corners);
    app.get_by_label("Stage selected corners").click();
    engine.stop_and_panic();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Frozen layout");
    app.get_by_label_contains("Nothing staged");
    assert_eq!(engine.read(|s| s.corner_patches.clone()), corners);
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
}

#[test]
fn snapshot_sound_lab_xy_drag_at_minimum_size_leaves_engine_alone() {
    let [w, h] = crate::app::MIN_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    for name in ["Macros", "Sound Lab…", "Sound idea", "Pin idea", "Pins to XY", "Explore XY"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    let mid = app.get_by_label_contains("X  50%    Y  50%").rect();
    let start = eframe::egui::pos2(mid.left() + 208., mid.top() - 62.);
    let end = start + eframe::egui::vec2(93., -29.);
    app.drag_at(start);
    app.run_steps(2);
    app.hover_at(end);
    app.run_steps(2);
    app.drop_at(end);
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label_contains("X  50%    Y  50%").is_none());
    app.snapshot("sound_lab_xy_inspect_min");
    app.get_by_label("Center").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("X  50%    Y  50%");
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
    assert!(engine.read(|s| s.xy_pos.is_none() && s.corner_patches.iter().all(Option::is_none)));
}

#[test]
fn snapshot_sound_lab_xy_point_is_silent_until_explicit_batch_staging() {
    let [w, h] = crate::app::DEFAULT_WINDOW;
    let mut app = harness((w, h));
    let engine = app.state().test_engine().clone();
    let before = engine.live_patch();
    let sent = engine.status().messages_sent;
    for name in ["Macros", "Sound Lab…", "Sound idea", "Pin idea", "Pins to XY", "Explore XY", "Keep point"] {
        app.run_steps(SETTLE_STEPS);
        app.get_by_label(name).click();
    }
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Select Point in a free row");
    app.query_all_by_label("Point").nth(3).unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("From   A Live   B Pin 1   C Empty   D Empty");
    let brief = copy_lab_text(&mut app, "Copy point brief");
    app.get_by_label("Copied for chat");
    assert!(brief.contains("No tool calls."));
    assert!(!brief.contains("ticket"));
    let data: serde_json::Value = serde_json::from_str(brief.lines().nth(1).unwrap()).unwrap();
    assert_eq!(data.as_object().unwrap().len(), 4);
    assert_eq!(data["weight_percent_abcd"], serde_json::json!([25,25,25,25]));
    assert_eq!(data["sources_abcd"], serde_json::json!(["Live","Pin 1","Empty","Empty"]));
    for (i, name) in ["LEFT", "CENTER", "RIGHT"].into_iter().enumerate() {
        assert_eq!(data["estimates"][i]["panel"], name);
        assert_eq!(data["estimates"][i].as_object().unwrap().len(), 5);
    }
    app.snapshot("sound_lab_xy_point");
    app.get_by_label_contains("Point   X 50.0%").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label_contains("Reference key 60");
    app.get_by_label_contains("Point   X 50.0%").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Explore XY").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("D").click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Point kept in this layout.");
    app.get_by_label("Back to layout").click();
    app.run_steps(SETTLE_STEPS);
    assert!(engine.read(|s| s.corner_patches.iter().all(Option::is_none)));
    app.get_by_label("Stage selected corners").click();
    app.run_steps(SETTLE_STEPS);
    let mut staged = engine.read(Clone::clone);
    let kept = staged.corner_patches[3].take().expect("point staged in D");
    staged.morph_to(0.5, 0.5);
    assert_eq!(kept, staged.live_patch);
    app.get_by_label("Undo staging").click();
    app.run_steps(SETTLE_STEPS);
    assert!(engine.read(|s| s.xy_pos.is_none() && s.corner_patches.iter().all(Option::is_none)));
    app.query_all_by_label("Empty").nth(3).unwrap().click();
    app.run_steps(SETTLE_STEPS);
    app.get_by_label("Forget point").click();
    app.run_steps(SETTLE_STEPS);
    assert!(app.query_by_label("Forget point").is_none());
    assert_eq!(engine.live_patch(), before);
    assert_eq!(engine.status().messages_sent, sent);
}
