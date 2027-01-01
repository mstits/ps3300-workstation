//! `--headless` runs the startup sweep of old takes, search logs and slot backups before it serves,
//! as `--mcp-stdio` and the window do. The unit test in `main.rs` gives each start a
//! sweep of its own; this runs the built binary, so it sees what `run_headless` itself passes.
//!
//! The process gets a home folder of the test's own, with one old take in it, so the sweep reads
//! that folder and never the user's; `PS3300_SWEEP` is removed, so it removes nothing. MIDI and the
//! audio hub are off, and the server takes a port nothing listens on, never 3300.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Kills the child on every way out of the test, a failed assertion included, and waits for it.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The folder the sweep reads under `home`, as `ps3300_core::paths::data_dir` builds it.
fn app_data(home: &std::path::Path) -> PathBuf {
    if cfg!(target_os = "macos") { home.join("Library").join("Application Support").join("ps3300") } else { home.join(".local").join("share").join("ps3300") }
}

/// Seen failing with `run_headless` not sweeping (`start_headless`'s `sweep.run()` left out): no
/// "disk budget:" line within the wait, while the server said it serves.
#[test]
fn headless_sweeps_the_data_folder_at_its_start() {
    let home = std::env::temp_dir().join(format!("ps3300-startup-sweep-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let recordings = app_data(&home).join("recordings");
    std::fs::create_dir_all(&recordings).unwrap();
    std::fs::write(recordings.join("old.wav"), [0u8; 64]).unwrap();
    let presets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../presets");

    let mut child = Command::new(env!("CARGO_BIN_EXE_ps3300"))
        .args(["--headless", "--no-midi", "--no-audio-hub", "--port", &unused_port().to_string()])
        .arg("--presets-dir")
        .arg(&presets)
        .env("HOME", &home)
        .env_remove("XDG_DATA_HOME")
        .env_remove("PS3300_SWEEP")
        .env_remove("PS3300_DISK_BUDGET_MB")
        .env("RUST_LOG", "info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ps3300");
    let pipe = child.stderr.take().unwrap();
    let running = Running(child);
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let mut log = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    let swept = loop {
        if let Some(l) = log.iter().find(|l: &&String| l.contains("disk budget:")) {
            break Some(l.clone());
        }
        if Instant::now() >= deadline {
            break None;
        }
        if let Ok(line) = lines.recv_timeout(Duration::from_millis(50)) {
            log.push(line);
        }
    };
    drop(running);
    let _ = std::fs::remove_dir_all(&home);
    let swept = swept.unwrap_or_else(|| panic!("no sweep within the wait:\n{}", log.join("\n")));
    assert!(swept.contains(&recordings.display().to_string()) && swept.contains("1 files"), "the sweep read the test's own folder: {swept}");
}
