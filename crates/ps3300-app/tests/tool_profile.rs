//! The tool profile `main` reads (`--tools`, else PS3300_TOOLS, else the saved setting)
//! reaches the server it starts. Spawns the real binary as `--mcp-stdio --no-midi` on a free port (never 3300), so
//! nothing answers there and the bridge lists its own tools, then reads tools/list and the
//! startup log line. The unit test `the_tools_profile_reaches_the_server_of_every_serving_mode`
//! (main.rs) covers `--headless` and the window, which take the same resolved `Cli`.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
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

/// A home folder of the caller's own, named by `tag` and this process, removed when dropped, so
/// the child reads a settings file the test wrote (or none) and never the user's.
struct Home(PathBuf);

impl Home {
    fn new(tag: &str, saved: Option<&str>) -> Self {
        let home = ps3300_core::test_dir::fresh(&format!("tool-profile-{tag}"));
        let data = if cfg!(target_os = "macos") { home.join("Library").join("Application Support").join("ps3300") } else { home.join(".local").join("share").join("ps3300") };
        std::fs::create_dir_all(&data).unwrap();
        if let Some(text) = saved {
            std::fs::write(data.join("settings.json"), text).unwrap();
        }
        Self(home)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The tool names `--mcp-stdio` lists with `flag` (`--tools <flag>`), `env` (PS3300_TOOLS) and
/// `saved` (the settings file's text, none when `None`), and its stderr.
fn listed(flag: Option<&str>, env: Option<&str>, saved: Option<&str>) -> (Vec<String>, Vec<String>) {
    let presets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
    let home = Home::new(&format!("{}-{}-{}", flag.unwrap_or("none"), env.unwrap_or("none"), saved.map_or(0, str::len)), saved);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ps3300"));
    cmd.args(["--mcp-stdio", "--no-midi", "--port", &unused_port().to_string(), "--presets-dir"]).arg(&presets);
    if let Some(f) = flag {
        cmd.args(["--tools", f]);
    }
    cmd.env("HOME", &home.0).env_remove("XDG_DATA_HOME").env_remove("PS3300_TOOLS");
    if let Some(e) = env {
        cmd.env("PS3300_TOOLS", e);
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
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"tool-profile-test","version":"0"}}}));
    wait_for(1);
    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}));
    let tools = wait_for(2);
    let names = tools["result"]["tools"].as_array().unwrap_or_else(|| panic!("{tools}")).iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
    drop(stdin);
    let status = child.wait().expect("the child exits when stdin closes");
    let log = log.join().unwrap();
    assert!(status.success(), "exit {status:?}; stderr: {log:?}");
    (names, log)
}

/// `--tools core`, PS3300_TOOLS=core and a saved core profile each list the fifteen core tools,
/// the flag wins over the variable and both over the saved setting, and none lists every tool
/// by default; the startup line names the profile and where it came from. Each child has a home
/// folder of its own, so the user's saved profile never reaches it. Seen failing with `main`'s
/// `ToolProfile::resolve` line taken out (every tool listed under --tools core), with
/// `stdio_options`'s `opts.profile = cli.profile` taken out (every tool again), and, for the
/// saved case, with the saved setting's branch taken out of `resolve_profile` (every tool). Both
/// counts come from the server's own list, so a tool added or removed needs no edit here.
#[test]
fn the_profile_main_reads_is_the_one_the_stdio_bridge_lists() {
    let mut core: Vec<String> = ps3300_mcp::server::CORE_TOOLS.iter().map(|t| t.to_string()).collect();
    core.sort();
    let all = ps3300_mcp::Ps3300McpServer::tool_definitions().len();
    let saved_core = Some("{\"tool_profile\": \"core\"}\n");
    for (flag, env, saved, from) in [
        (Some("core"), None, None, "--tools"),
        (None, Some("core"), None, "PS3300_TOOLS"),
        (Some("core"), Some("all"), None, "--tools"),
        (None, None, saved_core, "the saved settings"),
    ] {
        let (mut names, log) = listed(flag, env, saved);
        names.sort();
        assert_eq!(names, core, "--tools {flag:?} with PS3300_TOOLS {env:?} and saved {saved:?}");
        let said = format!("tool profile: core from {from}, {} of {all} tools listed", core.len());
        assert!(log.iter().any(|l| l.contains(&said)), "no line {said:?} in {log:#?}");
    }
    for (flag, env, saved) in [(None, None, None), (Some("all"), Some("core"), None), (None, Some("all"), saved_core), (Some("all"), None, saved_core)] {
        let (names, log) = listed(flag, env, saved);
        assert_eq!(names.len(), all, "--tools {flag:?} with PS3300_TOOLS {env:?} and saved {saved:?}");
        assert!(log.iter().any(|l| l.contains("tool profile: all from")), "{log:#?}");
    }
}
