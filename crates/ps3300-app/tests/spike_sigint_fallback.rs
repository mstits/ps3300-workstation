//! A spike whose own SIGINT listener is missing still ends on SIGINT the way every mode does:
//! its MIDI workers release the synth (`Engine::stop_all`), and the process exits with 130.
//!
//! `run_spike` leaves SIGINT out of its exit thread, because the spike owns it (`spike::CtrlC`).
//! `CtrlC::install` only logs when it cannot listen; a SIGINT then took the default action and
//! ended the process with the synth's notes held. `main`'s `spike_sigint_fallback` listens too and
//! acts when the spike's listener has counted nothing.
//!
//! None of `CtrlC::install`'s ways to fail can be caused from outside the process, so the hidden
//! `signal-drill` spike (no MIDI, no audio) runs without the spike's listener when
//! `PS3300_SIGNAL_DRILL_NO_SPIKE_LISTENER` is set. The signal comes from outside, by `kill`.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// A running drill with its stderr read line by line. Dropping it kills a child still running and
/// waits for it, so a failed assertion leaves no process behind.
struct Drill {
    child: Child,
    stderr: Receiver<String>,
    log: Vec<String>,
}

impl Drill {
    fn start() -> Drill {
        let port = unused_port();
        let mut child = Command::new(env!("CARGO_BIN_EXE_ps3300"))
            .args(["--spike", "signal-drill", "--no-midi", "--port", &port.to_string()])
            .env("PS3300_SIGNAL_DRILL_NO_SPIKE_LISTENER", "1")
            .env_remove("PS3300_SIGNAL_DRILL_WAIT_MS")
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
        let deadline = Instant::now() + Duration::from_secs(20);
        while !d.log.iter().any(|l| l.contains("signal drill: running")) {
            assert!(Instant::now() < deadline && matches!(d.child.try_wait(), Ok(None)), "the drill never started: {:?}", d.log);
            if let Ok(line) = d.stderr.recv_timeout(Duration::from_millis(20)) {
                d.log.push(line);
            }
        }
        d
    }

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

/// With no listener of the spike's own, SIGINT mid-spike stops its MIDI worker and the process
/// exits with 130, about one grace (1 s) after the signal. Seen failing with the fallback not
/// started (`spike_sigint_fallback` not called in `run_spike`): the SIGINT ended the process by
/// its default action, with no exit code and no line from `exit_for_signal`.
#[test]
fn a_spike_with_no_sigint_listener_of_its_own_still_stops_its_workers_on_sigint() {
    let mut d = Drill::start();
    let _ = Command::new("kill").arg("-INT").arg(d.child.id().to_string()).status();
    let (status, log) = d.exit(Duration::from_secs(15));
    assert_eq!(status.code(), Some(130), "an exit of its own, not the signal's: {status:?}\n{log}");
    assert!(log.contains("the spike's own listener did not count it"), "{log}");
    assert!(log.contains("SIGINT: 1 of 1 MIDI workers released the synth and ended"), "{log}");
}
