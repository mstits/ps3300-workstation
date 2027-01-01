//! The path read from real inputs, recorders, a loop, a vocoder and a Call output, all made by hand.

use std::sync::atomic::{AtomicBool, Ordering};

use egui_kittest::kittest::Queryable;
use ps3300_audio::call::{CallConfig, CallDevices, CallOutput, OutputDevice};
use ps3300_audio::hub::Writer;
use ps3300_audio::looper::LoopHear;
use ps3300_audio::vocoder::Hear;
use ps3300_audio::{AudioHub, Recorder};
use ps3300_core::cc::mixer;

use super::*;
use crate::app::heard_return::tests::{Rig, listen_to, rig};
use crate::app::stage_view::View;

/// An input the app of `hub` has no name for, told from what other tests record meanwhile.
pub(super) fn alone(hub: &Arc<AudioHub>) -> String {
    format!("Room input {:p}", Arc::as_ptr(hub))
}
const SR: u32 = 16_000;
const CLOSED: &str = "The microphone is closed.";

fn feed(mut w: Writer, over: &Arc<AtomicBool>) {
    let over = over.clone();
    std::thread::spawn(move || {
        let (start, mut pushed) = (Instant::now(), 0u64);
        while !over.load(Ordering::SeqCst) {
            let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
            w.push(&vec![0.01; (due - pushed) as usize]);
            pushed = due;
            std::thread::sleep(Duration::from_millis(5));
        }
    });
}

fn devices() -> Arc<CallDevices> {
    Arc::new(CallDevices {
        list: Box::new(|| vec![OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
        open: Box::new(|name, synth, voice, levels| Ok(CallOutput::synthetic(name, synth, voice, levels))),
        watch: false,
        installed: || true,
        default: || None,
    })
}

/// What the page says of the microphone, the loop and Call, and which of it stands in orange.
fn private(r: &Rig) -> (String, bool) {
    let path = r.h.state().signal_path();
    (path.private.iter().map(|s| s.whole.as_str()).collect::<Vec<_>>().join(" "), path.private.iter().any(|s| s.open))
}

/// Every state is made with the real recorder, loop, vocoder and Call output, one after the other. All
/// rows are read before any is judged. Seen failing with each read in `ears` cut in turn, and with
/// Call's: that row falls through to a later sentence.
#[test]
fn the_line_says_what_is_open_and_what_is_not() {
    let mut r = rig("path-says", DEFAULT_WINDOW, [0.1; 3]);
    r.h.step();
    let hub = r.server.hub().clone();
    let over = Arc::new(AtomicBool::new(false));
    let open = |made: (Arc<HubInput>, Writer)| {
        feed(made.1, &over);
        made.0
    };
    let mut wrong = Vec::new();
    let mut row = |name: &str, says: String, orange: bool| {
        let got = private(&r);
        if got != (says.clone(), orange) {
            wrong.push(format!("{name}: {got:?}, not {says:?}"));
        }
    };
    const OPEN: &str = "The microphone is open but not being recorded. The app keeps its last 60 seconds in memory and drops them.";

    row("closed", format!("{CLOSED} Call is off."), false);
    let name = alone(&hub);
    let alone = Recorder::on_input(open(HubInput::synthetic(&name, 0, SR)), true).unwrap();
    row("another input", format!("{name} is being recorded too. Call is off."), true);
    drop(alone);
    let replay = open(HubInput::replay_voice("kept.wav", SR));
    hub.insert(Role::Mic, replay);
    row("replay", format!("{CLOSED} A saved voice plays in its place. Call is off."), false);

    let mic = open(HubInput::synthetic("Desk mic", 0, SR));
    hub.insert(Role::Mic, mic.clone());
    row("open", format!("{OPEN} Call is off."), false);
    let take = Recorder::on_input(mic.clone(), false).unwrap();
    row("recorded", "The microphone is being recorded. Call is off.".into(), true);
    drop(take);
    let ours = Recorder::on_input(hub.input(Role::Synth).unwrap(), false).unwrap();
    row("the synth recorded", format!("{OPEN} Call is off."), false);
    drop(ours);

    let vocoder = hub.start_vocoder(Hear::plain(devices(), false)).unwrap();
    let shapes = "The microphone is open and shapes the sound now. It is not being recorded.";
    row("vocoder", format!("{shapes} Call is off."), false);
    let vocoded = hub.vocoded().unwrap();
    assert!(vocoded.wait_for_audio(0, Duration::from_secs(20)));
    let take = Recorder::on_input(vocoded, false).unwrap();
    row("through the vocoder", "Your voice is being recorded through the vocoder. Call is off.".into(), true);
    drop(take);

    let looper = hub
        .start_looper(LoopHear { hear: Hear::plain(devices(), false), level_db: Box::new(|| 0.0), delay_ms: Box::new(|_| 0.0) })
        .unwrap();
    looper.press(Instant::now()).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while (looper.status().state != LoopState::Recording || !looper.has_private_audio() || looper.status().position_s < 0.5) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    row("loop records", "The loop is recording your voice. Call is off.".into(), true);
    looper.press(Instant::now()).unwrap();
    while looper.status().state != LoopState::Playing && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let holds = "The loop holds a recording of your voice until you clear it.";
    row("loop holds", format!("{shapes} {holds} Call is off."), false);
    let take = Recorder::on_input(looper.track().clone(), false).unwrap();
    row("loop recorded", "The loop is being recorded, and it holds your voice. Call is off.".into(), true);
    drop(take);
    drop(vocoder);

    hub.start_call(&CallConfig { device: Some("PS-3300 Call".into()), voice_mix: 0.0, level: 1.0 }, devices()).unwrap();
    hub.set_call_private(true);
    let (said, orange) = private(&r);
    if !said.ends_with("Call is muted.") || orange {
        wrong.push(format!("muted: {said:?}"));
    }
    hub.set_call_private(false);
    let (said, orange) = private(&r);
    if !said.ends_with("Call is open: people on a call hear this.") || !orange {
        wrong.push(format!("open call: {said:?}"));
    }
    over.store(true, Ordering::SeqCst);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The synth's input on the microphone's own channel is the microphone. Seen failing with only the
/// Mic role looked at: the microphone is said to be closed.
#[test]
fn a_microphone_chosen_for_the_synth_is_said_to_be_one() {
    let mut r = rig("path-mic", DEFAULT_WINDOW, [0.1; 3]);
    let over = Arc::new(AtomicBool::new(false));
    listen_to(r.server.hub(), "Desk Microphone", 0, &r.synth, [0.0; 3], &over);
    r.h.step();
    assert!(private(&r).0.starts_with("The microphone is open but not being recorded."), "{:?}", private(&r));
    let take = Recorder::on_input(r.server.hub().input(Role::Synth).unwrap(), false).unwrap();
    assert!(private(&r).0.starts_with("The microphone is being recorded."), "{:?}", private(&r));
    drop(take);
    over.store(true, Ordering::SeqCst);
}

fn line(r: &Rig) -> String {
    r.h.state().signal_path().line.whole
}

/// Seen failing with `listened_on` left out: the old level stands beside the new input.
#[test]
fn a_level_heard_on_another_input_is_not_shown() {
    let mut r = rig("path-level", DEFAULT_WINDOW, [0.1, 0.1, 0.0]);
    let first = "LEFT, CENTER and RIGHT are on. The app listens to the synth on microAUDIO 722, input 1.";
    assert_eq!(line(&r), format!("{first} It has not checked the sound yet."));
    r.click("Check the sound");
    r.until("it is done", |r| r.server.last_heard().is_some());
    assert!(line(&r).starts_with(first) && line(&r).ends_with("LEFT and CENTER came back at a good level, RIGHT not at all."), "{}", line(&r));
    let over = Arc::new(AtomicBool::new(false));
    listen_to(r.server.hub(), "microAUDIO 722", 1, &r.synth, [0.1; 3], &over);
    assert_eq!(line(&r), first.replace("input 1", "input 2") + " The input has changed since the last check.");
    over.store(true, Ordering::SeqCst);
}

/// Seen failing with the switches read as on, with the volumes left out, and with a mode's own volumes
/// taken for the player's.
#[test]
fn the_panels_are_said_as_the_mixer_has_them() {
    let said = |on, zero| panels_said(on, zero).whole;
    assert_eq!(said([true, true, false], [false; 3]), "LEFT and CENTER are on. RIGHT is switched off.");
    assert_eq!(said([true, true, true], [false, true, false]), "LEFT and RIGHT are on. CENTER has its volume at zero.");
    assert_eq!(said([false; 3], [false; 3]), "No panel is switched on.");
    assert_eq!(said([false, true, false], [false, true, false]), "LEFT and RIGHT are switched off. CENTER has its volume at zero.");
    let mut r = rig("path-panels", DEFAULT_WINDOW, [0.1; 3]);
    r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH_ON[2], 0));
    assert!(line(&r).starts_with("LEFT and CENTER are on. RIGHT is switched off."), "{}", line(&r));
    r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH_ON[2], 127));
    r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH_VOLUME[1], 0));
    assert!(line(&r).starts_with("LEFT and RIGHT are on. CENTER has its volume at zero."), "{}", line(&r));
    // A sentence that waits for a key has its own volumes on the synth.
    r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH_VOLUME[1], 100));
    r.h.state_mut().start.show_sentence();
    r.h.run_steps(8);
    r.server.hub().set_call_private(true);
    r.click("Black cat");
    r.click("Hear it");
    r.until("it waits for a key", |r| r.engine.policy_status().and_then(|p| p.phrase).is_some_and(|l| l.phrases > 0 && !l.playing));
    // The sentence can write its own again at once, so one look would miss it.
    let mut stood = 0;
    for _ in 0..200 {
        r.engine.write(|s| s.set_ccs_live(&[(CcTarget::Mixer, mixer::CH_ON[1], 127), (CcTarget::Mixer, mixer::CH_VOLUME[1], 0)]));
        let says = line(&r);
        let live = r.engine.live_patch();
        stood += usize::from(live.get(CcTarget::Mixer, mixer::CH_ON[1]) == 127 && live.get(CcTarget::Mixer, mixer::CH_VOLUME[1]) == 0);
        assert!(!says.contains("at zero"), "{says}");
    }
    assert!(stood > 0 && r.engine.policy_status().is_some(), "no look at a volume of zero");
}

/// While a mode is on Pulse shares its place with the row of the path, and nothing on the page goes under
/// the least its lettering has, is cut or meets the row.
#[test]
fn pulse_over_the_path_keeps_the_least_lettering() {
    let mut wrong = Vec::new();
    for size in [MIN_WINDOW, [1024.0, 660.0], DEFAULT_WINDOW] {
        let mut r = rig(&format!("path-lettering-{}", size[0]), size, [0.1; 3]);
        let app = r.h.state_mut();
        app.start.open = false;
        app.stage = true;
        app.choose_view(View::Pulse);
        for mode in ["vocoder", "talkbox", "sing"] {
            r.h.state_mut().stage_page.test_waits(mode);
            r.h.run_steps(8);
            let row = r.h.get_by_label("Check the sound").rect();
            let mut printed: Vec<(String, egui::Rect)> = Vec::new();
            for s in &r.h.output().shapes {
                let egui::Shape::Text(t) = &s.shape else { continue };
                let (at, text) = (t.visual_bounding_rect(), t.galley.text());
                // Pulse and the row. The lines above and below them are the mode's own.
                if !at.is_positive() || at.bottom() > row.bottom() + 1.0 || at.top() < row.bottom() - 215.0 * size[1] / 600.0 {
                    continue;
                }
                let px = t.galley.job.sections[0].format.font_id.size;
                if px < 15.0 {
                    wrong.push(format!("{size:?} {mode}: {text:?} at {px}"));
                }
                if !s.clip_rect.contains_rect(at) {
                    wrong.push(format!("{size:?} {mode}: {text:?} is cut, {at:?} in {:?}", s.clip_rect));
                }
                for (other, there) in printed.iter().filter(|(_, there)| there.intersects(at)) {
                    wrong.push(format!("{size:?} {mode}: {text:?} meets {other:?}, {at:?} and {there:?}"));
                }
                printed.push((text.to_owned(), at));
            }
            assert!(printed.iter().any(|(t, _)| t == "PULSE") && printed.iter().any(|(t, _)| t.contains("mic closed")), "{printed:?}");
            let start = r.h.get_by_label("START PULSE").rect();
            if start.intersects(row) {
                wrong.push(format!("{size:?} {mode}: a key {start:?} meets the row {row:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Every page that plays, at both sizes, has the path, the microphone and Call, and the button. Seen
/// failing with the call left out of each page in turn: that page is named.
#[test]
fn each_page_that_plays_shows_the_path() {
    let mut snapshots = egui_kittest::SnapshotResults::new();
    let mut wrong = Vec::new();
    for (size, tail) in [(DEFAULT_WINDOW, ""), (MIN_WINDOW, "_min")] {
        for page in ["Play from the keys", "Say a recording", "Play this sound", "Pulse"] {
            let mut r = rig(&format!("path-{}{tail}", page.replace(' ', "-")), size, [0.1; 3]);
            let app = r.h.state_mut();
            match page {
                "Play from the keys" => app.start.show_sentence(),
                "Say a recording" => {
                    app.start.show_sentence();
                    r.h.run_steps(4);
                    r.click("Say a recording");
                }
                "Play this sound" => {
                    app.start.open = false;
                    app.test_reference_path(std::path::Path::new("/no/such/tap.wav"));
                    r.h.run_steps(8);
                    r.h.state_mut().test_open_keys();
                }
                _ => {
                    app.start.open = false;
                    app.stage = true;
                    app.choose_view(View::Pulse);
                }
            }
            r.h.run_steps(8);
            // The least window has a row for it, and the whole on hover.
            let whole = tail.is_empty() && ["Say a recording", "Play this sound"].contains(&page);
            let says: &[&str] = if whole {
                &["LEFT, CENTER and RIGHT are on. The app listens to the synth on microAUDIO 722, input 1. It has not checked", CLOSED, "Call is off."]
            } else {
                &["mic closed · Call off · all three on · microAUDIO 722 input 1 · not checked"]
            };
            let window = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0], size[1]));
            for text in says.iter().chain(&["Check the sound"]) {
                if !r.h.query_all_by_label_contains(text).any(|n| window.contains_rect(n.rect())) {
                    wrong.push(format!("{page}{tail}: {text}"));
                }
            }
            if page == "Pulse" {
                r.picture(&format!("pulse_path{tail}"));
                snapshots.extend(r.h.take_snapshot_results());
                // Under a mode, whose controls have the place it stood in.
                r.h.state_mut().stage_page.test_waits("vocoder");
                r.h.run_steps(8);
                if !r.h.query_all_by_label_contains(says[0]).any(|n| window.contains_rect(n.rect())) {
                    wrong.push(format!("{page}{tail} under a mode"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
