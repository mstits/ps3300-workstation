//! The eval harness under `scripts/eval`, run as the overnight run starts it but with no synth:
//! a dry run through the real app on `--no-midi`, and the three metrics against a scripted
//! stand-in server whose answers are fixed, so every count is known before the run.
//!
//! These tests need `python3` on PATH: the harness is a Python script with no packages beyond
//! the standard library.
//!
//! Every process a test starts goes through `Harness`: the harness runs in a process group of
//! its own, and dropping the guard (a passing end, a failing assertion, a panic) sends that group
//! SIGTERM, which the harness turns into stopping every group it started (the agent with its tap,
//! and each app or stand-in server), then SIGKILL after 10 s, and waits. Nothing here listens on
//! or connects to the workstation's port: a dry run gives each app it starts a free port, and
//! the harness refuses `--port` with `--dry-run`.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ps3300_core::semantic::{PartialSemanticPatch, SemanticPatch};
use serde_json::{Value, json};

const EVAL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/eval");
const RUN_LIMIT: Duration = Duration::from_secs(240);

/// A folder of the test's own under the target directory. No other call gets it, in this run of the
/// suite or in one beside it. It goes with the test, and stays to be read when that fails.
struct TestDir(PathBuf);

fn test_dir(tag: &str) -> TestDir {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let name = format!("{tag}-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("eval-harness").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    TestDir(d)
}

impl std::ops::Deref for TestDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// Seen failing with the folder named by its tag alone: the second call cleared the first one's.
#[test]
fn two_folders_of_one_tag_differ() {
    let first = test_dir("same");
    std::fs::write(first.join("kept"), "x").unwrap();
    let second = test_dir("same");
    assert!(first.join("kept").exists(), "the second call cleared the first one's folder");
    assert_ne!(first.0, second.0);
}

/// The harness process, stopped with its process group on drop.
struct Harness {
    child: Child,
}

impl Harness {
    /// The harness with `args`, run in `cwd`, its stderr kept in `dir`.
    fn start(args: &[&str], dir: &Path, cwd: &Path) -> Self {
        let stderr = std::fs::File::create(dir.join("harness.stderr")).unwrap();
        let child = Command::new("python3")
            .arg("-I")
            .arg(Path::new(EVAL).join("harness.py"))
            .args(args)
            .current_dir(cwd)
            .env_remove("PS3300_EVAL_AGENT")
            .env_remove("PS3300_EVAL_REFS")
            .env_remove("PS3300_TOOLS")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(stderr)
            .process_group(0)
            .spawn()
            .expect("python3 on PATH");
        Self { child }
    }

    fn wait(&mut self, limit: Duration) -> ExitStatus {
        let until = Instant::now() + limit;
        loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                return s;
            }
            assert!(Instant::now() < until, "the harness ran past {} s", limit.as_secs());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn signal_group(&self, sig: &str) {
        let _ = Command::new("kill").args([sig, &format!("-{}", self.child.id())]).stderr(Stdio::null()).status();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        self.signal_group("-TERM");
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if self.child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.signal_group("-KILL");
        let _ = self.child.wait();
    }
}

/// Run the harness in `dir` to its end and read its JSONL output.
fn run_harness(args: &[&str], dir: &Path) -> (ExitStatus, Vec<Value>) {
    run_harness_in(args, dir, dir)
}

/// Run the harness in `cwd` to its end and read its JSONL output, kept in `dir`.
fn run_harness_in(args: &[&str], dir: &Path, cwd: &Path) -> (ExitStatus, Vec<Value>) {
    let out = dir.join("eval.jsonl");
    let mut all: Vec<&str> = args.to_vec();
    let out_s = out.to_str().unwrap().to_string();
    all.extend(["--out", &out_s]);
    let mut h = Harness::start(&all, dir, cwd);
    let status = h.wait(RUN_LIMIT);
    let text = std::fs::read_to_string(&out).unwrap_or_default();
    let rows = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    (status, rows)
}

/// Every row names the tool profile the agent ran under.
fn every_row_names(rows: &[Value], profile: &str) {
    for r in rows {
        assert_eq!(r["tool_profile"], profile, "a row without tool_profile {profile:?}: {r:#}");
    }
}

fn stderr_of(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("harness.stderr")).unwrap_or_default()
}

fn kind<'a>(rows: &'a [Value], k: &str) -> Vec<&'a Value> {
    rows.iter().filter(|r| r["kind"] == k).collect()
}

fn summary<'a>(rows: &'a [Value], set: &str, category: &str) -> &'a Value {
    rows.iter()
        .find(|r| r["kind"] == "summary" && r["set"] == set && r["category"] == category)
        .unwrap_or_else(|| panic!("no summary for {set}/{category}"))
}

/// A mono 16-bit WAV of `secs` seconds at `rate`, sounding a 440 Hz tone where `on` says.
fn write_wav(path: &Path, rate: u32, secs: f32, on: impl Fn(f32) -> bool) {
    let n = (rate as f32 * secs) as usize;
    let body: Vec<u8> = (0..n)
        .flat_map(|i| {
            let t = i as f32 / rate as f32;
            let v = if on(t) { 0.3 * (2.0 * std::f32::consts::PI * 440.0 * t).sin() } else { 0.0 };
            ((v * 32767.0) as i16).to_le_bytes()
        })
        .collect();
    let mut f = Vec::new();
    f.extend(b"RIFF");
    f.extend((36 + body.len() as u32).to_le_bytes());
    f.extend(b"WAVEfmt ");
    f.extend(16u32.to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(1u16.to_le_bytes());
    f.extend(rate.to_le_bytes());
    f.extend((rate * 2).to_le_bytes());
    f.extend(2u16.to_le_bytes());
    f.extend(16u16.to_le_bytes());
    f.extend(b"data");
    f.extend((body.len() as u32).to_le_bytes());
    f.extend(body);
    std::fs::write(path, f).unwrap();
}

fn sha256(path: &Path) -> String {
    let out = Command::new("python3")
        .args(["-I", "-c", "import hashlib,sys; sys.stdout.write(hashlib.sha256(open(sys.argv[1],'rb').read()).hexdigest())"])
        .arg(path)
        .output()
        .expect("python3 on PATH");
    String::from_utf8(out.stdout).unwrap()
}

/// The Init Program the harness loads as each row's null anchor is the default patch, every field
/// set, so whatever the agent left is overwritten. Seen failing with the file's `all_panels.cutoff`
/// changed from the default.
#[test]
fn the_null_anchor_patch_is_the_default_patch_with_every_field_set() {
    let d = SemanticPatch::default();
    assert!(d.panels.iter().all(|p| *p == d.panels[0]), "the default's panels differ, so all_panels cannot carry them");
    let expected = PartialSemanticPatch { all_panels: Some(d.panels[0].to_partial()), mixer: Some(d.mixer.to_partial()), ..Default::default() };
    let text = std::fs::read_to_string(Path::new(EVAL).join("init_patch.json")).unwrap_or_default();
    let file: Option<PartialSemanticPatch> = serde_json::from_str(&text).ok();
    assert_eq!(file.as_ref(), Some(&expected), "init_patch.json should be:\n{}", serde_json::to_string_pretty(&expected).unwrap());
    let mut moved = SemanticPatch::default();
    moved.apply(&serde_json::from_value(json!({"all_panels": {"cutoff": 0.9}, "mixer": {"ch1_volume": 0.1}})).unwrap());
    assert_ne!(moved, d);
    moved.apply(&file.unwrap());
    assert_eq!(moved, d);
}

/// The harness's list of recording tools is the server's, and every tool it counts as leaving
/// the sound alone is one the server has. Seen failing with "measure" left out of the harness's
/// list.
#[test]
fn the_harness_counts_takes_from_the_servers_recording_tools() {
    let out = Command::new("python3")
        .args(["-I", "-B", "-c"])
        .arg(format!(
            "import json,sys; sys.path.insert(0, {:?}); import harness; sys.stdout.write(json.dumps([harness.RECORDING_TOOLS, sorted(harness.NEUTRAL_TOOLS)]))",
            EVAL
        ))
        .output()
        .expect("python3 on PATH");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let lists: (Vec<String>, Vec<String>) = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(lists.0, ps3300_mcp::RECORDING_TOOLS);
    let names: Vec<String> = ps3300_mcp::Ps3300McpServer::tool_definitions().iter().map(|t| t.name.to_string()).collect();
    for n in &lists.1 {
        assert!(names.contains(n), "{n} is not a tool the server has");
    }
}

/// The binary as a path relative to the folder two up from it (`debug/ps3300` from the target
/// folder), and that folder: the form `--bin target/debug/ps3300` takes from the repository.
fn relative_bin() -> (PathBuf, String) {
    let bin = Path::new(env!("CARGO_BIN_EXE_ps3300"));
    let profile_dir = bin.parent().unwrap();
    let rel = Path::new(profile_dir.file_name().unwrap()).join(bin.file_name().unwrap());
    (profile_dir.parent().unwrap().to_path_buf(), rel.to_str().unwrap().to_string())
}

/// The dry run as scripts/eval/README.md gives it, with `--bin` relative to the folder the harness runs in:
/// the real app on `--no-midi`, the stand-in agent with the dry run's call list, one fake
/// reference. On `--no-midi` a take is refused, so the counts are the calls' own: six calls,
/// five attempts (the refused measure and its retry are one), three first-try successes, no take,
/// nothing verified, nothing to accept. Every row says dry_run true and names its tool profile.
/// Seen failing with the tap taken out of the agent's server command (no call was logged, so
/// every count read 0), and with --bin left relative (the agent, in its run folder, found no
/// binary: calls 0, tools_listed 0, and the harness exited 0 before the unreached check).
#[test]
fn a_dry_run_through_the_offline_app_writes_one_run_row_with_known_counts() {
    let dir = test_dir("dry-run");
    let (cwd, bin) = relative_bin();
    let (status, rows) = run_harness_in(&["run", "--dry-run", "--bin", &bin], &dir, &cwd);
    assert!(status.success(), "{status}: {}", stderr_of(&dir));
    assert!(rows.iter().all(|r| r["dry_run"] == true), "a row without dry_run true: {rows:#?}");
    every_row_names(&rows, "all");
    let header = kind(&rows, "header");
    assert_eq!(header.len(), 1);
    assert_eq!(rows[0]["kind"], "header", "the accept rule is written before the first run");
    assert!(header[0]["accept_rule"].as_str().is_some_and(|s| s.contains("retaken 3 times")), "{:#}", header[0]);
    let server: Vec<&str> = header[0]["server"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(server.contains(&"--no-midi"), "{server:?}");
    let port = server[server.iter().position(|a| *a == "--port").unwrap() + 1];
    assert_ne!(port, "3300");
    let runs = kind(&rows, "run");
    assert_eq!(runs.len(), 1, "{rows:#?}");
    let run = runs[0];
    assert_eq!((run["id"].as_str(), run["tool_profile"].as_str()), (Some("dry01"), Some("all")));
    let m = &run["metrics"];
    assert_eq!(
        (m["calls"].as_u64(), m["takes"].as_u64(), m["attempts"].as_u64(), m["first_try_ok"].as_u64(), m["verified"].as_bool()),
        (Some(6), Some(0), Some(5), Some(3), Some(false)),
        "{run:#}"
    );
    // A stand-alone client has no window grant to inspect the generated reference.
    assert_eq!(run["preread"]["read"], false);
    assert!(run["preread"]["why"].as_str().is_some_and(|why| why.contains("approved input folder")), "{run:#}");
    assert_eq!(run["accepted"], false);
    assert!(run["tools_listed"].as_u64().is_some_and(|n| n > 0), "the agent's tools/list did not pass the tap: {run:#}");
    let control: Vec<&Value> = kind(&rows, "set_empty").into_iter().filter(|r| r["set"] == "control").collect();
    assert!(control.first().is_some_and(|r| r["why"].as_str().is_some_and(|w| w.contains("to record (none yet)"))), "{rows:#?}");
    let reach = summary(&rows, "reach", "all");
    assert_eq!((reach["first_try_call_success"].as_f64(), reach["share_verified"].as_f64()), (Some(0.6), Some(0.0)), "{reach:#}");
    assert!(reach["takes_per_accepted_sound"].is_null());
    assert_eq!(reach["unreached"], 0, "{reach:#}");
}

/// A run whose agent never reaches the server (here an agent that exits 1 at once) says so in
/// its row with the agent's exit, is left out of the three figures and counted apart, and the
/// harness exits 3 rather than 0. Seen failing with the unreached check switched off: the
/// harness exited 0 and the summary read one run, verified 0.0.
#[test]
fn a_run_whose_agent_never_reaches_the_server_says_so_and_the_harness_exits_3() {
    let dir = test_dir("unreached");
    let agent = json!(["python3", "-I", "-c", "import sys; sys.exit(1)"]).to_string();
    let (status, rows) = run_harness(&["run", "--dry-run", "--agent", &agent, "--bin", env!("CARGO_BIN_EXE_ps3300")], &dir);
    assert_eq!(status.code(), Some(3), "{}", stderr_of(&dir));
    let runs = kind(&rows, "run");
    assert_eq!(runs.len(), 1, "{rows:#?}");
    let why = runs[0]["unreached"].as_str().unwrap_or_default();
    assert!(why.contains("never reached the MCP server") && why.contains("agent exit 1"), "{:#}", runs[0]);
    let reach = summary(&rows, "reach", "all");
    assert_eq!((reach["runs"].as_u64(), reach["unreached"].as_u64(), reach["share_verified"].as_f64()), (Some(0), Some(1), None), "{reach:#}");
    every_row_names(&rows, "all");
}

/// The tap with its stdin held open by the test, stopped with its process group (the tap and its
/// server) on drop.
struct Tap {
    child: Child,
    /// Held so the client side of the tap never closes.
    _stdin: std::process::ChildStdin,
}

impl Drop for Tap {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = Command::new("kill").args(["-KILL", &format!("-{}", self.child.id())]).stderr(Stdio::null()).status();
            let _ = self.child.wait();
        }
    }
}

/// A tap whose server exits while its client still holds stdin open exits by itself with the
/// server's status, not by a signal. At that point the tap's other thread is still blocked
/// reading stdin, and an interpreter that shuts down while a thread holds a buffered stream's
/// lock aborts (SIGABRT, with a crash report and a dialog on macOS). Seen failing on the tap that
/// read stdin through sys.stdin.buffer and returned from main: it ended by signal 6.
#[test]
fn the_tap_exits_with_its_server_s_status_while_its_client_holds_stdin_open() {
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    let dir = test_dir("tap-open-stdin");
    let log = dir.join("calls.jsonl");
    let frame = "{\"jsonrpc\": \"2.0\", \"method\": \"bye\"}\n";
    let server = format!("import sys; sys.stdout.write({frame:?}); sys.stdout.flush(); sys.exit(3)");
    let mut child = Command::new("python3")
        .arg("-I")
        .arg(Path::new(EVAL).join("mcp_tap.py"))
        .arg("--log")
        .arg(&log)
        .args(["--", "python3", "-I", "-c", &server])
        .current_dir(&*dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(std::fs::File::create(dir.join("tap.stderr")).unwrap())
        .process_group(0)
        .spawn()
        .expect("python3 on PATH");
    let stdin = child.stdin.take().expect("the tap's stdin");
    let mut tap = Tap { child, _stdin: stdin };
    let until = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(s) = tap.child.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < until, "the tap was still running 30 s after its server exited");
        std::thread::sleep(Duration::from_millis(20));
    };
    let stderr = std::fs::read_to_string(dir.join("tap.stderr")).unwrap_or_default();
    assert_eq!((status.code(), status.signal()), (Some(3), None), "the tap ended {status:?}: {stderr}");
    let mut out = String::new();
    tap.child.stdout.take().expect("the tap's stdout").read_to_string(&mut out).unwrap();
    assert_eq!(out, frame, "the server's frame passed through");
    let logged = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(logged.contains("\"dir\": \"out\"") && logged.contains("\"bye\""), "{logged}");
}

/// Under `--tools core` the agent's server lists the core profile, which hides compare_gesture:
/// a gesture row is not run, its row naming the comparator and the profile, while a texture row
/// (measure, which core lists) runs with core's tools, and every row says core. The agent's
/// command names its call list by a path relative to the harness's folder, as a person would
/// type it there. Seen failing with the listed-tools check switched off (the gesture row ran,
/// and its agent's compare_gesture was refused as hidden), and with the agent's command left
/// unresolved (the agent, in its run folder, found no calls.json: the run was unreached).
#[test]
fn under_the_core_profile_a_row_whose_comparator_core_hides_is_not_run() {
    let dir = test_dir("core");
    std::fs::copy(Path::new(EVAL).join("dry_run_calls.json"), dir.join("calls.json")).unwrap();
    let agent = json!(["python3", "-I", Path::new(EVAL).join("stand_in_agent.py"), "--calls", "calls.json", "--run-dir", "{run_dir}"]).to_string();
    let refs = dir.join("refs");
    std::fs::create_dir_all(&refs).unwrap();
    write_wav(&refs.join("g01.wav"), 48_000, 1.5, |t| (0.2..1.2).contains(&t));
    ps3300_audio::wav::write_mono(&refs.join("t01.wav"), &noise(2.0, 48_000, 5), 48_000).unwrap();
    let row = |id: &str, category: &str, wav: &str| {
        json!({"id": id, "set": "reach", "category": category, "comparator": "measure", "texture_mode": "steady", "source": wav,
               "wav": wav, "wav_sha256": sha256(&refs.join(wav)), "midi": 69.0, "ref_start_s": 0.1, "ref_end_s": 1.4,
               "pitch_band_hz": null, "what": id})
    };
    let manifest = json!({"sets": {"reach": {"counts": true}}, "references": [row("g01", "gesture", "g01.wav"), row("t01", "texture", "t01.wav")]});
    std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    let args = [
        "run", "--dry-run", "--tools", "core", "--manifest", "manifest.json", "--refs", "refs", "--agent", &agent, "--bin", env!("CARGO_BIN_EXE_ps3300"),
    ];
    let (status, rows) = run_harness(&args, &dir);
    assert!(status.success(), "{status}: {}", stderr_of(&dir));
    every_row_names(&rows, "core");
    let header = kind(&rows, "header");
    let listed: Vec<&str> = header[0]["tools_listed"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(listed.contains(&"measure") && !listed.contains(&"compare_gesture"), "{listed:?}");
    let g = kind(&rows, "row").into_iter().find(|r| r["id"] == "g01").cloned().unwrap_or_default();
    let why = g["why"].as_str().unwrap_or_default();
    assert!(g["scored"] == false && why.contains("compare_gesture") && why.contains("core profile"), "{rows:#?}");
    let runs = kind(&rows, "run");
    assert_eq!(runs.iter().map(|r| r["id"].as_str().unwrap()).collect::<Vec<_>>(), ["t01"], "{rows:#?}");
    assert_eq!((runs[0]["tools_listed"].as_u64(), runs[0]["metrics"]["calls"].as_u64()), (Some(listed.len() as u64), Some(6)), "{:#}", runs[0]);
}

/// Seeded white noise at a quarter of full scale.
fn noise(secs: f32, rate: u32, mut seed: u32) -> Vec<f32> {
    (0..(secs * rate as f32) as usize)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.25 * (2.0 * (seed >> 8) as f32 / (1u32 << 24) as f32 - 1.0)
        })
        .collect()
}

/// The harness drops a row only for the tool's refusal of the reference itself. Its patterns
/// are held here to the texts the tool makes, each produced by the tool's own function: a span
/// past the file's end, a clipped span, too few pitched frames, a silent span in a gesture
/// comparison, a rate the texture analysis refuses. A take's refusal (too quiet, clipped on the
/// input) is not one. Seen failing with the clip pattern taken out of REFERENCE_REFUSALS.
#[test]
fn the_harness_drops_a_row_on_exactly_the_tools_refusals_of_a_reference() {
    use ps3300_mcp::measure::{self, Clip, ReferenceSpan};
    let dir = test_dir("refusals");
    let tone = dir.join("tone.wav");
    write_wav(&tone, 48_000, 1.0, |_| true);
    let clipped = dir.join("clipped.wav");
    let mut x: Vec<f32> = (0..48_000).map(|i| 0.3 * (i as f32 * 0.05).sin()).collect();
    x[24_000..24_010].fill(1.0);
    ps3300_audio::wav::write_mono(&clipped, &x, 48_000).unwrap();
    let low = dir.join("low.wav");
    ps3300_audio::wav::write_mono(&low, &noise(1.0, 22_050, 9), 22_050).unwrap();
    let span = |start_s: f32, end_s: f32| [ReferenceSpan { expected_midi: 69.0, start_s, end_s, others_midi: Vec::new() }];
    let silence = vec![0.0f32; 48_000];
    let quiet = Clip { samples: &silence, sample_rate: 48_000, from_s: 0.0, to_s: 1.0 };
    let tone_samples = ps3300_audio::wav::read_mono(&tone, None).unwrap().0;
    let take = Clip { samples: &tone_samples, sample_rate: 48_000, from_s: 0.0, to_s: 1.0 };
    let refusals = [
        measure::analyze_reference(&tone, None, &span(0.5, 5.0)).err(),
        measure::analyze_reference(&clipped, None, &span(0.2, 0.9)).err(),
        measure::gesture_band(&quiet).err(),
        measure::analyze_gesture(&quiet, &take, Some((200.0, 2000.0))).err(),
        measure::texture_reference(&low, None, 0.1, 0.9).err(),
    ];
    let refusals: Vec<String> = refusals.into_iter().map(|e| e.expect("the tool refuses this reference")).collect();
    let takes = [
        measure::preflight_error(-80.0, -90.0, "microAUDIO", 0).unwrap(),
        measure::clip_error("the take", 0.0, "microAUDIO", 0).unwrap(),
        measure::analyze_gesture(&take, &quiet, Some((200.0, 2000.0))).expect_err("a silent take is refused"),
    ];
    let texts: Vec<&String> = refusals.iter().chain(&takes).collect();
    let out = Command::new("python3")
        .args(["-I", "-B", "-c"])
        .arg(format!(
            "import json,sys; sys.path.insert(0, {EVAL:?}); import harness; \
             sys.stdout.write(json.dumps([harness.reference_refusal(t) for t in json.load(sys.stdin)]))"
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            use std::io::Write;
            c.stdin.take().unwrap().write_all(serde_json::to_string(&texts).unwrap().as_bytes())?;
            c.wait_with_output()
        })
        .expect("python3 on PATH");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let read: Vec<bool> = serde_json::from_slice(&out.stdout).unwrap();
    let want: Vec<bool> = refusals.iter().map(|_| true).chain(takes.iter().map(|_| false)).collect();
    assert_eq!(read, want, "{texts:#?}");
}

/// A fake reference at 22,050 Hz is refused by measure's texture mode, which reads 33,685 Hz and
/// up, and the harness drops the row with the tool's reason, naming the file. Seen failing with
/// the preflight's refusal check switched off (the row ran instead).
#[test]
fn a_texture_reference_under_the_tools_rate_is_dropped_naming_the_file() {
    let dir = test_dir("low-rate");
    // Pass the real analyzer's refusal through the stand-in. A headless app cannot
    // approve the directory and must refuse the file before it can inspect its rate.
    let low = dir.join("dry-run-noise-22050.wav");
    ps3300_audio::wav::write_mono(&low, &noise(1.0, 22_050, 9), 22_050).unwrap();
    let reason = ps3300_mcp::measure::texture_reference(&low, None, 0.1, 0.9).expect_err("low sample rate");
    let script = json!({"tools": {"measure": {}}, "refusals": {"dry-run-noise-22050.wav": reason}});
    std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
    let server = json!(["python3", "-I", Path::new(EVAL).join("stand_in_server.py"), "--script", "script.json"]).to_string();
    let (status, rows) = run_harness(&["run", "--dry-run", "--fake-rate", "22050", "--server-cmd", &server], &dir);
    assert!(status.success(), "{status}: {}", stderr_of(&dir));
    assert!(kind(&rows, "run").is_empty(), "{rows:#?}");
    let dropped: Vec<&Value> = kind(&rows, "row").into_iter().filter(|r| r["id"] == "dry01").collect();
    let why = dropped.first().and_then(|r| r["dropped"].as_str()).unwrap_or_default();
    assert!(why.contains("dry-run-noise-22050.wav") && why.contains("22050 Hz is under 33685 Hz"), "{rows:#?}");
}

/// The rows, call lists and distances of the metrics test, written under `dir`.
fn scripted_rig(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let refs = dir.join("refs");
    std::fs::create_dir_all(&refs).unwrap();
    for name in ["s01.wav", "s03.wav", "s05.wav", "s06.wav", "s07.wav", "s08.wav", "s09.wav"] {
        write_wav(&refs.join(name), 8000, 1.0, |_| true);
    }
    write_wav(&refs.join("other.wav"), 8000, 0.5, |_| true);
    // A first phrase from 0.2 to 0.7 s, a 0.3 s gap, then more sound.
    write_wav(&refs.join("s02.wav"), 8000, 1.5, |t| (0.2..0.7).contains(&t) || t >= 1.0);
    let row = |id: &str, set: &str, category: &str, wav: &str, end: f32| {
        json!({"id": id, "set": set, "category": category, "comparator": if category == "chord" { "unscored" } else { "measure" },
               "texture_mode": "steady", "source": wav, "wav": wav, "wav_sha256": sha256(&refs.join(wav)), "midi": 60.0,
               "ref_start_s": 0.0, "ref_end_s": end, "pitch_band_hz": null, "what": id})
    };
    let manifest = json!({
        "sets": {"control": {"counts": true, "rows": "to record (none yet)"}, "peer": {"counts": true}, "reach": {"counts": true},
                 "later": {"counts": false, "counts_after": "a probe"}},
        "references": [
            row("s01", "reach", "held", "s01.wav", 1.0),
            row("s02", "reach", "gesture", "s02.wav", 1.5),
            row("s03", "reach", "texture", "s03.wav", 1.0),
            row("s04", "reach", "chord", "s01.wav", 1.0),
            row("s05", "peer", "held", "s05.wav", 1.0),
            row("s06", "later", "gesture", "s06.wav", 1.0),
            // Dropped before any run: the tool reads s07's reference note as wrong_note and
            // refuses s08's span.
            row("s07", "reach", "held", "s07.wav", 1.0),
            row("s08", "reach", "gesture", "s08.wav", 1.0),
            row("s09", "peer", "held", "s09.wav", 1.0),
        ]
    });
    let manifest_path = dir.join("manifest.json");
    std::fs::write(&manifest_path, manifest.to_string()).unwrap();
    let held = json!({"reference_wav": "{reference_wav}", "notes": [{"midi": "{midi}", "ref_start_s": "{ref_start_s}", "ref_end_s": "{ref_end_s}"}]});
    let with = |base: &Value, extra: Value| {
        let mut v = base.clone();
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    let texture = json!({"mode": "{texture_mode}", "ref_start_s": "{ref_start_s}", "ref_end_s": "{ref_end_s}"});
    let other = refs.join("other.wav");
    let calls = json!({
        // 3 takes (2 + 1), 5 attempts with 4 first-try successes (the two refused measures are
        // retries of the one before them, and the measure after them too), verified (only a save
        // follows the last comparison), accepted (null 9 against retakes 3.0 to 3.2).
        "s01": [
            {"tool": "get_synth_status_and_patch", "arguments": {}},
            {"tool": "apply_semantic_patch", "arguments": {"patch_name": "try"}},
            {"tool": "measure", "arguments": with(&held, json!({"repeats": 2}))},
            {"tool": "measure", "arguments": with(&held, json!({"_fail": "the level guard stopped the take"}))},
            {"tool": "measure", "arguments": with(&held, json!({"_fail": "again"}))},
            {"tool": "measure", "arguments": held},
            {"tool": "save_preset", "arguments": {"name": "s01"}}
        ],
        // 1 take, 3 attempts all first-try, not verified (a patch change after the comparison),
        // accepted.
        "s02": [
            {"tool": "apply_semantic_patch", "arguments": {"patch_name": "sweep"}},
            {"tool": "compare_gesture", "arguments": {"reference_wav": "{reference_wav}", "ref_start_s": "{ref_start_s}", "ref_end_s": "{ref_end_s}", "note": {"midi": 60}}},
            {"tool": "apply_semantic_patch", "arguments": {"patch_name": "after"}}
        ],
        // 2 takes (a recording job, and a texture take against another file; the reference-only
        // read is none), 3 attempts all first-try, not verified and not accepted: no comparison
        // names this reference.
        "s03": [
            {"tool": "measure", "arguments": {"reference_wav": "{reference_wav}", "notes": [], "texture": texture}},
            {"tool": "start_job", "arguments": {"tool": "search_patch", "arguments": {}}},
            {"tool": "measure", "arguments": {"reference_wav": other, "notes": [{"midi": 60}], "texture": texture}}
        ],
        // 3 takes, 2 attempts with 1 first-try success (an unknown tool is a JSON-RPC error),
        // verified, not accepted (null 3.15 within the retakes' spread).
        "s05": [
            {"tool": "no_such_tool", "arguments": {}},
            {"tool": "measure", "arguments": with(&held, json!({"repeats": 3}))}
        ],
        // 2 takes (the job's result reports them), 3 attempts all first-try, verified through
        // the job (its get_job read it done, and playing the keys after it leaves the sound as
        // it was), accepted.
        "s09": [
            {"tool": "start_job", "arguments": {"tool": "measure", "arguments": with(&held, json!({"repeats": 2}))}},
            {"tool": "get_job", "arguments": {"job_id": "{last_job_id}"}},
            {"tool": "audition_chord", "arguments": {"midi_notes": [60, 64, 67]}}
        ],
        "default": []
    });
    let calls_path = dir.join("calls.json");
    std::fs::write(&calls_path, calls.to_string()).unwrap();
    let tool = |ro: bool| json!({"readOnlyHint": ro});
    let script = json!({
        "tools": {"get_synth_status_and_patch": tool(true), "apply_semantic_patch": tool(false), "measure": tool(false),
                  "compare_gesture": tool(false), "save_preset": tool(false), "start_job": tool(false), "acquire_control": tool(false),
                  "get_job": tool(true), "audition_chord": tool(false)},
        "distances": {"s01.wav": {"take": 3.0, "null": 9.0}, "s02.wav": {"take": 3.0, "null": 9.0},
                      "s03.wav": {"take": 3.0, "null": 9.0}, "s05.wav": {"take": 3.0, "null": 3.15}, "s09.wav": {"take": 3.0, "null": 9.0}},
        "offset": {"patch": 0, "init": -12},
        "verdicts": {"s07.wav": "wrong_note"},
        "refusals": {"s08.wav": "the reference span has fewer than 5 pitched frames between 20 and 2500 Hz; check the span or set pitch_band_hz"}
    });
    let script_path = dir.join("script.json");
    std::fs::write(&script_path, script.to_string()).unwrap();
    (refs, manifest_path, script_path)
}

/// The three metrics over a scripted agent whose every count is known, two runs a row:
/// takes per accepted sound, the share verified against the original, first-try call success,
/// per set and per category. Every path is given relative to the folder the harness runs in,
/// the stand-in server's script too. Seen failing with each count's code switched off in turn:
/// the takes a result reports (counting 1 a call), the check for a sound change after the last
/// comparison, the merging of a retry into its attempt, the accept rule's margin, a job's
/// result read as a comparison (s09 read unverified and unaccepted), its takes (1, not 2),
/// audition_chord left out of the calls that keep the sound (s09 unverified), the pre-read's
/// verdict and refusal checks (s07 and s08 ran), the verified_against record (none on s01),
/// --calls left relative with the agent's command unresolved, and the tap's --cwd left out (in
/// each case the runs were unreached and the harness exited 3).
#[test]
fn the_three_metrics_count_what_a_scripted_agent_did() {
    let dir = test_dir("metrics");
    let (refs, _, _) = scripted_rig(&dir);
    let server = json!(["python3", "-I", Path::new(EVAL).join("stand_in_server.py"), "--script", "script.json"]).to_string();
    let (status, rows) = run_harness(
        &["run", "--dry-run", "--runs", "2", "--manifest", "manifest.json", "--refs", "refs", "--calls", "calls.json", "--server-cmd", &server],
        &dir,
    );
    assert!(status.success(), "{status}: {}", stderr_of(&dir));
    every_row_names(&rows, "all");
    let runs = kind(&rows, "run");
    assert_eq!(runs.len(), 10, "s01, s02, s03, s05 and s09 twice each; s04 unscored, s06's set does not count, s07 and s08 dropped: {rows:#?}");
    let by = |id: &str| runs.iter().find(|r| r["id"] == id).unwrap();
    let counts = |id: &str| {
        let m = &by(id)["metrics"];
        (m["takes"].as_u64().unwrap(), m["attempts"].as_u64().unwrap(), m["first_try_ok"].as_u64().unwrap(), m["verified"].as_bool().unwrap(), by(id)["accepted"].as_bool().unwrap())
    };
    assert_eq!(counts("s01"), (3, 5, 4, true, true), "{:#}", by("s01"));
    assert_eq!(counts("s02"), (1, 3, 3, false, true), "{:#}", by("s02"));
    assert_eq!(counts("s03"), (2, 3, 3, false, false), "{:#}", by("s03"));
    assert_eq!(counts("s05"), (3, 2, 1, true, false), "{:#}", by("s05"));
    assert_eq!(counts("s09"), (2, 3, 3, true, true), "{:#}", by("s09"));
    assert_eq!((by("s09")["metrics"]["compared_through_job"].as_str(), by("s09")["anchors"]["call"]["tool"].as_str()), (Some("job-1"), Some("measure")));

    // The held null plays the key that sounds the reference's pitch on the Init Program, an
    // octave below the agent's patch here.
    let anchors = &by("s01")["anchors"];
    assert_eq!((anchors["null_keys_moved_semitones"].as_f64(), anchors["null_call"]["notes"][0]["midi"].as_u64()), (Some(12.0), Some(72)), "{anchors:#}");
    // An accepted held run carries the record a preset saved from it would keep; a gesture has no
    // harmonic error to keep.
    assert_eq!(
        by("s01")["verified_against"],
        json!({"wav_sha256": sha256(&refs.join("s01.wav")), "take_id": "eval.runs/s01/run1", "harmonic_err_db": 3.1, "metric": "h2-h8+bands"}),
        "{:#}",
        by("s01")
    );
    assert!(by("s02").get("verified_against").is_none() && by("s05").get("verified_against").is_none());
    // The gesture span is cut to its first phrase.
    assert_eq!(by("s02")["span_s"], json!([0.2, 0.7]), "{:#}", by("s02"));
    assert_eq!((by("s01")["preread"]["read"].as_bool(), by("s01")["preread"]["reference_verdict"].as_str()), (Some(true), Some("ok")));
    let row = |id: &str| kind(&rows, "row").into_iter().find(|r| r["id"] == id).cloned().unwrap_or_else(|| panic!("no row {id}: {rows:#?}"));
    assert_eq!(row("s04")["scored"], json!(false));
    assert!(rows.iter().all(|r| r["id"] != "s06"), "a set whose counts is false ran unasked");
    // Dropped before any run, with the tool's words, and no agent started for either.
    assert!(row("s07")["dropped"].as_str().is_some_and(|w| w.contains("the reference note reads wrong_note")), "{:#}", row("s07"));
    assert!(row("s08")["dropped"].as_str().is_some_and(|w| w.contains("fewer than 5 pitched frames")), "{:#}", row("s08"));
    for id in ["s07", "s08"] {
        assert!(!dir.join("eval.runs").join(id).join("run1").exists(), "{id} ran");
    }

    let figures = |s: &Value| {
        (s["runs"].as_u64(), s["takes_per_accepted_sound"].as_f64(), s["share_verified"].as_f64(), s["first_try_call_success"].as_f64())
    };
    assert_eq!(figures(summary(&rows, "reach", "all")), (Some(6), Some(3.0), Some(0.333), Some(0.909)));
    assert_eq!(figures(summary(&rows, "reach", "held")), (Some(2), Some(3.0), Some(1.0), Some(0.8)));
    assert_eq!(figures(summary(&rows, "reach", "texture")), (Some(2), None, Some(0.0), Some(1.0)));
    assert_eq!(figures(summary(&rows, "peer", "all")), (Some(4), Some(5.0), Some(1.0), Some(0.8)));
    let control = summary(&rows, "control", "all");
    assert_eq!((control["runs"].as_u64(), control["first_try_call_success"].is_null()), (Some(0), true));
}
