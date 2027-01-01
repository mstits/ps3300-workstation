//! The settings file the program reads at launch reaches the server `--mcp-stdio` starts for itself
//! when no window answers: get_settings answers from it, the presets folder it names is the one the
//! tools use, and the disk budget and save folders in effect are the saved ones unless their
//! variables are set. Spawns the real binary as `--mcp-stdio --no-midi` on a free port (never
//! 3300), with a home folder of the test's own holding the file, so the user's settings are never
//! read and no MIDI port or audio device opens.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

fn unused_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// The child, killed if still running and waited for when the test ends by any way, a failed
/// assertion or a missing answer included. A `Child` dropped on its own keeps running.
struct Owned(Child);

impl Drop for Owned {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

/// A home folder named by the caller's `tag` and this process, removed when dropped.
struct Home(PathBuf);

impl Home {
    fn new(tag: &str) -> Self {
        let home = ps3300_core::test_dir::fresh(&format!("settings-launch-{tag}"));
        std::fs::create_dir_all(&home).unwrap();
        Self(home)
    }

    /// The program's data folder under this home, as `ps3300_core::paths::app_data_dir` builds it.
    fn data(&self) -> PathBuf {
        if cfg!(target_os = "macos") { self.0.join("Library").join("Application Support").join("ps3300") } else { self.0.join(".local").join("share").join("ps3300") }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// get_settings's answer from a `--mcp-stdio` child whose home is `home`, with `budget` as
/// PS3300_DISK_BUDGET_MB when given, and the child's stderr.
fn get_settings(home: &Home, budget: Option<&str>) -> (Value, Vec<String>) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ps3300"));
    cmd.args(["--mcp-stdio", "--no-midi", "--port", &unused_port().to_string()])
        .env("HOME", &home.0)
        .env_remove("XDG_DATA_HOME")
        .env_remove("PS3300_TOOLS")
        .env_remove("PS3300_SAVE_DIRS")
        .env_remove("PS3300_DISK_BUDGET_MB");
    if let Some(b) = budget {
        cmd.env("PS3300_DISK_BUDGET_MB", b);
    }
    let mut owned = Owned(cmd.env("RUST_LOG", "info").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn ps3300"));
    let child = &mut owned.0;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let stderr = child.stderr.take().unwrap();
    let log = std::thread::spawn(move || BufReader::new(stderr).lines().map_while(Result::ok).collect::<Vec<_>>());
    let mut stdin = child.stdin.take().unwrap();
    let mut send = |v: Value| {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    };
    let wait_for = |id: i64| -> Value {
        loop {
            let line = rx.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("no response for id {id}"));
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
            if v["id"] == json!(id) {
                return v;
            }
        }
    };
    send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"settings-launch-test","version":"0"}}}));
    wait_for(1);
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_settings","arguments":{}}}));
    let reply = wait_for(2);
    drop(stdin);
    let status = child.wait().expect("the child exits when stdin closes");
    let log = log.join().unwrap();
    assert!(status.success(), "exit {status:?}; stderr: {log:?}");
    assert_eq!(reply["result"]["isError"], json!(false), "get_settings refused: {reply}\nstderr: {log:#?}");
    let text = reply["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{reply}"));
    (serde_json::from_str(text).unwrap_or_else(|e| panic!("get_settings answer is not JSON ({e}): {text}")), log)
}

/// Seen failing with `settings_tools::install` taken out of `main`: get_settings refused, as the
/// bridge's own engine had no settings home.
#[test]
fn the_stdio_bridge_s_own_server_answers_from_the_settings_file() {
    let home = Home::new("file");
    let presets = home.0.join("my-presets");
    let keep = home.0.join("keep");
    std::fs::create_dir_all(&presets).unwrap();
    std::fs::create_dir_all(home.data()).unwrap();
    let file = json!({
        "global_channel": 5,
        "disk_budget_mb": 512,
        "save_dirs": [keep],
        "presets_dir": presets,
    });
    std::fs::write(home.data().join("settings.json"), serde_json::to_string_pretty(&file).unwrap()).unwrap();

    let (answer, log) = get_settings(&home, None);
    assert_eq!(answer["saved"]["global_channel"], json!(5), "{answer:#}");
    assert_eq!(answer["running"]["global_channel"], json!(5), "{answer:#}");
    assert_eq!(answer["running"]["disk_budget_mb"], json!(512), "the saved budget is the one in effect: {answer:#}");
    assert_eq!(answer["running"]["save_dirs"], json!([keep]), "the saved folders are the ones in effect: {answer:#}");
    assert_eq!(answer["presets_folder"], json!(presets.display().to_string()), "{answer:#}");
    let path = answer["file"].as_str().unwrap_or_default();
    assert!(path.starts_with(home.0.to_str().unwrap()), "the file under the test's home, not the user's: {path}");
    assert!(!log.iter().any(|l| l.contains("ignored")), "every key was read: {log:#?}");

    let (answer, _) = get_settings(&home, Some("256"));
    assert_eq!(answer["running"]["disk_budget_mb"], json!(256), "the variable wins: {answer:#}");
    assert_eq!(answer["saved"]["disk_budget_mb"], json!(512), "and the file keeps its own: {answer:#}");
    let budget = answer["fields"].as_array().and_then(|f| f.iter().find(|f| f["key"] == "disk_budget_mb")).cloned().unwrap_or_default();
    assert_eq!(budget["set_by_launch_flag"], json!(true), "{budget}");
}
