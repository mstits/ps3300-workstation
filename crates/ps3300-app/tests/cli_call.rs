//! `ps3300 call` and its kin, run as the real binary. Every run has `--no-midi`, so no MIDI port
//! opens and nothing reaches a synth, and a `--port` of its own, never 3300: one nothing listens
//! on for a headless call, or a test window's (an offline engine and the MCP server, in this test
//! process) for a call the bridge forwards.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use ps3300_core::preset::PresetLibrary;
use ps3300_mcp::{Ps3300McpServer, http};
use ps3300_midi::{Engine, EngineConfig};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn presets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../presets")
}

/// A policy that reads neither the voice nor plays notes: it moves the center panel's cutoff
/// with time, so it runs offline for its whole length.
fn ramp(seconds: f64) -> String {
    json!({
        "policy": {"name": "ramp", "rules": [{"id": "t", "input": "time_s", "smoothing_ms": 0,
            "map": {"kind": "linear", "from": [0, 2], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [2]}, "max_rate_hz": 100}]},
        "duration_s": seconds,
    })
    .to_string()
}

/// The child, killed if still running and waited for when the test ends by any way, a failed
/// assertion included. A `Child` dropped on its own keeps running.
struct Owned(Child);

impl Drop for Owned {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// A `ps3300` started with `--no-midi`, `--port <port>` and the repository's presets, then
/// `args`, with stderr read line by line as it comes, each line with when it came.
struct Running {
    child: Owned,
    stdout: std::thread::JoinHandle<String>,
    stderr: Receiver<(Instant, String)>,
    log: Vec<(Instant, String)>,
    started: Instant,
}

fn start(port: u16, args: &[&str], log_filter: &str) -> Running {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ps3300"))
        .args(["--no-midi", "--port", &port.to_string(), "--presets-dir"])
        .arg(presets())
        .args(args)
        .env("RUST_LOG", log_filter)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ps3300");
    let started = Instant::now();
    let mut out = child.stdout.take().unwrap();
    let stdout = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = out.read_to_string(&mut s);
        s
    });
    let err = child.stderr.take().unwrap();
    let (tx, stderr) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines().map_while(Result::ok) {
            if tx.send((Instant::now(), line)).is_err() {
                break;
            }
        }
    });
    Running { child: Owned(child), stdout, stderr, log: Vec::new(), started }
}

/// How a run ended: its status, its stdout, its stderr (whole, and line by line with when each
/// line came) and how long it ran.
struct Ended {
    status: ExitStatus,
    stdout: String,
    stderr: String,
    lines: Vec<(Instant, String)>,
    took: Duration,
}

impl Ended {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?}; stderr: {}", self.stdout, self.stderr))
    }

    /// When the first stderr line holding `text` came.
    fn at(&self, text: &str) -> Instant {
        self.lines.iter().find(|(_, l)| l.contains(text)).map(|(t, _)| *t).unwrap_or_else(|| panic!("no stderr line with {text:?}:\n{}", self.stderr))
    }
}

impl Running {
    fn drain(&mut self) {
        while let Ok(line) = self.stderr.try_recv() {
            self.log.push(line);
        }
    }

    /// Wait until a stderr line contains `text`.
    fn wait_for_line(&mut self, text: &str, within: Duration) {
        let deadline = Instant::now() + within;
        loop {
            self.drain();
            if self.log.iter().any(|(_, l)| l.contains(text)) {
                return;
            }
            assert!(Instant::now() < deadline, "no stderr line with {text:?}: {:?}", self.log);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn signal(&self, name: &str) {
        let sent = Command::new("kill").arg(format!("-{name}")).arg(self.child.0.id().to_string()).status().expect("run kill");
        assert!(sent.success(), "kill -{name} failed");
    }

    /// Wait for the exit, at most `within`, then read the rest of the output.
    fn end(mut self, within: Duration) -> Ended {
        let deadline = Instant::now() + within;
        let status = loop {
            if let Some(s) = self.child.0.try_wait().unwrap() {
                break s;
            }
            if Instant::now() >= deadline {
                self.drain();
                panic!("still running after {within:?}; stderr: {:?}", self.log);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let took = self.started.elapsed();
        while let Ok(line) = self.stderr.recv_timeout(Duration::from_secs(2)) {
            self.log.push(line);
        }
        let stdout = self.stdout.join().unwrap();
        let stderr = self.log.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>().join("\n");
        Ended { status, stdout, stderr, lines: self.log, took }
    }
}

/// Run to the end, at most `within`.
fn run(port: u16, args: &[&str], within: Duration) -> Ended {
    start(port, args, "warn").end(within)
}

/// A window for the bridge to find: an offline engine and the MCP server on a port of its own,
/// served from this test process. Dropping it stops both, on a failed assertion as on a pass.
struct TestWindow {
    server: Ps3300McpServer,
    port: u16,
    ct: CancellationToken,
    rt: Option<tokio::runtime::Runtime>,
}

impl TestWindow {
    fn start(tag: &str) -> Self {
        Self::start_on(tag, 0)
    }

    /// On `port`, or on a free one for 0.
    fn start_on(tag: &str, port: u16) -> Self {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let dir = ps3300_core::test_dir::fresh(&format!("cli-call-{tag}"));
        let server = Ps3300McpServer::new(None, engine, PresetLibrary::new(dir));
        let listener = rt.block_on(http::bind(port)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let ct = CancellationToken::new();
        rt.spawn(http::serve(server.clone(), listener, ct.clone()));
        Self { server, port, ct, rt: Some(rt) }
    }

    fn undo_steps(&self) -> usize {
        self.server.engine().read(|s| s.history.len().0)
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        self.ct.cancel();
        self.server.engine().shutdown();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_timeout(Duration::from_secs(2));
        }
    }
}

/// With no window, a status call runs on a headless engine of its own and prints the status as
/// JSON on stdout, nothing else, and exits 0. Seen failing with `emit` writing nothing (stdout
/// was empty).
#[test]
fn a_headless_status_call_prints_json_and_exits_0() {
    let port = unused_port();
    let ended = run(port, &["call", "get_synth_status_and_patch"], Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let status = ended.json();
    assert!(status["control"]["your_session"].as_str().is_some_and(|s| s.contains("ps3300 command line")), "{status}");
    assert_eq!(status["connection"]["state"], "disconnected", "the headless engine has no synth with --no-midi: {status}");
    assert_eq!(ended.stdout.lines().count(), 1, "one line of JSON when stdout is not a terminal: {:?}", ended.stdout);

    let ended = run(port, &["status"], Duration::from_secs(30));
    assert!(ended.status.success() && ended.json()["control"].is_object(), "the short form: {}", ended.stderr);

    let ended = run(port, &["tools"], Duration::from_secs(30));
    let listed: Vec<String> = ended.json().as_object().unwrap().keys().cloned().collect();
    let mut every: Vec<String> = Ps3300McpServer::tool_definitions().iter().map(|t| t.name.to_string()).collect();
    every.sort();
    assert_eq!(listed, every, "`tools` names every tool");

    let ended = run(port, &["read", "ps3300://knowledge/acoustic-guide"], Duration::from_secs(30));
    assert!(ended.status.success() && ended.stdout.contains("PS-3300"), "a text resource prints as text: {}", ended.stderr);
}

/// A call goes to the window answering on `--port`, which runs it; no headless engine starts.
/// Seen failing with the bridge's port moved one off `--port` in `prepare` (the window's undo
/// count stayed 0).
#[test]
fn a_call_goes_to_the_window_on_its_port() {
    let window = TestWindow::start("forward");
    let edit = json!({"patch_name": "From the shell", "patch": {"panel_1": {"cutoff": 0.3}}}).to_string();
    let ended = start(window.port, &["call", "apply_semantic_patch", &edit], "info").end(Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    assert_eq!(window.undo_steps(), 1, "the window ran the edit; stderr: {}", ended.stderr);
    assert!(ended.stderr.contains("forwarding tool calls to the running PS-3300 GUI"), "{}", ended.stderr);
    assert!(!ended.stderr.contains("starting headless engine"), "{}", ended.stderr);
}

/// A job the window runs: the call returns its id at once, and with `--wait` follows it to its
/// end. Seen failing both ways: with `--wait` ignored for a window job (the call returned at once,
/// with no end state), and with every window job followed (the call without `--wait` was still
/// running after 30 s). That job lasts far longer than the call may take, so a slow start of the
/// process is not taken for a wait.
#[test]
fn a_window_job_returns_at_once_and_wait_follows_it_to_the_end() {
    let window = TestWindow::start("job-at-once");
    let ended = run(window.port, &["call", "run_policy", &ramp(60.0)], Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let answer = ended.json();
    assert!(answer["job_id"].as_str().is_some_and(|id| id.starts_with("job-")), "{answer}");
    assert!(answer.get("state").is_none(), "the answer is the job's start, not its end: {answer}");
    assert!(window.server.engine().read(|s| s.run_going()), "the job goes on in the window after the call: {answer}");
    assert!(ended.stderr.contains("runs in the window"), "{}", ended.stderr);

    let window = TestWindow::start("job-wait");
    let ended = run(window.port, &["call", "run_policy", &ramp(3.0), "--wait"], Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let job = ended.json();
    assert_eq!(job["state"], "done", "the job's end state: {job}");
    assert!(ended.took >= Duration::from_secs(3), "waited for the job's 3 s: {:?}", ended.took);
}

/// A job on the headless engine ends with the process, so the call waits for the job's end and
/// prints it. Seen failing with the call returning a headless job's id at once (stdout held the
/// job's start, with no end state).
#[test]
fn a_headless_job_is_awaited_to_its_end() {
    let ended = run(unused_port(), &["call", "run_policy", &ramp(2.0)], Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let job = ended.json();
    assert_eq!(job["state"], "done", "the job's end state, not its start: {job}");
    assert!(job["job_id"].as_str().is_some_and(|id| id.starts_with("headless-job-")), "{job}");
    assert!(ended.took >= Duration::from_secs(2), "waited for the job's 2 s: {:?}", ended.took);
    assert!(ended.stderr.contains("waiting for job"), "{}", ended.stderr);
}

/// SIGINT, sent from outside the process while a headless job runs: the job gets cancel_job, then
/// the synth gets PANIC, in that order, the headless engine's worker releases the synth, and the
/// process exits with 130. Seen failing with the signal's stop taken out of `execute` (the process
/// exited 130 with no cancel_job and no PANIC), and with PANIC sent before cancel_job (the order
/// check named it).
#[test]
fn sigint_mid_job_sends_cancel_job_then_panic() {
    let mut running = start(unused_port(), &["call", "run_policy", &ramp(60.0)], "info");
    running.wait_for_line("waiting for job", Duration::from_secs(30));
    running.signal("INT");
    let ended = running.end(Duration::from_secs(20));
    assert_eq!(ended.status.code(), Some(130), "128 plus SIGINT's number; stderr: {}", ended.stderr);
    assert!(ended.took < Duration::from_secs(30), "stopped long before the job's 60 s");
    let line = |text: &str| ended.stderr.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("no line with {text:?}:\n{}", ended.stderr));
    let cancelled = line("cancel_job headless-job-1 from");
    let panicked = line("PANIC from");
    assert!(cancelled < panicked, "cancel_job came before PANIC:\n{}", ended.stderr);
    assert!(ended.stderr.contains("SIGINT: cancel_job headless-job-1 done") && ended.stderr.contains("SIGINT: PANIC done"), "{}", ended.stderr);
    assert!(line("MIDI worker ended: shut down") > panicked, "the worker released the synth after the PANIC:\n{}", ended.stderr);
    assert!(ended.stdout.is_empty(), "nothing on stdout: {:?}", ended.stdout);
}

/// What a headless call plays after its answer is heard to its end: the command stays open while
/// the chord or the trajectory plays, and only then stops the engine, whose MIDI worker releases
/// everything on the way out. Seen failing with the wait taken out of `hold` (the worker ended
/// 2.8 ms after the chord's answer).
#[test]
fn a_headless_play_is_heard_to_its_end_before_the_command_closes() {
    let ended = start(unused_port(), &["play", "C4", "E4", "G4"], "info").end(Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let answer = ended.json();
    assert_eq!((&answer["notes"], &answer["hold_ms"]), (&json!([60, 64, 67]), &json!(2000)), "{answer}");
    let held = ended.at("playing the notes 60, 64, 67 for");
    let released = ended.at("MIDI worker ended: shut down");
    let gap = released.saturating_duration_since(held);
    assert!(gap >= Duration::from_millis(1900), "the engine stopped {gap:?} after the 2 s chord's answer:\n{}", ended.stderr);

    let open = json!({"trajectory": {"name": "Open", "duration_ms": 1500, "keyframes": [{"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.6}}}]}});
    let ended = start(unused_port(), &["call", "play_trajectory", &open.to_string()], "info").end(Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let held = ended.at("playing the trajectory Open for");
    let gap = ended.at("MIDI worker ended: shut down").saturating_duration_since(held);
    assert!(gap >= Duration::from_millis(1400), "the engine stopped {gap:?} after the 1.5 s trajectory's answer:\n{}", ended.stderr);
}

/// A window that comes up on the port while a headless chord plays does not cut it: the command
/// asks the bridge nothing while it waits, so the bridge never hands the synth over mid-chord.
/// Seen failing with the wait asking the bridge for the status at each look (the bridge moved to
/// the window and stopped the headless engine with the chord half played).
#[test]
fn a_window_that_opens_mid_chord_does_not_cut_it() {
    let port = unused_port();
    let chord = json!({"midi_notes": [60], "hold_ms": 3000}).to_string();
    let mut running = start(port, &["call", "audition_chord", &chord], "info");
    running.wait_for_line("playing the notes 60 for", Duration::from_secs(30));
    let _window = TestWindow::start_on("mid-chord", port);
    let ended = running.end(Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let gap = ended.at("MIDI worker ended: shut down").saturating_duration_since(ended.at("playing the notes 60 for"));
    assert!(gap >= Duration::from_millis(2900), "the engine stopped {gap:?} into the 3 s chord:\n{}", ended.stderr);
    assert!(!ended.stderr.contains("forwarding tool calls"), "nothing went to the window:\n{}", ended.stderr);
}

/// SIGINT, sent from outside while a headless chord plays on after its answer: the synth gets
/// PANIC (no job runs, so none is cancelled), the worker releases the synth, and the process exits
/// with 130 long before the chord's 15 s. Seen failing with the hold run outside the signal's
/// select (the process waited out the chord and exited 0).
#[test]
fn sigint_while_a_headless_chord_plays_sends_panic() {
    let chord = json!({"midi_notes": [60], "hold_ms": 15000}).to_string();
    let mut running = start(unused_port(), &["call", "audition_chord", &chord], "info");
    running.wait_for_line("playing the notes 60 for", Duration::from_secs(30));
    running.signal("INT");
    let ended = running.end(Duration::from_secs(20));
    assert_eq!(ended.status.code(), Some(130), "128 plus SIGINT's number; stderr: {}", ended.stderr);
    assert!(ended.took < Duration::from_secs(12), "stopped long before the chord's 15 s: {:?}", ended.took);
    assert_eq!(ended.json()["hold_ms"], json!(15000), "the answer was printed before the chord ended");
    assert!(ended.stderr.contains("SIGINT: PANIC done") && !ended.stderr.contains("SIGINT: cancel_job"), "{}", ended.stderr);
    let panicked = ended.at("PANIC from");
    assert!(ended.at("MIDI worker ended: shut down") >= panicked, "the worker released the synth after the PANIC:\n{}", ended.stderr);
}

/// A tool no one serves and arguments that are not JSON stop before anything is sent: exit 2, the
/// reason on stderr, nothing on stdout. Seen failing with the tool check taken out of `prepare`
/// (exit 1, from the bridge's "tool not found"), and with a JSON error read as `{}` (exit 0).
#[test]
fn an_unknown_tool_or_bad_json_exits_2_with_the_reason() {
    let port = unused_port();
    let ended = run(port, &["call", "no_such_tool"], Duration::from_secs(30));
    assert_eq!(ended.status.code(), Some(2), "stderr: {}", ended.stderr);
    assert!(ended.stderr.contains("no tool is named no_such_tool"), "{}", ended.stderr);
    assert!(ended.stdout.is_empty(), "{:?}", ended.stdout);

    let ended = run(port, &["call", "get_job", "{not json"], Duration::from_secs(30));
    assert_eq!(ended.status.code(), Some(2), "stderr: {}", ended.stderr);
    assert!(ended.stderr.contains("the arguments are not JSON"), "{}", ended.stderr);
    assert!(ended.stdout.is_empty(), "{:?}", ended.stdout);

    let ended = run(port, &["play", "H4"], Duration::from_secs(30));
    assert_eq!(ended.status.code(), Some(2), "stderr: {}", ended.stderr);
    assert!(ended.stderr.contains("H4 is not a note"), "{}", ended.stderr);
}

/// A tool's own refusal is an error: exit 1, its words on stderr, nothing on stdout.
#[test]
fn a_tools_refusal_exits_1_with_its_words() {
    let ended = run(unused_port(), &["job", "job-99"], Duration::from_secs(30));
    assert_eq!(ended.status.code(), Some(1), "stderr: {}", ended.stderr);
    assert!(ended.stderr.contains("no job job-99"), "{}", ended.stderr);
    assert!(ended.stdout.is_empty(), "{:?}", ended.stdout);
}

/// The arguments of `call` come from stdin with `-` and from a file with `@FILE`.
#[test]
fn arguments_come_from_stdin_or_a_file() {
    let dir = std::env::temp_dir().join(format!("ps3300-cli-call-args-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("filter.json");
    std::fs::write(&file, r#"{"text": "Pure Filtered Sine"}"#).unwrap();
    let ended = run(unused_port(), &["call", "list_presets", &format!("@{}", file.display())], Duration::from_secs(30));
    assert!(ended.status.success(), "exit {:?}; stderr: {}", ended.status, ended.stderr);
    let listed = ended.json();
    assert!(listed.to_string().contains("Pure Filtered Sine"), "the file's arguments reached list_presets: {listed}");
    let everything = run(unused_port(), &["call", "list_presets"], Duration::from_secs(30)).json();
    assert_ne!(listed, everything, "and filtered its list");

    let mut child = Owned(
        Command::new(env!("CARGO_BIN_EXE_ps3300"))
            .args(["--no-midi", "--port", &unused_port().to_string(), "--presets-dir"])
            .arg(presets())
            .args(["call", "list_presets", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    {
        use std::io::Write as _;
        let mut stdin = child.0.stdin.take().unwrap();
        stdin.write_all(br#"{"text": "Pure Filtered Sine"}"#).unwrap();
    }
    let mut out = String::new();
    child.0.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    let status = child.0.wait().unwrap();
    assert!(status.success(), "{status:?}");
    let listed: Value = serde_json::from_str(&out).unwrap();
    assert!(listed.to_string().contains("Pure Filtered Sine"), "stdin's arguments reached list_presets: {listed}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// scripts/bundle_macos.sh makes an app bundle from the binary, with no network and in seconds:
/// its Info.plist is valid, and the app's launcher runs the binary with its output in the log
/// under the data folder of the `HOME` it is given, since an app opened from Finder has no
/// terminal. Seen failing with the launcher's log redirect taken out (no log file).
#[test]
#[cfg(target_os = "macos")]
fn the_bundle_script_makes_an_app_that_logs_to_the_data_folder() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!("ps3300-bundle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Unsigned, so a test never asks this Mac's keychain for a key.
    let made = Command::new("bash").arg(root.join("scripts/bundle_macos.sh")).arg(env!("CARGO_BIN_EXE_ps3300")).arg(&dir).env("PS3300_SIGN_AS", "").output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let app = dir.join("PS-3300.app");
    let plist = app.join("Contents/Info.plist");
    let lint = Command::new("plutil").arg("-lint").arg(&plist).output().unwrap();
    assert!(lint.status.success(), "{}", String::from_utf8_lossy(&lint.stdout));
    let read = |key: &str| {
        let out = Command::new("plutil").args(["-extract", key, "raw", "-o", "-"]).arg(&plist).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let launcher = app.join("Contents/MacOS").join(read("CFBundleExecutable"));
    assert!(app.join("Contents/MacOS/ps3300").is_file(), "the binary is in the bundle");
    assert_eq!(read("CFBundlePackageType"), "APPL");
    assert!(!read("CFBundleIdentifier").is_empty());
    assert_eq!(read("PS3300SourceVersion"), ps3300_mcp::BUILD_VERSION);
    assert_eq!(read("CFBundleShortVersionString"), env!("CARGO_PKG_VERSION"));
    if let Some(source) = ps3300_mcp::BUILD_VERSION.split_once("+g").map(|(_, s)| s) {
        let revision = source.split('.').next().unwrap();
        assert_eq!(read("PS3300Commit"), revision);
        assert_eq!(read("PS3300Dirty"), source.contains(".dirty.").to_string());
    }

    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let ran = Command::new(&launcher).arg("--version").env("HOME", &home).output().unwrap();
    assert!(ran.status.success(), "{ran:?}");
    let log = std::fs::read_to_string(home.join("Library/Application Support/ps3300/logs/ps3300.log")).unwrap_or_default();
    assert!(log.contains(&format!("ps3300 {}", env!("CARGO_PKG_VERSION"))), "the launcher's output is in the log: {log:?}");
    let data = ps3300_core::paths::app_data_dir().expect("HOME is set for the tests");
    let real_home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
    assert_eq!(data, real_home.join("Library/Application Support/ps3300"), "the launcher's folder is the app's own data folder");
    let _ = std::fs::remove_dir_all(&dir);
}
