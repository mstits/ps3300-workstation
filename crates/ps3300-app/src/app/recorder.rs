//! The window's recorder: Record, Stop and Keep last minute, in the toolbar and on Stage's page.
//!
//! What is written, and everything that ends a recording, is `ps3300_mcp::window_record`'s. Here
//! are the buttons, the name a take gets (the time it was made), what the window says of it, and
//! two ends the window has to see to: a take that reached its hour or whose file failed is stopped
//! at once so the rest is closed properly, and the window closing stops the take first. Starting
//! and stopping wait on files and devices, so they run on the recorder's own thread and the window
//! keeps drawing.

mod compare;
mod take;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText, Ui};
use ps3300_audio::Role;
use ps3300_core::save_jail::SaveJail;
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::loop_tools::LoopDesk;
use ps3300_mcp::session_tools::Going;
use ps3300_mcp::window_record::Saved;

use super::Ps3300App;
use crate::widgets::{LED_RED, SILK_SOFT, WARN_ORANGE};

const STOP_TIP: &str = "Stop recording and keep the take";
/// How long the closing window waits for a take to start or stop.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// At or above this peak the input is at full scale, and what was louder is cut off.
const CLIP_DBFS: f32 = -0.1;

/// What was asked of the recorder's thread, once it is done.
enum Done {
    Started { name: String, mic: bool, folder: PathBuf },
    Stopped(Saved, Option<Result<take::Take, String>>),
    Kept(Saved),
}

pub struct Recorder {
    server: Option<Ps3300McpServer>,
    rt: Option<tokio::runtime::Runtime>,
    doing: Option<Receiver<Result<Done, String>>>,
    /// The take started here and its folder, until it has ended.
    own: Option<(String, PathBuf)>,
    /// The folder of the last take kept, for Show files.
    last: Option<PathBuf>,
    comparison: compare::Comparison,
    /// The input reached full scale during the take that runs.
    clipped: bool,
    /// The take a test has running, in place of the server's.
    #[cfg(test)]
    pub(crate) test_going: Option<Going>,
}

/// `seconds` as `m:ss`.
fn clock(seconds: f64) -> String {
    let s = seconds as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The folder's own name, which is the take's.
fn take_name(folder: &Path) -> String {
    folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// The time now, as a take's name.
fn time_name() -> String {
    jiff::ZonedDateTime::now().strftime("%Y-%m-%d-%H%M%S").to_string()
}

fn tracks(mic: bool) -> &'static str {
    if mic { "the synth and the microphone, a file each" } else { "the synth alone" }
}

fn record_tip(mic: bool) -> String {
    format!(
        "Record {}, as the interface delivers it: 32-bit float WAV at the interface's highest rate, with nothing added. Up to an \
         hour a take. It goes on through modes, patches and PANIC until you stop it",
        tracks(mic)
    )
}

fn keep_tip(mic: bool) -> String {
    format!("Save what was heard in the last 60 s, {}, though nothing was recording", tracks(mic))
}

/// The line beside the buttons while a take runs: how long, what goes into it and at what rate.
pub fn going_line(g: &Going, own: bool, clipped: bool) -> (String, Color32) {
    if g.changing {
        return (format!("{}: opening or closing its files", g.name), SILK_SOFT);
    }
    let mut text = format!("{}  {} at {} kHz", clock(g.elapsed.as_secs_f64()), g.tracks.join(" + "), f64::from(g.sample_rate) / 1000.0);
    if !own {
        text = format!("An assistant records {}: {text}", g.name);
    }
    if let Some(t) = &g.trouble {
        return (format!("{text}. {t}"), WARN_ORANGE);
    }
    if g.lost_samples > 0 {
        return (format!("{text}. {} samples lost", g.lost_samples), WARN_ORANGE);
    }
    if clipped {
        return (format!("{text}. Too loud: the input clipped"), WARN_ORANGE);
    }
    (text, LED_RED)
}

impl Recorder {
    pub(super) fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        self.rt.as_ref().map(|rt| rt.handle().clone())
    }

    /// A recorder over `server`; with `None` (snapshot tests) its buttons refuse.
    pub fn new(server: Option<Ps3300McpServer>) -> Self {
        let sessions = server.as_ref().and_then(|s| s.data_dir()).map(|d| d.join("recordings/sessions"));
        let rt = server.as_ref().and_then(|s| {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("ps3300-record")
                .enable_all()
                .build()
                .inspect_err(|e| tracing::warn!("the recorder has no runtime: {e}"))
                .ok()?;
            let s = s.clone();
            rt.spawn_blocking(move || s.window_finish_left_behind());
            Some(rt)
        });
        Self {
            server,
            rt,
            doing: None,
            own: None,
            last: None,
            comparison: compare::Comparison::new(sessions),
            clipped: false,
            #[cfg(test)]
            test_going: None,
        }
    }

    /// Tests: a button's work that goes on for as long as what this returns is kept.
    #[cfg(test)]
    pub(crate) fn test_busy(&mut self) -> Box<dyn std::any::Any> {
        let (tx, rx) = mpsc::channel();
        self.doing = Some(rx);
        Box::new(tx)
    }

    #[cfg(test)]
    pub(crate) fn test_stopped_take(&mut self, name: &str) {
        self.comparison.finished(Ok(take::example(name, 10.5, None)));
        self.last = Some(PathBuf::from(name));
    }

    #[cfg(test)]
    pub(crate) fn test_keyboard_takes(&mut self) {
        self.comparison.examples();
        self.last = Some(PathBuf::from("2026-12-27-113100"));
    }

    /// A button's work is still being done.
    pub fn busy(&self) -> bool {
        self.doing.is_some()
    }

    pub fn going(&self) -> Option<Going> {
        #[cfg(test)]
        if let Some(g) = &self.test_going {
            return Some(g.clone());
        }
        self.server.as_ref()?.window_recording()
    }

    fn run<F>(&mut self, work: impl FnOnce(Ps3300McpServer) -> F) -> Result<(), String>
    where
        F: Future<Output = Result<Done, String>> + Send + 'static,
    {
        if self.doing.is_some() {
            return Err("the recorder is still busy with the last button".into());
        }
        let (Some(server), Some(rt)) = (&self.server, &self.rt) else { return Err("this window has no recorder".into()) };
        let (tx, rx) = mpsc::channel();
        let work = work(server.clone());
        rt.spawn(async move {
            let _ = tx.send(work.await);
        });
        self.doing = Some(rx);
        Ok(())
    }

    /// The last take kept, by its name.
    pub fn last_name(&self) -> Option<String> {
        self.last.as_deref().map(take_name)
    }

    /// Start a take named for the time, the microphone as a second track when `mic`.
    pub fn start(&mut self, mic: bool) -> Result<(), String> {
        let name = time_name();
        self.clipped = false;
        self.run(|s| async move { s.window_record(&name, mic).await.map(|folder| Done::Started { name, mic, folder }) })
    }

    pub fn stop(&mut self) -> Result<(), String> {
        let own = self.own.as_ref().map(|(_, folder)| folder.clone());
        let root = self.comparison.root.clone();
        self.run(|s| async move {
            let saved = s.window_record_stop().await?;
            // Only the take this window started and stopped. A loop, Keep 60 s
            // or a recording made by an agent can still be shown in Files.
            let checked = match (own, root) {
                (Some(folder), Some(root)) if folder == saved.folder => Some(
                    tokio::task::spawn_blocking(move || take::inspect(&root, &folder))
                        .await.unwrap_or_else(|_| Err("Could not check this take.".into())),
                ),
                _ => None,
            };
            Ok(Done::Stopped(saved, checked))
        })
    }

    /// Save what was heard in the last minute. A take that runs goes on.
    pub fn keep(&mut self, mic: bool) -> Result<(), String> {
        let name = format!("{}-last-minute", time_name());
        self.run(|s| async move {
            tokio::task::spawn_blocking(move || s.window_keep_last(&name, mic)).await.map_err(|e| e.to_string())?.map(Done::Kept)
        })
    }

    /// Write the loop's layers, under the time it is now.
    pub fn keep_loop(&mut self, desk: LoopDesk) -> Result<(), String> {
        let name = time_name();
        self.run(|server| async move {
            let jail = SaveJail::recordings("the window", server.data_dir());
            let kept = tokio::task::spawn_blocking(move || desk.save(&name, &jail));
            kept.await.map_err(|e| e.to_string())?.map(Done::Kept)
        })
    }

    /// What to say of a take that was kept.
    fn kept(&mut self, s: Saved) -> Result<String, String> {
        let text = format!("Kept {} in {}", clock(s.seconds), take_name(&s.folder));
        self.last = Some(s.folder);
        match s.trouble {
            None => Ok(text),
            Some(t) => Err(format!("{text}, but {t}")),
        }
    }

    /// Called every frame: a button's work that is done, and a take that ended or must end.
    /// Returns what the window says, an error in red.
    pub fn poll(&mut self) -> Option<Result<String, String>> {
        if let Some(rx) = &self.doing {
            let done = match rx.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => Err("the recorder stopped before it finished".into()),
                Ok(done) => done,
            };
            self.doing = None;
            return Some(match done {
                Ok(Done::Started { name, mic, folder }) => {
                    self.own = Some((name, folder));
                    Ok(format!("Recording the synth{}", if mic { " and the microphone" } else { "" }))
                }
                Ok(Done::Stopped(s, checked)) => {
                    self.own = None;
                    if let Some(checked) = checked {
                        self.comparison.finished(checked);
                    }
                    self.kept(s)
                }
                Ok(Done::Kept(s)) => self.kept(s),
                Err(e) => Err(format!("Recorder: {e}")),
            });
        }
        let (name, folder) = self.own.clone()?;
        match self.going().filter(|g| g.name == name) {
            None => {
                self.own = None;
                self.last = Some(folder);
                Some(Ok(format!("Recording {name} has ended, and is kept")))
            }
            Some(g) if !g.changing && (g.capped || g.failed) => match self.stop() {
                Ok(()) if g.failed => None,
                Ok(()) => Some(Ok("Recording reached an hour, the longest one take goes. Record again for another".into())),
                Err(e) => Some(Err(e)),
            },
            Some(_) => None,
        }
    }

    /// The window is closing: let a take that is starting start, then stop whatever records, or
    /// wait for an agent's stop under way, so its files are closed and named and its manifest is
    /// written.
    pub fn close(&mut self) {
        if let Some(Err(RecvTimeoutError::Timeout)) = self.doing.take().map(|rx| rx.recv_timeout(CLOSE_WAIT)) {
            tracing::warn!("the window closed before the recorder was done");
        }
        if let (Some(server), Some(rt)) = (&self.server, &self.rt) {
            rt.block_on(server.close_recorder(CLOSE_WAIT));
        }
        self.own = None;
    }
}

/// Ask the system to open a folder or a generated local listening page.
pub(super) fn show_folder(folder: &Path) -> Result<(), String> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(target_os = "windows") {
        "explorer"
    } else {
        "xdg-open"
    };
    // Its output must not reach stdout, which --mcp-stdio keeps for the protocol.
    let null = std::process::Stdio::null;
    let mut child = std::process::Command::new(program)
        .arg(folder)
        .stdin(null())
        .stdout(null())
        .stderr(null())
        .spawn()
        .map_err(|e| format!("{} could not be opened: {e}", folder.display()))?;
    let _ = std::thread::Builder::new().name("ps3300-show-folder".into()).spawn(move || child.wait());
    Ok(())
}

impl Ps3300App {
    pub(super) fn compare_recordings(&mut self, open: bool) {
        self.recorder.comparison.show(open);
    }

    pub(super) fn recording_comparison(&mut self, ctx: &egui::Context) {
        if !self.recorder.comparison.open {
            return;
        }
        let blocked = if self.recorder.busy() || self.recorder.going().is_some() {
            Some("Finish recording before opening the player.")
        } else if self.hub.call_output().is_some() && !self.hub.call_private() {
            Some("Mute Call before opening the player.")
        } else {
            None
        };
        self.recorder.comparison.window(ctx, blocked, self.recorder.rt.as_ref(), self.engine.panic_count());
    }

    /// The toolbar's Record, or Stop while a take runs, and Keep 60 s: the whole name pushed the MIDI
    /// mode off the smallest window.
    pub(super) fn record_buttons(&mut self, ui: &mut Ui, size: f32) {
        let going = self.recorder.going();
        let mic = self.stage_switch.record_mic_set();
        let free = self.recorder_free(going.as_ref());
        let pressed = match &going {
            Some(g) => {
                let text = RichText::new(format!("Stop {}", clock(g.elapsed.as_secs_f64()))).size(size).strong().color(Color32::WHITE);
                let button = egui::Button::new(text).fill(Color32::from_rgb(190, 30, 30));
                ui.add_enabled(free, button).on_hover_text(STOP_TIP).clicked().then(|| self.recorder.stop())
            }
            None => {
                let button = egui::Button::new(RichText::new("Record").size(size).strong().color(LED_RED));
                ui.add_enabled(free, button).on_hover_text(record_tip(mic)).clicked().then(|| self.recorder.start(mic))
            }
        };
        let keep = egui::Button::new(RichText::new("Keep 60 s").size(size));
        let kept = ui.add_enabled(free, keep).on_hover_text(keep_tip(mic)).clicked().then(|| self.recorder.keep(mic));
        self.recorder_refused(pressed.or(kept));
    }

    /// Its buttons can be pressed: nothing of the last press is still being done.
    pub(super) fn recorder_free(&self, going: Option<&Going>) -> bool {
        !self.recorder.busy() && !going.is_some_and(|g| g.changing)
    }

    fn recorder_refused(&mut self, done: Option<Result<(), String>>) {
        if let Some(Err(e)) = done {
            self.refuse(format!("Recorder: {e}"));
        }
    }

    /// Stage's RECORD: start a take, or stop the one that runs.
    pub(super) fn press_record(&mut self) {
        let mic = self.stage_switch.record_mic_set();
        let done = if self.recorder.going().is_some() { self.recorder.stop() } else { self.recorder.start(mic) };
        self.recorder_refused(Some(done));
    }

    /// Stage's KEEP LAST MINUTE.
    pub(super) fn press_keep(&mut self) {
        let mic = self.stage_switch.record_mic_set();
        let done = self.recorder.keep(mic);
        self.recorder_refused(Some(done));
    }

    /// Stage's SHOW FILES: the folder of the last take, in the file manager.
    pub(super) fn show_files(&mut self) {
        let done = self.recorder.last.as_deref().map_or_else(|| Err("no take is kept yet".into()), show_folder);
        if let Err(e) = done {
            self.refuse(e);
        }
    }

    /// What is being recorded or where the last take is: the whole line, what of it is news enough to
    /// print, and its colour. Looks at the input for a peak at full scale, so it runs every frame.
    pub(super) fn record_line(&mut self) -> (String, String, Color32) {
        let Some(g) = self.recorder.going() else {
            return match &self.recorder.last {
                Some(folder) => (format!("Not recording. Last take: {}", take_name(folder)), format!("last {}", take_name(folder)), SILK_SOFT),
                None => ("Not recording".to_string(), String::new(), SILK_SOFT),
            };
        };
        let level = self.hub.input(Role::Synth).map(|i| i.level_dbfs(0.1));
        self.recorder.clipped |= !g.changing && level.is_some_and(|l| l >= CLIP_DBFS);
        let own = self.recorder.own.as_ref().is_some_and(|(n, _)| *n == g.name) || self.recorder.busy();
        let (whole, color) = going_line(&g, own, self.recorder.clipped);
        // What is wrong comes before how long it has run: the room may not hold both.
        let trouble = whole.split_once(". ").filter(|_| color == WARN_ORANGE).map(|(_, why)| format!("{}  {why}", clock(g.elapsed.as_secs_f64())));
        let print = trouble.unwrap_or_else(|| whole.clone());
        (whole, print, if color == WARN_ORANGE { WARN_ORANGE } else { SILK_SOFT })
    }

    /// Tests: the recorder as a kept take leaves it, with `folder` for Show files and the line.
    #[cfg(test)]
    pub(crate) fn test_last_take(&mut self, folder: PathBuf) {
        self.recorder.last = Some(folder);
    }

    /// Once a frame: what the recorder has to say.
    pub(super) fn poll_recorder(&mut self) {
        match self.recorder.poll() {
            Some(Ok(text)) => self.notify(text),
            Some(Err(e)) => self.refuse(e),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_audio::{AudioHub, HubInput, wav};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    struct Rig {
        rec: Recorder,
        server: Ps3300McpServer,
        root: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// A recorder whose synth input hears 0.5 in real time.
    fn rig(tag: &str) -> Rig {
        let root = ps3300_core::test_dir::fresh(&format!("recorder-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop) = (Arc::new(AudioHub::new()), Arc::new(AtomicBool::new(false)));
        let (input, mut w) = HubInput::synthetic("Test Synth", 0, 16_000);
        let flag = stop.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                w.push(&[0.5; 160]);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        assert!(input.wait_for_audio(0, Duration::from_secs(2)));
        hub.insert(Role::Synth, input);
        let server = Ps3300McpServer::with_hub(Some(&root), engine, PresetLibrary::new(root.join("presets")), hub);
        let rec = Recorder::new(Some(server.clone()));
        Rig { rec, server, root, stop }
    }

    /// The next thing the recorder says.
    fn says(rec: &mut Recorder) -> Result<String, String> {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Some(said) = rec.poll() {
                return said;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the recorder said nothing");
    }

    fn takes(r: &Rig) -> Vec<PathBuf> {
        let mut t: Vec<PathBuf> = std::fs::read_dir(r.root.join("recordings/sessions")).into_iter().flatten().flatten().map(|e| e.path()).collect();
        t.sort();
        t
    }

    /// Record, Keep last minute while it runs, then Stop: two takes, the recording's own unbroken.
    #[test]
    fn record_keep_and_stop() {
        let mut r = rig("keep");
        r.rec.start(false).unwrap();
        assert_eq!(says(&mut r.rec).unwrap(), "Recording the synth");
        r.rec.keep(false).unwrap();
        assert!(r.rec.stop().is_err(), "one button at a time");
        assert!(says(&mut r.rec).unwrap().contains("-last-minute"));
        assert!(r.rec.going().is_some(), "the take goes on");
        r.rec.stop().unwrap();
        assert!(says(&mut r.rec).unwrap().starts_with("Kept 0:0"));
        assert!(r.rec.going().is_none());
        let takes = takes(&r);
        assert_eq!(takes.len(), 2, "{takes:?}");
        assert_eq!(r.rec.comparison.names(), [r.rec.last_name().unwrap()]);
        assert!(takes.iter().all(|t| wav::read_mono(&t.join("synth.wav"), None).unwrap().0.iter().all(|&v| v == 0.5)));
    }

    /// The window closing while a take starts or runs closes the take's files.
    #[test]
    fn closing_the_window_keeps_the_take() {
        for wait in [false, true] {
            let mut r = rig(if wait { "close-running" } else { "close-starting" });
            r.rec.start(false).unwrap();
            if wait {
                says(&mut r.rec).unwrap();
            }
            r.rec.close();
            assert!(r.rec.going().is_none());
            let takes = takes(&r);
            assert!(!wav::read_mono(&takes[0].join("synth.wav"), None).unwrap().0.is_empty(), "{takes:?}");
        }
    }

    /// The window closing while an agent's start or stop is under way waits for it, and the take is
    /// whole. Seen failing with `close` calling `window_record_stop` alone: the recorder was still
    /// starting as the window went.
    #[test]
    fn closing_the_window_waits_for_an_agents_start_or_stop() {
        for stopping in [false, true] {
            let mut r = rig(if stopping { "close-agent-stop" } else { "close-agent-start" });
            let agent = tokio::runtime::Runtime::new().unwrap();
            let server = r.server.clone();
            if stopping {
                agent.block_on(server.window_record("gig", false)).unwrap();
                agent.spawn(async move { server.window_record_stop().await });
            } else {
                agent.spawn(async move { server.window_record("gig", false).await });
                while r.rec.going().is_none() {
                    std::thread::yield_now();
                }
            }
            r.rec.close();
            assert!(r.rec.going().is_none());
            let manifest = std::fs::read_to_string(r.root.join("recordings/sessions/gig/manifest.json")).unwrap_or_default();
            assert!(manifest.contains(r#""state": "stopped""#) && manifest.contains(r#""file": "synth.wav""#), "stopping {stopping}: {manifest}");
        }
    }

    /// A take that ended without Stop here is said to have ended, and Show files still finds it.
    #[test]
    fn a_take_that_ended_elsewhere_is_said() {
        let mut r = rig("agent");
        r.rec.start(false).unwrap();
        says(&mut r.rec).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(r.server.window_record_stop()).unwrap();
        assert!(says(&mut r.rec).unwrap().contains("has ended, and is kept"));
        assert!(r.rec.comparison.names().is_empty());
        assert_eq!(r.rec.last.as_deref().map(take_name), takes(&r).first().map(|t| take_name(t)));
    }

    #[test]
    fn the_line_says_what_goes_wrong() {
        let g = Going { name: "x".into(), elapsed: Duration::from_secs(83), tracks: vec!["synth".into(), "mic".into()], sample_rate: 192_000, ..Default::default() };
        assert_eq!(going_line(&g, true, false), ("1:23  synth + mic at 192 kHz".into(), LED_RED));
        assert!(going_line(&g, false, false).0.starts_with("An assistant records x: 1:23"));
        assert_eq!(going_line(&g, true, true).1, WARN_ORANGE);
        let lost = Going { lost_samples: 4, ..g.clone() };
        assert!(going_line(&lost, true, false).0.contains("4 samples lost"));
        let t = Going { trouble: Some("synth: disk full".into()), ..g };
        assert!(going_line(&t, true, false).0.contains("disk full"));
    }
}
