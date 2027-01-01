//! SIGTERM and SIGHUP end `ps3300` the way closing it does: every engine sends its PANIC and its
//! MIDI worker releases the synth before the process exits; closing stdin does the same for the
//! stdio bridge's engine. Runs the real binary with `--no-midi` (and `--no-audio-hub` for
//! `--headless`), so no MIDI port or audio device opens; with no port the release has nowhere to
//! go, and the log line the worker writes on its way out is the evidence.
//!
//! `Engine::stop_all` reaches every engine in its process, so it is tested here, one process per
//! case, and not in a test binary whose other tests' engines it would stop.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The worker's own line once its release on the way out is done.
const WORKER_RELEASED: &str = "MIDI worker ended: shut down; on the way out it released everything it held";

/// `Engine::shutdown`'s line once its wait for the worker is over: it comes after the worker's own
/// line only when the shutdown waited for the release.
const SHUTDOWN_DONE: &str = "engine shut down: its MIDI worker ended";

/// The start of the worker's own line, whatever ended it.
const WORKER_ENDED: &str = "MIDI worker ended:";

/// The position of the first line containing `text`, with the whole log in the panic message.
fn line_of(log: &str, text: &str) -> usize {
    log.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("no line with {text:?}:\n{log}"))
}

/// The worker's line came before the shutdown's, so the shutdown waited for the release; then
/// that the worker ended by the shutdown and released everything.
fn assert_released_inside_the_shutdown(log: &str) {
    let ended = line_of(log, WORKER_ENDED);
    assert!(ended < line_of(log, SHUTDOWN_DONE), "the shutdown returned before the worker's release:\n{log}");
    assert!(log.lines().nth(ended).is_some_and(|l| l.contains(WORKER_RELEASED)), "ended by the shutdown, with its release:\n{log}");
}

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn presets() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../presets")
}

/// A running `ps3300` with its stdout and stderr read line by line on threads of their own. It
/// owns the child: dropping it kills a child still running and waits for it (see `Drop`).
struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Receiver<String>,
    stderr: Receiver<String>,
    log: Vec<String>,
    /// The `--port` it was given; 0 when the test did not choose one.
    port: u16,
    /// The child's home folder, its own and empty at the start, so it reads no saved settings of
    /// the user's; removed once the child has ended.
    home: PathBuf,
}

/// A fresh home folder for one child: this process's id and a count, so children of tests running
/// side by side never share one.
fn child_home() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let home = std::env::temp_dir().join(format!("ps3300-signals-home-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    home
}

fn lines_of(r: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(r).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn spawn(args: &[&str]) -> Running {
    let home = child_home();
    let mut child = Command::new(env!("CARGO_BIN_EXE_ps3300"))
        .args(args)
        .arg("--presets-dir")
        .arg(presets())
        .env("HOME", &home)
        .env_remove("XDG_DATA_HOME")
        .env("RUST_LOG", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ps3300");
    let stdout = lines_of(child.stdout.take().unwrap());
    let stderr = lines_of(child.stderr.take().unwrap());
    Running { stdin: child.stdin.take(), child, stdout, stderr, log: Vec::new(), port: 0, home }
}

impl Running {
    fn send(&mut self, v: Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    }

    /// The JSON-RPC answer with this id.
    fn answer(&mut self, id: i64) -> Value {
        loop {
            let line = self.stdout.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("no answer for id {id}; log: {:?}", self.drain_log()));
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
            if v["id"] == json!(id) {
                return v;
            }
        }
    }

    fn drain_log(&mut self) -> &[String] {
        while let Ok(line) = self.stderr.try_recv() {
            self.log.push(line);
        }
        &self.log
    }

    /// Wait until a log line contains `text`.
    fn wait_for_log(&mut self, text: &str, within: Duration) {
        let deadline = Instant::now() + within;
        while !self.drain_log().iter().any(|l| l.contains(text)) {
            assert!(Instant::now() < deadline, "no log line with {text:?}: {:?}", self.log);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn signal(&self, name: &str) {
        let sent = Command::new("kill").arg(format!("-{name}")).arg(self.child.id().to_string()).status().expect("run kill");
        assert!(sent.success(), "kill -{name} failed");
    }

    /// Wait for the exit, then read the rest of the log (stderr closes with the process).
    fn exit(&mut self, within: Duration) -> (ExitStatus, String) {
        let deadline = Instant::now() + within;
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("still running {within:?} after the stop; log: {:?}", self.drain_log());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        while let Ok(line) = self.stderr.recv_timeout(Duration::from_secs(2)) {
            self.log.push(line);
        }
        (status, self.log.join("\n"))
    }
}

/// Every way out of a test passes here: the normal end, and a failed assertion or a missing answer
/// unwinding. A `Child` dropped on its own keeps running, and a `--headless` child never reads
/// stdin, so without this a failed test left its server listening after the test run ended.
/// A child that has already exited is only reaped.
impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// `--mcp-stdio` with its headless engine started by a tool call, so an engine runs when the
/// stop comes.
fn stdio_with_an_engine() -> Running {
    let port = unused_port();
    let mut r = spawn(&["--mcp-stdio", "--no-midi", "--port", &port.to_string()]);
    r.port = port;
    r.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"signals-test","version":"0"}}}));
    assert_eq!(r.answer(1)["result"]["serverInfo"]["name"], "ps3300-workstation");
    r.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    r.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
        "name":"apply_semantic_patch","arguments":{"patch_name":"Signal test","patch":{"all_panels":{"cutoff":0.6}}}}}));
    let call = r.answer(2);
    assert_eq!(call["result"]["isError"], json!(false), "{call}");
    r.wait_for_log("starting headless engine", Duration::from_secs(5));
    r
}

/// SIGTERM and SIGHUP to `--mcp-stdio` end its session, stdin still open: the bridge shuts its
/// headless engine down, which waits for the worker's release, then the process exits with 128
/// plus the signal's number. Ending the session is what closes a recording (a test of the bridge's
/// own shows that; one here would need an audio input). Seen failing without the handlers: the
/// signal ended the process (no exit code, no release in the log); and with the signal exiting at
/// once through `Engine::stop_all`: no line of the session's end.
#[test]
fn a_signal_releases_the_stdio_engine_before_the_process_exits() {
    for (name, code) in [("TERM", 143), ("HUP", 129)] {
        let mut r = stdio_with_an_engine();
        r.signal(name);
        let (status, log) = r.exit(Duration::from_secs(10));
        assert_eq!(status.code(), Some(code), "SIG{name}: an exit of its own, not the signal's: {status:?}\n{log}");
        let told = line_of(&log, &format!("SIG{name}: PANIC, then ending the stdio session"));
        let ended = line_of(&log, SHUTDOWN_DONE);
        assert!(told < ended && ended < line_of(&log, &format!("SIG{name}: no MIDI worker is running; exiting")), "SIG{name}:\n{log}");
        assert_released_inside_the_shutdown(&log);
    }
}

/// The agent client closing stdin ends the session; the bridge's shutdown of its headless engine
/// waits for the worker's release, so the release is out before the shutdown returns and so
/// before the process exits. The log shows the order: the worker's own line, then the shutdown's.
/// Seen failing with the shutdown's wait switched off: the shutdown's line came first and the
/// worker ended because the engine was dropped, not shut down.
#[test]
fn closing_stdin_releases_the_stdio_engine_before_the_process_exits() {
    let mut r = stdio_with_an_engine();
    drop(r.stdin.take());
    let (status, log) = r.exit(Duration::from_secs(10));
    assert!(status.success(), "{status:?}\n{log}");
    assert!(line_of(&log, "stdio session ended") < line_of(&log, WORKER_ENDED), "{log}");
    assert_released_inside_the_shutdown(&log);
}

/// The bridge hands the synth to a GUI that starts while its headless engine runs: the next call
/// finds the GUI on the port, the bridge shuts its engine down (`StdioBridge::stop_local`) and
/// forwards the call. The headless worker's release is out before the shutdown returns, so before
/// the call reaches the GUI, and the bridge runs on. A `--headless` process stands in for the GUI
/// (it serves the same `/health` and `/mcp`). Seen failing with the shutdown's wait switched off:
/// the shutdown's line came before the worker's, which then said the engine was dropped.
#[test]
fn a_handover_to_the_gui_releases_the_headless_engine_before_the_call_goes_on() {
    let mut r = stdio_with_an_engine();
    let port = r.port;
    let mut gui = spawn(&["--headless", "--no-midi", "--no-audio-hub", "--port", &port.to_string()]);
    gui.wait_for_log("headless MCP server on", Duration::from_secs(20));
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "the stand-in GUI never answered");
        std::thread::sleep(Duration::from_millis(20));
    }
    r.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"apply_semantic_patch","arguments":{"patch_name":"After the handover","patch":{"all_panels":{"cutoff":0.4}}}}}));
    let call = r.answer(3);
    assert_eq!(call["result"]["isError"], json!(false), "{call}");
    r.wait_for_log(SHUTDOWN_DONE, Duration::from_secs(5));
    assert!(r.child.try_wait().unwrap().is_none(), "the bridge runs on after the handover");
    let log = r.drain_log().join("\n");
    assert!(line_of(&log, "forwarding tool calls to the running PS-3300 GUI") < line_of(&log, WORKER_ENDED), "{log}");
    assert_released_inside_the_shutdown(&log);

    drop(r.stdin.take());
    let (status, _) = r.exit(Duration::from_secs(10));
    assert!(status.success());
    gui.signal("TERM");
    let (status, log) = gui.exit(Duration::from_secs(10));
    assert!(status.success(), "{status:?}\n{log}");
}

/// SIGTERM to `--headless` sends the PANIC, stops the HTTP server and shuts the engine down, its
/// worker releasing the synth, then returns. Seen failing with ctrl-c as the only handler: the
/// signal ended the process.
#[test]
fn sigterm_stops_headless_after_its_worker_released_the_synth() {
    let port = unused_port();
    let mut r = spawn(&["--headless", "--no-midi", "--no-audio-hub", "--port", &port.to_string()]);
    r.wait_for_log("headless MCP server on", Duration::from_secs(20));
    // The server answering means the main task has gone on past the spawn to its signal wait.
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "the HTTP server never answered");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(100));
    r.signal("TERM");
    let (status, log) = r.exit(Duration::from_secs(10));
    assert!(status.success(), "an exit of its own, not the signal's: {status:?}\n{log}");
    assert!(line_of(&log, "SIGTERM: PANIC, then shutting down") < line_of(&log, WORKER_ENDED), "{log}");
    assert_released_inside_the_shutdown(&log);
}
