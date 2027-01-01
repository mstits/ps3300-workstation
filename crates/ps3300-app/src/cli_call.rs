//! The command line: every MCP tool, resource and the tool list from a shell, through the same
//! bridge `--mcp-stdio` serves (`ps3300_mcp::stdio::BridgeClient`). A call goes to the window when
//! one answers on `--port`, else to a headless engine in this process, which drives the synth only
//! once it holds the MIDI lock.
//!
//! - `ps3300 call <tool> [json | - | @file] [--wait]`: one tool call.
//! - `ps3300 tools`: each tool with the first sentence of its description.
//! - `ps3300 read <uri>`: one resource.
//! - Short forms, each a fixed rewrite to a call ([`plan`]): `panic`, `status`, `load <preset>`,
//!   `play <notes>`, `undo [n]`, `jobs` and `job <id> [--cancel]`.
//!
//! The answer goes to stdout as JSON, indented when stdout is a terminal, through [`emit`], the one
//! function in the workspace that writes stdout (`tests/stdio_clean.rs` scans for any other).
//! `--mcp-stdio` never comes here: a subcommand given with it is refused before anything runs.
//! Refusals, errors and notes go to stderr, and the exit code says how it went: [`EXIT_OK`],
//! [`EXIT_FAILED`], [`EXIT_USAGE`], or 128 plus a signal's number.
//!
//! A call that starts a job (its answer carries a `job_id` the call did not name) returns at once
//! when the window runs the job, or with `--wait` follows it with get_job to its end. A job on the
//! headless engine ends with this process, so the call always follows it to its end.
//!
//! What a call plays on the headless engine after its answer (a chord, a trajectory, a MIDI file)
//! would stop with the process too. So once the answer is printed, the command stays until the
//! engine plays nothing and the patch's release has rung out ([`BridgeClient::until_quiet`]),
//! and says so on stderr. In the window it plays on after the command ends.
//!
//! The ways a call ends, each with the headless engine stopped before the process exits (its MIDI
//! worker releases what it holds on the synth on the way out):
//! - the answer, or the end of the job it follows, then the end of what it plays: the client is
//!   closed;
//! - a refusal or a failure on the way: the same;
//! - SIGINT (Ctrl-C), SIGTERM or SIGHUP, before the answer or while what it plays goes on: the
//!   job it follows, or else the one the headless engine runs, gets cancel_job, then the synth
//!   gets PANIC, both through the bridge so they reach the side the call went to; then the client
//!   is closed and the process exits with 128 plus the signal's number. A second signal before
//!   that ends the process at once, the way a signal ends every other mode (`exit_for_signal`,
//!   which stops every engine in the process);
//! - a panic: the client's drop guard stops the headless engine.
//!
//! A window opened while the headless engine plays is not handed the synth mid-note: the bridge is
//! asked nothing more, so the window comes up offline and takes the synth once the command has
//! closed and let go of the MIDI lock.
//!
//! The call does not run the startup sweep of old takes: it is not a serving mode, and the window
//! or a stdio session sweeps when it starts.

use std::io::{IsTerminal as _, Read as _, Write as _};
use std::time::Duration;

use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::jobs::HEADLESS_PREFIX;
use ps3300_mcp::server::RETIRED_TOOLS;
use ps3300_mcp::stdio::{BridgeClient, StdioOptions};
use serde_json::{Map, Value, json};

/// The call answered, and a job it followed ended done.
const EXIT_OK: i32 = 0;
/// The tool answered with an error, a job the call followed ended any other way, or no answer
/// came.
const EXIT_FAILED: i32 = 1;
/// The command itself was wrong: a tool no one serves, arguments that are not a JSON object, a
/// file that cannot be read, a subcommand given with a mode of its own. clap's own usage errors
/// exit with 2 as well.
const EXIT_USAGE: i32 = 2;

/// The name this client gives the bridge. The headless engine shows it for the holder of
/// control; the window does not, since the bridge reaches it on a connection of its own.
const CLIENT_NAME: &str = "ps3300 command line";

/// How often get_job is asked while a call follows a job.
const FOLLOW_EVERY: Duration = Duration::from_millis(250);

/// The subcommands. Options such as `--port` and `--no-midi` go before the subcommand.
#[derive(Debug, clap::Subcommand)]
pub(crate) enum Command {
    /// Run one tool and print its answer as JSON.
    Call {
        /// The tool's name, as `ps3300 tools` lists it.
        tool: String,
        /// Its arguments as a JSON object; `-` reads them from stdin and @FILE from a file. Default {}.
        #[arg(value_name = "JSON | - | @FILE")]
        arguments: Option<String>,
        /// Wait for a job the window runs to end, and print how it ended. A job that runs here is always waited for.
        #[arg(long)]
        wait: bool,
    },
    /// List every tool with the first sentence of its description.
    Tools,
    /// Read a resource, such as ps3300://live/patch.
    Read {
        /// The resource's address.
        uri: String,
    },
    /// Stop every note now: all notes off, and any trajectory or MIDI file stopped.
    Panic,
    /// The synth's state and the live patch.
    Status,
    /// Load a preset by its name or file name.
    Load {
        /// The preset. Quotes are not needed: `load Pure Filtered Sine` works.
        #[arg(required = true, num_args = 1..)]
        preset: Vec<String>,
    },
    /// Play notes together as a chord for 2 s. With no window open, the command stays until the chord and its release end.
    Play {
        /// MIDI numbers or note names: C4 is middle C (60); F#3 and Bb4 work too.
        #[arg(required = true, num_args = 1..)]
        notes: Vec<String>,
    },
    /// Undo the last edit, or the last N.
    Undo {
        /// How many steps, 1 to 20. Default 1.
        steps: Option<u8>,
    },
    /// List the jobs kept: each one running, and each that ended in the last 10 minutes.
    Jobs,
    /// Read one job, or stop it.
    Job {
        /// The id a job's tool gave back, such as job-3.
        id: String,
        /// Stop it. This sends the same PANIC as `ps3300 panic`.
        #[arg(long)]
        cancel: bool,
    },
}

/// What a subcommand asks the bridge for.
#[derive(Debug, PartialEq)]
enum Plan {
    /// A tool call; `wait` follows a job the window runs to its end.
    Call { tool: String, arguments: Map<String, Value>, wait: bool },
    Tools,
    Read(String),
}

/// What there is to say once the bridge has answered.
enum Outcome {
    /// What to print, and the exit code.
    Answer(Output, i32),
    /// Why there is no answer, for stderr; the exit code is [`EXIT_FAILED`].
    Failed(String),
}

/// What [`emit`] writes.
enum Output {
    Json(Value),
    /// Text as it is, such as a resource written in Markdown.
    Text(String),
}

/// Run `command` with the options `cli` holds, then exit with its code. Every path out of the
/// call has closed the bridge, or stopped its engine, before the exit.
pub(crate) fn run(cli: crate::Cli, command: Command) -> ! {
    init_tracing();
    let code = match prepare(cli, command) {
        Err(why) => {
            eprintln!("ps3300: {why}");
            EXIT_USAGE
        }
        Ok((opts, plan)) => match tokio::runtime::Runtime::new() {
            Ok(rt) => crate::run_then_stop(rt, execute(opts, plan), crate::STDIO_STOP_WAIT),
            Err(e) => {
                eprintln!("ps3300: the command could not start ({e})");
                EXIT_FAILED
            }
        },
    };
    std::process::exit(code)
}

/// Logs go to stderr, as in every mode, at warn unless RUST_LOG says otherwise, so a call's
/// stderr holds what went wrong rather than the engine's start.
fn init_tracing() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).with_env_filter(filter).init();
}

/// The bridge's options and the plan, or why the command cannot run: everything checked here
/// runs before a bridge exists, so a mistake reaches neither the window nor the synth.
fn prepare(mut cli: crate::Cli, command: Command) -> Result<(StdioOptions, Plan), String> {
    let modes = [(cli.mcp_stdio, "--mcp-stdio"), (cli.headless, "--headless"), (cli.spike.is_some(), "--spike"), (cli.hub_soak.is_some(), "--hub-soak")];
    if let Some((_, flag)) = modes.iter().find(|(on, _)| *on) {
        return Err(format!("{flag} starts a mode of its own, and a subcommand runs without one. Leave out {flag}"));
    }
    let plan = plan(command)?;
    if let Plan::Call { tool, .. } = &plan
        && !known_tool(tool)
    {
        return Err(format!("no tool is named {tool}. `ps3300 tools` lists every tool"));
    }
    let home = crate::settings_home(&mut cli);
    cli.profile = crate::resolve_profile(&cli)?;
    Ok((crate::stdio_options(&cli, &home), plan))
}

/// A tool this build serves, or one it retired, which the bridge refuses with the tool to call
/// instead.
fn known_tool(name: &str) -> bool {
    Ps3300McpServer::tool_definitions().iter().any(|t| t.name == name) || RETIRED_TOOLS.iter().any(|(retired, _)| *retired == name)
}

/// The subcommand as a request: `call`, `tools` and `read` as they are, and each short form as the
/// tool call it stands for.
fn plan(command: Command) -> Result<Plan, String> {
    let call = |tool: &str, arguments: Value| Plan::Call { tool: tool.to_string(), arguments: object(arguments), wait: false };
    Ok(match command {
        Command::Call { tool, arguments, wait } => Plan::Call { tool, arguments: read_arguments(arguments.as_deref())?, wait },
        Command::Tools => Plan::Tools,
        Command::Read { uri } => Plan::Read(uri),
        Command::Panic => call("stop_trajectory_and_panic", json!({})),
        Command::Status => call("get_synth_status_and_patch", json!({})),
        Command::Load { preset } => call("load_preset", json!({ "name": preset.join(" ") })),
        Command::Play { notes } => {
            let notes = notes.iter().flat_map(|n| n.split([',', ' ']).filter(|n| !n.is_empty()).map(str::to_string).collect::<Vec<_>>());
            let midi = notes.map(|n| note_number(&n)).collect::<Result<Vec<_>, _>>()?;
            call("audition_chord", json!({ "midi_notes": midi }))
        }
        Command::Undo { steps } => match steps {
            Some(n) => call("undo_or_redo", json!({ "direction": "undo", "steps": n })),
            None => call("undo_or_redo", json!({ "direction": "undo" })),
        },
        Command::Jobs => call("get_job", json!({})),
        Command::Job { id, cancel: false } => call("get_job", json!({ "job_id": id })),
        Command::Job { id, cancel: true } => call("cancel_job", json!({ "job_id": id })),
    })
}

/// A JSON object's fields; an empty map for anything else.
fn object(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// The arguments of `call`: none is `{}`, `-` reads stdin, `@FILE` reads the file, anything else
/// is the JSON itself. They must be a JSON object.
fn read_arguments(given: Option<&str>) -> Result<Map<String, Value>, String> {
    let text = match given {
        None => return Ok(Map::new()),
        Some("-") => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text).map_err(|e| format!("the arguments could not be read from stdin ({e})"))?;
            text
        }
        Some(path) if path.starts_with('@') => {
            std::fs::read_to_string(&path[1..]).map_err(|e| format!("the arguments could not be read from {} ({e})", &path[1..]))?
        }
        Some(text) => text.to_string(),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(other) => Err(format!("the arguments must be a JSON object, such as {{\"name\": \"Pure Filtered Sine\"}}, not {other}")),
        Err(e) => Err(format!("the arguments are not JSON ({e}). Give an object, such as {{\"name\": \"Pure Filtered Sine\"}}")),
    }
}

/// A note as a MIDI number: a number from 0 to 127, or a name with its octave, C4 being middle C
/// (60): a letter A to G, then any number of # and b, then the octave, -1 to 9.
fn note_number(text: &str) -> Result<u8, String> {
    let bad = || format!("{text} is not a note. Give a MIDI number from 0 to 127, or a name such as C4 (middle C), F#3 or Bb4");
    let t = text.trim();
    if let Ok(n) = t.parse::<u8>() {
        return if n <= 127 { Ok(n) } else { Err(bad()) };
    }
    let mut chars = t.chars();
    let class: i32 = match chars.next().map(|c| c.to_ascii_uppercase()) {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => return Err(bad()),
    };
    let rest = chars.as_str();
    let accidentals = rest.len() - rest.trim_start_matches(['#', 'b']).len();
    let shift: i32 = rest[..accidentals].chars().map(|c| if c == '#' { 1 } else { -1 }).sum();
    let octave: i8 = rest[accidentals..].parse().map_err(|_| bad())?;
    let midi = (i32::from(octave) + 1) * 12 + class + shift;
    u8::try_from(midi).ok().filter(|n| *n <= 127).ok_or_else(bad)
}

/// The first sentence of a tool's description: up to the first ". " that does not close "e.g.".
fn first_sentence(description: &str) -> &str {
    let end = description.match_indices(". ").map(|(i, _)| i).find(|&i| !description[..i].ends_with("e.g")).unwrap_or(description.len());
    description[..end].trim_end_matches('.')
}

/// SIGINT, SIGTERM and SIGHUP, listened for from when this is made until the process ends. One set
/// of listeners serves the first signal and a second one during the stop. A listener made after a
/// signal was delivered never sees it (each one starts from the count of signals already sent),
/// and once listened for, a signal no longer ends the process by its default action, so a second
/// Ctrl-C sent between two sets of listeners would be lost. `--mcp-stdio` uses it too.
#[cfg(unix)]
pub(crate) struct Signals(Vec<(tokio::signal::unix::Signal, &'static str, i32)>);

#[cfg(unix)]
impl Signals {
    /// Start listening; this must run inside the runtime. A signal that cannot be listened for
    /// keeps its default action, and the log says so.
    pub(crate) fn listen() -> Self {
        use tokio::signal::unix::{SignalKind, signal};
        let mut listening = Vec::new();
        for (kind, name) in [(SignalKind::interrupt(), "SIGINT"), (SignalKind::terminate(), "SIGTERM"), (SignalKind::hangup(), "SIGHUP")] {
            match signal(kind) {
                Ok(on) => listening.push((on, name, kind.as_raw_value())),
                Err(e) => tracing::warn!("{name} cannot be listened for ({e}): it ends this command at once, with no PANIC"),
            }
        }
        Self(listening)
    }

    /// The next signal by name and number, counting one delivered while nothing waited. Dropping
    /// this future loses no signal.
    pub(crate) async fn next(&mut self) -> (&'static str, i32) {
        std::future::poll_fn(|cx| {
            for (on, name, number) in &mut self.0 {
                if on.poll_recv(cx).is_ready() {
                    return std::task::Poll::Ready((*name, *number));
                }
            }
            std::task::Poll::Pending
        })
        .await
    }
}

/// Ctrl-C alone where there are no Unix signals, listened for anew by each wait.
#[cfg(not(unix))]
pub(crate) struct Signals;

#[cfg(not(unix))]
impl Signals {
    pub(crate) fn listen() -> Self {
        Self
    }

    pub(crate) async fn next(&mut self) -> (&'static str, i32) {
        match crate::stop_signal().await {
            Ok(signal) => signal,
            Err(e) => {
                tracing::warn!("Ctrl-C cannot be listened for ({e}): it ends this command at once, with no PANIC");
                std::future::pending().await
            }
        }
    }
}

/// Serve the bridge, run the plan on it, say how it went, wait while the headless engine plays
/// what the call started ([`hold`]), and close it; a signal on the way takes [`stop`] instead.
///
/// The signals are listened for before the bridge exists, so no signal from the first request on
/// ends the process by its default action, which would leave the headless engine's notes held.
/// Each select is biased to look at them first.
async fn execute(opts: StdioOptions, plan: Plan) -> i32 {
    let stop_wait = opts.waits.stop_call;
    let mut signals = Signals::listen();
    let client = tokio::select! {
        biased;
        (name, number) = signals.next() => {
            eprintln!("ps3300: {name}: stopped before anything was sent");
            return 128 + number;
        }
        opened = BridgeClient::open(opts, CLIENT_NAME) => match opened {
            Ok(client) => client,
            Err(e) => {
                eprintln!("ps3300: {e:#}");
                return EXIT_FAILED;
            }
        },
    };
    // The job the call follows. It lives here, not in the call's future, so the stop below still
    // has it once a signal has dropped that future.
    let mut followed = None;
    let ended = tokio::select! {
        biased;
        signal = signals.next() => Err(signal),
        outcome = drive(&client, plan, &mut followed) => Ok(outcome),
    };
    let code = match ended {
        Ok(outcome) => outcome.report(),
        Err((name, number)) => {
            stop(client, followed, signals, name, stop_wait).await;
            return 128 + number;
        }
    };
    // The answer is out; what the call plays on the headless engine goes on until it ends, and
    // a signal meanwhile stops it the same way. No job is followed any more, so none is named.
    let held = tokio::select! {
        biased;
        signal = signals.next() => Err(signal),
        () = hold(&client) => Ok(()),
    };
    if let Err((name, number)) = held {
        stop(client, None, signals, name, stop_wait).await;
        return 128 + number;
    }
    client.end_session().await;
    code
}

/// Keep the bridge open while its headless engine plays what the call started and while the
/// patch's release rings ([`BridgeClient::until_quiet`]), saying on stderr what plays and for how
/// long. Returns at once when the call went to the window or nothing plays.
async fn hold(client: &BridgeClient) {
    if let Some(playing) = client.still_playing() {
        eprintln!(
            "ps3300: playing {} for {:.1} s more. This command schedules MIDI and waits for release. Sound requires a connected PS-3300. Ctrl-C stops it and sends PANIC",
            playing.what,
            playing.left.as_secs_f32()
        );
    }
    client.until_quiet().await;
}

/// The plan's request, and for a call that starts a job the job's end when the call follows it.
/// `followed` is set before the first get_job, so a signal from then on cancels that job.
async fn drive(client: &BridgeClient, plan: Plan, followed: &mut Option<String>) -> Outcome {
    let (tool, arguments, wait) = match plan {
        Plan::Tools => {
            return match client.tools().await {
                Ok(tools) => {
                    let lines = tools.iter().map(|(name, description)| (name.clone(), Value::String(first_sentence(description).to_string())));
                    Outcome::Answer(Output::Json(Value::Object(lines.collect())), EXIT_OK)
                }
                Err(e) => Outcome::Failed(format!("the tools could not be listed: {e}")),
            };
        }
        Plan::Read(uri) => {
            return match client.read(&uri).await {
                Ok(contents) => Outcome::Answer(resource_output(contents), EXIT_OK),
                Err(e) => Outcome::Failed(format!("{uri}: {e}")),
            };
        }
        Plan::Call { tool, arguments, wait } => (tool, arguments, wait),
    };
    // A tool that takes a job_id (get_job, cancel_job, update_policy, search_propose) answers
    // about a job that runs already, and so starts none.
    let names_a_job = arguments.contains_key("job_id");
    let result = match client.call(&tool, arguments).await {
        Ok(result) => result,
        Err(e) => return Outcome::Failed(format!("{tool}: {e}")),
    };
    if result["isError"] == json!(true) {
        return Outcome::Failed(format!("{tool}: {}", text_of(&result)));
    }
    let answer = answer_of(&result);
    let Some(id) = answer["job_id"].as_str().filter(|_| !names_a_job).map(str::to_string) else {
        return Outcome::Answer(Output::Json(answer), EXIT_OK);
    };
    if id.starts_with(HEADLESS_PREFIX) {
        eprintln!("ps3300: waiting for job {id} to end: it runs in this command and stops when the command does. Ctrl-C cancels it and sends PANIC");
    } else if wait {
        eprintln!("ps3300: waiting for job {id} in the window to end. Ctrl-C cancels it and sends PANIC");
    } else {
        eprintln!("ps3300: job {id} runs in the window. `ps3300 job {id}` reads it, and `ps3300 job {id} --cancel` stops it");
        return Outcome::Answer(Output::Json(answer), EXIT_OK);
    }
    *followed = Some(id.clone());
    follow(client, &id).await
}

/// Ask get_job for `id` every [`FOLLOW_EVERY`] until it reads running or cancelling no longer,
/// and give that last answer.
async fn follow(client: &BridgeClient, id: &str) -> Outcome {
    loop {
        let job = match client.call("get_job", object(json!({ "job_id": id }))).await {
            Ok(job) if job["isError"] == json!(true) => return Outcome::Failed(format!("job {id}: {}", text_of(&job))),
            Ok(job) => answer_of(&job),
            Err(e) => return Outcome::Failed(format!("job {id} could not be read: {e}")),
        };
        match job["state"].as_str() {
            Some("running" | "cancelling") => tokio::time::sleep(FOLLOW_EVERY).await,
            state => {
                let done = state == Some("done") && job["result"]["is_error"] != json!(true);
                if !done {
                    eprintln!("ps3300: job {id} ended {}", state.unwrap_or("without a state"));
                }
                return Outcome::Answer(Output::Json(job), if done { EXIT_OK } else { EXIT_FAILED });
            }
        }
    }
}

/// The stop for a signal: cancel_job for the job the call follows, else for the one the headless
/// engine runs, then PANIC, each through the bridge and each given at most `wait`, then close the
/// bridge. A second signal meanwhile, on the same listeners as the first, ends the process at
/// once through `exit_for_signal`.
///
/// Two gaps, where the call was stopped after its request went out and before its answer came:
/// a job the window started for it is not cancelled, since its id never came back, and a job the
/// headless engine starts only after the check below is not either. The PANIC that follows stops
/// the window's take before its next note, and the bridge's close stops the headless engine, so
/// nothing is left sounding in either.
async fn stop(client: BridgeClient, followed: Option<String>, mut signals: Signals, signal: &str, wait: Duration) {
    let steps = async {
        if let Some(id) = followed.or_else(|| client.headless_job()) {
            let cancelled = tokio::time::timeout(wait, client.call("cancel_job", object(json!({ "job_id": id })))).await;
            say_stopped(signal, &format!("cancel_job {id}"), cancelled);
        }
        let panic = tokio::time::timeout(wait, client.call("stop_trajectory_and_panic", Map::new())).await;
        say_stopped(signal, "PANIC", panic);
        client.end_session().await;
    };
    tokio::select! {
        biased;
        (name, number) = signals.next() => crate::exit_for_signal(name, number),
        () = steps => {}
    }
}

/// One line on stderr for a step of [`stop`]: done, refused (with the tool's words) or not
/// answered within its wait.
fn say_stopped(signal: &str, step: &str, answer: Result<Result<Value, String>, tokio::time::error::Elapsed>) {
    match answer {
        Ok(Ok(result)) if result["isError"] != json!(true) => eprintln!("ps3300: {signal}: {step} done"),
        Ok(Ok(result)) => eprintln!("ps3300: {signal}: {step} refused: {}", text_of(&result)),
        Ok(Err(e)) => eprintln!("ps3300: {signal}: {step} failed: {e}"),
        Err(_) => eprintln!("ps3300: {signal}: {step} not answered in time; if the synth still sounds, turn its volume down"),
    }
}

impl Outcome {
    /// Print the answer, or say why there is none; the exit code.
    fn report(self) -> i32 {
        match self {
            Outcome::Answer(output, code) => match emit(&output) {
                Ok(()) => code,
                Err(e) => {
                    eprintln!("ps3300: the answer could not be written ({e})");
                    EXIT_FAILED
                }
            },
            Outcome::Failed(why) => {
                eprintln!("ps3300: {why}");
                EXIT_FAILED
            }
        }
    }
}

/// The text of a tool result's text blocks, one per line.
fn text_of(result: &Value) -> String {
    let blocks = result["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
}

/// A tool's answer as the command prints it: the JSON in its one text block (or that text as a
/// JSON string when it is not JSON), else the whole result as MCP sends it, images included.
fn answer_of(result: &Value) -> Value {
    match result["content"].as_array().map(Vec::as_slice) {
        Some([block]) if block["type"] == "text" => {
            let text = block["text"].as_str().unwrap_or_default();
            serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
        }
        _ => result.clone(),
    }
}

/// A resource as the command prints it: one JSON text as JSON, one other text as it is, else
/// every part as MCP sends it.
fn resource_output(read: Value) -> Output {
    if let Some([part]) = read["contents"].as_array().map(Vec::as_slice)
        && let Some(text) = part["text"].as_str()
    {
        let json = part["mimeType"].as_str().is_some_and(|m| m.contains("json"));
        return match serde_json::from_str(text) {
            Ok(v) if json => Output::Json(v),
            _ => Output::Text(text.to_string()),
        };
    }
    Output::Json(read)
}

/// Write `output` to stdout: the one function in the workspace that writes there. JSON is
/// indented when stdout is a terminal and on one line otherwise; text goes as it is. A reader that
/// has gone (`| head`) is not an error.
fn emit(output: &Output) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut text = match output {
        Output::Json(v) if stdout.is_terminal() => serde_json::to_string_pretty(v)?,
        Output::Json(v) => serde_json::to_string(v)?,
        Output::Text(t) => t.clone(),
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let mut out = stdout.lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        written => written,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;

    fn parse(args: &[&str]) -> Result<crate::Cli, clap::Error> {
        crate::Cli::try_parse_from(std::iter::once("ps3300").chain(args.iter().copied()))
    }

    fn planned(args: &[&str]) -> Result<Plan, String> {
        let command = parse(args).map_err(|e| e.to_string())?.command.expect("a subcommand");
        plan(command)
    }

    fn call(tool: &str, arguments: Value, wait: bool) -> Plan {
        Plan::Call { tool: tool.into(), arguments: object(arguments), wait }
    }

    /// Each short form is a fixed call to a tool this build serves.
    #[test]
    fn each_short_form_is_a_call_to_a_tool() {
        let cases = [
            (&["panic"][..], call("stop_trajectory_and_panic", json!({}), false)),
            (&["status"], call("get_synth_status_and_patch", json!({}), false)),
            (&["load", "Pure", "Filtered", "Sine"], call("load_preset", json!({"name": "Pure Filtered Sine"}), false)),
            (&["load", "Pure Filtered Sine"], call("load_preset", json!({"name": "Pure Filtered Sine"}), false)),
            (&["play", "C4", "E4", "67"], call("audition_chord", json!({"midi_notes": [60, 64, 67]}), false)),
            (&["play", "C4,Eb4,G4"], call("audition_chord", json!({"midi_notes": [60, 63, 67]}), false)),
            (&["undo"], call("undo_or_redo", json!({"direction": "undo"}), false)),
            (&["undo", "3"], call("undo_or_redo", json!({"direction": "undo", "steps": 3}), false)),
            (&["jobs"], call("get_job", json!({}), false)),
            (&["job", "job-3"], call("get_job", json!({"job_id": "job-3"}), false)),
            (&["job", "job-3", "--cancel"], call("cancel_job", json!({"job_id": "job-3"}), false)),
        ];
        for (args, want) in cases {
            let got = planned(args).unwrap();
            assert_eq!(got, want, "{args:?}");
            let Plan::Call { tool, .. } = got else { unreachable!() };
            assert!(Ps3300McpServer::tool_definitions().iter().any(|t| t.name == tool), "{args:?}: {tool} is a tool");
        }
        assert_eq!(planned(&["call", "measure", r#"{"notes": [{"midi": 69}]}"#, "--wait"]).unwrap(), call("measure", json!({"notes": [{"midi": 69}]}), true));
        assert_eq!(planned(&["call", "get_job"]).unwrap(), call("get_job", json!({}), false));
        assert_eq!(planned(&["tools"]).unwrap(), Plan::Tools);
        assert_eq!(planned(&["read", "ps3300://live/patch"]).unwrap(), Plan::Read("ps3300://live/patch".into()));
    }

    /// Note names read as scientific pitch, C4 being middle C, as the keyboard's 48 (C3) to 96
    /// (C7) are named in the tools.
    #[test]
    fn note_names_read_as_midi_numbers() {
        for (name, want) in [("C4", 60), ("c4", 60), ("A4", 69), ("C3", 48), ("C7", 96), ("F#3", 54), ("Bb4", 70), ("Cb4", 59), ("B#3", 60), ("C-1", 0), ("G9", 127), ("0", 0), ("127", 127)] {
            assert_eq!(note_number(name), Ok(want), "{name}");
        }
        for bad in ["H4", "C", "C10", "G#9", "128", "", "C4x", "Cbb-1", "-3"] {
            assert!(note_number(bad).is_err(), "{bad}");
        }
    }

    /// The arguments of `call` must be a JSON object.
    #[test]
    fn arguments_must_be_a_json_object() {
        assert_eq!(read_arguments(None), Ok(Map::new()));
        assert_eq!(read_arguments(Some(r#"{"a": 1}"#)), Ok(object(json!({"a": 1}))));
        assert!(read_arguments(Some("{not json")).unwrap_err().contains("not JSON"));
        assert!(read_arguments(Some("[1, 2]")).unwrap_err().contains("must be a JSON object"));
        assert!(read_arguments(Some("@/no/such/file.json")).unwrap_err().contains("/no/such/file.json"));
    }

    /// A subcommand runs on its own, never as part of another mode: `--mcp-stdio` with one is
    /// refused before any bridge exists, so it never prints an answer on the JSON-RPC stream.
    #[test]
    fn a_subcommand_is_refused_with_a_mode_of_its_own() {
        for mode in [&["--mcp-stdio"][..], &["--headless"], &["--hub-soak", "5"]] {
            let args: Vec<&str> = mode.iter().copied().chain(["status"]).collect();
            let mut cli = parse(&args).unwrap();
            let command = cli.command.take().unwrap();
            let why = prepare(cli, command).err().unwrap_or_default();
            assert!(why.contains(mode[0]) && why.contains("Leave out"), "{args:?}: {why}");
        }
    }

    /// A tool's first sentence, the guide's own rule for the core profile's hidden list.
    #[test]
    fn the_first_sentence_does_not_stop_at_eg() {
        assert_eq!(first_sentence("Play a chord, e.g. C major. Then more."), "Play a chord, e.g. C major");
        assert_eq!(first_sentence("One sentence."), "One sentence");
    }

    /// The answer printed is the JSON a tool sends in its text, and the whole result when it sends
    /// more than one block.
    #[test]
    fn the_answer_is_the_tools_json() {
        let one = json!({"content": [{"type": "text", "text": "{\"stopped\": true}"}], "isError": false});
        assert_eq!(answer_of(&one), json!({"stopped": true}));
        let plain = json!({"content": [{"type": "text", "text": "plain words"}]});
        assert_eq!(answer_of(&plain), json!("plain words"));
        let two = json!({"content": [{"type": "text", "text": "{}"}, {"type": "image", "data": "AA==", "mimeType": "image/png"}]});
        assert_eq!(answer_of(&two), two);
    }

    /// A SIGINT sent to this process from outside while nothing waits on the listeners, as a
    /// second Ctrl-C between the first one's wait and the stop's, is still seen by the next wait.
    /// Seen failing with `next` making listeners of its own each time (the second wait never
    /// ended).
    #[cfg(unix)]
    #[tokio::test]
    async fn a_signal_sent_between_two_waits_is_seen_by_the_second() {
        let mut signals = Signals::listen();
        let interrupt = || {
            let sent = std::process::Command::new("kill").args(["-INT", &std::process::id().to_string()]).status().unwrap();
            assert!(sent.success(), "kill -INT failed");
        };
        interrupt();
        let first = tokio::time::timeout(Duration::from_secs(5), signals.next()).await.ok();
        assert_eq!(first, Some(("SIGINT", 2)), "the first wait saw the signal");
        interrupt();
        // Long enough for the runtime to take the signal in while no wait is pending.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let second = tokio::time::timeout(Duration::from_secs(5), signals.next()).await.ok();
        assert_eq!(second, Some(("SIGINT", 2)), "the signal sent between the waits was lost");
    }
}
