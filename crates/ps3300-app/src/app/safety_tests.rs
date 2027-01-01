//! The window's own safety paths: PANIC says what happened and never waits on the worker, the
//! connection light and the HUD read the MIDI worker, the speaker saver clamps when it goes on and
//! through A/B, the window's trajectories and keys are watched by the level guard, and a preset
//! load that drops keys says which in the log.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::{AudioHub, HubInput, Role};
use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::CcTarget;
use ps3300_core::preset::{PresetFile, PresetLibrary};
use ps3300_core::safety::CAP_STACKED;
use ps3300_core::semantic::PartialSemanticPatch;
use ps3300_mcp::Ps3300McpServer;
use ps3300_midi::engine::{PANIC_ACK_WAIT, WorkerState, WorkerStatus};
use ps3300_midi::{ConnectionStatus, Engine, EngineConfig};
use serde_json::json;

use super::{LED_AMBER, LED_RED, NOTICE_MS, PanelAction, Ps3300App, link_light, now_ms};

/// Frames to run before reading the window.
const SETTLE_STEPS: usize = 4;
/// The synth input's sample rate in these tests.
const SR: u32 = 8000;

fn offline() -> Arc<Engine> {
    Engine::start(EngineConfig { midi_enabled: false, ..Default::default() })
}

/// A preset library of its own for the test `tag`, removed when dropped.
struct Library(PathBuf);

impl Library {
    fn new(tag: &str) -> Self {
        let dir = ps3300_core::test_dir::fresh(&format!("window-safety-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn library(&self) -> PresetLibrary {
        PresetLibrary::new(self.0.clone())
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The window over `engine` at its launch size, with `server` as its stage server when given.
fn window(engine: Arc<Engine>, server: Option<Ps3300McpServer>, library: PresetLibrary) -> Harness<'static, Ps3300App> {
    let [w, h] = super::DEFAULT_WINDOW;
    Harness::builder().with_size((w, h)).build_eframe(move |cc| {
        let app = Ps3300App::new(None, cc, engine, library, 3300, true);
        match server {
            Some(s) => app.with_stage_server(s),
            None => app,
        }
    })
}

/// A synth input fed a constant sample value until dropped: a failing assertion stops its thread
/// as a pass does.
struct Feed {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A hub whose synth input hears `level`, fed at the nominal rate.
fn hearing(level: f32) -> (Arc<AudioHub>, Feed) {
    let hub = Arc::new(AudioHub::new());
    let (input, mut w) = HubInput::synthetic("synthetic interface", 0, SR);
    // A device delivers its first buffer before it is opened.
    w.push(&[level; 64]);
    hub.insert(Role::Synth, input);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        let start = Instant::now();
        let mut pushed = 0u64;
        while !flag.load(Ordering::SeqCst) {
            let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
            while pushed < due {
                w.push(&[level; 64]);
                pushed += 64;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    (hub, Feed { stop, thread: Some(thread) })
}

fn wait_until(mut done: impl FnMut() -> bool, ms: u64) -> bool {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

// ----- PANIC ---------------------------------------------------------------

/// A PANIC the stopped worker refuses is said at once, what to do first, and the line stays on
/// screen in full after the notice has faded. Seen failing with `panic` as it was
/// (`stop_and_panic`, then "PANIC: all notes off"): the notice read "PANIC: all notes off;
/// trajectory and MIDI file stopped".
#[test]
fn a_refused_panic_says_so_and_stays_on_screen() {
    let engine = offline();
    assert!(engine.shutdown());
    let lib = Library::new("refused");
    let mut h = window(engine, None, lib.library());
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("PANIC").click();
    h.run_steps(2);
    let notice = h.state().test_notice().unwrap_or_default();
    assert_eq!(notice, "Turn the synth's volume down by hand. PANIC did not reach the synth.");
    h.state_mut().test_set_now(now_ms() + NOTICE_MS + 1000);
    h.run_steps(2);
    // The stopped worker's line above it already says what to do by hand; the connection light says it too.
    assert!(h.query_all_by_label(STOPPED).count() > 0, "what to do by hand, the notice having faded");
    assert_eq!(h.query_all_by_label("PANIC did not reach the synth.").count(), 1, "the HUD line, the notice having faded");
}

/// A worker that does not answer: the window's PANIC returns at once, says within a frame of the
/// limit that it is not confirmed, keeps that on screen, and clears it when the late answer comes.
/// The worker is held by a writer on the patch lock, which its next flush waits on. Seen failing
/// with `panic` as it was: the notice read "PANIC: all notes off; trajectory and MIDI file
/// stopped" and nothing said the worker had not answered. Seen failing with `panic` waiting for
/// the answer (`panic_confirmed`): the call took 1.0 s on the UI thread.
#[test]
fn a_panic_the_worker_does_not_answer_is_said_without_waiting() {
    let engine = offline();
    let lib = Library::new("no-answer");
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let hold = PANIC_ACK_WAIT + Duration::from_millis(600);
    let (locked, is_locked) = mpsc::channel();
    let held = engine.clone();
    // Ends on its own after `hold`, whatever the asserts below do.
    let holder = std::thread::spawn(move || {
        held.write(|_| {
            let _ = locked.send(());
            std::thread::sleep(hold);
        })
    });
    is_locked.recv().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let app = h.state_mut();
    let sent = Instant::now();
    app.panic();
    let took = sent.elapsed();
    let first = app.test_notice();
    assert!(took < Duration::from_millis(100), "the window waited {took:?} on the worker");
    let said = wait_until(
        || {
            app.poll_panic();
            app.panic_problem.is_some()
        },
        2 * PANIC_ACK_WAIT.as_millis() as u64,
    );
    let at = sent.elapsed();
    let problem = app.panic_problem.clone().unwrap_or_default();
    assert!(said && problem == "Turn the synth's volume down by hand. PANIC is not confirmed, so the synth may still sound.", "{problem}");
    assert!(at >= PANIC_ACK_WAIT && at < PANIC_ACK_WAIT + Duration::from_millis(300), "said after {at:?}");
    let _ = holder.join();
    let cleared = wait_until(
        || {
            app.poll_panic();
            app.panic_problem.is_none()
        },
        1000,
    );
    let notice = app.test_notice().unwrap_or_default();
    assert!(cleared && notice.starts_with("PANIC confirmed late: no synth connected"), "{notice}");
    assert_eq!(first.as_deref(), Some("PANIC sent; waiting for the MIDI worker to confirm"), "what the window said before the answer");
}

/// The PANIC button on a running offline engine: the answer comes within a few frames and says
/// there was no synth to send to. The success case of the two above.
#[test]
fn a_confirmed_panic_says_where_it_went() {
    let lib = Library::new("confirmed");
    let mut h = window(offline(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("PANIC").click();
    let done = wait_until(
        || {
            h.run_steps(1);
            h.state().panic_pending.is_none()
        },
        1000,
    );
    let notice = h.state().test_notice().unwrap_or_default();
    assert!(done && notice.starts_with("PANIC: no synth connected"), "{notice}");
    assert!(h.state().panic_problem.is_none());
}

/// A PANIC from the window that the worker confirms is logged naming the window as its source,
/// as one that fails is (`panic_failed`), so the log says who stopped the sound. Seen failing
/// with the line taken out of `poll_panic`: no line began "window PANIC".
#[test]
fn a_confirmed_panic_is_logged_as_the_window_s() {
    let lib = Library::new("confirmed-log");
    let mut h = window(offline(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let (lines, _guard) = LogLines::capture_from(tracing::Level::INFO);
    h.get_by_label("PANIC").click();
    let done = wait_until(
        || {
            h.run_steps(1);
            h.state().panic_pending.is_none()
        },
        1000,
    );
    let logged = lines.lines();
    assert!(done, "the worker answered");
    assert!(logged.iter().any(|l| l.starts_with("window PANIC: no synth connected")), "{logged:?}");
}

// ----- A hidden window -------------------------------------------------------

/// Runs the window as eframe runs a hidden one: `logic` through `Context::run_logic`, no pass and
/// no `ui`.
struct Hidden {
    ctx: egui::Context,
    frame: eframe::Frame,
    /// The delays of the repaints asked for since the last look, those asked for at once left out:
    /// the engine asks for one of those from the worker's thread whenever its state changes.
    asked: Arc<Mutex<Vec<Duration>>>,
}

impl Hidden {
    fn of(h: &Harness<'static, Ps3300App>) -> Self {
        let asked: Arc<Mutex<Vec<Duration>>> = Arc::default();
        let seen = asked.clone();
        h.ctx.set_repaint_observer(move |r| {
            if !r.delay.is_zero() {
                seen.lock().unwrap().push(r.delay);
            }
        });
        Self { ctx: h.ctx.clone(), frame: eframe::Frame::_new_kittest(), asked }
    }

    /// One look at the app, and the repaints it asked for.
    fn look(&mut self, app: &mut Ps3300App) -> Vec<Duration> {
        self.asked.lock().unwrap().clear();
        let _ = self.ctx.run_logic(&egui::RawInput::default(), |ctx| eframe::App::logic(app, ctx, &mut self.frame));
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

/// While the window is hidden the answer to its PANIC is still read and said, and the next look is
/// asked for within 250 ms for as long as the answer is pending, and no longer. The worker is held
/// by a writer on the patch lock. Seen failing with `poll_panic` back in `ui` (the answer was never
/// read) and with `logic` asking for no repaint.
#[test]
fn a_hidden_window_reads_the_answer_to_its_panic() {
    let engine = offline();
    let lib = Library::new("hidden-panic");
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let mut hidden = Hidden::of(&h);
    let app = h.state_mut();
    assert_eq!(hidden.look(app), [], "nothing is waited for");
    let (locked, is_locked) = mpsc::channel();
    let holder = std::thread::spawn(move || {
        engine.write(|_| {
            let _ = locked.send(());
            std::thread::sleep(Duration::from_millis(300));
        })
    });
    is_locked.recv().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    app.panic();
    let mut looks = 0;
    let answered = wait_until(
        || {
            let asked = hidden.look(app);
            let pending = app.panic_pending.is_some();
            looks += usize::from(pending);
            assert_eq!(asked, if pending { vec![super::PENDING_LOOK] } else { vec![] }, "pending: {pending}");
            !pending
        },
        3000,
    );
    let _ = holder.join();
    let notice = app.test_notice().unwrap_or_default();
    assert!(answered && notice.starts_with("PANIC: no synth connected"), "{notice}");
    assert!(looks > 0, "the answer was pending at a look");
    assert!(super::PENDING_LOOK <= Duration::from_millis(250));
}

/// While the window is hidden the recorder is still looked at: the next look is asked for while a
/// take runs and while a button's work is being done, and what the recorder has to say is said.
/// Seen failing with `poll_recorder` back in `ui` (the recorder's error was never said) and with
/// `logic` asking for no repaint.
#[test]
fn a_hidden_window_follows_its_recorder() {
    let lib = Library::new("hidden-recorder");
    let mut h = window(offline(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let mut hidden = Hidden::of(&h);
    let app = h.state_mut();
    app.test_recorder().test_going = Some(Default::default());
    assert_eq!(hidden.look(app), [super::PENDING_LOOK], "a take runs");
    app.test_recorder().test_going = None;
    assert_eq!(hidden.look(app), [], "no take runs");
    let work = app.test_recorder().test_busy();
    assert_eq!(hidden.look(app), [super::PENDING_LOOK], "a take is being saved");
    drop(work);
    assert_eq!(hidden.look(app), [], "the work is over");
    assert_eq!(app.test_refusals().0.as_deref(), Some("Recorder: the recorder stopped before it finished"));
}

// ----- Sends the worker refuses --------------------------------------------

/// PULL, SEND and the port picker on a stopped worker each say what to do and that they did not
/// reach the synth, in place of their own line, and the last refusal stays on screen in full after the
/// notice has faded. The picker goes on showing the port it showed. Seen failing with PULL and
/// SEND as they were (the fire-and-forget send, then their own line): the notice read "Asked the
/// synth for its edit buffer. It replaces the live patch; Undo brings yours back."
#[test]
fn a_refused_send_says_so_and_stays_on_screen() {
    let engine = offline();
    assert!(engine.shutdown());
    let lib = Library::new("send-refused");
    let mut h = window(engine, None, lib.library());
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("PULL").click();
    h.run_steps(2);
    let pull = h.state().test_notice().unwrap_or_default();
    h.get_by_label("SEND").click();
    h.run_steps(2);
    h.get_by_label("SEND?").click();
    h.run_steps(2);
    let send = h.state().test_notice().unwrap_or_default();
    h.state_mut().choose_port(Some("another port".into()));
    h.run_steps(2);
    let port = h.state().test_notice().unwrap_or_default();
    for (said, what) in [(&pull, "PULL"), (&send, "SEND"), (&port, "the MIDI port")] {
        assert_eq!(said, &format!("Restart the app, then try {what} again. It did not reach the synth."));
    }
    assert_eq!(h.state().engine.status().port_override, None, "the picker shows the port it showed");
    h.state_mut().test_set_now(now_ms() + NOTICE_MS + 1000);
    h.run_steps(2);
    assert_eq!(h.query_all_by_label_contains("did not reach the synth").count(), 1, "the HUD line, the notice having faded");
    let _ = h.get_by_label(&port);
}

/// The window over a stopped worker, a PULL it refused said in the HUD in full.
fn send_refused(size: [f32; 2]) -> Harness<'static, Ps3300App> {
    let stopped = WorkerStatus { alive: false, state: WorkerState::Stopped, last_tick_ms_ago: Some(40), reason: Some("shut down".into()) };
    let mut h = connected_window(size, stopped);
    let app = h.state_mut();
    let refused = "the MIDI worker has stopped (shut down); nothing more reaches the synth from this process until it restarts";
    app.sent("PULL", Err(refused.into()));
    app.test_set_now(NOW + NOTICE_MS + 1000);
    h.run_steps(8);
    h
}

/// The refused PULL at the launch size, its line whole in red under the worker's.
#[test]
fn snapshot_send_refused() {
    let mut h = send_refused(super::DEFAULT_WINDOW);
    let _ = h.get_by_label("Restart the app, then try PULL again. It did not reach the synth.");
    h.snapshot("workstation_send_refused");
}

/// The same at the smallest window: the line wraps and stays whole.
#[test]
fn snapshot_min_window_send_refused() {
    let mut h = send_refused(super::MIN_WINDOW);
    let _ = h.get_by_label("Restart the app, then try PULL again. It did not reach the synth.");
    h.snapshot("workstation_min_window_send_refused");
}

// ----- MIDI worker liveness ------------------------------------------------

const STALLED: &str = "Turn the synth's volume down by hand if it still sounds. The app is not reaching it. If this line stays, restart the app.";
const STOPPED: &str = "Turn the synth's volume down by hand, then restart the app. The app has stopped sending to the synth.";

/// Every alarm says what to do first and keeps what only the log needs out of the window: no tick
/// count, no worker, no reason. Seen failing with the reason put back into `worker_line`.
#[test]
fn every_alarm_leads_with_what_to_do() {
    use ps3300_midi::engine::PanicFailed;
    let down = |state| WorkerStatus { state, ..stalled() };
    let mut said: Vec<String> = [WorkerState::Stalled, WorkerState::Panicked, WorkerState::NotStarted, WorkerState::Stopped]
        .into_iter()
        .map(|state| super::worker_line(&down(state)).expect("a worker that is down is said").to_string())
        .collect();
    said.extend([PanicFailed::NoAnswer(PANIC_ACK_WAIT), PanicFailed::PortClosed, PanicFailed::EndedFirst].iter().map(super::panic_failed_text));
    for line in said {
        assert!(line.starts_with("Turn the synth's volume down by hand"), "{line}");
        assert!(!line.contains("tick") && !line.contains("worker") && !line.contains(" ms"), "{line}");
    }
}

/// The reason the alarm leaves out is logged once when the worker goes down, however long it stays
/// down, and its return is logged once too. Read from the log itself. Seen failing with the warning
/// in `log_worker` taken out, and with it written in every frame.
#[test]
fn the_worker_s_reason_goes_to_the_log_once() {
    let (log, _guard) = LogLines::capture();
    let logged = |words: &str| log.lines().iter().filter(|l| l.contains(words)).count();
    let why = stalled().reason.expect("a stalled worker has a reason");
    let running = || WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: Some(3), reason: None };
    let mut h = connected_window(super::DEFAULT_WINDOW, running());
    h.run_steps(2);
    assert_eq!((logged(&why), logged("runs again")), (0, 0), "{:?}", log.lines());
    h.state_mut().set_test_worker(stalled());
    h.run_steps(1);
    assert_eq!(logged(&why), 1, "by the frame that showed it: {:?}", log.lines());
    h.run_steps(3);
    assert_eq!((logged(&why), logged("runs again")), (1, 0), "{:?}", log.lines());
    h.state_mut().set_test_worker(running());
    h.run_steps(3);
    assert_eq!((logged(&why), logged("runs again")), (1, 1), "{:?}", log.lines());
}

/// Start here and Find a Sound stand whole in the window at every width from the smallest to the one it
/// opens with: with no synth, and with every warning the toolbar can carry beside them. Seen failing
/// with each drawn only where 100 and 150 points were left and two rows from 1200 points of room, as it
/// was: both were missing at 1220.
#[test]
fn start_here_and_find_a_sound_stand_in_the_toolbar_at_every_width() {
    let running = WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: Some(3), reason: None };
    let mut wrong = Vec::new();
    for (what, worker, warnings) in [("no synth", running, false), ("every warning", stalled(), true)] {
        let mut h = connected_window(super::MIN_WINDOW, worker);
        let mut status = h.state().engine.status();
        status.midi_enabled = true;
        status.connection = ConnectionStatus::Disconnected;
        status.mode_detected = false;
        let app = h.state_mut();
        app.set_test_state(status, NOW, super::activity::OwnRuns::default(), super::activity::AgentNotes::default());
        if warnings {
            app.http_ok = false;
            app.engine.write(|s| s.limiter.speaker_saver = false);
        }
        for w in (super::MIN_WINDOW[0] as u32..=super::DEFAULT_WINDOW[0] as u32).step_by(20) {
            h.set_size(egui::vec2(w as f32, 900.0));
            h.run_steps(SETTLE_STEPS);
            for label in ["Start here", "Find a Sound"] {
                let at = h.query_by_label(label).map(|n| n.rect());
                if !at.is_some_and(|r| r.left() >= 4.0 && r.right() <= w as f32 - 4.0) {
                    wrong.push(format!("{what}, {w} wide: {label} at {at:?}"));
                }
            }
            // The rows do not take turns from one frame to the next.
            let find = |h: &Harness<'static, Ps3300App>| h.query_by_label("Find a Sound").map(|n| n.rect());
            let before = find(&h);
            h.run_steps(1);
            if find(&h) != before {
                wrong.push(format!("{what}, {w} wide: Find a Sound moved from {before:?} to {:?}", find(&h)));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The window over a stalled worker with the speaker saver off and the synth on channel 16, its mode
/// not read: the widest first row the toolbar has.
fn every_warning(size: [f32; 2], multi_channel: bool, mode_detected: bool) -> Harness<'static, Ps3300App> {
    let mut h = connected_window(size, stalled());
    let app = h.state_mut();
    let mut status = app.engine.status();
    status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
    status.midi_enabled = true;
    status.layout = ps3300_midi::WireLayout { global_channel: 15, multi_channel };
    status.mode_detected = mode_detected;
    app.set_test_state(status, NOW, super::activity::OwnRuns::default(), super::activity::AgentNotes::default());
    app.engine.write(|s| s.limiter.speaker_saver = false);
    h.run_steps(SETTLE_STEPS);
    h
}

/// The MIDI mode ends inside the window beside every warning, with its channel whole, at every width
/// from the smallest to the one the window opens with: all of it, or its short words, and never cut. A
/// screen reader hears the whole of it at every width. Seen failing with the whole of it always drawn: at
/// 900 and 920 it ran off the row, and cut to the room it lost the channel.
#[test]
fn the_midi_mode_stays_in_the_window_beside_every_warning() {
    let mut wrong = Vec::new();
    for (multi, detected, whole, short) in [
        (true, true, "Multi-channel, ch 16", "Multi, ch 16"),
        (true, false, "Multi-channel, ch 16, not confirmed", "Multi, ch 16?"),
        (false, true, "Single channel, ch 16", "Single, ch 16"),
        (false, false, "Single channel, ch 16, not confirmed", "Single, ch 16?"),
    ] {
        let mut h = every_warning(super::DEFAULT_WINDOW, multi, detected);
        let _ = h.get_by_label("STALLED");
        let letter = h.get_by_label(whole).rect().width() / whole.len() as f32;
        for w in (super::MIN_WINDOW[0] as u32..=super::DEFAULT_WINDOW[0] as u32).step_by(20) {
            h.set_size(egui::vec2(w as f32, 900.0));
            h.run_steps(SETTLE_STEPS);
            let r = h.get_by_label(whole).rect();
            // As wide as the whole of it or as its short words, so neither is cut.
            let uncut = [whole, short].iter().any(|s| (r.width() - letter * s.len() as f32).abs() < 1.0);
            if r.right() > w as f32 - 4.0 || !uncut {
                wrong.push(format!("{w} wide: {whole} at {r:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The first row at the smallest window beside every warning, in the words it has room for.
#[test]
fn snapshot_min_window_every_warning() {
    let mut h = every_warning(super::MIN_WINDOW, true, false);
    let _ = h.get_by_label("SPEAKER SAVER OFF");
    h.snapshot("workstation_min_window_every_warning");
}

/// Two alarms in the banner say once, and first, what to do by hand, and the second then says what
/// happened. One alone says both. Seen failing with the banner listing the alarms as they are.
#[test]
fn two_alarms_in_the_banner_say_once_what_to_do_by_hand() {
    use ps3300_midi::engine::PanicFailed;
    const PANIC: &str = "PANIC is not confirmed, so the synth may still sound.";
    let panic = super::panic_failed_text(&PanicFailed::NoAnswer(PANIC_ACK_WAIT));
    for first in [STALLED, STOPPED] {
        assert_eq!(super::said_once(vec![first.into(), panic.clone()]), [first, PANIC]);
    }
    assert_eq!(super::said_once(vec![panic.clone()]), [format!("Turn the synth's volume down by hand. {PANIC}")]);
    let send = "Restart the app, then try SEND again. It did not reach the synth.";
    assert_eq!(super::said_once(vec![panic.clone(), send.into()]), [panic.as_str(), send]);
    let h = worker_down(super::DEFAULT_WINDOW, false);
    let _ = h.get_by_label(PANIC);
}

fn stalled() -> WorkerStatus {
    WorkerStatus {
        alive: false,
        state: WorkerState::Stalled,
        last_tick_ms_ago: Some(1500),
        reason: Some("it has begun no tick for 1500 ms; it ticks every 10 ms".into()),
    }
}

/// The connection LED reads the worker before the port: a stalled worker under a port that reads
/// connected is red and says what to do. Seen failing with `link_light` reading the port
/// alone: it said "MIDI connected: PS-3300 MIDI 1" in green.
#[test]
fn the_connection_light_reads_the_worker_before_the_port() {
    let port = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
    let (color, _, text) = link_light(&port, false, &stalled(), 0.0);
    assert_eq!(color, LED_RED);
    assert_eq!(text, STALLED);
    let running = WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: Some(3), reason: None };
    let (color, lit, text) = link_light(&port, false, &running, 0.0);
    assert!(lit && color == LED_AMBER && text.contains("unverified"));
    assert_eq!(link_light(&port, true, &running, 0.0).2, "MIDI connected: PS-3300 MIDI 1");
}

/// A worker that has stopped shows on the connection LED and in the HUD, in full, instead of
/// "No synth found: offline simulator". Seen failing with `link_light` reading the port alone:
/// no label held the worker's line.
#[test]
fn a_stopped_worker_shows_in_the_window() {
    let engine = offline();
    assert!(engine.shutdown());
    let lib = Library::new("stopped");
    let mut h = window(engine, None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let found: Vec<String> = h.query_all_by_label_contains(STOPPED).map(|n| format!("{n:?}")).collect();
    assert_eq!(found.len(), 3, "the LED, the port picker it labels, and the HUD line: {found:#?}");
    assert!(h.query_by_label_contains("No synth connected").is_none());
    let _ = h.get_by_label("STOPPED");
}

/// Frozen wall clock for the snapshots (ms since the Unix epoch).
const NOW: u64 = 1_800_000_000_000;

/// The window with UFO loaded, a port that reads connected over a stalled worker, and a PANIC the
/// worker did not answer: the LED red with STALLED beside it, and both lines in full in red, in
/// the HUD or, with `stage`, in Stage Mode's header.
fn worker_down(size: [f32; 2], stage: bool) -> Harness<'static, Ps3300App> {
    let mut h = connected_window(size, stalled());
    let app = h.state_mut();
    app.panic_failed(&ps3300_midi::engine::PanicFailed::NoAnswer(PANIC_ACK_WAIT));
    if stage {
        app.test_open_stage(Arc::new(AudioHub::new()));
    }
    h.run_steps(8);
    h
}

/// The window with UFO loaded, drawn by wgpu at `size`, over a port that reads connected and a
/// MIDI worker in the state `worker` gives.
fn connected_window(size: [f32; 2], worker: WorkerStatus) -> Harness<'static, Ps3300App> {
    let engine = offline();
    let (_, ufo) = ps3300_core::factory::factory_presets().into_iter().find(|(f, _)| f.contains("UFO")).expect("UFO preset");
    engine.write(|s| {
        s.load_patch("snapshot", ufo.to_hardware());
        s.assistant_banner.patch_name = ufo.name.clone();
        s.assistant_banner.rationale = ufo.description.clone();
    });
    let mut status = engine.status();
    status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
    status.midi_enabled = true;
    status.available_ports = vec!["PS-3300 MIDI 1".into()];
    status.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: true };
    status.mode_detected = true;
    let dir = ps3300_core::test_dir::fresh("window-safety-snapshot");
    let mut h = Harness::builder()
        .with_size((size[0], size[1]))
        .with_pixels_per_point(1.0)
        .wgpu()
        .build_eframe(move |cc| Ps3300App::new(None, cc, engine, PresetLibrary::new(dir), 3300, true));
    let app = h.state_mut();
    app.set_test_state(status, NOW, super::activity::OwnRuns::default(), super::activity::AgentNotes::default());
    app.set_test_worker(worker);
    h
}

/// The colour drawn at the centre of the front panel's POWER LED, in the window over a connected
/// port and `worker`.
fn power_led(worker: WorkerStatus) -> [u8; 3] {
    let mut h = connected_window(super::DEFAULT_WINDOW, worker);
    h.run_steps(8);
    let c = h.get_by_label("POWER LED").rect().center();
    let image = h.render().expect("the window renders");
    let p = image.get_pixel(c.x as u32, c.y as u32);
    [p[0], p[1], p[2]]
}

/// The front panel's POWER LED reads the MIDI worker as the toolbar light does: full red over a
/// running worker, dim over a stalled one, the port reading connected in both. Read from the
/// pixel drawn at its centre. Seen failing with `PanelView::connected` reading the port alone,
/// as it was: the LED drew full red over the stalled worker.
#[test]
fn the_power_led_dims_over_a_stalled_worker() {
    let running = WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: Some(3), reason: None };
    let lit = power_led(running);
    let dim = power_led(stalled());
    assert!(lit[0] >= 240, "POWER over a running worker drew {lit:?}, not full red");
    assert!(dim[0] <= 200 && dim[0] + 40 <= lit[0], "POWER over a stalled worker drew {dim:?}, against {lit:?} lit");
}

/// The stalled worker and the unconfirmed PANIC at the launch size.
#[test]
fn snapshot_worker_down() {
    let mut h = worker_down(super::DEFAULT_WINDOW, false);
    let _ = h.get_by_label("STALLED");
    assert_eq!(h.query_all_by_label_contains(STALLED).count(), 3, "the LED, the port picker it labels, and the HUD line");
    h.snapshot("workstation_worker_down");
}

/// The same at the smallest window: both lines wrap and stay whole.
#[test]
fn snapshot_min_window_worker_down() {
    let mut h = worker_down(super::MIN_WINDOW, false);
    let _ = h.get_by_label("STALLED");
    h.snapshot("workstation_min_window_worker_down");
}

/// Stage Mode hides the toolbar, so its page carries both lines, each said once.
#[test]
fn snapshot_stage_worker_down() {
    let mut h = worker_down(super::DEFAULT_WINDOW, true);
    let _ = h.get_by_label_contains(STALLED);
    assert_eq!(h.query_all_by_label_contains("PANIC is not confirmed").count(), 1, "the warning, and no notice of the same");
    h.snapshot("workstation_stage_worker_down");
}

/// Stage Mode at the smallest window with no policy running keeps PANIC on the window.
#[test]
fn stage_panic_stays_on_the_minimum_window_with_no_policy() {
    let [w, h0] = super::MIN_WINDOW;
    let lib = Library::new("stage-min");
    let mut h = Harness::builder().with_size((w, h0)).build_eframe({
        let lib = lib.library();
        move |cc| Ps3300App::new(None, cc, offline(), lib, 3300, true)
    });
    h.state_mut().test_open_stage(Arc::new(AudioHub::new()));
    h.run_steps(SETTLE_STEPS);
    let panic = h.get_by_label("PANIC").rect();
    assert!(panic.right() <= w && panic.width() >= 148.0, "{panic:?}");
    // This fixture explicitly disables MIDI.
    h.get_by_label("OFFLINE");
    h.get_by_label("MIDI is off in this window");
}

/// Stage Mode's header at the smallest window, PANIC still whole.
#[test]
fn snapshot_min_window_stage_worker_down() {
    let [w, _] = super::MIN_WINDOW;
    let mut h = worker_down(super::MIN_WINDOW, true);
    let panic = h.get_by_label("PANIC").rect();
    assert!(panic.right() <= w && panic.width() >= 148.0 && panic.height() >= 60.0, "{panic:?}");
    h.snapshot("workstation_min_window_stage_worker_down");
}

// ----- Speaker saver ---------------------------------------------------------

/// Every panel in extreme dual resonance at full mixer volume: the saver caps all three at 88.
fn screaming() -> PartialSemanticPatch {
    serde_json::from_value(json!({"all_panels": {"peak": 0.9, "reso_intensity": 0.95}, "mixer": {
        "ch1_on": true, "ch2_on": true, "ch3_on": true, "ch1_volume": 1.0, "ch2_volume": 1.0, "ch3_volume": 1.0}}))
    .unwrap()
}

/// No panel near the saver's threshold.
fn quiet() -> PartialSemanticPatch {
    serde_json::from_value(json!({"all_panels": {"peak": 0.2, "reso_intensity": 0.2}, "mixer": {
        "ch1_on": true, "ch2_on": true, "ch3_on": true, "ch1_volume": 0.5, "ch2_volume": 0.5, "ch3_volume": 0.5}}))
    .unwrap()
}

fn volumes(engine: &Engine) -> [u8; 3] {
    let live = engine.live_patch();
    mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc))
}

/// Turning the saver back on from the window clamps the patch made louder while it was off, at
/// once, and the notice says so. Seen failing with `toggle_speaker_saver` assigning the flag as
/// it did: the volumes stayed at 127.
#[test]
fn the_window_s_saver_toggle_clamps_when_it_goes_on() {
    let engine = offline();
    engine.write(|s| {
        s.set_speaker_saver(false);
        s.apply_semantic("scream", &screaming());
    });
    assert_eq!(volumes(&engine), [127; 3]);
    let lib = Library::new("saver");
    let mut h = window(engine.clone(), None, lib.library());
    h.state_mut().toggle_speaker_saver(false);
    assert_eq!(volumes(&engine), [CAP_STACKED; 3], "the saver went on and left the patch as loud as it was");
    let notice = h.state().test_notice().unwrap_or_default();
    assert!(notice.starts_with("Speaker saver on. Speaker saver: panel 1") && notice.contains("clamped"), "{notice}");
    engine.shutdown();
}

#[test]
fn shared_a_b_window_and_mcp_can_each_finish_the_others_preview() {
    let engine = offline();
    let lib = Library::new("shared-ab");
    let mut h = window(engine.clone(), None, lib.library());
    engine.write(|s| s.apply_semantic("draft", &quiet()));
    let draft = engine.live_patch();
    let revision = engine.read(|s| s.history.revision());
    let showing = || ps3300_mcp::server::status_json(&engine, false)["compare"]["showing"].clone();
    let mcp = |stored| engine.write(|s| s.show_stored(stored, engine.route_generation()));

    h.run_steps(SETTLE_STEPS);
    h.get_by_label("A/B: LIVE").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(showing(), "stored");
    assert!(mcp(false).0);
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("A/B: LIVE");
    assert_eq!(engine.live_patch(), draft);

    engine.claim_control(&agent(), true, Duration::ZERO).unwrap();
    assert!(mcp(true).0);
    h.run_steps(SETTLE_STEPS);
    let stored = engine.live_patch();
    h.state_mut().apply_edits(left_cutoff(40));
    h.state_mut().undo();
    assert_eq!(engine.live_patch(), stored, "panel edits and Undo wait during the preview");
    assert!(engine.control_status().lease.is_some());
    h.get_by_label("A/B: STORED").click();
    h.run_steps(SETTLE_STEPS);
    assert!(engine.check_control(&agent(), false).is_err(), "the player took control");
    assert_eq!(showing(), "live");
    assert_eq!(engine.live_patch(), draft);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    engine.shutdown();
}

#[test]
fn shared_a_b_interruption_saves_once_and_notifies_even_if_mcp_checks_first() {
    let engine = offline();
    let lib = Library::new("shared-ab-interrupted");
    let mut h = window(engine.clone(), None, lib.library());
    engine.write(|s| s.apply_semantic("draft", &quiet()));
    let draft = engine.live_patch();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("A/B: LIVE").click();
    h.run_steps(SETTLE_STEPS);
    engine.write(|s| s.apply_semantic("changed", &screaming()));
    let changed = engine.live_patch();
    assert_eq!(engine.read(|s| s.history.undo_target().cloned()), Some(draft.clone()));
    let (moved, interrupted, _) = engine.write(|s| s.show_stored(false, engine.route_generation()));
    assert!(!moved && interrupted);
    h.run_steps(SETTLE_STEPS);
    assert!(!h.state().comparing());
    assert!(h.state().test_notice().is_some_and(|n| n.contains("Undo once")));
    assert_eq!(engine.live_patch(), changed);
    assert_eq!(engine.read(|s| s.history.recent_labels(3)), ["Live patch from before A/B", "draft"]);
    h.state_mut().undo();
    assert_eq!(engine.live_patch(), draft);
    assert!(engine.read(|s| s.compare_recovery()).is_none(), "Undo already restored the draft");
    engine.shutdown();
}

/// A/B plays the stored patch through the saver, and ending it brings the live patch back
/// through the saver, which may have gone on during the compare. Seen failing with
/// the window writing the live patch directly: A/B played the stored patch at 127, and
/// ending it brought the live patch back at 127.
#[test]
fn the_window_s_a_b_goes_through_the_speaker_saver() {
    // A stored patch kept while the saver was off, shown with it on.
    let engine = offline();
    engine.write(|s| {
        s.set_speaker_saver(false);
        s.apply_semantic("scream", &screaming());
        s.mark_stored();
        s.apply_semantic("quiet", &quiet());
        s.set_speaker_saver(true);
    });
    let lib = Library::new("a-b");
    let mut h = window(engine.clone(), None, lib.library());
    h.state_mut().show_stored(true);
    assert!(h.state().comparing());
    assert_eq!(volumes(&engine), [CAP_STACKED; 3], "A/B played the stored patch past the saver");
    h.run_steps(2);
    assert!(h.state().comparing(), "the clamp is part of what A/B shows, not a change that ends it");
    engine.shutdown();

    // A live patch made while the saver was off, brought back after it went on.
    let engine = offline();
    engine.write(|s| {
        s.set_speaker_saver(false);
        s.apply_semantic("quiet", &quiet());
        s.mark_stored();
        s.apply_semantic("scream", &screaming());
    });
    let mut h = window(engine.clone(), None, lib.library());
    let app = h.state_mut();
    app.show_stored(true);
    app.toggle_speaker_saver(false);
    assert!(app.comparing(), "the stored patch is quiet, so the saver changed nothing A/B shows");
    app.show_stored(false);
    assert!(!app.comparing());
    assert_eq!(volumes(&engine), [CAP_STACKED; 3], "ending A/B brought back a patch the saver holds down");
    engine.shutdown();
}

/// While a mode runs A/B is refused in words, and the mixer the person set is there after the stop.
#[test]
fn a_b_waits_while_a_mode_runs() {
    let engine = offline();
    engine.write(|s| {
        s.set_ccs_live(&mixer::CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, 80)));
        s.mark_stored();
    });
    let lib = Library::new("a-b-run");
    let mut h = window(engine.clone(), None, lib.library());
    let run = engine.arm_restore();
    let mode = |v: u8| drop(engine.write_restorable(run, &mixer::CH_VOLUME.map(|cc| (CcTarget::Mixer, cc, v)), &[]));
    mode(100);
    engine.write(|s| {
        s.set_cc_live(CcTarget::Mixer, mixer::CH1_VOLUME, 60);
        s.set_by_hand(CcTarget::Mixer, mixer::CH1_VOLUME);
    });
    h.state_mut().show_stored(true);
    assert_eq!(h.state().test_notice().as_deref(), Some(ps3300_core::run_mixer::NO_COMPARE_IN_RUN));
    mode(70);
    h.run_steps(2);
    assert!(!h.state().comparing());
    engine.finish_restore(run);
    assert_eq!(volumes(&engine), [60, 80, 80]);
    h.state_mut().show_stored(true);
    assert!(h.state().comparing(), "A/B works again after the stop");
    engine.shutdown();
}

/// A drag over XY Morph is one undo step, made by the first move that changes the sound. With nothing
/// captured no move does, so there is none and Redo keeps what it held.
#[test]
fn a_drag_on_the_pad_is_a_step_only_when_it_moves_the_sound() {
    let engine = offline();
    let lib = Library::new("pad");
    let mut h = window(engine.clone(), None, lib.library());
    engine.write(|s| s.edit("LEFT CUTOFF", |hw| hw.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 20)));
    engine.write(|s| s.undo());
    let own = engine.live_patch();
    h.state_mut().test_ui(true, false, None);
    h.run_steps(SETTLE_STEPS);
    // Places on the pad from 0 to 1. One past the edge, once the drag is going, counts as the edge.
    let drag = |h: &mut Harness<'static, Ps3300App>, way: [[f32; 2]; 3]| {
        let at = |h: &Harness<'static, Ps3300App>, [x, y]: [f32; 2]| {
            h.get_by_label("Drag to morph between the four corner patches.").rect().left_bottom() + egui::vec2(220.0 * x, 220.0 * y)
        };
        h.drag_at(at(h, way[0]));
        // Twice each: at the first touch the note under the pad goes, and the pad slides 34 points down.
        for place in way.into_iter().flat_map(|place| [place; 2]) {
            h.hover_at(at(h, place));
            h.run_steps(SETTLE_STEPS);
        }
        h.drop_at(at(h, way[2]));
        h.run_steps(SETTLE_STEPS);
        engine.read(|s| s.xy_pos).expect("the pad was dragged")
    };
    let (x, y) = drag(&mut h, [[0.5, 0.5], [0.2, 0.8], [0.1, 0.9]]);
    assert!(x < 0.2 && y > 0.8, "{x} {y}");
    assert_eq!(engine.read(|s| s.history.len()), (0, 1), "no step, and Redo holds the knob");
    assert!(engine.live_patch().same_sound(&own));

    // Corner A is darker. The drag goes along the right edge first, where A has no part.
    engine.write(|s| {
        s.redo();
        s.capture_corner(0);
        s.undo();
    });
    let (x, y) = drag(&mut h, [[0.9, 0.9], [1.3, 0.5], [0.1, 0.1]]);
    assert!(x < 0.2 && y < 0.2, "{x} {y}");
    assert!(!engine.live_patch().same_sound(&own));
    assert_eq!(engine.read(|s| (s.history.recent_labels(5), s.history.len())), (vec!["XY morph".to_string()], (1, 0)));
    engine.write(|s| s.undo());
    assert!(engine.live_patch().same_sound(&own), "one Undo takes the whole drag back");
    engine.shutdown();
}

// ----- Level guard on the window's play paths --------------------------------

/// The window over an offline engine whose stage server's hub hears `level` (`None`: no synth
/// input at all).
fn guarded(tag: &str, level: Option<f32>) -> (Harness<'static, Ps3300App>, Arc<Engine>, Arc<AudioHub>, Option<Feed>, Library) {
    let (hub, feed) = match level {
        Some(l) => {
            let (hub, feed) = hearing(l);
            (hub, Some(feed))
        }
        None => (Arc::new(AudioHub::new()), None),
    };
    let engine = offline();
    let lib = Library::new(tag);
    let server = Ps3300McpServer::with_hub(None, engine.clone(), lib.library(), hub.clone());
    let h = window(engine.clone(), Some(server), lib.library());
    (h, engine, hub, feed, lib)
}

/// Cluster to Chord started from the window plays under the level guard: a held loud input stops it
/// with a PANIC, and the stop is kept in the hub under the window's name. Seen failing with
/// `play_cluster_to_chord` not arming the guard: the trajectory played on.
#[test]
fn the_guard_stops_a_loud_cluster_to_chord_started_from_the_window() {
    let (mut h, engine, hub, _feed, _lib) = guarded("cluster-to-chord", Some(0.9));
    h.state_mut().play_cluster_to_chord();
    assert!(engine.status().trajectory.is_some(), "it started");
    let notice = h.state().test_notice().unwrap_or_default();
    assert!(!notice.contains("not watching"), "{notice}");
    let stopped = wait_until(|| engine.panic_count() > 0 && engine.status().trajectory.is_none(), 2000);
    assert!(stopped, "the guard stopped the window's trajectory");
    let trip = hub.last_trip().expect("the stop is kept in the hub");
    assert!(trip.job.starts_with("play_trajectory") && trip.job.ends_with("(window)"), "{trip:?}");
}

/// A preset's own trajectory, started by loading it in the window, plays under the level guard.
/// Seen failing with `load_preset` not arming the guard: the trajectory played on.
#[test]
fn the_guard_stops_a_loud_preset_trajectory_started_from_the_window() {
    let (mut h, engine, hub, _feed, lib) = guarded("preset", Some(0.9));
    let mut preset = PresetFile::from_hardware("Guarded Riser", "a preset with a trajectory", &engine.live_patch());
    preset.trajectory = Some(ps3300_core::factory::cluster_to_chord_trajectory());
    lib.library().save(&preset).unwrap();
    h.state_mut().load_preset("Guarded Riser", preset.trajectory.as_ref().map(Into::into));
    assert!(engine.status().trajectory.is_some(), "it started: {:?}", h.state().test_notice());
    let stopped = wait_until(|| engine.panic_count() > 0 && engine.status().trajectory.is_none(), 2000);
    assert!(stopped, "the guard stopped the preset's trajectory");
    let trip = hub.last_trip().expect("the stop is kept in the hub");
    assert!(trip.job.ends_with("(window)"), "{trip:?}");
}

/// A trajectory the window starts is named in the log with what started it, the Cluster to Chord button
/// or the preset loaded, so a Stage mode it stops can be traced to the press. The engine's own
/// line, which says what the trajectory stops, comes first. Seen failing with the two window
/// lines out: only the engine's two lines were logged.
#[test]
fn the_window_logs_which_trajectory_it_started_and_from_where() {
    let (mut h, engine, _hub, _feed, lib) = guarded("who-started", None);
    let mut preset = PresetFile::from_hardware("Guarded Riser", "a preset with a trajectory", &engine.live_patch());
    preset.trajectory = Some(ps3300_core::factory::cluster_to_chord_trajectory());
    lib.library().save(&preset).unwrap();
    let (lines, guard) = LogLines::capture_from(tracing::Level::INFO);
    h.state_mut().play_cluster_to_chord();
    h.state_mut().load_preset("Guarded Riser", preset.trajectory.as_ref().map(Into::into));
    drop(guard);
    engine.stop_and_panic();
    let logged = lines.lines();
    let started: Vec<&str> = logged.iter().map(String::as_str).filter(|l| l.contains("started")).collect();
    assert_eq!(
        started,
        [
            "trajectory Cluster to Chord started, 14000 ms long",
            "window started trajectory Cluster to Chord: the Cluster to Chord button",
            "trajectory Cluster to Chord started, 14000 ms long",
            "window started trajectory Cluster to Chord: preset Guarded Riser was loaded",
        ],
        "{logged:#?}"
    );
}

/// A library file holding keys this version no longer takes loads in the window with those keys
/// dropped, and leaves one warn line per key naming the file and the key's JSON path. Seen
/// failing with `load_preset` on `load_or_factory`: the preset loaded and no line was logged.
#[test]
fn a_window_load_of_an_old_preset_logs_each_key_it_dropped() {
    use ps3300_core::cables::{JackId, VirtualCable};
    let lib = Library::new("old-preset");
    let engine = offline();
    let mut hw = engine.live_patch();
    hw.virtual_cables.push(VirtualCable::new(JackId::Mg2Out(1), JackId::ExtPwmControl(2), "slow PWM"));
    let mut old = serde_json::to_value(PresetFile::from_hardware("Old Pad", "saved before two cable keys went", &hw)).unwrap();
    old["cables"][0]["colour"] = json!("#3a7be0");
    old["cables"][0]["length_cm"] = json!(30);
    let path = lib.0.join("Old_Pad.ps3300.json");
    std::fs::write(&path, old.to_string()).unwrap();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let (lines, _guard) = LogLines::capture();
    h.state_mut().load_preset("Old Pad", None);
    let notice = h.state().test_notice().unwrap_or_default();
    assert!(notice.starts_with("Loaded Old Pad"), "{notice}");
    assert_eq!(engine.live_patch().metadata.name, "Old Pad");
    let logged = lines.lines();
    let file = path.display().to_string();
    for key in ["cables[0].colour", "cables[0].length_cm"] {
        let hits = logged.iter().filter(|l| l.contains(&file) && l.contains(key) && l.contains("dropped")).count();
        assert_eq!(hits, 1, "{key}: {logged:#?}");
    }
    assert_eq!(logged.iter().filter(|l| l.contains("dropped")).count(), 2, "one line per key: {logged:#?}");
}

#[test]
fn gate_pad_picker_and_patch_only_banner_use_the_same_fader_guidance() {
    let lib = Library::new("gate-pad");
    let name = "Trance Sixteenth Gate Pad";
    let old = include_str!("../../../ps3300-core/tests/fixtures/gate_pad_fa8ddb4.json");
    let path = lib.0.join("62_Trance_Sixteenth_Gate_Pad_Trajectory.json");
    let engine = offline();
    let before = engine.live_patch();
    let fallback = super::picker_rows(&lib.library()).into_iter().find(|p| p.name == name).unwrap();
    std::fs::write(&path, old).unwrap();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let row = &h.state().presets[0];
    let tip = super::picker_tip(row);
    assert!(tip.contains("mixer 0.48 (MIDI value 61)"));
    assert!(!tip.contains("mixer 0.748"));
    assert_eq!(row.description, fallback.description);
    assert!(row.motion.is_some());
    assert_eq!(engine.live_patch(), before);
    h.state_mut().load_preset(name, None);
    h.run_steps(SETTLE_STEPS);
    assert_eq!(engine.read(|s| s.assistant_banner.rationale.clone()), fallback.description);
    assert_eq!(engine.live_patch().mixer[ps3300_core::cc::mixer::CH2_VOLUME as usize], 61);
    assert!(engine.status().trajectory.is_none());
    assert_eq!(std::fs::read_to_string(path).unwrap(), old);
}

/// A preset folder where no file loads gives the window's preset list the factory set, as an
/// empty folder does, with the failing file listed beside it. Seen failing with the factory set
/// given only for an empty folder: the list held the one broken row and nothing that loads.
#[test]
fn a_library_where_no_file_loads_gives_the_window_the_factory_set_beside_its_errors() {
    let lib = Library::new("all-broken");
    std::fs::write(lib.0.join("Broken.ps3300.json"), "{ \"name\": ").unwrap();
    let h = window(offline(), None, lib.library());
    let rows = &h.state().presets;
    assert_eq!(rows.len(), ps3300_core::factory::factory_presets().len() + 1, "the factory set and the broken file");
    assert!(rows.iter().any(|p| p.file == "Broken.ps3300.json" && p.error.is_some()), "the broken file, with its error");
    assert!(rows.iter().any(|p| p.name == "Mellow Swell Brass" && p.error.is_none()), "the factory rows");
}

/// The window's preset list logs each library file's dropped keys and load error as list_presets
/// does, one warn line each naming the file, and a row's hover text shows them. Seen failing with
/// `picker_rows` unlogged and `picker_tip` as it was: no line was logged, and neither the key nor
/// the error was in the hover text.
#[test]
fn the_window_s_preset_list_logs_and_shows_each_row_s_dropped_keys_and_error() {
    use ps3300_core::cables::{JackId, VirtualCable};
    let lib = Library::new("rows-logged");
    let mut hw = ps3300_core::hardware::HardwarePatch::default();
    hw.virtual_cables.push(VirtualCable::new(JackId::Mg2Out(1), JackId::ExtPwmControl(2), "slow PWM"));
    let mut old = serde_json::to_value(PresetFile::from_hardware("Old Pad", "saved before cable colours went", &hw)).unwrap();
    old["cables"][0]["colour"] = json!("#3a7be0");
    std::fs::write(lib.0.join("Old_Pad.ps3300.json"), old.to_string()).unwrap();
    std::fs::write(lib.0.join("Broken.ps3300.json"), "{ \"name\": ").unwrap();
    let (lines, guard) = LogLines::capture();
    let rows = super::picker_rows(&lib.library());
    drop(guard);
    let logged = lines.lines();
    let (old_file, broken_file) = (lib.0.join("Old_Pad.ps3300.json").display().to_string(), lib.0.join("Broken.ps3300.json").display().to_string());
    assert_eq!(logged.iter().filter(|l| l.contains(&old_file) && l.contains("cables[0].colour dropped")).count(), 1, "{logged:#?}");
    assert_eq!(logged.iter().filter(|l| l.contains(&broken_file) && l.contains("does not load")).count(), 1, "{logged:#?}");
    let tip = |file: &str| super::picker_tip(rows.iter().find(|p| p.file == file).unwrap_or_else(|| panic!("{file}: {rows:?}")));
    assert!(tip("Old_Pad.ps3300.json").contains("cables[0].colour"), "{}", tip("Old_Pad.ps3300.json"));
    assert!(tip("Broken.ps3300.json").contains("does not load") && tip("Broken.ps3300.json").contains("line 1"), "{}", tip("Broken.ps3300.json"));
}

/// A key struck on the window's keyboard is watched until its release tail ends. Seen failing
/// with the audition not arming the guard: no PANIC came.
#[test]
fn the_guard_stops_a_loud_key_struck_in_the_window() {
    let (mut h, engine, hub, _feed, _lib) = guarded("keys", Some(0.9));
    h.state_mut().apply_panel_actions(vec![PanelAction::Audition(60)]);
    assert!(engine.status().audition.is_some(), "the key is down");
    let panicked = wait_until(|| engine.panic_count() > 0, 2000);
    assert!(panicked, "the guard sent PANIC");
    assert!(engine.status().audition.is_none(), "the key was released");
    assert_eq!(hub.last_trip().expect("the stop is kept in the hub").job, "the window's keyboard");
}

/// Cluster to Chord and a preset's trajectory are watched before they start: a loud input is stopped
/// while the engine's start has not returned yet. The test sits in that start, at the line the
/// engine logs last, until the guard's PANIC comes. Seen failing with `watch_own_trajectory`
/// calling its start before it asks for the guard: no PANIC came while the start ran.
#[test]
fn the_window_s_trajectories_are_watched_before_they_start() {
    let (mut h, engine, _hub, _feed, lib) = guarded("ahead", Some(0.9));
    let mut preset = PresetFile::from_hardware("Guarded Riser", "a preset with a trajectory", &engine.live_patch());
    preset.trajectory = Some(ps3300_core::factory::cluster_to_chord_trajectory());
    lib.library().save(&preset).unwrap();
    for what in ["the Cluster to Chord button", "a preset"] {
        let seen = Arc::new(Mutex::new(None));
        let (inside, watched) = (engine.clone(), seen.clone());
        let (_lines, guard) = LogLines::capture_with(tracing::Level::INFO, move |line| {
            if line.starts_with("trajectory Cluster to Chord started") {
                let panics = inside.panic_count();
                *watched.lock().unwrap() = Some(wait_until(|| inside.panic_count() > panics, 2000));
            }
        });
        match what {
            "a preset" => h.state_mut().load_preset("Guarded Riser", preset.trajectory.as_ref().map(Into::into)),
            _ => h.state_mut().play_cluster_to_chord(),
        }
        drop(guard);
        assert_eq!(*seen.lock().unwrap(), Some(true), "{what}: a PANIC came before the start returned");
    }
}

/// The window's keys are watched before they are struck: a loud input is stopped while the strike
/// has not returned yet. Seen failing with `watch_own_keys` striking before it asks for the guard:
/// no PANIC came while the strike ran.
#[test]
fn the_window_s_keys_are_watched_before_they_are_struck() {
    let (h, engine, hub, _feed, _lib) = guarded("keys-ahead", Some(0.9));
    let strike = || Ok::<_, String>(wait_until(|| engine.panic_count() > 0, 2000));
    let (watched, _) = h.state().watch_own_keys(100, strike).unwrap();
    assert!(watched, "a PANIC came before the strike returned");
    assert_eq!(hub.last_trip().expect("the stop is kept in the hub").job, "the window's keyboard");
}

/// A key, Cluster to Chord and a preset's trajectory that a stopped worker refuses leave no guard
/// running: the loud input goes on and nothing is stopped. Seen failing with `hold_keys` arming
/// the guard after its strike whatever came of it, and with `GuardAhead`'s drop taken out.
#[test]
fn a_start_the_worker_refuses_leaves_no_guard_running() {
    let (mut h, engine, hub, _feed, lib) = guarded("refused-start", Some(0.9));
    let mut preset = PresetFile::from_hardware("Guarded Riser", "a preset with a trajectory", &engine.live_patch());
    preset.trajectory = Some(ps3300_core::factory::cluster_to_chord_trajectory());
    lib.library().save(&preset).unwrap();
    assert!(engine.shutdown());
    let panics = engine.panic_count();
    let app = h.state_mut();
    app.apply_panel_actions(vec![PanelAction::Audition(60)]);
    let key = app.test_refusals().0.unwrap_or_default();
    app.play_cluster_to_chord();
    let button = app.test_refusals().0.unwrap_or_default();
    app.load_preset("Guarded Riser", preset.trajectory.as_ref().map(Into::into));
    let loaded = app.test_refusals().0.unwrap_or_default();
    assert!(key.starts_with("Key not played: the MIDI worker has stopped"), "{key}");
    for said in [button, loaded] {
        assert!(said.starts_with("Trajectory refused: ") && said.contains("the MIDI worker has stopped"), "{said}");
    }
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(engine.panic_count(), panics, "nothing started, so nothing is stopped");
    assert!(hub.last_trip().is_none(), "{:?}", hub.last_trip());
}

/// Lines logged on this thread at a level or above while the returned guard is held.
///
/// It holds a second dispatch registered beside its own. With one dispatch registered, tracing
/// (tracing-core 0.1.36, `Rebuilder::JustOne`) takes a new callsite's interest from the default of
/// whichever thread meets the callsite first, so a parallel test's thread with no subscriber turns
/// the callsite off for this one too. Seen failing with an unregistered second dispatch
/// (`Dispatch::none`): the window's PANIC line went uncaught in 3 of 3 full runs of this binary,
/// and was caught alone.
#[derive(Clone)]
pub(super) struct LogLines {
    lines: Arc<Mutex<Vec<String>>>,
    level: tracing::Level,
    /// Called with each line on the thread that logs it, before the logging call returns.
    at: Arc<dyn Fn(&str) + Send + Sync>,
    /// The second dispatch, held only to stay registered.
    _beside: tracing::Dispatch,
}

impl LogLines {
    /// Warn and error lines.
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        Self::capture_from(tracing::Level::WARN)
    }

    /// Lines at `level` or above (INFO keeps info, warn and error lines).
    pub(super) fn capture_from(level: tracing::Level) -> (Self, tracing::subscriber::DefaultGuard) {
        Self::capture_with(level, |_| {})
    }

    /// `capture_from`, calling `at` with each line where it is logged.
    fn capture_with(level: tracing::Level, at: impl Fn(&str) + Send + Sync + 'static) -> (Self, tracing::subscriber::DefaultGuard) {
        let _beside = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let lines = Self { lines: Arc::default(), level, at: Arc::new(at), _beside };
        let guard = tracing::subscriber::set_default(lines.clone());
        (lines, guard)
    }

    pub(super) fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl tracing::Subscriber for LogLines {
    fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
        *m.level() <= self.level
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, e: &tracing::Event<'_>) {
        struct Message(String);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if f.name() == "message" {
                    self.0 = format!("{v:?}");
                }
            }
        }
        let mut m = Message(String::new());
        e.record(&mut m);
        (self.at)(&m.0);
        self.lines.lock().unwrap_or_else(|e| e.into_inner()).push(m.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// With no synth input in the hub there is nothing to watch with: the window's own trajectory plays
/// on, the notice says the guard is not watching and why, and a warn line says so. Seen failing
/// with `play_cluster_to_chord` not asking the guard: the notice read "Playing Cluster to Chord" and no line
/// was logged.
#[test]
fn with_no_synth_input_the_window_s_trajectory_plays_on_and_says_it_is_unwatched() {
    let (mut h, engine, hub, _feed, _lib) = guarded("unwatched", None);
    let (lines, _guard) = LogLines::capture();
    h.state_mut().play_cluster_to_chord();
    let notice = h.state().test_notice().unwrap_or_default();
    assert!(notice.contains("Level guard not watching: the audio hub has no synth input open"), "{notice}");
    std::thread::sleep(Duration::from_millis(500));
    assert!(engine.status().trajectory.is_some() && engine.panic_count() == 0, "it plays on");
    assert!(hub.last_trip().is_none());
    let logged = lines.lines();
    assert!(logged.iter().any(|l| l.contains("plays unwatched") && l.contains("(window)")), "{logged:?}");
    engine.stop_and_panic();
}

fn agent() -> ps3300_midi::Claimant {
    ps3300_midi::Claimant { id: 9, label: "MCP session 9".into() }
}

/// The window over `engine` while the agent's MIDI file plays one key on RIGHT for 20 s, and
/// CENTER goes bright at 15 s when `moves_knobs`. The agent has given control back.
fn over_an_agent_s_file(engine: &Arc<Engine>, tag: &str, moves_knobs: bool) -> (Harness<'static, Ps3300App>, Library) {
    use ps3300_core::trajectory::{NoteSequence, TimedControl, TimedNote};
    let mut bright = PartialSemanticPatch::default();
    bright.panel_mut(1).cutoff = Some(1.0);
    let control = TimedControl { at_ms: 15_000, patch: bright, ccs: vec![], pot_dump: None };
    let song = NoteSequence {
        name: "song".into(),
        notes: vec![TimedNote { start_ms: 0, hold_ms: 20_000, note: 67, velocity: 100, panel: Some(2) }],
        controls: if moves_knobs { vec![control] } else { vec![] },
    };
    engine.claim_control(&agent(), true, Duration::ZERO).unwrap();
    engine.start_playback_for(&agent(), || engine.play_sequence(song, 0)).unwrap().unwrap();
    engine.release_control(9);
    let lib = Library::new(tag);
    let h = window(engine.clone(), None, lib.library());
    (h, lib)
}

fn left_cutoff(value: u8) -> Vec<super::Edit> {
    vec![super::Edit { target: CcTarget::Panel(0), cc: ps3300_core::cc::panel::DLPF_CUTOFF, value, discrete: false, label: "LEFT CUTOFF".into() }]
}

/// Moving cutoff here stops an agent's file that moves knobs and says that it did and why, though
/// the file moves another knob. The cutoff is the person's from then on, on every panel the link
/// moved it on.
#[test]
fn moving_a_knob_stops_the_agent_s_moving_music_and_says_why() {
    let engine = offline();
    let (mut h, _lib) = over_an_agent_s_file(&engine, "moving", true);
    h.state_mut().link_panels = true;
    h.state_mut().apply_edits(left_cutoff(40));
    h.run_steps(2);
    let notice = h.state().test_notice().unwrap();
    assert!(notice.starts_with("The music stopped because you touched LEFT CUTOFF. MCP session 9 must ask again"), "{notice}");
    assert!(engine.status().midi_playback.is_none());
    let held: Vec<String> = engine.read(|s| s.hands.on(Instant::now()).iter().map(|h| h.name()).collect());
    assert_eq!(held, ["panel_1.cutoff", "panel_2.cutoff", "panel_3.cutoff"]);
    engine.shutdown();
}

/// A file of notes alone goes on past the same move with no PANIC. The strip offers Stop file
/// beside STOP (PANIC), which ends the file and sends no PANIC either; choosing Off in Stage Mode
/// ends one too.
#[test]
fn a_file_of_notes_goes_on_past_a_knob_until_stop_or_off() {
    let engine = offline();
    let (mut h, _lib) = over_an_agent_s_file(&engine, "notes", false);
    let panics = engine.panic_count();
    h.state_mut().apply_edits(left_cutoff(40));
    h.run_steps(2);
    let notice = h.state().test_notice().unwrap();
    assert!(notice.contains("the notes go on") && notice.contains("Stop file"), "{notice}");
    assert!(engine.status().midi_playback.is_some());
    h.get_by_label("Stop file").click();
    h.run_steps(2);
    assert!(engine.status().midi_playback.is_none() && h.query_by_label("Stop file").is_none());
    assert_eq!(engine.panic_count(), panics);
    assert!(h.state().test_notice().unwrap().contains("Stopped the MIDI file song"));

    let (mut h, _lib) = over_an_agent_s_file(&engine, "off", false);
    h.state_mut().choose_stage_mode(super::stage_switch::StageMode::Off);
    assert!(engine.status().midi_playback.is_none());
    engine.shutdown();
}

/// The strip at the smallest window while an agent's file plays: the file's name, Stop file and
/// STOP (PANIC) side by side, none over another.
#[test]
fn snapshot_min_window_agent_midi_file() {
    let running = WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: Some(3), reason: None };
    let mut h = connected_window(super::MIN_WINDOW, running);
    let mut status = h.state().engine_status();
    status.midi_playback = Some(ps3300_midi::TrajectoryProgress {
        name: "thirty_six_strings_rotation_adaptive_ji_7_limit".into(),
        progress: 0.2,
        elapsed_ms: 20_000,
        duration_ms: 100_000,
        started_ms: NOW - 20_000,
    });
    h.state_mut().set_test_state(status, NOW, super::activity::OwnRuns::default(), super::activity::AgentNotes::default());
    h.run_steps(8);
    let _ = h.get_by_label_contains("Assistant: MIDI FILE");
    let (file, all) = (h.get_by_label("Stop file").rect(), h.get_by_label("STOP (PANIC)").rect());
    assert!(file.right() < all.left() && all.right() <= super::MIN_WINDOW[0], "{file:?} {all:?}");
    h.snapshot("workstation_min_window_agent_midi_file");
}


#[test]
fn sound_lab_input_removed_after_review_disarms_the_plan() {
    let lib = Library::new("lab-source");
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        fake_synth: Some(ps3300_midi::FakeSynth::new()),
        ..Default::default()
    });
    let (hub, _feed) = hearing(0.);
    let server = Ps3300McpServer::with_hub(Some(&lib.0), engine.clone(), lib.library(), hub.clone());
    assert!(wait_until(|| engine.status().connection.is_connected(), 3000));
    let mut h = window(engine.clone(), Some(server.clone()), lib.library());
    assert!(Arc::ptr_eq(&h.state().hub, &hub));
    for label in ["Macros", "Sound Lab…", "Measure", "Review plan · silent"] {
        h.run_steps(SETTLE_STEPS);
        h.get_by_label(label).click();
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label("Play and measure").is_some()
    }, 3000));
    hub.close(Role::Synth);
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("No synth input · Check Settings");
    h.get_by_label("Synth input lost. Reconnect and review a new plan.");
    assert!(h.query_by_label("Play and measure").is_none());
    h.get_by_label("Review plan · silent");
    assert!(server.active_job_summary().is_none());
    assert!(engine.status().audition.is_none());
    engine.shutdown();
}

#[test]
fn sound_lab_a_review_is_silent_and_panic_stops_the_window_run() {
    let lib = Library::new("lab-stop");
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        fake_synth: Some(ps3300_midi::FakeSynth::new()),
        ..Default::default()
    });
    let (hub, _feed) = hearing(0.);
    let server = Ps3300McpServer::with_hub(Some(&lib.0), engine.clone(),lib.library(),hub);
    assert!(wait_until(|| engine.status().connection.is_connected(), 3000));
    let mut h = window(engine.clone(), Some(server.clone()), lib.library());
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Macros").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Sound Lab…").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Measure").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Review plan · silent").click();
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label("Play and measure").is_some()
    }, 3000));
    assert!(server.active_job_summary().is_none());
    assert!(engine.status().audition.is_none());
    h.get_by_label("Play and measure").click();
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label("Stop and PANIC").is_some() && engine.status().audition.is_some()
    }, 4000));
    let before = engine.panic_count();
    h.get_by_label("Stop and PANIC").click();
    h.run_steps(SETTLE_STEPS);
    assert!(wait_until(|| server.active_job_summary().is_none(), 4000));
    assert!(engine.panic_count() > before);
    assert!(engine.status().audition.is_none());
    assert!(!lib.0.join("atlas/atlas.jsonl").exists());
    engine.shutdown();
}

#[test]
fn a_stalled_repaint_never_holds_the_midi_caller_and_wakes_coalesce() {
    let (entered, calls) = std::sync::mpsc::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let (done, ready) = std::sync::mpsc::channel();
    let timeout = std::time::Duration::from_secs(3);
    let wake = super::repaint_relay(move || {
        entered.send(()).unwrap();
        let _ = wait.recv_timeout(timeout);
    });
    wake();
    calls.recv_timeout(timeout).unwrap();
    let producer = std::thread::spawn(move || {
        for _ in 0..10000 {
            wake();
        }
        done.send(()).unwrap();
    });
    ready.recv_timeout(std::time::Duration::from_secs(1)).expect("MIDI worker waited for the window");
    producer.join().unwrap();
    release.send(()).unwrap();
    calls.recv_timeout(timeout).expect("lost the wake behind the busy frame");
    release.send(()).unwrap();
    assert_eq!(calls.recv_timeout(timeout), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
}

#[test]
fn sound_lab_find_blocks_only_the_live_choices_that_would_round_a_dial() {
    use ps3300_core::{cc::panel, codec::cc_to_ten_bit, hardware::HardwarePatch};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let lib = Library::new("live-fine");
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    let target = CcTarget::Panel(0);
    let fine = cc_to_ten_bit(29) + 1;
    home.set_ten_bit(target, panel::EM_ATTACK, fine);
    assert_eq!(home.patch().get(target, panel::EM_ATTACK), 29);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()), ..Default::default()
    });
    assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home), 4000));
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    for action in ["Find a Sound", "Bloom", "Show three ideas", "Try on my keys"] {
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label_contains("Blossom · sent").is_some()
    }, 3000));
    let _ = h.get_by_label_contains("Dewdrop would round LEFT Attack");
    for label in ["Try Dewdrop", "Try Afterglow"] {
        assert!(h.get_by_label(label).accesskit_node().is_disabled());
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    assert_eq!(fake.edit_buffer().unwrap().ten_bit(target, panel::EM_ATTACK), Some(fine));
    h.get_by_label("Return to original").click();
    h.run_steps(SETTLE_STEPS);
    assert!(wait_until(|| fake.edit_buffer().as_ref() == Some(&home), 3000));
    assert!(fake.program_writes().is_empty());
    engine.shutdown();
}

#[test]
fn sound_lab_find_exact_panic_preserves_fine_values_without_replaying_the_edit() {
    use ps3300_core::{cc::panel::EM_RELEASE, hardware::HardwarePatch};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let lib = Library::new("find-exact-panic");
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    let left = CcTarget::Panel(0);
    home.set_ten_bit(left, EM_RELEASE, 517);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home), 4000));
    let mut h = window(engine.clone(), None, lib.library());
    for action in ["Find a Sound", "One dial", "10-bit", "Release", "+1", "Try exact edit"] {
        h.run_steps(SETTLE_STEPS);
        h.get_by_label(action).click();
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label("Return to original").is_some()
    }, 3000));
    let mut idea = home.clone();
    idea.set_ten_bit(left, EM_RELEASE, 518);
    assert_eq!(fake.edit_buffer().as_ref(), Some(&idea));
    assert_eq!(home.patch(), idea.patch());
    engine.panic_confirmed(PANIC_ACK_WAIT).unwrap();
    let stopped = fake.received().len();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(fake.edit_buffer().as_ref(), Some(&idea));
    assert!(h.state().exact_trial(), "the only exact starting image was dropped after PANIC");
    assert!(h.query_by_label("LEFT Release started at 517 / 1023").is_some());
    assert!(h.query_by_label("Return to original").is_none());
    assert_eq!(fake.received().len(), stopped, "PANIC must not start a return");

    // An explicit return still needs a new, matching read. A second PANIC
    // during that read invalidates the click, even if the reply matches.
    fake.set_hold_replies(true);
    h.get_by_label("Check and return").click();
    h.run_steps(SETTLE_STEPS);
    assert!(wait_until(|| fake.replies_held() == 1, 1000));
    engine.panic_confirmed(PANIC_ACK_WAIT).unwrap();
    fake.set_hold_replies(false);
    assert!(fake.release_reply(0));
    h.run_steps(SETTLE_STEPS);
    assert_eq!(fake.edit_buffer().as_ref(), Some(&idea));
    h.get_by_label("Check and return").click();
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label_contains("Original sound restored and verified").is_some()
    }, 3000));
    assert_eq!(fake.edit_buffer().as_ref(), Some(&home));
    assert!(fake.program_writes().is_empty());
    engine.shutdown();
}

#[test]
fn sound_lab_find_exact_linger_recovery_refuses_other_edits_and_connections() {
    use ps3300_core::{cc::panel::EM_RELEASE, hardware::HardwarePatch};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let lib = Library::new("find-linger-interrupted");
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    home.set_ten_bit(CcTarget::Panel(0), EM_RELEASE, 480);
    home.set_ten_bit(CcTarget::Panel(1), EM_RELEASE, 517);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home), 4000));
    let mut h = window(engine.clone(), None, lib.library());
    for action in ["Find a Sound", "Linger", "Show three ideas", "Gentle fade", "Try Linger"] {
        h.run_steps(SETTLE_STEPS);
        h.get_by_label(action).click();
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label("Return to original").is_some()
    }, 3000));
    h.state_mut().panic();
    assert!(wait_until(|| {
        h.run_steps(2);
        h.state().panic_pending.is_none() && h.query_by_label("Check and return").is_some()
    }, 3000));
    // A different low bit on the protected CENTER is invisible to the CC mirror.
    let idea = fake.edit_buffer().unwrap();
    let mut other = idea.clone();
    other.set_ten_bit(CcTarget::Panel(1), EM_RELEASE, 518);
    assert_eq!(idea.patch(), other.patch());
    fake.set_edit_buffer(other.clone());
    h.get_by_label("Check and return").click();
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label_contains("Edit buffer differs").is_some()
    }, 3000));
    assert_eq!(fake.edit_buffer().as_ref(), Some(&other));
    assert_eq!(engine.image_on_synth().as_ref(), Some(&idea));

    // Even an identical image on the next route cannot authorize a return.
    fake.set_edit_buffer(idea.clone());
    let route = engine.route_generation();
    engine.set_global_channel(1).unwrap();
    assert!(wait_until(|| engine.route_generation() != route, 3000));
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("LEFT Release started at 480 / 1023");
    h.get_by_label_contains("belong to the previous connection");
    assert!(h.query_by_label("Check and return").is_none());
    h.get_by_label("Dismiss").click();
    h.run_steps(SETTLE_STEPS);
    assert!(!h.state().exact_trial());
    assert_eq!(fake.edit_buffer().as_ref(), Some(&idea));
    assert!(fake.program_writes().is_empty());
    engine.shutdown();
}

#[test]
fn sound_lab_find_linger_checks_the_whole_image_on_try_and_return() {
    use ps3300_core::{cc::panel::EM_RELEASE, hardware::HardwarePatch};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let lib = Library::new("find-linger");
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    home.set_ten_bit(CcTarget::Panel(0), EM_RELEASE, 480);
    home.set_ten_bit(CcTarget::Panel(1), EM_RELEASE, 517);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().is_some(), 4000));
    let mut h = window(engine.clone(), None, lib.library());
    for action in ["Macros", "Sound Lab…", "Find", "Linger", "Show three ideas", "Gentle fade", "Try Linger"] {
        h.run_steps(SETTLE_STEPS);
        h.get_by_label(action).click();
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label("Return to original").is_some()
    }, 3000));
    let mut idea = home.clone();
    idea.set_ten_bit(CcTarget::Panel(0), EM_RELEASE, 672);
    assert_eq!(fake.edit_buffer(), Some(idea));
    h.get_by_label("Return to original").click();
    assert!(wait_until(|| {
        h.run_steps(2);
        h.query_by_label_contains("Original sound restored and verified").is_some()
    }, 3000));
    assert_eq!(fake.edit_buffer(), Some(home));
    assert!(engine.status().held_notes.is_empty());
    let baseline = fake.edit_buffer().unwrap();
    for name in ["Attack", "Decay", "Sustain", "Release", "Resonator 1", "Resonator 2", "Resonator 3", "Intensity", "Mixer level"] {
        if name == "Attack" {
            for action in ["One dial","10-bit"] {
                h.get_by_label(action).click();
                h.run_steps(SETTLE_STEPS);
            }
        }
        h.get_by_label(name).click();
        h.run_steps(SETTLE_STEPS);
        let action = if name == "Sustain" || name == "Mixer level" { "-1" } else { "+1" };
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
        h.get_by_label("Try exact edit").click();
        assert!(wait_until(|| {
            h.run_steps(2);
            h.query_by_label("Return to original").is_some()
        }, 3000),"{name}");
        assert_ne!(fake.edit_buffer().unwrap(),baseline);
        h.get_by_label("Return to original").click();
        assert!(wait_until(|| {
            h.run_steps(2);
            h.query_by_label_contains("Original sound restored and verified").is_some()
        }, 3000),"{name}");
        assert_eq!(fake.edit_buffer().unwrap(),baseline);
    }
    h.get_by_label("Describe").click();
    h.run_steps(SETTLE_STEPS);
    // A 23h acknowledgement can arrive even when the instrument did not keep the dump.
    fake.set_store(false);
    for action in ["Linger","Show three ideas", "Try Linger"] {
        h.run_steps(SETTLE_STEPS);
        h.get_by_label(action).click();
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        assert!(h.query_by_label("Return to original").is_none());
        h.query_by_label_contains("The synth did not confirm").is_some()
    }, 3000));
    assert!(fake.program_writes().is_empty());
    assert_eq!(engine.image_on_synth(), fake.edit_buffer());
}

#[test]
fn sound_lab_find_reviews_silently_and_never_applies_offline() {
    let lib = Library::new("find-silent");
    let engine = Engine::start(EngineConfig { midi_enabled:false,..Default::default() });
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let base=engine.live_patch();
    for action in ["Macros","Sound Lab…","Find","Duck quack","Show three ideas","Original","Hear idea","Why this works","Try on my keys"] {
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
        assert_eq!(engine.live_patch(),base);
        assert!(engine.status().audition.is_none());
    }
    h.get_by_label_contains("Local review and saving are available");
    assert!(h.get_by_label("Try on my keys").accesskit_node().is_disabled());
    h.get_by_label("One dial").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Show three ideas").click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label("Middle").is_some());
    assert_eq!(engine.live_patch(),base);
}

#[test]
fn sound_lab_find_saves_a_recallable_copy_without_applying_it() {
    let lib = Library::new("find-save-copy");
    let engine = offline();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let base = engine.live_patch();
    let revision = engine.read(|s| s.history.revision());
    for action in ["Macros", "Sound Lab…", "Find", "Bloom", "Show three ideas", "Save local copy"] {
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
    }
    let until = Instant::now() + Duration::from_secs(4);
    while !h.state().presets.iter().any(|p| p.name == "Bloom Blossom") && Instant::now() < until {
        h.run_steps(2);
        std::thread::yield_now();
    }
    assert!(h.state().presets.iter().any(|p| p.name == "Bloom Blossom"));
    let file = lib.library().load("Bloom Blossom").unwrap();
    assert_eq!(file.category, "Find a Sound");
    assert!(file.program_slot.is_none() && file.trajectory.is_none() && file.note_swoop.is_none());
    let recalled = file.to_hardware();
    assert_ne!(recalled.panels[0], base.panels[0]);
    assert_eq!(recalled.panels[1..], base.panels[1..]);
    assert_eq!(recalled.mixer, base.mixer);
    assert_eq!(engine.live_patch(), base);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert!(engine.status().audition.is_none());
    assert!(h.query_by_label("Try on my keys").is_some());
}

#[test]
fn teach_dial_two_positions_leave_only_one_control_in_a_saved_movement() {
    use ps3300_core::cc::panel::RESO_2;
    let lib = Library::new("two-marks");
    let engine = offline();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    h.state_mut().lab.bind_atlas(ps3300_core::atlas::AtlasStore::new(None));
    h.state_mut().open_goal(super::sound_lab::Goal::Motion);
    h.run_steps(SETTLE_STEPS);
    let start = engine.live_patch();
    let target = CcTarget::Panel(1);
    let a = start.get(target, RESO_2);
    let b = if a > 63 { a - 32 } else { a + 32 };
    for label in ["Teach a dial", "CENTER", "Resonator 2", "Mark A"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    assert!(h.get_by_label("Mark B").accesskit_node().is_disabled());
    assert_eq!(h.state().taught_dial(target, RESO_2), Some((Some(a), None)));
    assert_eq!(h.state().taught_dial(CcTarget::Panel(2), RESO_2), None);
    assert_eq!(h.state().taught_dial(target, ps3300_core::cc::panel::RESO_1), None);
    assert_eq!(engine.live_patch(), start);
    engine.write(|s| s.set_cc_live(target, RESO_2, b));
    let home = engine.live_patch();
    let rev = engine.read(|s| s.history.revision());
    h.run_steps(SETTLE_STEPS);
    for label in ["Mark B", "Save movement"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    let name = "CENTER Resonator 2";
    assert_eq!(h.state().taught_dial(target, RESO_2), Some((Some(b), Some(a))));
    let until = Instant::now() + Duration::from_secs(4);
    while !h.state().presets.iter().any(|p| p.name == name) && Instant::now() < until {
        h.run_steps(2);
        std::thread::yield_now();
    }
    let saved = lib.library().load(name).unwrap();
    assert!(saved.program_slot.is_none() && saved.note_swoop.is_none());
    let spec = saved.trajectory.as_ref().unwrap();
    assert!(spec.audition_notes.is_empty() && spec.keyframes.iter().all(|k| k.note_events.is_empty()));
    let motion = spec.resolve(&saved.patch).unwrap();
    for (phase, expected) in [(0., &home), (0.5, &start), (1., &home)] {
        assert_eq!(motion.sample(phase).to_hardware(home.metadata.clone()), *expected);
    }
    assert_eq!(engine.live_patch(), home);
    assert_eq!(engine.read(|s| s.history.revision()), rev);
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
    engine.stop_and_panic();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label("Play movement").is_none());
    assert!(h.query_by_label("Save movement").is_none());
    assert!(h.query_by_label_contains("Mark A again").is_some());
    assert_eq!(h.state().taught_dial(target, RESO_2), Some((None, None)));
    h.get_by_label("Other movements").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().taught_dial(target, RESO_2), None);
}

#[test]
fn teach_dial_out_of_range_follower_never_clips_or_queues_a_partial_gesture() {
    use ps3300_core::cc::panel::DLPF_CUTOFF;
    let lib = Library::new("taught-range");
    let engine = offline();
    let center = CcTarget::Panel(1);
    engine.write(|s| s.set_ccs_live(&[(CcTarget::Panel(0), DLPF_CUTOFF, 70), (center, DLPF_CUTOFF, 3)]));
    let live = engine.live_patch();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    h.state_mut().open_goal(super::sound_lab::Goal::Teach);
    h.run_steps(SETTLE_STEPS);
    for label in ["Mark A", "Sketch B", "Follow"] {
        h.get_all_by_label(label).next().unwrap().click();
        h.run_steps(SETTLE_STEPS);
    }
    assert!(h.query_by_label_contains("CENTER needs 24 steps down").is_some());
    for label in ["Play movement", "Save movement"] {
        assert!(h.get_by_label(label).accesskit_node().is_disabled());
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    h.get_by_label("Fit to 3 steps").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().taught_dial(CcTarget::Panel(0), DLPF_CUTOFF), Some((Some(70), Some(67))));
    assert_eq!(h.state().taught_dial(center, DLPF_CUTOFF), Some((Some(3), Some(0))));
    assert!(h.query_by_label("Fit to 3 steps").is_none());
    h.get_by_label("Reset marks").click();
    h.run_steps(SETTLE_STEPS);
    for label in ["Mark A", "Sketch B"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    h.get_all_by_label("Opposite").next().unwrap().click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().taught_dial(center, DLPF_CUTOFF), Some((Some(3), Some(27))));
    assert_eq!(h.state().taught_dial(CcTarget::Panel(2), DLPF_CUTOFF), None);
    assert!(!h.get_by_label("Save movement").accesskit_node().is_disabled());
    assert_eq!(std::fs::read_dir(&lib.0).unwrap().count(), 0);
    assert!(engine.status().trajectory.is_none());
    assert_eq!(live, engine.live_patch());
    h.get_by_label("Reset marks").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().taught_dial(center, DLPF_CUTOFF), None);
}

#[test]
fn teach_dial_follow_and_opposite_keep_each_panels_home_on_the_wire_and_in_the_copy() {
    use ps3300_core::{cc::panel::{RESO_2, RESO_3}, hardware::HardwarePatch};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let lib = Library::new("taught-trio");
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    for (i, v) in [(0, 36), (1, 99), (2, 70)] {
        home.set_cc(CcTarget::Panel(i), RESO_3, v);
    }
    home.set_ten_bit(CcTarget::Panel(1), RESO_2, 517);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()), ..Default::default()
    });
    let (hub, _feed) = hearing(0.001);
    let server = Ps3300McpServer::with_hub(None, engine.clone(), lib.library(), hub);
    assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home), 4000));
    let mut h = window(engine.clone(), Some(server), lib.library());
    h.run_steps(SETTLE_STEPS);
    h.state_mut().open_goal(super::sound_lab::Goal::Teach);
    h.run_steps(SETTLE_STEPS);
    let first = fake.received().len();
    for label in ["RIGHT", "Resonator 2", "Mark A", "Sketch B"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    h.get_all_by_label("Follow").nth(1).unwrap().click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label_contains("CENTER Resonator 2 has a fine setting").is_some());
    assert!(h.query_by_label_contains("517/1023").is_some());
    assert!(h.get_by_label("Play movement").accesskit_node().is_disabled());
    assert!(!h.get_by_label("Save movement").accesskit_node().is_disabled());
    h.get_by_label("Play movement").click();
    h.run_steps(SETTLE_STEPS);
    h.get_all_by_label("Stay").nth(1).unwrap().click();
    h.run_steps(SETTLE_STEPS);
    assert!(!h.get_by_label("Play movement").accesskit_node().is_disabled());
    assert!(fake.received_since(first).is_empty() && engine.status().trajectory.is_none());
    for label in ["Resonator 3", "Mark A"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    home.set_cc(CcTarget::Panel(2), RESO_3, 46);
    fake.set_edit_buffer(home.clone());
    fake.send_cc(2, RESO_3, 46);
    assert!(wait_until(|| engine.live_patch().get(CcTarget::Panel(2), RESO_3) == 46, 2000));
    h.run_steps(SETTLE_STEPS);
    let before = fake.received().len();
    let original = engine.live_patch();
    for (label, row) in [("Mark B", 0), ("Follow", 0), ("Opposite", 1), ("Save movement", 0)] {
        h.get_all_by_label(label).nth(row).unwrap().click();
        h.run_steps(SETTLE_STEPS);
    }
    let name = "RIGHT Resonator 3 trio";
    for (i, a, b) in [(0, 36, 60), (1, 99, 75), (2, 46, 70)] {
        assert_eq!(h.state().taught_dial(CcTarget::Panel(i), RESO_3), Some((Some(a), Some(b))));
    }
    assert!(wait_until(|| {
        h.run_steps(2);
        h.state().presets.iter().any(|p| p.name == name)
    }, 3000));
    let saved = lib.library().load(name).unwrap();
    assert!(saved.program_slot.is_none() && saved.note_swoop.is_none());
    let spec = saved.trajectory.unwrap();
    assert!(spec.audition_notes.is_empty() && !spec.release_notes_at_end);
    assert!(spec.keyframes.iter().all(|k| k.note_events.is_empty()));
    let motion = spec.resolve(&saved.patch).unwrap();
    let mut peak = original.clone();
    for (i, v) in [(0, 60), (1, 75), (2, 70)] {
        peak.set(CcTarget::Panel(i), RESO_3, v);
    }
    for (phase, expected) in [(0., &original), (0.5, &peak), (1., &original)] {
        assert_eq!(motion.sample(phase).to_hardware(original.metadata.clone()), *expected);
    }
    assert!(fake.received_since(before).is_empty());
    h.get_by_label("Play movement").click();
    h.run_steps(SETTLE_STEPS);
    assert!(engine.status().trajectory.is_some());
    assert!(h.query_by_label_contains("CENTER   Resonator 3").is_some());
    assert!(h.query_by_label_contains("RIGHT   Resonator 3").is_some());
    assert!(h.query_by_label_contains("LEFT   Resonator 3").is_some());
    let [width, height] = super::MIN_WINDOW;
    h.set_size(egui::vec2(width, height));
    h.run_steps(SETTLE_STEPS);
    assert!(h.get_by_label_contains("PANIC stops immediately").rect().bottom() < height);
    assert!(wait_until(|| engine.status().trajectory.is_none(), 6500));
    h.run_steps(SETTLE_STEPS);
    let wire = fake.received_since(before);
    assert!(wire.iter().all(|m| matches!(m.as_slice(), [0xB0..=0xB2, RESO_3, _])));
    for (ch, start, end) in [(0xB0, 36, 60), (0xB1, 99, 75), (0xB2, 46, 70)] {
        let values: Vec<_> = wire.iter().filter(|m| m[0] == ch).map(|m| m[2]).collect();
        assert!(values.iter().all(|v| (start.min(end)..=start.max(end)).contains(v)));
        assert!(values.contains(&end));
        assert_eq!(values.last(), Some(&start));
    }
    assert_eq!(fake.edit_buffer(), Some(home));
    assert!(fake.program_writes().is_empty());
    assert_eq!(engine.live_patch(), original);
    let trips = h.get_by_label_contains("Port trips");
    assert!(trips.rect().bottom() < height);
    for unit in ["LEFT", "CENTER", "RIGHT"] {
        assert!(h.query_by_label_contains(&format!("{unit} 1/1")).is_some());
    }
    let delivered = fake.received().len();
    h.get_by_label("2").click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label_contains("Port trips").is_none(), "the receipt is for one trip");
    h.get_all_by_label("Stay").next().unwrap().click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(h.state().taught_dial(CcTarget::Panel(0), RESO_3), None);
    let restore = h.get_by_label("Use last move");
    assert!(restore.rect().bottom() < height);
    restore.click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label("Use last move").is_none());
    assert!(h.query_by_label_contains("LEFT 1/1").is_some());
    assert_eq!(h.state().taught_dial(CcTarget::Panel(0), RESO_3), Some((Some(36), Some(60))));
    assert!(fake.received_since(delivered).is_empty() && engine.status().trajectory.is_none());
    h.get_by_label("Timing details").click();
    h.run_steps(SETTLE_STEPS * 3);
    assert!(h.get_by_label_contains("edit-buffer readback").rect().bottom() < height);
}

#[test]
fn teach_dial_physical_turn_then_guarded_play_sends_only_that_dial_and_comes_home() {
    use ps3300_core::{cc::panel::RESO_3, hardware::HardwarePatch};
    use ps3300_midi::{FakeSynth, sysex::ProgramImage};
    let lib = Library::new("dial-guard");
    let target = CcTarget::Panel(2);
    let mut home = ProgramImage::from_patch(&HardwarePatch::default());
    home.set_cc(target, RESO_3, 80);
    home.set_ten_bit(target, ps3300_core::cc::panel::RESO_2, 517);
    let fake = FakeSynth::with_panel_response(home.clone());
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig {
        midi_enabled: false,
        adopt_edit_buffer: true,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    let (hub, _feed) = hearing(0.001);
    let server = Ps3300McpServer::with_hub(None, engine.clone(), lib.library(), hub);
    assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().is_some(), 4000));
    let mut h = window(engine.clone(), Some(server), lib.library());
    h.run_steps(SETTLE_STEPS);
    h.state_mut().open_goal(super::sound_lab::Goal::Teach);
    h.run_steps(SETTLE_STEPS);
    let before = fake.received().len();
    for label in ["RIGHT", "Resonator 2", "Mark A", "Sketch B", "Play movement"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    assert!(engine.status().trajectory.is_none(), "playing must not flatten a fine starting value");
    assert!(h.query_by_label_contains("has a fine setting").is_some());
    assert!(fake.received_since(before).is_empty());
    for label in ["Resonator 3", "Mark A"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE_STEPS);
    }
    // KBD/KNOB carries a physical edit already made on the synth.
    home.set_cc(target, RESO_3, 48);
    fake.set_edit_buffer(home.clone());
    fake.send_cc(2, RESO_3, 48);
    assert!(wait_until(|| engine.live_patch().get(target, RESO_3) == 48, 2000));
    h.run_steps(SETTLE_STEPS);
    let start = fake.received().len();
    h.get_by_label("Mark B").click();
    h.run_steps(SETTLE_STEPS);
    fake.play_key(60, true);
    assert!(wait_until(|| !engine.status().keyboard_notes_seen.held.is_empty(), 1500));
    h.get_by_label("Play movement").click();
    h.run_steps(SETTLE_STEPS);
    assert!(engine.status().trajectory.is_none(), "a held key must block movement");
    assert!(h.query_by_label_contains("Release keys and finish").is_some());
    fake.play_key(60, false);
    assert!(wait_until(|| engine.status().keyboard_notes_seen.held.is_empty(), 1500));
    h.run_steps(SETTLE_STEPS);
    assert!(engine.status().trajectory.is_none(), "key release must not trigger a deferred start");
    assert!(fake.received_since(start).is_empty());
    h.get_by_label("Play movement").click();
    h.run_steps(SETTLE_STEPS);
    assert!(engine.status().trajectory.is_some());
    let visible = h.query_all_by_label_contains("RIGHT   Resonator 3").next().is_some();
    assert!(wait_until(|| engine.status().trajectory.is_none(), 6500));
    h.run_steps(SETTLE_STEPS);
    let wire = fake.received_since(start);
    assert!(wire.iter().all(|m| matches!(m.as_slice(), [0xB2, RESO_3, 48..=80])), "{:?}", &wire[..wire.len().min(6)]);
    assert!(wire.iter().any(|m| m[2] == 80));
    assert_eq!(wire.last().unwrap()[2], 48);
    assert_eq!(fake.edit_buffer(), Some(home));
    assert!(fake.program_writes().is_empty());
    assert!(h.query_by_label_contains("App controls match").is_some());
    assert!(h.query_by_label_contains("MIDI ticks skipped").is_some());
    assert!(h.query_by_label_contains("input frames lost").is_some());
    let [w, height] = super::MIN_WINDOW;
    h.set_size(egui::vec2(w, height));
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Timing details").click();
    h.run_steps(SETTLE_STEPS * 3);
    assert!(h.query_by_label_contains("Port accepted").is_some());
    assert!(h.get_by_label_contains("edit-buffer readback").rect().bottom() < height);
    assert!(visible);
}

#[test]
fn sound_lab_motion_saves_two_distinct_copies_even_with_no_atlas() {
    let lib = Library::new("motion-save-copy");
    let engine = offline();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let base = engine.live_patch();
    let revision = engine.read(|s| s.history.revision());
    h.state_mut().lab.bind_atlas(ps3300_core::atlas::AtlasStore::new(None));
    h.state_mut().open_goal(super::sound_lab::Goal::Motion);
    h.run_steps(SETTLE_STEPS);
    for (i, name) in ["Arc L-R 8s", "Arc L-R 8s 2"].into_iter().enumerate() {
        for action in [if i == 0 { "Arc" } else { "RIGHT" }, "Next point", "Save movement"] {
            h.get_by_label(action).click();
            h.run_steps(SETTLE_STEPS);
        }
        let until = Instant::now() + Duration::from_secs(4);
        while !h.state().presets.iter().any(|p| p.name == name) && Instant::now() < until {
            h.run_steps(2);
            std::thread::yield_now();
        }
        assert!(h.state().presets.iter().any(|p| p.name == name));
    }
    for (i, name) in ["Arc L-R 8s", "Arc L-R 8s 2"].into_iter().enumerate() {
        let file = lib.library().load(name).unwrap();
        assert!(file.program_slot.is_none() && file.note_swoop.is_none());
        let spec = file.trajectory.as_ref().unwrap();
        assert!(spec.audition_notes.is_empty());
        assert!(spec.keyframes.iter().all(|k| k.note_events.is_empty()));
        let resolved = spec.resolve(&file.patch).unwrap();
        let mid = resolved.sample(0.5);
        assert_ne!(mid.mixer.channel_volume(0), file.patch.mixer.channel_volume(0));
        assert_eq!(mid.mixer.channel_volume(2) == file.patch.mixer.channel_volume(2), i == 1);
        assert_eq!(resolved.sample(1.).to_hardware(base.metadata.clone()), base);
    }
    assert_eq!(engine.live_patch(), base);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
}

#[test]
fn sound_lab_motion_refresh_recovers_after_ratings_are_repaired() {
    let lib = Library::new("motion-refresh");
    let path = lib.0.join("taste-v1.json");
    std::fs::write(&path, b"broken").unwrap();
    let mut h = window(offline(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    h.state_mut().lab.bind_atlas(ps3300_core::atlas::AtlasStore::new(Some(lib.0.clone())));
    h.state_mut().open_goal(super::sound_lab::Goal::Motion);
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label_contains("Could not read local preferences").is_some());
    h.get_by_label("Next point").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(std::fs::read(&path).unwrap(), b"broken");
    std::fs::write(&path, b"[]").unwrap();
    h.get_by_label("Refresh takes").click();
    h.run_steps(SETTLE_STEPS);
    assert!(h.query_by_label("Save movement").is_some());
    assert!(h.query_by_label_contains("Could not read local preferences").is_none());
    assert!(h.state().engine.status().trajectory.is_none());
}

#[test]
fn short_wav_reloads_survey_for_steady_tone_without_offering_motion() {
    use ps3300_audio::voice::synthetic::{AH, vowel};
    let lib = Library::new("short-wav-survey");
    let path = lib.0.join("short.wav");
    ps3300_audio::wav::write_mono(&path, &vowel(48_000, 0.4, 48., &AH), 48_000).unwrap();
    let report = lib.0.join("unit-survey.json");
    let review = "3   Review sound • silent";
    for [w, height] in [super::DEFAULT_WINDOW, super::MIN_WINDOW] {
        let engine = offline();
        let mut h = window(engine.clone(), None, lib.library());
        h.set_size(egui::vec2(w, height));
        h.run_steps(SETTLE_STEPS);
        let base = engine.live_patch();
        let revision = engine.read(|s| s.history.revision());
        let survey = h.state_mut().test_survey_path(&report);
        h.state_mut().test_reference_path(&path);
        h.run_steps(SETTLE_STEPS);
        let click = |h: &mut Harness<'_, Ps3300App>, label: &str| {
            h.get_by_label(label).scroll_to_me();
            h.run_steps(SETTLE_STEPS);
            h.get_by_label(label).click();
            h.run_steps(SETTLE_STEPS);
        };
        click(&mut h, "Analyze path");
        assert!(wait_until(|| {
            h.run_steps(2);
            h.query_by_label(review).is_some()
        }, 8000));
        h.get_by_label_contains("Review the steady tone");
        assert!(h.query_by_label("Allow all three panels for review").is_none());
        h.get_by_label("Reload survey");
        h.get_by_label("Open folder");
        h.get_by_label_contains("No paired survey");
        assert!(h.get_by_label("Use my synth").accesskit_node().is_disabled());
        assert!(h.query_by_label_contains("For B,").is_none());
        std::fs::write(&report, survey.to_string()).unwrap();
        click(&mut h, "Reload survey");
        assert!(!h.get_by_label("Use my synth").accesskit_node().is_disabled());
        assert!(h.query_by_label_contains("For B,").is_none());
        click(&mut h, "Use my synth");
        click(&mut h, review);
        h.get_by_label("Compare three ideas");
        assert!(h.query_by_label("B   Play my synth").is_none());
        assert!(h.query_by_label_contains("Survey vs standard").is_some()
            || h.query_by_label_contains("Your survey leaves").is_some());
        click(&mut h, "Reload survey");
        h.get_by_label(review);
        h.get_by_label_contains("only if you measured");
        assert!(h.query_by_label("Compare three ideas").is_none());
        assert_eq!(engine.live_patch(), base);
        assert_eq!(engine.read(|s| s.history.revision()), revision);
        assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
        std::fs::remove_file(&report).unwrap();
    }
}

#[test]
fn sound_lab_find_keeps_wav_motion_without_source_path_or_test_notes() {
    let lib = Library::new("wav-motion-copy");
    let engine = offline();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let base = engine.live_patch();
    let revision = engine.read(|s| s.history.revision());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/voice/paired_A.wav");
    h.state_mut().test_reference_path(&path);
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Analyze path").click();
    h.run_steps(SETTLE_STEPS);
    let until = Instant::now() + Duration::from_secs(8);
    while h.query_by_label("Allow all three panels for review").is_none() && Instant::now() < until {
        h.run_steps(2);
        std::thread::yield_now();
    }
    for action in ["Allow all three panels for review", "3   Review sound • silent", "Save movement A"] {
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
    }
    let until = Instant::now() + Duration::from_secs(4);
    while !h.state().presets.iter().any(|p| p.name == "WAV A standard") && Instant::now() < until {
        h.run_steps(2);
        std::thread::yield_now();
    }
    let file = lib.library().load("WAV A standard").unwrap();
    assert!(!file.to_json().contains("paired_A"));
    assert!(file.program_slot.is_none() && file.note_swoop.is_none() && file.verified_against.is_none());
    let spec = file.trajectory.as_ref().unwrap();
    assert!(!spec.release_notes_at_end && spec.audition_notes.is_empty());
    assert!(spec.keyframes.iter().all(|k| k.note_events.is_empty()));
    let resolved = spec.resolve(&file.patch).unwrap();
    let mid = resolved.sample(0.5);
    for i in 0..3 {
        assert!(mid.mixer.channel_volume(i) < file.patch.mixer.channel_volume(i));
    }
    assert_eq!(resolved.sample(1.).to_hardware(base.metadata.clone()), base);
    // Resolve the file from disk through the worker's simulated scheduler.
    // Reconstruct the receiving controls independently from actual MIDI bytes.
    for multi_channel in [true, false] {
        use ps3300_core::{hardware::HardwarePatch, safety::SafetyLimiter};
        use ps3300_midi::{WireLayout, layout::WireDecoder, scheduler::MAX_PER_TICK, timeline};
        let layout = WireLayout { global_channel: 5, multi_channel };
        let start = file.to_hardware();
        let sent = timeline::trajectory(spec.resolve(&file.patch).unwrap(), start.clone(), SafetyLimiter::default(), &layout);
        let mut received = start.clone();
        let mut decoder = WireDecoder::default();
        let mut moved = [false; 3];
        for (ms, messages) in sent.wire(&layout) {
            assert!(messages.len() <= MAX_PER_TICK, "wire budget exceeded at {ms} ms");
            for [status, cc, value] in messages {
                assert_eq!(status & 0xf0, 0xb0, "unexpected note or program command");
                if let Some((channel, cc, value)) = decoder.decode(&layout, status & 15, cc, value) {
                    let target = HardwarePatch::route_incoming(channel, cc).unwrap();
                    if let CcTarget::Panel(i) = target {
                        moved[i as usize] |= value != start.get(target, cc);
                    }
                    received.set(target, cc, value);
                }
            }
        }
        assert_eq!(moved, [true; 3]);
        assert_eq!(received, start, "scheduled controls failed to restore in layout {layout:?}");
        assert_eq!(sent.end_patch, start);
    }
    assert_eq!(engine.live_patch(), base);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
}

#[test]
fn picker_patch_only_skips_notes_and_changed_motion_requires_a_new_choice() {
    let engine = offline();
    let lib = Library::new("patch-only");
    let base = engine.live_patch();
    let mut preset = PresetFile::from_hardware("Rain", "", &base);
    preset.trajectory = Some(serde_json::from_value(json!({
        "name":"Sweep", "duration_ms":2000, "keyframes":[{"time_norm":0.}]
    })).unwrap());
    lib.library().save(&preset).unwrap();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let reviewed = h.state().presets[0].motion.unwrap();
    assert_eq!(reviewed.note_events, 0);
    preset.trajectory.as_mut().unwrap().audition_notes.push(
        serde_json::from_value(json!({"time_norm":0., "notes":[60]})).unwrap()
    );
    lib.library().save(&preset).unwrap();
    h.state_mut().load_preset("Rain", Some(reviewed));
    assert!(h.state().test_refusals().0.unwrap().contains("movement changed"));
    assert_eq!(engine.live_patch(), base);
    assert!(engine.status().trajectory.is_none());
    assert_eq!(h.state().presets[0].motion.unwrap().note_events, 1);
    h.get_by_label("Preset").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Play Rain · 2.00s · with notes");
    h.get_by_label("Patch only").click();
    h.run_steps(SETTLE_STEPS);
    assert_eq!(engine.live_patch().metadata.name, "Rain");
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
}

#[test]
fn sound_lab_find_choir_reviews_all_panels_and_explains_controls_silently() {
    let lib = Library::new("choir-review");
    let engine = offline();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let base = engine.live_patch();
    for action in ["Macros", "Sound Lab…", "Find", "Choir", "Allow all three panels for review",
        "Show three ideas", "Bright", "Exact changes"] {
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
    }
    h.get_by_label("LEFT · Ee     CENTER · Ah     RIGHT · Oo");
    h.get_by_label_contains("LEFT  Resonator 1  CC");
    assert_eq!(engine.live_patch(), base);
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
}

#[test]
fn sound_lab_find_compare_uses_the_reviewed_variation_without_applying_it() {
    let lib = Library::new("compare-ideas");
    let engine = offline();
    let mut h = window(engine.clone(), None, lib.library());
    h.run_steps(SETTLE_STEPS);
    let base = engine.live_patch();
    let revision = engine.read(|s| s.history.revision());
    for action in ["Macros", "Sound Lab…", "Find", "Bloom", "Show three ideas", "Compare three ideas"] {
        h.get_by_label(action).click();
        h.run_steps(SETTLE_STEPS);
    }
    h.get_by_label("Attack");
    h.get_by_label("Decay");
    assert!(h.query_by_label("Sustain").is_none());
    for label in ["Dewdrop", "Blossom", "Afterglow"] {
        assert_eq!(h.query_all_by_label(label).count(), 2);
    }
    h.query_all_by_label("Afterglow").last().unwrap().click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Compare three ideas").click();
    h.run_steps(SETTLE_STEPS);
    h.get_by_label("Save local copy").click();
    h.run_steps(SETTLE_STEPS);
    let until = Instant::now() + Duration::from_secs(4);
    while !h.state().presets.iter().any(|p| p.name == "Bloom Afterglow") && Instant::now() < until {
        h.run_steps(2);
        std::thread::yield_now();
    }
    let recalled = lib.library().load("Bloom Afterglow").unwrap().to_hardware();
    assert_eq!(recalled.panels[0][ps3300_core::cc::panel::EM_ATTACK as usize], 34);
    assert_eq!(recalled.panels[1..], base.panels[1..]);
    assert_eq!(engine.live_patch(), base);
    assert_eq!(engine.read(|s| s.history.revision()), revision);
    assert!(engine.status().trajectory.is_none() && engine.status().audition.is_none());
}
