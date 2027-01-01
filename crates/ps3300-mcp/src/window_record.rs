//! What the window's Record and Keep last minute buttons do: the synth's own output to a file,
//! and the microphone to a second one when asked, beginning at one moment.
//!
//! A recording is a record_session session under a name made from the time, so there is one
//! recorder, an agent sees it, and it has a manifest. Each file is the input as it arrives, at
//! the input's own rate, in 32-bit float, which holds every 24-bit sample exactly: no gain,
//! no limiter, no mixing. While Vocoder runs, what it makes of the two is a file too
//! (`vocoder.wav`), in a recording started after it and in the last minute kept; the recording goes
//! on when Vocoder stops, and that file ends there. What the looper played is a file too
//! (`loop.wav`), where it was heard, when it played at all.
//!
//! What ends a recording: Stop in the window, the window closing, `--headless` or a `--mcp-stdio`
//! session ending, on a signal too (`close_recorder`, which waits for a start or stop under way),
//! an hour (`MAX_SESSION_S`), or a
//! file that can no longer be written; what it holds by then is kept. An agent's record_session
//! stop is refused: only the person ends a recording they started. A program that is killed, the
//! window ended by a signal, or `--mcp-stdio` sent a second one while it closes, leaves
//! its files up to their last second, and the next window gives them their names
//! (`finish_left_behind`). A PANIC, a mode starting or ending, a trajectory or a patch change does
//! not end it. An input that stops delivering leaves it running with nothing arriving, and the
//! window says so; when macOS brings that stream back it goes on, also when the hub has opened the
//! device again meanwhile (`AudioHub::switch` closes no stream a take reads). The stop then says
//! which file lacks sound and how much it holds.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ps3300_audio::hub::{REWIND_SECONDS, last_seconds_together};
use ps3300_audio::{HubInput, Role, wav};

use crate::server::Ps3300McpServer;
use crate::session_tools::{Going, LOOP_STEM, RecordSessionParams, SessionAction, VOCODER_STEM};
use crate::settings_tools::home_of;

/// How long a `.part` file must have gone unwritten before it counts as left behind: a take that
/// still runs, in this process or another, rewrites its header every second.
const LEFT_BEHIND: Duration = Duration::from_secs(60);

/// Give the takes a crash or a kill left unfinished under `root` their own names back
/// (`.synth.wav.<pid>-<n>.part` to `synth.wav`). Each is whole up to its last second.
fn finish_left_behind(root: &Path, idle: Duration) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for file in std::fs::read_dir(root).into_iter().flatten().flatten().filter_map(|d| std::fs::read_dir(d.path()).ok()).flatten().flatten() {
        let name = file.file_name().to_string_lossy().to_string();
        let Some((stem, _)) = name.strip_prefix('.').filter(|n| n.ends_with(".part")).and_then(|n| n.split_once(".wav.")) else { continue };
        let target = file.path().with_file_name(format!("{stem}.wav"));
        let old = file.metadata().ok().filter(|m| m.is_file()).and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|e| e >= idle);
        if !old || target.exists() {
            continue;
        }
        match std::fs::rename(file.path(), &target) {
            Ok(()) => {
                tracing::info!("finished a take left behind: {}", target.display());
                found.push(target);
            }
            Err(e) => tracing::warn!("a take left behind could not be finished: {}: {e}", file.path().display()),
        }
    }
    found
}

/// The newest `n` samples of `synth`'s time as `v` heard them, silent before it began and after it
/// stopped, so the two files line up from end to end. Both at one rate.
fn beside(synth: &HubInput, v: &HubInput, n: usize) -> Vec<f32> {
    let newest = |i: &HubInput| i.instant_of(i.written());
    let since = newest(synth).zip(newest(v)).map_or(Duration::ZERO, |(s, v)| s.saturating_duration_since(v));
    let after = ((since.as_secs_f64() * f64::from(v.sample_rate)).round() as usize).min(n);
    let mut sound = v.last_seconds(REWIND_SECONDS as f32);
    sound.drain(..sound.len().saturating_sub(n - after));
    let mut out = vec![0.0; n - after - sound.len()];
    out.extend(sound);
    out.resize(n, 0.0);
    out
}

/// A recording the window made: where it is and what to say of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Saved {
    pub folder: PathBuf,
    /// How long the synth's file is.
    pub seconds: f64,
    /// What went wrong on the way, if anything did.
    pub trouble: Option<String>,
}

impl Ps3300McpServer {
    /// The inputs to record: the synth's, and the microphone's when `mic`, opened if it is not.
    fn inputs_for_window(&self, mic: bool) -> Result<(Arc<HubInput>, Option<Arc<HubInput>>), String> {
        // Never another device in its place. An input that is open and silent is refused here too, in
        // words for the window; record_session itself asks only for one that is open.
        let live = |role: Role| self.hub().input(role).filter(|i| i.is_live());
        let synth = live(Role::Synth).ok_or("the synth's audio input is not delivering. Check the interface, or choose the input in Settings")?;
        if mic
            && live(Role::Mic).is_none()
            && let Some(home) = home_of(self.engine())
        {
            home.open_mic(self.engine())?;
        }
        let mic = if mic { Some(live(Role::Mic).ok_or("the microphone is not delivering. Choose one in Settings, or record the synth alone")?) } else { None };
        Ok((synth, mic))
    }

    /// Finish the takes an earlier program was stopped in the middle of.
    pub fn window_finish_left_behind(&self) -> Vec<PathBuf> {
        self.sessions().root().map(|r| finish_left_behind(&r, LEFT_BEHIND)).unwrap_or_default()
    }

    /// Start recording the synth, and the microphone as its own track when `mic`, as `name`.
    /// Returns the folder it goes in.
    pub async fn window_record(&self, name: &str, mic: bool) -> Result<PathBuf, String> {
        self.inputs_for_window(mic)?;
        let p = RecordSessionParams { action: SessionAction::Start, name: Some(name.to_string()), stems: Vec::new(), include_mic: Some(mic), max_s: None };
        let v = self.start_session(p, true).await?;
        tracing::info!("window recording {name} started, {}", if mic { "synth and mic" } else { "synth" });
        Ok(v["directory"].as_str().map(PathBuf::from).unwrap_or_default())
    }

    /// Stop the recording and say where it is.
    pub async fn window_record_stop(&self) -> Result<Saved, String> {
        let v = self.stop_session(true).await?;
        let folder = v["manifest"].as_str().map(PathBuf::from).and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
        let stems = || v["stems"].as_array().into_iter().flatten();
        let mut wrong: Vec<String> = v["stem_errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(str::to_string)).collect();
        wrong.extend(stems().filter_map(|s| Some(format!("{}: {}", s["name"].as_str()?, s["trouble"].as_str()?))));
        let lost: u64 = stems().filter_map(|s| s["lost_samples"].as_u64()).sum();
        if lost > 0 {
            wrong.push(format!("{lost} samples were lost and are silent"));
        }
        // The synth's file, which is what is played back, and not the time from start to stop.
        let seconds = stems().find(|s| s["name"] == "synth").map_or(&v["duration_s"], |s| &s["seconds"]).as_f64().unwrap_or(0.0);
        let saved = Saved { folder, seconds, trouble: (!wrong.is_empty()).then(|| wrong.join("; ")) };
        tracing::info!("window recording kept in {}, {:.1} s", saved.folder.display(), saved.seconds);
        Ok(saved)
    }

    /// How the recording is going, the window's or an agent's.
    pub fn window_recording(&self) -> Option<Going> {
        self.sessions().going()
    }

    /// Save what the synth input heard in the last minute, and the microphone beside it when
    /// `mic` and it was open, as `name`. A recording running meanwhile is left alone.
    pub fn window_keep_last(&self, name: &str, mic: bool) -> Result<Saved, String> {
        // What the ring holds is kept even when the input has just stopped.
        let synth = self.hub().input(Role::Synth).ok_or("the synth's audio input is not open, so nothing was heard")?;
        let mic = if mic { self.hub().input(Role::Mic) } else { None };
        let seconds = REWIND_SECONDS as f32;
        let tracks = match &mic {
            Some(m) => {
                let (a, b) = last_seconds_together(&synth, m, seconds);
                vec![("synth", &synth, a), ("mic", m, b)]
            }
            None => vec![("synth", &synth, synth.last_seconds(seconds))],
        };
        let vocoder = self.hub().vocoded_lately().filter(|v| v.sample_rate == synth.sample_rate);
        let mut tracks = tracks;
        if let Some(v) = &vocoder {
            let sound = beside(&synth, v, tracks[0].2.len());
            tracks.push((VOCODER_STEM, v, sound));
        }
        let looper = self.hub().looper().filter(|l| l.sample_rate == synth.sample_rate);
        if let Some(l) = &looper {
            let sound = beside(&synth, l.track(), tracks[0].2.len());
            if sound.iter().any(|x| *x != 0.0) {
                tracks.push((LOOP_STEM, l.track(), sound));
            }
        }
        let length = tracks[0].2.len() as f64 / f64::from(synth.sample_rate.max(1));
        if tracks[0].2.is_empty() {
            return Err(format!("{} has heard nothing yet", synth.device));
        }
        let mut folder = PathBuf::new();
        for (track, input, x) in tracks.iter().filter(|t| !t.2.is_empty()) {
            let path = self.sessions().path(name, &format!("{track}.wav"))?;
            use ps3300_audio::consent::{Recording, Source};
            let source = match *track {
                "synth" | LOOP_STEM => Source::input(self.hub(), Role::Synth, input),
                "mic" => Source::input(self.hub(), Role::Mic, input),
                _ => Source::Unclassified,
            };
            wav::write_recording(&path, x, input.sample_rate, &Recording::local(source))?;
            folder = path.parent().map(PathBuf::from).unwrap_or_default();
        }
        tracing::info!("last {length:.1} s kept in {}", folder.display());
        Ok(Saved { folder, seconds: length, trouble: synth.not_live_reason() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_tools::Sessions;
    use ps3300_audio::{AudioHub, hub::Writer};
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const SR: u32 = 16_000;

    struct Rig {
        server: Ps3300McpServer,
        hub: Arc<AudioHub>,
        root: PathBuf,
        stop: Arc<AtomicBool>,
        /// Holds every input's sound back while it is set.
        stalled: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// Feeds `level` to `w` at its rate, by the clock, until the rig drops. What comes due while
    /// `stalled` is set never arrives.
    fn feed(mut w: Writer, level: f32, stop: Arc<AtomicBool>, stalled: Arc<AtomicBool>) {
        std::thread::spawn(move || {
            let (start, mut done) = (std::time::Instant::now(), 0);
            while !stop.load(Ordering::SeqCst) {
                let due = start.elapsed().as_millis() as usize / 10;
                if due > done && !stalled.load(Ordering::SeqCst) {
                    w.push(&vec![level; 160 * (due - done)]);
                }
                done = due;
                std::thread::sleep(Duration::from_millis(5));
            }
        });
    }

    /// The synth input at 0.5 and, when `mic`, a microphone at 0.25.
    fn rig(tag: &str, synth: bool, mic: bool) -> Rig {
        let root = ps3300_core::test_dir::fresh(&format!("window-record-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let (hub, stop, stalled) = (Arc::new(AudioHub::new()), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        for (role, on, level) in [(Role::Synth, synth, 0.5), (Role::Mic, mic, 0.25)] {
            if on {
                let (input, w) = HubInput::synthetic(role.name(), 0, SR);
                feed(w, level, stop.clone(), stalled.clone());
                assert!(input.wait_for_audio(0, Duration::from_secs(2)));
                hub.insert(role, input);
            }
        }
        // An opener that would put the computer's own input in the synth's place.
        let sessions = Sessions::default().with_root(root.join("sessions")).with_opener(Arc::new(|_: Option<&str>, ch: u16| {
            let (input, mut w) = HubInput::synthetic("Laptop Mic", ch, SR);
            w.push(&[0.9; 160]);
            Ok(input)
        }));
        let server = Ps3300McpServer::with_hub(Some(&root), engine, PresetLibrary::new(root.join("presets")), hub.clone())
            .with_sessions(sessions);
        Rig { server, hub, root, stop, stalled }
    }

    fn files(r: &Rig, name: &str) -> Vec<String> {
        let dir = std::fs::read_dir(r.root.join("sessions").join(name)).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>());
        let mut f = dir.unwrap_or_default();
        f.sort();
        f
    }

    /// Record writes the synth alone, sample for sample, and the microphone as a second file only
    /// when asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_synth_is_recorded_alone_unless_the_mic_is_asked_for() {
        let r = rig("tracks", true, true);
        for (name, mic, expect) in [("alone", false, vec!["manifest.json", "synth.wav"]), ("both", true, vec!["manifest.json", "mic.wav", "synth.wav"])] {
            r.server.window_record(name, mic).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            let g = r.server.window_recording().unwrap();
            assert_eq!((g.name.as_str(), g.changing, g.sample_rate, g.tracks.len(), g.trouble), (name, false, SR, 1 + usize::from(mic), None));
            let saved = r.server.window_record_stop().await.unwrap();
            assert_eq!((r.server.window_recording(), &saved.trouble), (None, &None));
            assert_eq!(files(&r, name), expect);
            let (x, sr) = wav::read_mono(&saved.folder.join("synth.wav"), None).unwrap();
            assert!(sr == SR && x.len() > 1600 && x.iter().all(|&v| v == 0.5), "{} samples at {sr}", x.len());
        }
        let (x, _) = wav::read_mono(&r.root.join("sessions/both/mic.wav"), None).unwrap();
        assert!(x.len() > 1600 && x.iter().all(|&v| v == 0.25), "the mic's own samples");
    }

    /// While Vocoder runs its sound is a track of its own beside the synth's, and the last minute
    /// keeps it after it stops, silent from there, as long as the synth's file.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_vocoder_is_a_track_of_its_own() {
        let r = rig("vocoder", true, true);
        let hear = ps3300_audio::vocoder::Hear::plain(ps3300_audio::call::CallDevices::system(), false);
        let on = r.hub.start_vocoder(hear).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        r.server.window_record("live", false).await.unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        drop(on);
        tokio::time::sleep(Duration::from_millis(400)).await;
        let saved = r.server.window_record_stop().await.unwrap();
        assert_eq!((files(&r, "live"), saved.trouble), (vec!["manifest.json".into(), "synth.wav".into(), "vocoder.wav".into()], None));
        r.server.window_keep_last("kept", false).unwrap();
        assert_eq!(files(&r, "kept"), ["synth.wav", "vocoder.wav"]);
        let read = |f: &str| wav::read_mono(&r.root.join("sessions/kept").join(f), None).unwrap().0;
        let (synth, voc) = (read("synth.wav"), read("vocoder.wav"));
        assert_eq!(synth.len(), voc.len());
        let tail = voc.iter().rev().take_while(|x| **x == 0.0).count() as f32 / SR as f32;
        assert!((0.3..1.2).contains(&tail) && voc.iter().any(|x| *x != 0.0), "silent for {tail} s since it stopped");
    }

    /// A loop made while a recording runs is a track of it, as long as the synth's and where it was
    /// heard, and of the last minute kept; a recording with none has no such file. Seen failing
    /// with the empty track kept, and with the track left out of the last minute.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_loop_is_a_track_of_its_own() {
        let r = rig("loop", true, true);
        let l = crate::loop_tools::quiet_looper(&r.hub);
        r.server.window_record("none", false).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(r.server.window_recording().unwrap().tracks, ["synth"]);
        r.server.window_record_stop().await.unwrap();
        assert_eq!(files(&r, "none"), ["manifest.json", "synth.wav"]);
        r.server.window_record("looped", false).await.unwrap();
        l.press(std::time::Instant::now()).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        l.press(std::time::Instant::now()).unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(r.server.window_recording().unwrap().tracks, ["synth", "loop"]);
        let saved = r.server.window_record_stop().await.unwrap();
        assert_eq!((files(&r, "looped"), saved.trouble), (vec!["loop.wav".into(), "manifest.json".into(), "synth.wav".into()], None));
        r.server.window_keep_last("kept", false).unwrap();
        assert_eq!(files(&r, "kept"), ["loop.wav", "synth.wav"]);
        let sounding = |take: &str| {
            let read = |f: &str| wav::read_mono(&r.root.join("sessions").join(take).join(f), None).unwrap().0;
            let (synth, looped) = (read("synth.wav"), read("loop.wav"));
            assert!(synth.len().abs_diff(looped.len()) < SR as usize / 10, "{take}: {} and {}", synth.len(), looped.len());
            (looped.len() - looped.iter().position(|x| *x != 0.0).unwrap(), looped.len())
        };
        // Against the take's own length: `feed` is slower than its rate says.
        let (sound, all) = sounding("looped");
        let half = sound as f32 / all as f32;
        assert!((0.35..0.6).contains(&half), "recorded for half the take and played for the other: {half}");
        let (kept, _) = sounding("kept");
        assert!(kept >= sound && kept - sound < SR as usize / 5, "{kept} and {sound}");
    }

    /// An input that stopped delivering during a recording is said at the stop, also when it came
    /// back before that, with how much the file holds, and the length given is the file's. Seen
    /// failing with [`missing_sound`](crate::session_tools) giving nothing: no trouble was said;
    /// and with the length taken from start to stop: over a second more than the file.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_recording_that_lost_its_input_says_so_and_how_long_it_is() {
        let r = rig("stalled", true, false);
        for (name, back, why) in [("back", true, "stopped delivering for a time"), ("gone", false, "has delivered no audio for")] {
            r.server.window_record(name, false).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            r.stalled.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(1500)).await;
            if back {
                r.stalled.store(false, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            let (lines, guard) = crate::test_log::capture();
            let saved = r.server.window_record_stop().await.unwrap();
            drop(guard);
            let trouble = saved.trouble.expect("the loss is said");
            assert!(trouble.starts_with("synth: ") && trouble.contains(why) && trouble.contains("the file holds"), "{trouble}");
            assert_eq!(lines.with(&["WARN", name, "the file holds"]).len(), 1, "{:#?}", lines.all());
            let (x, _) = wav::read_mono(&saved.folder.join("synth.wav"), None).unwrap();
            assert!((saved.seconds - x.len() as f64 / f64::from(SR)).abs() < 0.002, "{} s said of {} samples", saved.seconds, x.len());
        }
    }

    /// An agent's record_session stop leaves the person's recording running, says to ask them and
    /// writes a line in the log, and its PANIC leaves it running too. The person's Stop ends it,
    /// and ends one an agent started.
    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_person_ends_the_recording_they_started() {
        let r = rig("theirs", true, false);
        let agent = r.server.new_session();
        r.server.window_record("take", false).await.unwrap();
        let (lines, guard) = crate::test_log::capture();
        let e = agent.stop_session(false).await.unwrap_err();
        drop(guard);
        assert!(e.contains("take is the person's") && e.contains("It goes on") && e.contains("press Stop"), "{e}");
        assert_eq!(lines.with(&["WARN", "did not stop recording take"]).len(), 1);
        agent.engine().stop_and_panic();
        assert_eq!(r.server.window_recording().unwrap().name, "take");
        assert!(r.server.window_record_stop().await.unwrap().folder.ends_with("take"));

        let start = |name: &str| RecordSessionParams { action: SessionAction::Start, name: Some(name.into()), stems: Vec::new(), include_mic: Some(false), max_s: None };
        agent.start_session(start("own"), false).await.unwrap();
        agent.stop_session(false).await.unwrap();
        agent.start_session(start("again"), false).await.unwrap();
        r.server.window_record_stop().await.unwrap();
        assert!(r.server.window_recording().is_none());
    }

    /// With the synth's input gone, Record refuses, and so does an agent's record_session, whether or
    /// not it may record a microphone. Neither records another input in its place. Seen failing with
    /// record_session given one there, as it opened one: a recording started.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_synth_input_is_a_refusal_not_another_input() {
        let r = rig("none", false, true);
        let e = r.server.window_record("x", false).await.unwrap_err();
        assert!(e.contains("synth's audio input"), "{e}");
        assert!(r.server.window_keep_last("y", false).is_err());
        for allowed in [true, false] {
            r.hub.agent_record_mic.set_from_window(allowed);
            let p = RecordSessionParams { action: SessionAction::Start, name: Some("z".into()), stems: Vec::new(), include_mic: Some(false), max_s: None };
            let started = r.server.new_session().start_session(p, false).await;
            assert!(started.as_ref().is_err_and(|e| e.contains("no Synth audio input is open") && e.ends_with("Nothing was recorded")), "{started:?}");
        }
        assert!(r.server.window_recording().is_none() && ["x", "y", "z"].iter().all(|n| files(&r, n).is_empty()));
        let r = rig("nomic", true, false);
        let e = r.server.window_record("x", true).await.unwrap_err();
        assert!(e.contains("microphone"), "{e}");
    }

    /// A take left unfinished gets its name back; one still being written, and one whose name is
    /// taken, are left alone.
    #[test]
    fn a_take_left_behind_is_finished() {
        let root = std::env::temp_dir().join(format!("ps3300-left-behind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (dir, taken) in [("a", false), ("b", true)] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            wav::write_mono(&root.join(dir).join(".synth.wav.123-0.part"), &[0.5; 100], SR).unwrap();
            if taken {
                wav::write_mono(&root.join(dir).join("synth.wav"), &[0.1; 10], SR).unwrap();
            }
        }
        assert!(finish_left_behind(&root, Duration::from_secs(60)).is_empty(), "written just now");
        assert_eq!(finish_left_behind(&root, Duration::ZERO), [root.join("a/synth.wav")]);
        assert_eq!(wav::read_mono(&root.join("a/synth.wav"), None).unwrap().0.len(), 100);
        assert_eq!(wav::read_mono(&root.join("b/synth.wav"), None).unwrap().0.len(), 10);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Keep last minute saves what was heard before it was pressed, while a recording runs too,
    /// and after the input has stopped it still does and says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_last_minute_is_kept_after_the_fact() {
        let r = rig("keep", true, true);
        tokio::time::sleep(Duration::from_millis(300)).await;
        r.server.window_record("rec", false).await.unwrap();
        let saved = r.server.window_keep_last("kept", true).unwrap();
        assert!(saved.seconds >= 0.3 && saved.trouble.is_none(), "{saved:?}");
        assert_eq!(files(&r, "kept"), ["mic.wav", "synth.wav"]);
        assert_eq!(r.server.window_recording().unwrap().name, "rec", "the recording goes on");
        r.server.window_record_stop().await.unwrap();
        r.hub.input(Role::Synth).unwrap().close();
        let saved = r.server.window_keep_last("late", false).unwrap();
        assert!(saved.trouble.is_some_and(|t| t.contains("closed")));
        assert_eq!(files(&r, "late"), ["synth.wav"]);
    }
}
