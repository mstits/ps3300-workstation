//! The looper (`ps3300_audio::looper`) as the window, the pedals and the agents use it: where it is
//! heard and how loud by the settings, its first layer on an outside clock's beats, its sounds as
//! files, and the looper tool, on its own router (`loop_router`).
//!
//! The looper starts with the first thing that needs it, a press or a recording, and is the hub's
//! from then on. A PANIC a person or an agent asks for stops it and keeps the loop; the All Notes
//! Off a change of scene or of control sends does not. A loop moves no knob, so one an agent set
//! going plays on when the person takes the synth, as a MIDI file of notes alone does. The window
//! says whose it is ([`LoopDesk::agents_loop`]), and that agent may still stop it.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ps3300_audio::call::CallDevices;
use ps3300_audio::looper::{LoopHear, LoopState, LoopStatus, Looper, StartedBy};
use ps3300_audio::vocoder::Hear;
use ps3300_audio::{AudioHub, wav};
use ps3300_core::motion::ClockBeat;
use ps3300_core::save_jail::SaveJail;
use ps3300_core::scene::ChangeOn;
use ps3300_core::settings::{LOOP_LEVEL_DB, MAX_OUTPUT_DELAY_MS, Settings};
use ps3300_midi::{Claimant, Engine};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::poison::lock;
use crate::scene_tools::desk_of;
use crate::server::{Ps3300McpServer, Use, fail, ok};
use crate::session_tools::check_name;
use crate::settings_tools::home_of;
use crate::window_record::Saved;
use tokio_util::sync::CancellationToken;

mod timing;
pub use timing::{StopTiming, TimingRequest};

/// How long timing an output plays its clicks for.
const TIMING: Duration = Duration::from_secs(4);

/// What a press, a pedal or a tool call does to the loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopDo {
    /// The one button: record, close, start or end a layer, play again.
    Press,
    Stop,
    Undo,
    Redo,
    Clear,
}

/// The looper of one hub, with the settings and the clock of one engine.
#[derive(Clone)]
pub struct LoopDesk {
    engine: Arc<Engine>,
    hub: Arc<AudioHub>,
}

/// Which beat a press at beat `at` is meant for: the nearest that begins a `unit`.
fn nearest(at: f64, unit: f64) -> f64 {
    (at / unit).round() * unit
}

/// `t` moved on by `beats` of a clock at `bpm`, or back.
fn moved(t: Instant, beats: f64, bpm: f64) -> Instant {
    let by = Duration::from_secs_f64((beats * 60.0 / bpm).abs());
    if beats < 0.0 { t.checked_sub(by).unwrap_or(t) } else { t + by }
}

/// When a press at `at` takes effect under a clock at `beat` then, with loops a whole number of
/// `unit` beats: a first layer that `began` closes that many after it, and one that has not yet
/// begins on the nearest.
fn on_the_clock(at: Instant, beat: ClockBeat, unit: f64, began: Option<Instant>) -> Instant {
    match began {
        None => moved(at, nearest(beat.at, unit) - beat.at, beat.bpm),
        Some(from) => {
            let played = at.saturating_duration_since(from).as_secs_f64() * beat.bpm / 60.0;
            moved(from, nearest(played, unit).max(unit), beat.bpm)
        }
    }
}

/// Whether the loop is being recorded or plays.
fn sounds(l: &Looper) -> bool {
    !matches!(l.status().state, LoopState::Empty | LoopState::Stopped)
}

/// What the looper does now, in a line.
pub fn loop_line(s: &LoopStatus) -> String {
    match s.state {
        LoopState::Empty => "No loop".into(),
        LoopState::Recording if s.waiting => format!("Loop: {:.1} s, on the beat", s.position_s),
        LoopState::Recording => format!("Loop: recording {:.1} s", s.position_s),
        LoopState::Playing => format!("Loop: {:.1} of {:.1} s, {}", s.position_s, s.length_s, layers(s.layers)),
        LoopState::Overdubbing => format!("Loop: {:.1} of {:.1} s, recording layer {}", s.position_s, s.length_s, s.layers + 1),
        LoopState::Stopped => format!("Loop: stopped, {:.1} s, {}", s.length_s, layers(s.layers)),
    }
}

fn layers(n: usize) -> String {
    if n == 1 { "1 layer".into() } else { format!("{n} layers") }
}

impl LoopDesk {
    pub fn new(engine: Arc<Engine>, hub: Arc<AudioHub>) -> Self {
        Self { engine, hub }
    }

    /// Where the loop is heard, by the settings as they change. A run with no settings (a test's)
    /// plays on what macOS uses, at the level it was played.
    fn hear(&self) -> LoopHear {
        let home = home_of(&self.engine);
        let devices = home.as_ref().map_or_else(CallDevices::system, |h| h.call_devices());
        let running = move || home.as_ref().map(|h| h.running());
        let (output, level) = (running.clone(), running.clone());
        LoopHear {
            hear: Hear { devices, on: Box::new(|| true), output: Box::new(move || output()?.vocoder_output) },
            level_db: Box::new(move || level().map_or(0.0, |s| s.loop_level_db)),
            delay_ms: Box::new(move |name| running().and_then(|s| s.output_delays_ms.get(name).copied()).unwrap_or(0.0)),
        }
    }

    /// The looper, started when there is none.
    pub fn looper(&self) -> Result<Arc<Looper>, String> {
        self.hub.start_looper(self.hear())
    }

    pub fn loop_status(&self) -> LoopStatus {
        self.hub.looper().map(|l| l.status()).unwrap_or_default()
    }

    /// The output the loop plays on, or would.
    pub fn output(&self) -> Option<String> {
        self.hear().hear.device()
    }

    /// The beat a press at `at` lands on, when an outside clock is followed and scenes wait for it.
    fn beat_of(&self, at: Instant, l: &Looper) -> Instant {
        let Some(desk) = desk_of(&self.engine) else { return at };
        let Some(beat) = desk.beat(at) else { return at };
        let unit = match desk.list().change_on {
            ChangeOn::Now => return at,
            ChangeOn::Beat => 1.0,
            ChangeOn::Bar => home_of(&self.engine).map_or_else(Default::default, |h| h.running()).sing_meter.clock_bar(),
        };
        match l.status().state {
            LoopState::Empty => on_the_clock(at, beat, unit, None),
            LoopState::Recording => on_the_clock(at, beat, unit, l.began()),
            _ => at,
        }
    }

    /// Do `what` for the person, by `who` (the window, a pedal), asked for at `at`. Says how it is
    /// now; a refusal is logged.
    pub fn act(&self, what: LoopDo, at: Instant, who: &str) -> Result<String, String> {
        self.act_as(what, at, who, None)
    }

    /// The agent whose loop is recording or playing, and whether the person was told of it before.
    /// The person counts as told from here on.
    pub fn agents_loop(&self) -> Option<(String, bool)> {
        let l = self.hub.looper()?;
        let mut by = lock(&l.started_by, "loop's owner");
        let by = by.as_mut().filter(|_| sounds(&l))?;
        Some((by.name.clone(), std::mem::replace(&mut by.told, true)))
    }

    /// Stop the loop for the agent that started it, which needs no control for that: the person
    /// may have taken the synth since. `None` when the loop is not its own or does not go.
    fn stop_own(&self, at: Instant, agent: &Claimant) -> Option<String> {
        let l = self.hub.looper()?;
        // Held to the end of the stop, so the person cannot make the loop theirs in between.
        let by = lock(&l.started_by, "loop's owner");
        by.as_ref().filter(|b| b.id == agent.id && sounds(&l))?;
        l.stop(at);
        drop(by);
        let line = loop_line(&self.loop_status());
        tracing::info!("looper: Stop from {}, which started the loop. {line}", agent.label);
        Some(line)
    }

    /// [`Self::act`] for `agent`, or for the person when there is none.
    fn act_as(&self, what: LoopDo, at: Instant, who: &str, agent: Option<&Claimant>) -> Result<String, String> {
        let done = || -> Result<(), String> {
            if matches!(what, LoopDo::Press | LoopDo::Stop | LoopDo::Clear) {
                self.hub.cancel_timing();
            }
            if what == LoopDo::Press {
                let l = self.looper()?;
                let mut by = lock(&l.started_by, "loop's owner");
                let going = sounds(&l);
                l.press(self.beat_of(at, &l))?;
                match agent {
                    // A layer the person plays, or a loop they set going, makes it theirs.
                    None => *by = None,
                    // Another agent's layer makes that agent's loop its own.
                    Some(a) if !going || by.as_ref().is_some_and(|b| b.id != a.id) => {
                        *by = Some(StartedBy { id: a.id, name: a.label.clone(), told: false });
                    }
                    Some(_) => {}
                }
                return Ok(());
            }
            let l = self.hub.looper().ok_or("there is no loop")?;
            match what {
                LoopDo::Stop => l.stop(at),
                LoopDo::Undo => l.undo()?,
                LoopDo::Redo => l.redo()?,
                LoopDo::Clear => l.clear(),
                LoopDo::Press => {}
            }
            Ok(())
        };
        match done() {
            Ok(()) => {
                let line = loop_line(&self.loop_status());
                tracing::info!("looper: {what:?} from {who}. {line}");
                Ok(line)
            }
            Err(e) => {
                tracing::warn!("looper: {what:?} from {who} refused: {e}");
                Err(e)
            }
        }
    }

    /// Stop the loop for a PANIC, and keep it.
    pub fn panic(&self) {
        self.hub.cancel_timing();
        if let Some(l) = self.hub.looper().filter(|l| sounds(l)) {
            l.stop(Instant::now());
            tracing::info!("looper stopped by PANIC; the loop is kept");
        }
    }

    /// Change the settings the looper reads.
    fn set(&self, who: &str, edit: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let home = home_of(&self.engine).ok_or("this run keeps no settings")?;
        home.change(&self.engine, who, edit).map(|_| ())
    }

    pub fn set_level(&self, db: f32, who: &str) -> Result<(), String> {
        if !(LOOP_LEVEL_DB.0..=LOOP_LEVEL_DB.1).contains(&db) {
            return Err(format!("level_db {db} is not {} to {}", LOOP_LEVEL_DB.0, LOOP_LEVEL_DB.1));
        }
        self.set(who, |s| s.loop_level_db = db)
    }


    /// Write each layer that sounds, and all of them together as `loop.wav`, under `name` in
    /// `recordings/loops`.
    pub fn save(&self, name: &str, jail: &SaveJail) -> Result<Saved, String> {
        self.save_as(name, jail, true)
    }

    fn save_as(&self, name: &str, jail: &SaveJail, by_person: bool) -> Result<Saved, String> {
        use ps3300_audio::consent::{Recording, Source};
        let name = check_name(name)?;
        let l = self.hub.looper().ok_or("there is no loop to keep")?;
        let private = l.has_private_audio();
        let recording = if private && !by_person {
            Recording::agent(&self.hub, Source::Microphone, "looper save")?
        } else {
            // Keep the previous restriction on reading saved loops.
            Recording::local(Source::Unclassified)
        };
        let (layers, all) = l.sounds_for_export(by_person || private)?;
        let mut folder = PathBuf::new();
        let mut files: Vec<(String, &Vec<f32>)> = layers.iter().enumerate().map(|(i, x)| (format!("layer-{}", i + 1), x)).collect();
        files.push(("loop".into(), &all));
        for (file, x) in files {
            let path = jail.resolve(&format!("loops/{name}/{file}.wav")).map_err(|e| e.to_string())?;
            if std::fs::symlink_metadata(&path).is_ok() {
                return Err(format!("{} is there already; pick another name", path.display()));
            }
            wav::write_recording(&path, x, l.sample_rate, &recording)?;
            folder = path.parent().map(PathBuf::from).unwrap_or_default();
        }
        tracing::info!("loop kept in {}", folder.display());
        Ok(Saved { folder, seconds: all.len() as f64 / f64::from(l.sample_rate), trouble: None })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LoopAction {
    Status,
    Press,
    Stop,
    Undo,
    Redo,
    Clear,
    Level,
    Save,
    TimeOutput,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LooperParams {
    /// status (changes nothing), press (the one button: start recording, close the loop and play it, start a layer, end
    /// it, or play again after stop), stop (fall silent, keep the loop), undo (the newest layer), redo, clear (the loop
    /// goes), level (level_db), save (name) or time_output (plays soft clicks and listens on the microphone).
    pub action: LoopAction,
    /// For level: dB over how it was played, -40 (silence) to 12.
    #[serde(default)]
    pub level_db: Option<f32>,
    /// For save: 1 to 64 letters, digits, '-' or '_'. The files go to recordings/loops/<name>/ in the app data directory.
    #[serde(default)]
    pub name: Option<String>,
}

fn status_json(desk: &LoopDesk, level_db: f32, delays: &BTreeMap<String, f32>) -> Value {
    let mut v = serde_json::to_value(desk.loop_status()).unwrap_or_default();
    v["level_db"] = json!(level_db);
    v["output_delays_ms"] = json!(delays);
    v
}

#[tool_router(router = loop_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// looper's description in full, served under the guide's Tool details.
    pub(crate) const LOOPER_DETAILS: &str = "The looper records what the synth input hears, or the Vocoder while it runs, and \
        plays it round under what is played next. press is the one button: it starts recording, closes the loop and plays it, \
        starts a layer on top, ends that layer, and after stop plays from the beginning. A loop is 0.25 to 60 s and holds 8 \
        layers; a layer may run over the loop's end as many times as it likes. undo takes the newest layer away (while one is \
        being played, that one) and redo puts it back until a new one is played; the first layer is clear's to take. With an \
        outside MIDI clock running and followed, and scenes set to change on the beat or bar, the first layer starts and closes \
        on the nearest one, so the loop is a whole number of them; after that it keeps its own time. The loop plays on through \
        modes, scenes and patches. PANIC stops it and keeps it. It is heard on this computer's output (Vocoder and loop \
        output in Settings) beside the synth's own speakers, read ahead by the output's delay so it lands in time. An output and \
        its speakers are heard later than they report: time_output needs a live mic and an empty loop. It plays six soft \
        clicks, finds them on the microphone, which \
        has to be near the speaker or the headphones, and keeps that output's delay. A call has the loop on top of the synth, \
        and a recording has it as a track of its own, loop.wav. save writes each layer and loop.wav at the input's own rate. \
        Every action but status and save needs control of the synth, and so does stop unless this session set the loop going \
        and nobody else has pressed the button since. A knob, a key or Undo in the window ends the session's control \
        and leaves the loop playing.";

    #[tool(
        description = "The looper: records what the synth (or the Vocoder) plays and repeats it, with up to 8 layers. press is \
            its one button (record, close and play, start a layer, end it, play again), stop keeps the loop, undo and redo take \
            the newest layer away and put it back, clear drops it all, level sets how loud it plays, save writes the layers as \
            WAVs, time_output measures how late this computer's output is heard so the loop lands in time, and status says how \
            it stands. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn looper(&self, params: Parameters<LooperParams>, cancelled: CancellationToken) -> Result<CallToolResult, ErrorData> {
        // A press is for the moment it was asked.
        let at = Instant::now();
        self.mark("looper");
        let p = params.0;
        let (desk, who) = (self.loop_desk(), self.session_label());
        let level = match (p.action, p.level_db) {
            (LoopAction::Level, None) => return fail("give level_db. Nothing was changed"),
            (_, db) => db,
        };
        let agent = (!self.principal().is_window()).then(|| self.claimant());
        let stopped = agent.as_ref().filter(|_| p.action == LoopAction::Stop).and_then(|a| desk.stop_own(at, a));
        let sound = match p.action {
            LoopAction::Status | LoopAction::Save => None,
            _ if stopped.is_some() => None,
            LoopAction::TimeOutput => Some(Use::Play(TIMING)),
            _ => Some(Use::Edit),
        };
        if p.action == LoopAction::TimeOutput && cancelled.is_cancelled() {
            return fail("output timing cancelled before admission");
        }
        let timing = match (p.action == LoopAction::TimeOutput).then(|| desk.begin_timing(None)).transpose() {
            Ok(t) => t,
            Err(e) => return fail(e),
        };
        let _admitted = match sound.map(|s| self.admit(s)).transpose() {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let mut done = json!(null);
        let act = match p.action {
            LoopAction::Press => Some(LoopDo::Press),
            LoopAction::Stop => Some(LoopDo::Stop),
            LoopAction::Undo => Some(LoopDo::Undo),
            LoopAction::Redo => Some(LoopDo::Redo),
            LoopAction::Clear => Some(LoopDo::Clear),
            _ => None,
        };
        let worked = match (p.action, act) {
            _ if stopped.is_some() => {
                done = json!(stopped);
                Ok(())
            }
            (_, Some(what)) => desk.act_as(what, at, &who, agent.as_ref()).map(|said| done = json!(said)),
            (LoopAction::Level, _) => desk.set_level(level.unwrap_or_default(), &who),
            (LoopAction::Save, _) => {
                let (d, name) = (desk.clone(), p.name.unwrap_or_default());
                let jail = self.capture_jail_for("looper save");
                let by_person = agent.is_none();
                let kept = tokio::task::spawn_blocking(move || d.save_as(&name, &jail, by_person)).await;
                kept.map_err(|e| e.to_string()).and_then(|k| k).map(|s| done = json!({ "saved_in": s.folder.display().to_string(), "seconds": s.seconds }))
            }
            (LoopAction::TimeOutput, _) => {
                let Some(request) = timing else { return fail("timing was not reserved") };
                request.for_client(who, cancelled).await.map(|(output, ms)| done = json!({ "output": output, "delay_ms": ms }))
            }
            _ => Ok(()),
        };
        if let Err(e) = worked {
            return fail(e);
        }
        let set = home_of(self.engine()).map(|h| h.running()).unwrap_or_default();
        let mut v = status_json(&desk, set.loop_level_db, &set.output_delays_ms);
        if !done.is_null() {
            v["done"] = done;
        }
        ok(v)
    }

    /// The looper of this server's hub and engine.
    pub fn loop_desk(&self) -> LoopDesk {
        LoopDesk::new(self.engine().clone(), self.hub().clone())
    }
}

/// A delay an agent or a person gives by hand, checked.
pub(crate) fn delays_over(was: &BTreeMap<String, f32>, given: &BTreeMap<String, f32>) -> Result<BTreeMap<String, f32>, String> {
    let mut out = was.clone();
    for (name, ms) in given {
        if !(0.0..=MAX_OUTPUT_DELAY_MS).contains(ms) {
            return Err(format!("output_delays_ms for {name} is {ms}, not 0 to {MAX_OUTPUT_DELAY_MS}"));
        }
        match *ms {
            0.0 => out.remove(name),
            ms => out.insert(name.clone(), ms),
        };
    }
    Ok(out)
}

/// A looper on `hub` that plays on no output, for a test.
#[cfg(test)]
pub(crate) fn quiet_looper(hub: &Arc<AudioHub>) -> Arc<Looper> {
    hub.start_looper(LoopHear { hear: quiet_hear(), level_db: Box::new(|| 0.0), delay_ms: Box::new(|_| 0.0) }).unwrap()
}

#[cfg(test)]
pub(crate) fn quiet_hear() -> Hear {
    let devices = CallDevices { list: Box::new(Vec::new), open: Box::new(|_, _, _, _| Err("no output here".into())), watch: false, installed: || false, default: || None };
    Hear::plain(Arc::new(devices), true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_tools::{SceneDesk, attach};
    use ps3300_audio::Role;
    use ps3300_audio::HubInput;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::EngineConfig;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SR: u32 = 16_000;

    struct Rig {
        server: Ps3300McpServer,
        scenes: Arc<SceneDesk>,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
        }
    }

    /// A server whose synth input hears a steady level.
    fn rig() -> Rig {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = (Arc::new(AudioHub::new()), Arc::new(AtomicBool::new(false)));
        let (input, mut w) = HubInput::synthetic("Synth", 0, SR);
        let ends = stop.clone();
        std::thread::spawn(move || {
            let (begin, mut sent) = (Instant::now(), 0u64);
            while !ends.load(Ordering::SeqCst) {
                while sent < (begin.elapsed().as_secs_f64() * f64::from(SR)) as u64 {
                    w.push(&[0.25; 80]);
                    sent += 80;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        assert!(input.wait_for_audio(800, Duration::from_secs(2)));
        hub.insert(Role::Synth, input);
        let scenes = Arc::new(SceneDesk::load(None));
        attach(&engine, scenes.clone());
        quiet_looper(&hub);
        Rig { server: Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(std::env::temp_dir()), hub), scenes, stop }
    }

    async fn call(s: &Ps3300McpServer, args: Value) -> Result<Value, String> {
        let r = s.looper(Parameters(serde_json::from_value(args).unwrap()), CancellationToken::new()).await.unwrap();
        let text = r.content.iter().filter_map(|c| c.as_text().map(|t| t.text.clone())).collect::<String>();
        if r.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
    }

    /// The one button through the tool, a layer undone, and PANIC keeping the loop. Seen failing
    /// with PANIC left out of the tool's call.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_plays_the_looper() {
        let r = rig();
        let s = &r.server;
        assert_eq!(call(s, json!({"action": "status"})).await.unwrap()["state"], "empty");
        assert!(call(s, json!({"action": "undo"})).await.unwrap_err().contains("no loop"));
        assert_eq!(call(s, json!({"action": "press"})).await.unwrap()["state"], "recording");
        tokio::time::sleep(Duration::from_millis(400)).await;
        call(s, json!({"action": "press"})).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        let v = call(s, json!({"action": "status"})).await.unwrap();
        assert_eq!((&v["state"], &v["layers"]), (&json!("playing"), &json!(1)), "{v}");
        assert!((0.38..0.6).contains(&v["length_s"].as_f64().unwrap()), "{v}");
        for state in ["overdubbing", "overdubbing"] {
            assert_eq!(call(s, json!({"action": "press"})).await.unwrap()["state"], state);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(call(s, json!({"action": "undo"})).await.unwrap()["undone"], 1);
        s.stop_trajectory_and_panic().await.unwrap();
        let v = call(s, json!({"action": "status"})).await.unwrap();
        assert_eq!((&v["state"], &v["layers"]), (&json!("stopped"), &json!(1)), "{v}");
        assert!(call(s, json!({"action": "level"})).await.unwrap_err().contains("level_db"));
        assert!(call(s, json!({"action": "save", "name": "../x"})).await.is_err());
        call(s, json!({"action": "clear"})).await.unwrap();
    }

    /// An agent's loop plays on when the person takes the synth. That agent may still stop it, and
    /// does without taking control back; the person is told once whose it is. A loop the person
    /// has added a layer to is theirs, and no agent stops it without control.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_stops_its_own_loop_after_a_touch() {
        let r = rig();
        let (s, e, desk) = (&r.server, r.server.engine(), r.server.loop_desk());
        let nap = || tokio::time::sleep(Duration::from_millis(400));
        for persons_layer in [false, true] {
            call(s, json!({"action": "press"})).await.unwrap();
            nap().await;
            call(s, json!({"action": "press"})).await.unwrap();
            nap().await;
            e.window_touched("LEFT CUTOFF");
            assert_eq!(desk.loop_status().state, LoopState::Playing, "the touch leaves it");
            if persons_layer {
                desk.act(LoopDo::Press, Instant::now(), "the window").unwrap();
                nap().await;
                assert_eq!(desk.agents_loop(), None);
                assert!(call(s, json!({"action": "stop"})).await.unwrap_err().contains("LEFT CUTOFF"));
                assert_eq!(desk.loop_status().state, LoopState::Overdubbing);
                continue;
            }
            let (name, told) = desk.agents_loop().expect("the loop is the agent's");
            assert!(!name.is_empty() && !told && desk.agents_loop().unwrap().1, "told once");
            assert!(call(s, json!({"action": "press"})).await.unwrap_err().contains("LEFT CUTOFF"), "a layer needs control");
            let v = call(s, json!({"action": "stop"})).await.unwrap();
            nap().await;
            assert_eq!(desk.loop_status().state, LoopState::Stopped, "{v}");
            assert_eq!(desk.agents_loop(), None);
            assert!(e.check_control(&s.claimant(), false).is_err(), "the stop took no control");
            s.principal().claim(true, Duration::ZERO).unwrap();
            call(s, json!({"action": "clear"})).await.unwrap();
        }
    }

    /// A loop begun and closed near the beat is a whole number of them. Seen failing with the press
    /// taken where it came.
    #[tokio::test(flavor = "multi_thread")]
    async fn it_keeps_to_an_outside_clock() {
        let r = rig();
        r.scenes.change(|l| { l.change_on = ChangeOn::Beat; Ok(()) }).unwrap();
        // 240 beats a minute.
        let begin = Instant::now() - Duration::from_secs(2);
        r.scenes.inbox().hear("Drums", &[0xFA], begin);
        let ticks = |range: std::ops::Range<u64>| {
            for k in range {
                r.scenes.inbox().hear("Drums", &[0xF8], begin + Duration::from_secs_f64(k as f64 * 0.25 / 24.0));
            }
        };
        ticks(0..196);
        let desk = r.server.loop_desk();
        let at = begin + Duration::from_millis(2000);
        desk.act(LoopDo::Press, at + Duration::from_millis(40), "a test").unwrap();
        tokio::time::sleep(Duration::from_millis(1000)).await;
        ticks(196..284);
        desk.act(LoopDo::Press, at + Duration::from_millis(960), "a test").unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let s = desk.loop_status();
        assert_eq!(s.state, LoopState::Playing);
        assert!((s.length_s - 1.0).abs() < 0.01, "four beats, not 0.92 s: {}", s.length_s);
    }

    #[test]
    fn a_press_is_for_the_nearest_bar() {
        let t = Instant::now() + Duration::from_secs(100);
        let beat = |at| ClockBeat { at, bpm: 120.0 };
        let near = |a: Instant, b: Instant| a.max(b) - a.min(b) < Duration::from_micros(10);
        assert!(near(on_the_clock(t, beat(8.2), 4.0, None), t - Duration::from_millis(100)));
        assert!(near(on_the_clock(t, beat(7.8), 4.0, None), t + Duration::from_millis(100)));
        let from = t - Duration::from_millis(3900);
        assert!(near(on_the_clock(t, beat(7.8), 4.0, Some(from)), from + Duration::from_secs(4)));
        assert!(near(on_the_clock(t, beat(7.8), 4.0, Some(t)), t + Duration::from_secs(2)), "never none");
    }

    /// The files are the layers and their sum, and a name is used once.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_layers_are_kept_as_files() {
        let r = rig();
        let desk = r.server.loop_desk();
        let dir = std::env::temp_dir().join(format!("ps3300-loop-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let jail = SaveJail::new("loop", Some(dir.clone()), Vec::new()).require_extension("wav");
        assert!(desk.save("take", &jail).is_err(), "nothing looped yet");
        for wait in [300, 100, 100, 100] {
            desk.act(LoopDo::Press, Instant::now(), "a test").unwrap();
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        let saved = desk.save("take", &jail).unwrap();
        let read = |f: &str| wav::read_mono(&saved.folder.join(f), None).unwrap().0;
        let (one, two, all) = (read("layer-1.wav"), read("layer-2.wav"), read("loop.wav"));
        assert!(one.len() == all.len() && two.len() == all.len() && all.len() > 4000);
        assert!(all.iter().zip(one.iter().zip(&two)).all(|(s, (a, b))| (s - a - b).abs() < 1e-6));
        assert!(two.iter().any(|x| *x > 0.2));
        assert!(desk.save("take", &jail).unwrap_err().contains("already"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
