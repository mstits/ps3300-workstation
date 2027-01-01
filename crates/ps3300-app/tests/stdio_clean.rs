//! `ps3300 --mcp-stdio` must write nothing to stdout except JSON-RPC frames.
//! Spawns the real binary, runs a handshake, a tools/list and a tool call,
//! and checks every stdout line.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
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

/// The child's home folder, empty and its own, so it reads no saved settings of the user's;
/// removed when the test ends by any way.
struct Home(std::path::PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn stdio_mode_emits_only_json_rpc() {
    let presets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
    let home = Home(std::env::temp_dir().join(format!("ps3300-stdio-clean-home-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&home.0);
    std::fs::create_dir_all(&home.0).unwrap();
    let mut owned = Owned(
        Command::new(env!("CARGO_BIN_EXE_ps3300"))
            .args(["--mcp-stdio", "--no-midi", "--port", &unused_port().to_string(), "--presets-dir"])
            .arg(&presets)
            .env("HOME", &home.0)
            .env_remove("XDG_DATA_HOME")
            .env_remove("PS3300_TOOLS")
            .env("RUST_LOG", "debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ps3300"),
    );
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
    let stderr_reader = std::thread::spawn(move || BufReader::new(stderr).lines().map_while(Result::ok).collect::<Vec<_>>());

    let mut stdin = child.stdin.take().unwrap();
    let mut send = |v: Value| {
        writeln!(stdin, "{v}").unwrap();
        stdin.flush().unwrap();
    };
    let mut lines = Vec::new();
    let wait_for = |id: i64, lines: &mut Vec<String>| -> Value {
        loop {
            let line = rx.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("no response for id {id}; stdout so far: {lines:?}"));
            lines.push(line.clone());
            let v: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {line}"));
            if v["id"] == json!(id) {
                return v;
            }
        }
    };

    send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},
        "clientInfo":{"name":"stdio-clean-test","version":"0"}}}));
    let init = wait_for(1, &mut lines);
    assert_eq!(init["result"]["serverInfo"]["name"], "ps3300-workstation", "{init}");

    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}));
    let tools = wait_for(2, &mut lines);
    assert_eq!(tools["result"]["tools"].as_array().map(Vec::len), Some(ps3300_mcp::Ps3300McpServer::tool_definitions().len()), "{tools}");

    send(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
        "name":"apply_semantic_patch",
        "arguments":{"patch_name":"Stdio test","rationale":"Open the filter on every panel.",
                     "patch":{"all_panels":{"cutoff":0.7}}}}}));
    let call = wait_for(3, &mut lines);
    assert_eq!(call["result"]["isError"], json!(false), "{call}");

    send(json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"ps3300://knowledge/acoustic-guide"}}));
    let guide = wait_for(4, &mut lines);
    assert!(guide["result"]["contents"][0]["text"].as_str().is_some_and(|t| t.contains("PS-3300")), "{guide}");

    send(json!({"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"ps3300://live/patch"}}));
    let live = wait_for(5, &mut lines);
    assert!(live["result"]["contents"][0]["text"].as_str().is_some_and(|t| t.contains("Stdio test")), "{live}");

    send(json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"get_synth_status_and_patch","arguments":{}}}));
    let status = wait_for(6, &mut lines);
    let body: Value = serde_json::from_str(status["result"]["content"][0]["text"].as_str().unwrap_or("null")).unwrap_or_default();
    let holder = body["control"]["lease"]["holder"].as_str().unwrap_or_default().to_string();
    assert!(holder.contains("(stdio-clean-test)"), "the holder is named by the client's own name: {body}");

    drop(stdin);
    let status = child.wait().expect("child exits when stdin closes");
    while let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) {
        lines.push(line);
    }
    let log = stderr_reader.join().unwrap();

    for line in &lines {
        let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("stdout pollution ({e}): {line}"));
        assert_eq!(v["jsonrpc"], "2.0", "not a JSON-RPC frame: {line}");
    }
    assert!(status.success(), "exit {status:?}; stderr: {log:?}");
    assert!(!log.is_empty(), "debug logging should land on stderr");
}

/// `--mcp-stdio` never reaches the command line's printing: with a subcommand it is refused
/// before a bridge exists, exit 2, with nothing on stdout. Seen failing with the mode check taken
/// out of `cli_call::prepare` (the status went to stdout, exit 0).
#[test]
fn mcp_stdio_with_a_subcommand_writes_nothing_to_stdout() {
    let presets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets");
    let mut owned = Owned(
        Command::new(env!("CARGO_BIN_EXE_ps3300"))
            .args(["--mcp-stdio", "--no-midi", "--port", &unused_port().to_string(), "--presets-dir"])
            .arg(&presets)
            .arg("status")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ps3300"),
    );
    let mut stdout = owned.0.stdout.take().unwrap();
    let out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut s);
        s
    });
    let mut stderr = owned.0.stderr.take().unwrap();
    let err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut stderr, &mut s);
        s
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(s) = owned.0.try_wait().unwrap() {
            break s;
        }
        assert!(std::time::Instant::now() < deadline, "still running after 30 s");
        std::thread::sleep(Duration::from_millis(20));
    };
    let (out, err) = (out.join().unwrap(), err.join().unwrap());
    assert_eq!(status.code(), Some(2), "stderr: {err}");
    assert!(out.is_empty(), "stdout: {out:?}");
    assert!(err.contains("--mcp-stdio starts a mode of its own"), "{err}");
}

/// Every `.rs` file under `dir`, build output left out.
fn rust_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().map_while(Result::ok) {
        let path = entry.path();
        if path.is_dir() && path.file_name().is_some_and(|n| n != "target") {
            found.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
    found
}

/// The lines, 0-based, from the one that opens `signature` to the first line after it that is a
/// closing brace alone at the start of the line, both included.
fn body_of(text: &str, signature: &str) -> std::ops::RangeInclusive<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|l| l.contains(signature)).unwrap_or_else(|| panic!("no {signature:?}"));
    let end = (start..lines.len()).find(|&i| lines[i] == "}").unwrap_or_else(|| panic!("{signature:?} has no end"));
    start..=end
}

/// A Rust source in two views, char for char and line for line the same as the source: `code`,
/// with comments and the insides of string and char literals blanked, and `text`, with only the
/// comments blanked.
struct Views {
    code: Vec<char>,
    text: Vec<char>,
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn views(src: &str) -> Views {
    let s: Vec<char> = src.chars().collect();
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    let (mut code, mut text) = (Vec::with_capacity(s.len()), Vec::with_capacity(s.len()));
    let mut i = 0;
    while i < s.len() {
        let next = s.get(i + 1).copied();
        if s[i] == '/' && next == Some('/') {
            while i < s.len() && s[i] != '\n' {
                code.push(' ');
                text.push(' ');
                i += 1;
            }
            continue;
        }
        if s[i] == '/' && next == Some('*') {
            let mut depth = 0;
            while i < s.len() {
                let pair = (s[i], s.get(i + 1).copied());
                let step = match pair {
                    ('/', Some('*')) => {
                        depth += 1;
                        2
                    }
                    ('*', Some('/')) => {
                        depth -= 1;
                        2
                    }
                    _ => 1,
                };
                for &c in &s[i..i + step] {
                    code.push(blank(c));
                    text.push(blank(c));
                }
                i += step;
                if depth == 0 {
                    break;
                }
            }
            continue;
        }
        // A raw string, r"..." or r#"..."# (b before it included), not an r ending a name.
        let raw_start = i == 0 || !is_ident(s[i - 1]) || (s[i - 1] == 'b' && (i < 2 || !is_ident(s[i - 2])));
        if s[i] == 'r' && raw_start {
            let hashes = s[i + 1..].iter().take_while(|&&c| c == '#').count();
            let quote = i + 1 + hashes;
            if s.get(quote) == Some(&'"') {
                code.extend(&s[i..=quote]);
                text.extend(&s[i..=quote]);
                let mut j = quote + 1;
                while j < s.len() {
                    if s[j] == '"' && (1..=hashes).all(|h| s.get(j + h) == Some(&'#')) {
                        code.extend(&s[j..=j + hashes]);
                        text.extend(&s[j..=j + hashes]);
                        j += 1 + hashes;
                        break;
                    }
                    code.push(blank(s[j]));
                    text.push(s[j]);
                    j += 1;
                }
                i = j;
                continue;
            }
        }
        if s[i] == '"' {
            code.push('"');
            text.push('"');
            i += 1;
            while i < s.len() && s[i] != '"' {
                let width = if s[i] == '\\' { 2 } else { 1 };
                for &c in &s[i..(i + width).min(s.len())] {
                    code.push(blank(c));
                    text.push(c);
                }
                i += width;
            }
            if i < s.len() {
                code.push('"');
                text.push('"');
                i += 1;
            }
            continue;
        }
        // A char literal, 'x' or an escape such as '\n' or '\'', and not a lifetime such as 'a.
        if s[i] == '\'' {
            let close = if next == Some('\\') { (i + 3..s.len().min(i + 14)).find(|&k| s[k] == '\'') } else { (s.get(i + 2) == Some(&'\'')).then_some(i + 2) };
            if let Some(end) = close {
                code.push('\'');
                text.push('\'');
                for &c in &s[i + 1..end] {
                    code.push(' ');
                    text.push(c);
                }
                code.push('\'');
                text.push('\'');
                i = end + 1;
                continue;
            }
        }
        code.push(s[i]);
        text.push(s[i]);
        i += 1;
    }
    Views { code, text }
}

/// The nearest char before `at` that is not white space, with its index.
fn before(code: &[char], at: usize) -> Option<(usize, char)> {
    (0..at).rev().find(|&k| !code[k].is_whitespace()).map(|k| (k, code[k]))
}

/// The nearest char from `at` on that is not white space, with its index.
fn after(code: &[char], at: usize) -> Option<(usize, char)> {
    (at..code.len()).find(|&k| !code[k].is_whitespace()).map(|k| (k, code[k]))
}

/// The name that ends at `end` (exclusive), white space before `end` skipped.
fn name_before(code: &[char], end: usize) -> String {
    let Some((last, c)) = before(code, end) else { return String::new() };
    if !is_ident(c) {
        return String::new();
    }
    let first = (0..=last).rev().take_while(|&k| is_ident(code[k])).last().unwrap_or(last);
    code[first..=last].iter().collect()
}

/// The name that starts at `at`, white space skipped.
fn name_after(code: &[char], at: usize) -> String {
    let Some((first, _)) = after(code, at) else { return String::new() };
    code[first..].iter().take_while(|&&c| is_ident(c)).collect()
}

/// Whether `::` comes right before `at`, white space skipped.
fn path_before(code: &[char], at: usize) -> bool {
    matches!(before(code, at), Some((k, ':')) if k > 0 && code[k - 1] == ':')
}

/// Whether `::` comes right after `at`, white space skipped; the index after it.
fn path_after(code: &[char], at: usize) -> Option<usize> {
    let (k, c) = after(code, at)?;
    (c == ':' && code.get(k + 1) == Some(&':')).then_some(k + 2)
}

/// Each place in a Rust source that reaches the process's stdout, as its 0-based line and why.
/// The ways: a path to a `stdout` function (`std::io::stdout` called, or handed over as a log
/// writer is), `stdout` imported or called bare; a log writer built with no writer of its own
/// (tracing_subscriber's fmt writes to stdout when none is given) or with its test writer (which
/// prints); the descriptor itself (`STDOUT_FILENO`, `from_raw_fd(1)`, `borrow_raw(1)`); and the
/// device files. Comments never count, nor string literals except for the device files. A method
/// or a field named stdout (a child process's) and a variable of that name are not the process's.
fn stdout_ways(src: &str) -> Vec<(usize, String)> {
    let Views { code, text } = views(src);
    let line_of = |at: usize| code[..at].iter().filter(|&&c| c == '\n').count();
    let statement_end = |from: usize| (from..code.len()).find(|&k| code[k] == ';').unwrap_or(code.len());
    let mut found = Vec::new();
    let mut uses = Vec::new();
    let mut i = 0;
    while i < code.len() {
        if !is_ident(code[i]) || (i > 0 && is_ident(code[i - 1])) {
            i += 1;
            continue;
        }
        let end = (i..code.len()).find(|&k| !is_ident(code[k])).unwrap_or(code.len());
        let name: String = code[i..end].iter().collect();
        let dot_before = matches!(before(&code, i), Some((_, '.')));
        let call_after = matches!(after(&code, end), Some((_, '(')));
        match name.as_str() {
            "use" => uses.push(i..statement_end(i)),
            "stdout" if path_before(&code, i) => found.push((line_of(i), "a path to the process's stdout".to_string())),
            "stdout" if uses.iter().any(|u| u.contains(&i)) => found.push((line_of(i), "stdout imported".to_string())),
            "stdout" if call_after && !dot_before && name_before(&code, i) != "fn" => found.push((line_of(i), "stdout called".to_string())),
            "STDOUT_FILENO" => found.push((line_of(i), "the stdout descriptor".to_string())),
            "from_raw_fd" | "borrow_raw" => {
                let args: String = code[end..code.len().min(end + 12)].iter().filter(|c| !c.is_whitespace()).collect();
                if args.starts_with("(1)") {
                    found.push((line_of(i), "descriptor 1, stdout".to_string()));
                }
            }
            "with_test_writer" | "TestWriter" => found.push((line_of(i), "the log's test writer, which prints".to_string())),
            "fmt" | "FmtSubscriber" if !dot_before && name_before(&code, i) != "fn" => {
                let builder = match path_after(&code, end).map(|k| name_after(&code, k)) {
                    _ if name == "FmtSubscriber" => true,
                    Some(next) if next == "init" || next == "try_init" => {
                        found.push((line_of(i), "a log writer on stdout, the default".to_string()));
                        false
                    }
                    Some(next) => ["layer", "Layer", "Subscriber", "SubscriberBuilder"].contains(&next.as_str()),
                    None => call_after && matches!(after(&code, end).and_then(|(k, _)| after(&code, k + 1)), Some((_, ')'))),
                };
                let statement: String = code[i..statement_end(i)].iter().collect();
                if builder && !statement.contains("with_writer") {
                    found.push((line_of(i), "a log writer with no writer of its own, which writes to stdout".to_string()));
                }
            }
            _ => {}
        }
        i = end;
    }
    let text: String = text.iter().collect();
    let devices = [["/dev/", "stdout"].concat(), ["/dev/fd/", "1"].concat()];
    for (n, line) in text.lines().enumerate() {
        for device in &devices {
            let at_device = line.match_indices(device.as_str()).any(|(k, m)| !line[k + m.len()..].starts_with(|c: char| c.is_ascii_digit()));
            if at_device {
                found.push((n, format!("the device {device}")));
            }
        }
    }
    found
}

/// The scan below sees each way a writer reaches stdout, and passes what only looks like one.
/// Seen failing with the old line match (`stdout()` written out) in place of `stdout_ways`: it
/// missed 7 of the 11, the log writer handed `std::io::stdout`, `std::io::stdout` held as a
/// value, the default writer, `fmt::init`, `fmt::layer`, the test writer and a spaced
/// `from_raw_fd( 1 )`.
#[test]
fn the_stdout_scan_sees_each_way_to_stdout_and_nothing_else() {
    let device = format!("let f = std::fs::File::create(\"{}\");", ["/dev/", "stdout"].concat());
    let strays = [
        "fn t() { tracing_subscriber::fmt().with_writer(std::io::stdout).init(); }".to_string(),
        "fn t() {\n    tracing_subscriber::fmt()\n        .with_ansi(false)\n        .init();\n}".to_string(),
        "fn t() { tracing_subscriber::fmt::init(); }".to_string(),
        "use std::io::{\n    stdout,\n    Write as _,\n};\nfn t() { let _ = stdout().write_all(b\"x\"); }".to_string(),
        "fn t() { let out = std::io::stdout; }".to_string(),
        "fn t() { tracing_subscriber::registry().with(fmt::layer()).init(); }".to_string(),
        "fn t() { let f = unsafe { File::from_raw_fd( 1 ) }; }".to_string(),
        "fn t() { tracing_subscriber::fmt().with_test_writer().init(); }".to_string(),
        "async fn t() { let _ = tokio::io::stdout(); }".to_string(),
        "fn t() { let n = libc::STDOUT_FILENO; }".to_string(),
        device,
    ];
    let missed: Vec<&String> = strays.iter().filter(|src| stdout_ways(src).is_empty()).collect();
    assert!(missed.is_empty(), "missed:\n{}", missed.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n---\n"));
    let clean = [
        "fn t() { Command::new(\"x\").stdout(Stdio::piped()).spawn(); }".to_string(),
        "fn t() { let stdout = child.stdout.take().unwrap(); read(stdout); }".to_string(),
        "struct Ended { stdout: String }".to_string(),
        "// std::io::stdout() and tracing_subscriber::fmt::init() in a comment\nfn t() {}".to_string(),
        format!("/* {}, std::io::stdout() */ fn t() {{}}", ["/dev/", "stdout"].concat()),
        "fn t() { let s = \"std::io::stdout()\"; let r = r#\"fmt().init()\"#; }".to_string(),
        "impl fmt::Display for X {\n    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result { write!(f, \"x\") }\n}".to_string(),
        "fn t() { tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).init(); }".to_string(),
        "fn t<'a>(x: &'a str) -> char { let _q = '\"'; let _e = '\\''; 'a' }".to_string(),
        "fn stdout_is_clean() {}".to_string(),
    ];
    for src in &clean {
        assert!(stdout_ways(src).is_empty(), "flagged {:?}:\n{src}", stdout_ways(src));
    }
}

/// Only the command line's `emit` may take the app's stdout outside JSON-RPC.
/// Cargo runs the version script in a separate process at compile time. Its one
/// writer sends build directives to Cargo. Keep scanning that file too.
/// Seen failing with a stray write planted in main.rs, with
/// `.with_writer(std::io::stdout)` planted in main.rs's log setup, and with the writer taken out
/// of cli_call.rs's log setup (each line was named).
#[test]
fn only_the_command_lines_emit_touches_stdout() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut stray = Vec::new();
    let mut in_emit = 0;
    let mut cargo_writers = 0;
    for file in rust_files(&root.join("crates")) {
        let text = std::fs::read_to_string(&file).unwrap();
        let emit = file.ends_with("crates/ps3300-app/src/cli_call.rs").then(|| body_of(&text, "fn emit("));
        let lines: Vec<&str> = text.lines().collect();
        for (n, why) in stdout_ways(&text) {
            if emit.as_ref().is_some_and(|body| body.contains(&n)) {
                in_emit += 1;
            } else if file.ends_with("crates/ps3300-mcp/build.rs")
                && lines[n].trim() == "let mut out = std::io::stdout().lock();"
                && body_of(&text, "fn main()").contains(&n)
            {
                cargo_writers += 1;
            } else {
                stray.push(format!("{}:{}: {why}: {}", file.display(), n + 1, lines.get(n).map_or("", |l| l.trim())));
            }
        }
    }
    assert!(stray.is_empty(), "stdout reached outside cli_call.rs's emit:\n{}", stray.join("\n"));
    assert!(in_emit > 0, "emit itself takes stdout, so the scan looks where the writer is");
    assert_eq!(cargo_writers, 1, "only the build script's Cargo directive writer");
}
