//! Play the real output timing path into a synthetic microphone. Count what
//! reached the output mixer and read the saved file independently of the reply.
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst}},
    time::{Duration, Instant},
};

use ps3300_audio::{AudioHub, HubInput, Role, call::{CallDevices, CallOutput}};
use ps3300_core::preset::PresetLibrary;
use ps3300_mcp::{
    Ps3300McpServer,
    loop_tools::{LoopDesk, LoopDo},
    settings_tools::{Reach, SettingsHome, attach},
};
use ps3300_midi::{Engine, EngineConfig};
use rmcp::{ServiceExt, model::CallToolRequestParams as Request};

const SR: u32 = 16000;
const N: usize = 80;
const LIMIT: Duration = Duration::from_secs(6);

#[derive(Default)]
struct Gate {
    opens: AtomicUsize,
    resume: AtomicBool,
    heard: AtomicUsize,
    end: AtomicBool,
    stream: Mutex<Option<Arc<CallOutput>>>,
}

struct Rig {
    engine: Arc<Engine>,
    home: Arc<SettingsHome>,
    desk: LoopDesk,
    dir: PathBuf,
    gate: Arc<Gate>,
    pump: Option<std::thread::JoinHandle<()>>,
}

fn wait_for(ready: impl Fn() -> bool) {
    let until = Instant::now() + LIMIT;
    while !ready() {
        assert!(Instant::now() < until, "timed out waiting for a fake device");
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl Rig {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("ps3300-timing-{}-{}", std::process::id(), NEXT.fetch_add(1, SeqCst)));
        std::fs::create_dir(&dir).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let (synth, mut sw) = HubInput::synthetic("Test Synth", 0, SR);
        let (mic, mut mw) = HubInput::synthetic("Test Mic", 0, SR);
        hub.insert(Role::Synth, synth);
        hub.insert(Role::Mic, mic.clone());
        let presets = dir.join("presets");
        let home = SettingsHome::load(dir.join("settings.json"), &Default::default(), Reach {
            hub: hub.clone(), list: Arc::new(Vec::new), open: Arc::new(|_, _| Err("fake inputs only".into())),
            presets: Arc::new(move |_| presets.clone()),
        });
        let gate = Arc::new(Gate::default());
        let opener = gate.clone();
        home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(Vec::new), default: || Some("Phones".into()), installed: || false, watch: true,
            open: Box::new(move |name, input, voice, levels| {
                opener.opens.fetch_add(1, SeqCst);
                wait_for(|| opener.resume.load(SeqCst));
                let output = CallOutput::synthetic(name, input, voice, levels);
                *opener.stream.lock().unwrap() = Some(output.clone());
                Ok(output)
            }),
        }));
        attach(&engine, home.clone());
        let desk = LoopDesk::new(engine.clone(), hub);
        let g = gate.clone();
        let pump = std::thread::spawn(move || {
            let mut tape = VecDeque::from(vec![0.; SR as usize / 5]);
            let mut frames = 0;
            let mut last = None;
            let mut due = Instant::now();
            let mut playing = None;
            while !g.end.load(SeqCst) {
                let mut room = [0.; N];
                for sample in &mut room {
                    *sample = tape.pop_front().unwrap();
                    tape.push_back(0.);
                }
                let at = Duration::from_secs_f64(1. + frames as f64 / f64::from(SR));
                sw.push_timed(&[0.; N], at);
                mw.push_timed(&room, at);
                if let Some(out) = g.stream.lock().unwrap().clone() {
                    if playing.as_ref().is_some_and(|(old, _)| !Arc::ptr_eq(old, &out)) {
                        playing = None;
                    }
                    let (_, mixer) = playing.get_or_insert_with(|| (out.clone(), out.mixer()));
                    let block = mixer.next(N);
                    if block.iter().any(|x| x.abs() > 0.01) && last.is_none_or(|pos| frames - pos > SR as usize / 10) {
                        last = Some(frames);
                        g.heard.fetch_add(1, SeqCst);
                    }
                    for (i, x) in block.iter().enumerate() {
                        tape[320 + i] += x;
                    }
                    out.mark_played(mixer, N);
                }
                frames += N;
                due += Duration::from_millis(5);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        });
        assert!(mic.wait_for_audio(1600, LIMIT));
        Self { engine, home, desk, dir, gate, pump: Some(pump) }
    }

    fn timing(&self) -> std::thread::JoinHandle<Result<(String, f32), String>> {
        let desk = self.desk.clone();
        std::thread::spawn(move || desk.time_output("fake output"))
    }

    fn check(&self, clicks: usize, saved: Option<f32>) {
        assert_eq!(self.gate.heard.load(SeqCst), clicks);
        assert_eq!(self.home.saved().output_delays_ms, saved.map(|ms| ("Phones".to_string(), ms)).into_iter().collect());
        assert!(self.home.hub().call_private());
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.gate.resume.store(true, SeqCst);
        self.gate.end.store(true, SeqCst);
        self.pump.take().unwrap().join().unwrap();
        self.engine.shutdown();
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

#[test]
fn a_stop_before_the_first_callback_prevents_the_series_and_allows_a_retry() {
    let r = Rig::new();
    let run = r.timing();
    wait_for(|| r.gate.opens.load(SeqCst) == 1);
    r.desk.panic();
    r.gate.resume.store(true, SeqCst);
    let answer = run.join().unwrap();
    r.check(0, None);
    assert!(answer.is_err());
    let (name, delay) = r.desk.time_output("retry").unwrap();
    assert_eq!(name, "Phones");
    assert!((5.0..40.0).contains(&delay), "{delay}");
    r.check(6, Some(delay));
}

#[test]
fn one_click_does_not_authorize_another_or_a_late_save() {
    for action in ["edit", "mic", "synth", "stop", "press", "closed", "error", "panic"] {
        let r = Rig::new();
        r.gate.resume.store(true, SeqCst);
        let run = r.timing();
        wait_for(|| r.gate.heard.load(SeqCst) > 0);
        match action {
            "edit" => {
                r.home.change(&r.engine, "manual", |s| { s.output_delays_ms.insert("Phones".into(), 12.5); }).unwrap();
            }
            "mic" | "synth" => {
                let hub = r.home.hub();
                let role = if action == "mic" { Role::Mic } else { Role::Synth };
                let old = hub.input(role).unwrap();
                hub.insert(role, HubInput::synthetic(&old.device, 0, SR).0);
                hub.insert(role, old);
            }
            "stop" => { r.desk.act(LoopDo::Stop, Instant::now(), "window").unwrap(); }
            "press" => { r.desk.act(LoopDo::Press, Instant::now(), "pedal").unwrap(); }
            "closed" => r.gate.stream.lock().unwrap().as_ref().unwrap().close(),
            "error" => r.gate.stream.lock().unwrap().as_ref().unwrap().counters().stream_error(),
            _ => r.engine.stop_and_panic(),
        }
        let answer = run.join().unwrap();
        assert!(answer.is_err(), "{action}: {answer:?}");
        r.check(1, (action == "edit").then_some(12.5));
    }
}

#[test]
fn an_edit_and_undo_while_opening_do_not_revive_calibration() {
    for key in ["output", "delay"] {
        let r = Rig::new();
        let run = r.timing();
        wait_for(|| r.gate.opens.load(SeqCst) == 1);
        for selected in [true, false] {
            r.home.change(&r.engine, "manual", |s| {
                if key == "output" {
                    s.vocoder_output = selected.then(|| "Speakers".into());
                } else if selected {
                    s.output_delays_ms.insert("Phones".into(), 12.5);
                } else {
                    s.output_delays_ms.remove("Phones");
                }
            }).unwrap();
        }
        r.gate.resume.store(true, SeqCst);
        let answer = run.join().unwrap();
        r.check(0, None);
        assert!(answer.is_err(), "{key}: {answer:?}");
    }
}

#[test]
fn deferred_timing_respects_microphone_off_even_before_the_worker_runs() {
    let r = Rig::new();
    r.home.change(&r.engine, "setup", |s| {
        s.mic_input = Some(ps3300_core::settings::AudioInput { device: Some("Test Mic".into()), channel: 1 });
    }).unwrap();
    assert!(r.home.mic_is_live());
    let pending = r.desk.begin_timing(None).unwrap();
    r.home.change(&r.engine, "turn off", |s| s.mic_input = None).unwrap();
    assert!(pending.run("late").is_err());
    assert!(r.home.saved().mic_input.is_none());
    assert!(r.desk.time_output("try with microphone off").is_err());
    assert!(r.home.saved().mic_input.is_none());
    assert_eq!(r.gate.opens.load(SeqCst), 0);
    r.check(0, None);
}

#[test]
fn no_overlap_fallback_or_renewal_on_a_late_dispatch() {
    let r = Rig::new();
    let pending = r.desk.begin_timing(None).unwrap();
    assert!(r.desk.time_output("another client").unwrap_err().contains("already"));
    r.engine.stop_and_panic();
    assert!(pending.run("old").is_err());
    let pending = r.desk.begin_timing(None).unwrap();
    drop(pending.stop_handle());
    assert!(pending.run("abandoned").is_err());
    let op = ps3300_midi::operation::Operation::new(r.engine.panic_count());
    let request = ps3300_midi::operation::Operation::enter(Some(op.clone()), || r.desk.begin_timing(None)).unwrap();
    op.revoke();
    assert!(request.run("revoked job").is_err());
    assert!(r.desk.begin_timing(Some("Speakers".into())).unwrap().run("stale display").is_err());
    r.home.change(&r.engine, "missing", |s| s.vocoder_output = Some("Missing".into())).unwrap();
    assert!(r.desk.time_output("no fallback").is_err());
    assert_eq!(r.gate.opens.load(SeqCst), 0);
    r.check(0, None);
}

#[test]
fn an_edit_after_the_last_click_wins_the_ordered_save() {
    let r = Rig::new();
    r.gate.resume.store(true, SeqCst);
    let run = r.timing();
    wait_for(|| r.gate.heard.load(SeqCst) >= 1);
    r.home.change(&r.engine, "manual", |s| {
        wait_for(|| r.gate.heard.load(SeqCst) == 6);
        s.output_delays_ms.insert("Phones".into(), 12.5);
    }).unwrap();
    assert!(run.join().unwrap().is_err());
    r.check(6, Some(12.5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_client_can_stop_a_blocked_timing_request() {
    let r = Rig::new();
    let server = Ps3300McpServer::with_hub(None, r.engine.clone(), PresetLibrary::new(r.dir.join("presets")), r.home.hub().clone());
    let (a, b) = tokio::io::duplex(1 << 17);
    let (c, d) = tokio::io::duplex(1 << 17);
    let other = server.new_session();
    let first = tokio::spawn(async move { server.serve(a).await.unwrap().waiting().await });
    let second = tokio::spawn(async move { other.serve(c).await.unwrap().waiting().await });
    let client = ().serve(b).await.unwrap();
    let stop = ().serve(d).await.unwrap();
    let mut args = rmcp::model::JsonObject::new();
    args.insert("action".into(), "time_output".into());
    let run = tokio::spawn(async move { client.call_tool(Request::new("looper").with_arguments(args)).await.unwrap() });
    wait_for(|| r.gate.opens.load(SeqCst) == 1);
    let reply = stop.call_tool(Request::new("stop_trajectory_and_panic")).await.unwrap();
    assert_ne!(reply.is_error, Some(true));
    r.gate.resume.store(true, SeqCst);
    let reply = tokio::time::timeout(LIMIT, run).await.unwrap().unwrap();
    r.check(0, None);
    assert_eq!(reply.is_error, Some(true));
    let _ = stop.cancel().await;
    first.abort();
    second.abort();
}
