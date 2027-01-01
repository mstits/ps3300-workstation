//! SIGINT to a running `--spike` is the spike's own: it stops at its next pause and puts the edit
//! buffer back before the process exits, even when a second SIGINT comes in the middle of that
//! restore, or the first one comes while the restore already runs. SIGTERM still ends the process
//! at once through `exit_for_signal`.
//!
//! `main`'s signal thread must therefore not listen for SIGINT while a spike runs. tokio hands one
//! SIGINT to every listener in the process (tokio 1.54.1, `Registry::broadcast`), so a listener
//! there would run `Engine::stop_all` and exit with 130 while the spike still waits for its next
//! pause to start the restore.
//!
//! A spike needs the synth, and these tests run with `--no-midi`, so they run the hidden
//! `signal-drill` spike: no MIDI, no audio, and the same ending as every spike that holds R1
//! (`Session::end`), with a restore that stands in for the real one by logging each of its settle
//! pauses. The signals come from outside the process, by `kill`.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const RUNNING: &str = "signal drill: running";
const FIRST_SIGINT: &str = "SIGINT: the spike stops at its next pause";
const RESTORE_STARTED: &str = "signal drill: restore step 1 of 5";
const SECOND_SIGINT: &str = "SIGINT again";
const RESTORE_DONE: &str = "signal drill: restore done";
const EXITING: &str = "SIGINT: the spike has ended";

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A running `ps3300 --spike signal-drill` with its stderr read line by line. It owns the child:
/// dropping it kills a child still running and waits for it, so a failed assertion leaves no
/// process behind.
struct Drill {
    child: Child,
    stderr: Receiver<String>,
    log: Vec<String>,
}

impl Drill {
    /// The drill with its body waiting up to 30 s for a SIGINT.
    fn start() -> Drill {
        Drill::start_waiting(None)
    }

    /// The drill with its body waiting `wait_ms` for a SIGINT (`PS3300_SIGNAL_DRILL_WAIT_MS`;
    /// 0 ends the body at once, so the restore starts), or 30 s for `None`.
    fn start_waiting(wait_ms: Option<u64>) -> Drill {
        let port = unused_port();
        let mut command = Command::new(env!("CARGO_BIN_EXE_ps3300"));
        command.args(["--spike", "signal-drill", "--no-midi", "--port", &port.to_string()]);
        match wait_ms {
            Some(ms) => command.env("PS3300_SIGNAL_DRILL_WAIT_MS", ms.to_string()),
            None => command.env_remove("PS3300_SIGNAL_DRILL_WAIT_MS"),
        };
        let mut child = command
            .env("RUST_LOG", "info")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ps3300");
        let (tx, stderr) = mpsc::channel();
        let pipe = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut d = Drill { child, stderr, log: Vec::new() };
        assert!(d.wait_for(RUNNING, Duration::from_secs(20)), "the drill never started: {:?}", d.log);
        d
    }

    fn drain(&mut self) {
        while let Ok(line) = self.stderr.try_recv() {
            self.log.push(line);
        }
    }

    fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Wait until a log line contains `text`; false when the process exits first or the time
    /// runs out.
    fn wait_for(&mut self, text: &str, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            self.drain();
            if self.log.iter().any(|l| l.contains(text)) {
                return true;
            }
            if !self.running() || Instant::now() >= deadline {
                self.drain();
                return self.log.iter().any(|l| l.contains(text));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Send `name` by `kill`, from outside the process. A process that has already exited is
    /// left alone: the assertions on its log say why it went.
    fn signal(&mut self, name: &str) {
        if self.running() {
            let _ = Command::new("kill").arg(format!("-{name}")).arg(self.child.id().to_string()).status();
        }
    }

    /// Wait for the exit, then read the rest of the log (stderr closes with the process).
    fn exit(&mut self, within: Duration) -> (ExitStatus, String) {
        let deadline = Instant::now() + within;
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < deadline, "still running {within:?} after the signal; log: {:?}", self.log);
            std::thread::sleep(Duration::from_millis(20));
        };
        while let Ok(line) = self.stderr.recv_timeout(Duration::from_secs(2)) {
            self.log.push(line);
        }
        (status, self.log.join("\n"))
    }
}

impl Drop for Drill {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// The position of the first line containing `text`, with the whole log in the panic message.
fn line_of(log: &str, text: &str) -> usize {
    log.lines().position(|l| l.contains(text)).unwrap_or_else(|| panic!("no line with {text:?}:\n{log}"))
}

/// SIGINT mid-run stops the spike, which then runs its whole restore, a second SIGINT in the
/// middle of the restore included, and only then exits with 130. Seen failing with `run_spike`
/// listening for SIGINT in its exit thread again (`exit_on(ExitOn::EveryStop)`): the exit thread
/// logged "SIGINT: 1 of 1 MIDI workers released the synth and ended; exiting" during restore step
/// 1, and the process exited 130 without "restore done". And with `Session::end` clearing the
/// run's flag and leaving it to the restore (`self.abort.swap(false, ..)` in place of the
/// `std::mem::replace`), since every SIGINT sets that flag: the second SIGINT stopped the restore
/// ("putting the edit buffer back (R1): stopped by Ctrl-C").
#[test]
fn sigint_mid_spike_puts_the_edit_buffer_back_before_the_process_exits() {
    let mut d = Drill::start();
    d.signal("INT");
    if d.wait_for(RESTORE_STARTED, Duration::from_secs(10)) {
        d.signal("INT");
    }
    let (status, log) = d.exit(Duration::from_secs(15));
    assert!(log.contains(RESTORE_DONE), "the spike's restore did not finish before the process exited ({status:?}):\n{log}");
    assert_eq!(status.code(), Some(130), "{log}");
    let order = [FIRST_SIGINT, RESTORE_STARTED, SECOND_SIGINT, RESTORE_DONE, EXITING].map(|t| (t, line_of(&log, t)));
    assert!(order.windows(2).all(|w| w[0].1 < w[1].1), "out of order: {order:?}\n{log}");
}

/// The first SIGINT can come while the restore already runs: here the drill's body ends at once
/// (wait 0 ms), as a spike's body ends on its own, and the signal comes at the restore's first
/// step. It stops nothing: every restore step runs, and the process exits with 130 after the
/// restore. Seen failing with `Session::end` clearing the run's flag and leaving it to the
/// restore (`self.abort.swap(false, ..)` in place of the `std::mem::replace`): "putting the edit
/// buffer back (R1): stopped by Ctrl-C" 3 ms after the SIGINT, no "restore done", exit 130. And
/// with `run_spike`'s exit thread listening for SIGINT again: it exited 130 during restore step 1.
#[test]
fn a_first_sigint_during_the_restore_does_not_cut_it_short() {
    let mut d = Drill::start_waiting(Some(0));
    assert!(d.wait_for(RESTORE_STARTED, Duration::from_secs(10)), "the restore never started: {:?}", d.log);
    d.signal("INT");
    let (status, log) = d.exit(Duration::from_secs(15));
    assert!(!log.contains("stopped by Ctrl-C"), "the SIGINT stopped the restore ({status:?}):\n{log}");
    assert!(log.contains(RESTORE_DONE), "the spike's restore did not finish before the process exited ({status:?}):\n{log}");
    assert_eq!(status.code(), Some(130), "{log}");
    let order = [RESTORE_STARTED, FIRST_SIGINT, RESTORE_DONE, EXITING].map(|t| (t, line_of(&log, t)));
    assert!(order.windows(2).all(|w| w[0].1 < w[1].1), "out of order: {order:?}\n{log}");
}

/// SIGTERM to a running spike still ends the process at once, as in every mode: its engine's
/// worker releases the synth and the process exits with 143, no restore run. Seen failing with
/// `run_spike`'s exit thread left out: the signal ended the process (no exit code, against 143).
#[test]
fn sigterm_mid_spike_still_exits_at_once() {
    let mut d = Drill::start();
    d.signal("TERM");
    let (status, log) = d.exit(Duration::from_secs(10));
    assert_eq!(status.code(), Some(143), "an exit of its own, not the signal's: {status:?}\n{log}");
    line_of(&log, "SIGTERM: 1 of 1 MIDI workers released the synth and ended");
    assert!(!log.contains(RESTORE_STARTED), "SIGTERM runs no restore:\n{log}");
}
