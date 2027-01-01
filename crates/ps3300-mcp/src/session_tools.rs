//! record_session and replay_session: long-form recordings of a playing session, with a manifest
//! that can run it again. They sit on their own router (`session_router`), joined to the main one
//! in `server.rs`.
//!
//! Every tool call that plays or changes the patch is noted in the server's event log
//! (`EventLog`, fed by `call_tool` for every session) with its arguments and when it started.
//! record_session start opens a `ps3300_audio::FileTake` per stem: the hub's synth input, the mic
//! input when it is open, and any further channels of an input device the call names, each
//! streamed to a WAV under `<data dir>/ps3300/recordings/sessions/<name>/` through the save jail.
//! stop writes `manifest.json` beside them: the unit, its firmware and MIDI mode, the tuning
//! calibration in use and its age, the patch at the start and the end, the stems, and every
//! logged call in the window with its offset from the first recorded sample, plus the presets
//! loaded and the trajectories and policies run.
//!
//! A start runs on a task of its own and a stop on a thread of its own, and each ends one way
//! whatever the caller does. A start whose caller goes away before the answer is undone, files and
//! all. A stop runs until the manifest is written, and a second stop meanwhile waits for it and
//! gets its answer. The window and `--headless` wait for both before the program ends
//! (`close_recorder`). A start or stop that panics, or a start the runtime drops, leaves the
//! recorder idle and its files where they are (`Unwedge`). A recording that never began leaves no
//! file, a take whose writer failed included (`FileTake::discard`).
//!
//! The synth's audio interface gives one mono input with the mix of all three panels, so a stem
//! per panel needs a device with more channels, one per panel output, named in `stems`. How many
//! inputs the microAUDIO offers is not measured (roadmap open question 13).
//!
//! replay_session runs a manifest again as a job: an optional calibrate_tuning on its own
//! calibration patch, the start patch (keeping a fresh calibration's FINE and TEMPERAMENT), a wait
//! until the synth input is quiet, then each replayable call at its offset, through the tool
//! router, while a new take records.
//! The compare_gesture score needs an uninterrupted replay, the same synth input
//! throughout, and two synth files without a reported loss, input fault or recording
//! limit. Both files survive a refused comparison. A replay never writes a slot, and no file but its
//! own take: a call that only saves is left out, and one that saves beside what it does is made
//! without that part (`replay_arguments`). Being a job, it starts no other (`unreplayable`). It goes on
//! past a call that is refused, and its end says how many were and why the first was (`refusals`).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_audio::hub::{OPEN_TIMEOUT, SOAK_RATE_TOLERANCE, STALL_AFTER};
use ps3300_audio::looper::Looper;
use ps3300_audio::{AudioHub, FileTake, FileTakeSummary, HubInput, HubStats, Role, wav};
use ps3300_core::cc::PANEL_NAMES;
use ps3300_core::performance::Store as Performances;
use ps3300_core::save_jail::{SaveJail, write_replacing};
use ps3300_core::curves::Range;
use ps3300_core::pot_law::PotLaw;
use ps3300_core::scala::{self, TuningCorrection};
use ps3300_core::semantic::{PartialSemanticPatch, SemanticPatch};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, JsonObject};
use rmcp::schemars::{self, JsonSchema};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, tool, tool_router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tracing::instrument::WithSubscriber;

use crate::clock::unix_ms;
use crate::jobs::JobFuture;
use crate::measure::{self, Clip};
use crate::server::{CalibrateTuningParams, JOB_TOOLS, Ps3300McpServer, Use, fail, ok};

/// Longest session, seconds: each stem stops writing here. One hour is the length the hub ran
/// without a dropped buffer in the Phase 1 soak (61 min, reference/measured-response.md).
pub const MAX_SESSION_S: u64 = 3600;
/// Most extra stems a session takes besides the synth and the mic.
pub const MAX_EXTRA_STEMS: usize = 6;
/// Most calls the event log keeps; older ones are dropped first.
pub const MAX_EVENTS: usize = 4096;
/// Most memory one logged call's arguments may take, by [`weight`]. Larger ones are not kept.
pub const MAX_CALL_BYTES: usize = 16 << 20;
/// Most memory the event log's arguments take together; older calls are dropped first.
pub const MAX_LOG_BYTES: usize = 64 << 20;
/// Longest stretch of a replay scored against the session, seconds: the pitch path is read every
/// 5 ms with one FFT per frame, and the synth input ran at 192 kHz in the soak.
pub const MAX_COMPARE_S: f64 = 300.0;
/// How long record_session start waits for each stem's file to hold its first samples.
const WRITING_TIMEOUT: Duration = Duration::from_secs(2);
/// A replay's take starts once the newest `QUIET_SPAN` of the synth input is quiet against the
/// input's floor (`is_quiet`), so a patch-change thump or a release tail is not in it. The span
/// is also the least wait, so a thump that lands just after the last edit is seen.
pub(crate) const QUIET_SPAN: Duration = Duration::from_millis(300);
/// The span's median 10 ms window may sit this far over the floor. In the 2026-12-10 takes the
/// median of a silent 300 ms sat at most 2.85 dB over the floor; a release tail is smooth, so its
/// median is near its loudest and this is what holds a take back.
const QUIET_DB: f32 = 6.0;
/// The span's loudest 10 ms window may sit this far over the floor. The loudest window of a
/// silent 300 ms in the same takes sat 4.2 to 9.8 dB over it (median about 6), and the
/// calibrations at true silence read 4.0 and 4.1 dB, so a 6 dB bar on the loudest window waited
/// out its 6 s over silence (cal1 sat at 6.5 dB) and passed silence with 2 dB to spare.
const QUIET_PEAK_DB: f32 = 15.0;
/// Longest wait for that quiet; the take then starts anyway and the report says so.
const QUIET_MAX_WAIT: Duration = Duration::from_secs(6);
/// The manifest's format name and version.
pub const MANIFEST_FORMAT: &str = "ps3300-session";
pub const MANIFEST_VERSION: u32 = 1;
const MANIFEST_FILE: &str = "manifest.json";
const SYNTH_STEM: &str = "synth";
const MIC_STEM: &str = "mic";
/// The software vocoder's sound, recorded whenever one runs as the recording starts.
pub(crate) const VOCODER_STEM: &str = "vocoder";
/// The looper's sound where it is heard, kept when anything was looped.
pub(crate) const LOOP_STEM: &str = "loop";
/// The names an extra stem cannot have.
const OWN_STEMS: [&str; 4] = [SYNTH_STEM, MIC_STEM, VOCODER_STEM, LOOP_STEM];

/// Every tool whose calls the event log notes: the ones that play, change the patch, stop the
/// sound or write the synth's memory. A structural test holds this to every tool that passes
/// admit.
pub const LOGGED_TOOLS: &[&str] = &[
    "apply_semantic_patch",
    "audition_chord",
    "calibrate_tuning",
    "cancel_job",
    "capture_corner",
    "compare_gesture",
    "compare_with_stored",
    "explore_modulation",
    "explore_region",
    "hold_beating_drone",
    "keep",
    "load_preset",
    "looper",
    "measure",
    "morph_xy",
    "performances",
    "play_factory_gesture",
    "play_midi_file",
    "play_spectrum",
    "play_trajectory",
    "program_change",
    "pull_edit_buffer",
    "replay_session",
    "replay_voice",
    "run_policy",
    "run_swarm",
    "scenes",
    "search_chain",
    "search_patch",
    "search_propose",
    "select_midi_port",
    "send_edit_buffer",
    "set_microtuning",
    "set_note_swoop",
    "set_settings",
    "set_speaker_saver",
    "start_job",
    "stop_trajectory_and_panic",
    "suggest_patch_cables",
    "undo_or_redo",
    "unplug_cord",
    "update_policy",
    "verify_cords",
    "voice_to_gesture",
    "voice_to_trajectory",
    "write_program_slot",
];

/// True when a call to `tool` with `args` belongs in the event log: a logged tool, not a dry
/// run, a voice tool asked to play.
pub fn logged(tool: &str, args: Option<&JsonObject>) -> bool {
    if !LOGGED_TOOLS.contains(&tool) {
        return false;
    }
    let arg = |k: &str| args.and_then(|a| a.get(k));
    if arg("dry_run") == Some(&Value::Bool(true)) {
        return false;
    }
    match tool {
        "voice_to_gesture" | "voice_to_trajectory" => arg("play") == Some(&Value::Bool(true)),
        _ => true,
    }
}

/// The tool and arguments a replay calls for a manifest line written under a tool this build no
/// longer has: measure_notes and compare_to_reference became measure, which takes their
/// arguments as they were, and manage_preset_library's load and play_factory_trajectory became
/// load_preset and play_factory_gesture, which take its name. Any other line passes as it is.
pub(crate) fn current_call(tool: &str, args: &Value) -> (String, Value) {
    let name_only = || {
        let mut a = serde_json::Map::new();
        if let Some(name) = args.get("name").filter(|n| !n.is_null()) {
            a.insert("name".into(), name.clone());
        }
        Value::Object(a)
    };
    match (tool, args["action"].as_str()) {
        ("measure_notes" | "compare_to_reference", _) => ("measure".into(), args.clone()),
        ("manage_preset_library", Some("load")) => ("load_preset".into(), name_only()),
        ("manage_preset_library", Some("play_factory_trajectory")) => ("play_factory_gesture".into(), name_only()),
        _ => (tool.into(), args.clone()),
    }
}

/// One call as the event log keeps it.
#[derive(Debug, Clone)]
pub struct LoggedCall {
    pub seq: u64,
    pub tool: String,
    pub session: String,
    /// When the call started.
    pub at: Instant,
    pub unix_ms: u64,
    pub duration_ms: u64,
    pub arguments: Value,
    pub is_error: bool,
    /// The start of the error text, when the call returned one.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
struct LogInner {
    calls: VecDeque<LoggedCall>,
    next: u64,
    /// When the newest dropped call started.
    last_dropped: Option<Instant>,
    /// What the kept calls' arguments take, by [`weight`].
    bytes: usize,
}

/// The key that stands in a logged call's arguments when they were too large to keep.
const NOT_KEPT: &str = "arguments_not_kept";

/// About how much memory `v` takes, bytes: each value and each key with its text. The JSON parser
/// that made it bounds the depth.
fn weight(v: &Value) -> usize {
    std::mem::size_of::<Value>()
        + match v {
            Value::String(s) => s.len(),
            Value::Array(a) => a.iter().map(weight).sum(),
            Value::Object(m) => m.iter().map(|(k, v)| std::mem::size_of::<String>() + k.len() + weight(v)).sum(),
            _ => 0,
        }
}

/// The server-side log of calls that play or change the patch, shared by every clone and so by
/// every session.
#[derive(Debug, Clone, Default)]
pub struct EventLog {
    inner: Arc<Mutex<LogInner>>,
}

impl EventLog {
    fn lock(&self) -> std::sync::MutexGuard<'_, LogInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Note a finished call that started at `at`. A cancel_job that stopped nothing sent no
    /// panic and is left out; one that let a policy's run end itself says so by run_ended and is kept.
    /// Arguments over [`MAX_CALL_BYTES`] are not kept: the call is, with
    /// their size in their place, and a replay names it as one it cannot run.
    pub fn push(&self, tool: &str, session: &str, mut arguments: Value, at: Instant, at_unix_ms: u64, result: &CallToolResult) {
        let text: String = result.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.as_str()).collect::<Vec<_>>().join("\n");
        let is_error = result.is_error == Some(true);
        let stopped = |v: Value| v["panic_sent"] == true || v["run_ended"].is_boolean();
        if tool == "cancel_job" && !serde_json::from_str::<Value>(&text).is_ok_and(stopped) {
            return;
        }
        let mut bytes = weight(&arguments);
        if bytes > MAX_CALL_BYTES {
            let why = format!("they took about {} MiB, and the log keeps at most {} MiB a call", bytes >> 20, MAX_CALL_BYTES >> 20);
            tracing::warn!("the event log did not keep the arguments of {tool}: {why}");
            arguments = json!({ NOT_KEPT: why });
            bytes = weight(&arguments);
        }
        let mut inner = self.lock();
        inner.bytes += bytes;
        inner.next += 1;
        let seq = inner.next;
        inner.calls.push_back(LoggedCall {
            seq,
            tool: tool.to_string(),
            session: session.to_string(),
            at,
            unix_ms: at_unix_ms,
            duration_ms: at.elapsed().as_millis() as u64,
            arguments,
            is_error,
            error: is_error.then(|| start_of(&text)),
        });
        while inner.calls.len() > MAX_EVENTS || inner.bytes > MAX_LOG_BYTES {
            let Some(old) = inner.calls.pop_front() else { break };
            inner.bytes = inner.bytes.saturating_sub(weight(&old.arguments));
            inner.last_dropped = Some(inner.last_dropped.map_or(old.at, |d| d.max(old.at)));
        }
    }

    /// The calls that started at or after `from` and up to `to`, in the order they started, and
    /// whether any call in that window was dropped.
    pub fn between(&self, from: Instant, to: Instant) -> (Vec<LoggedCall>, bool) {
        let inner = self.lock();
        let mut calls: Vec<LoggedCall> = inner.calls.iter().filter(|c| c.at >= from && c.at <= to).cloned().collect();
        calls.sort_by_key(|c| (c.at, c.seq));
        (calls, inner.last_dropped.is_some_and(|d| d >= from))
    }

    pub fn len(&self) -> usize {
        self.lock().calls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ---------------------------------------------------------------------------
// The manifest
// ---------------------------------------------------------------------------

/// One stem as the manifest lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StemEntry {
    pub name: String,
    /// The WAV's file name in the session's directory.
    pub file: String,
    pub device: String,
    /// 1-based channel of the device.
    pub channel: u16,
    pub sample_rate: u32,
    pub samples: u64,
    pub seconds: f64,
    pub lost_samples: u64,
    pub reached_cap: bool,
    /// Stalled input, a gap in the input clock, or a stream error during recording.
    /// A gap can shift later samples earlier even when the writer lost none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<String>,
}

/// One logged call as the manifest lists it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ManifestEvent {
    pub seq: u64,
    pub tool: String,
    pub session: String,
    /// Seconds after the session's first recorded sample.
    pub offset_s: f64,
    pub unix_ms: u64,
    pub duration_ms: u64,
    pub arguments: Value,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What `manifest.json` holds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub name: String,
    /// recording while the session runs, stopped once its stems are closed.
    pub state: String,
    pub started_unix_ms: u64,
    pub duration_s: f64,
    pub recorded_by: String,
    /// The Device Inquiry identity, null before the synth answered.
    pub unit: Value,
    pub firmware: Value,
    pub midi_mode: Value,
    /// Per panel, the tuning correction in use at the start: source, age, FINE, the pots, each pot's
    /// measured gain (null where none) and the target the calibration was given.
    pub calibration: Value,
    pub latest_calibration_age_s: Option<u64>,
    /// The player's whole patch in musical units at the start, as apply_semantic_patch takes it,
    /// without what a policy's run had moved.
    pub start_patch: Value,
    #[serde(default)]
    pub end_patch: Value,
    pub stems: Vec<StemEntry>,
    pub stems_note: String,
    pub events: Vec<ManifestEvent>,
    /// True when the event log dropped a call inside the session (more than MAX_EVENTS kept).
    #[serde(default)]
    pub events_lost: bool,
    #[serde(default)]
    pub presets_loaded: Vec<Value>,
    #[serde(default)]
    pub trajectories: Vec<Value>,
    #[serde(default)]
    pub policies: Vec<Value>,
    /// Calls replay_session cannot run again, and why.
    #[serde(default)]
    pub unreplayable: Vec<Value>,
}

const STEMS_NOTE: &str = "Each stem is one mono input channel. The synth's audio interface carries the mix of all \
    three panels on one channel, so a stem per panel needs an input device with a channel per panel output, given to \
    record_session as stems. How many inputs the microAUDIO offers is not measured.";

/// The start of an error's `text` as a manifest or a replay keeps it. Another session reads it than the
/// one that made the call, so it names files and no folders.
fn start_of(text: &str) -> String {
    crate::shown::names_only(text).chars().take(300).collect()
}

/// Presets, trajectories and policies named in `events`. Whoever stops the recording is answered with
/// them, whichever session made the call, so a take goes by its name.
fn summaries(events: &[ManifestEvent]) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let (mut presets, mut trajectories, mut policies) = (Vec::new(), Vec::new(), Vec::new());
    for e in events.iter().filter(|e| !e.is_error) {
        let a = &e.arguments;
        match (e.tool.as_str(), a["action"].as_str()) {
            ("manage_preset_library", Some("load")) | ("load_preset", _) => presets.push(json!({ "offset_s": e.offset_s, "name": a["name"] })),
            ("manage_preset_library", Some("play_factory_trajectory")) | ("play_factory_gesture", _) => {
                trajectories.push(json!({ "offset_s": e.offset_s, "tool": e.tool, "name": a["name"] }));
            }
            ("play_trajectory", _) => trajectories.push(json!({ "offset_s": e.offset_s, "tool": e.tool, "name": a["trajectory"]["name"], "duration_ms": a["trajectory"]["duration_ms"] })),
            ("voice_to_trajectory" | "voice_to_gesture", _) => {
                let wav = a["wav"].as_str().map(|wav| crate::shown::name_of(Path::new(wav)));
                trajectories.push(json!({ "offset_s": e.offset_s, "tool": e.tool, "name": a["name"], "wav": wav }));
            }
            ("run_policy" | "update_policy", _) => policies.push(json!({
                "offset_s": e.offset_s,
                "tool": e.tool,
                "name": if a["factory"].is_string() { a["factory"].clone() } else { a["policy"]["name"].clone() },
                "duration_s": a["duration_s"],
            })),
            _ => {}
        }
    }
    (presets, trajectories, policies)
}

// ---------------------------------------------------------------------------
// The replay plan
// ---------------------------------------------------------------------------

/// How a replay runs one call.
#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    /// Call the tool and wait for it, as the client did.
    Inline,
    /// A start_job: call the job's tool directly, alongside the calls after it, as the job ran.
    Alongside,
    /// stop_trajectory_and_panic, or a cancel_job that sent the panic.
    Panic,
    /// Not called again, and nothing sounds different without it: the step's note says why.
    LeaveOut,
}

/// One call a replay makes.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub seq: u64,
    /// The tool the session called.
    pub tool: String,
    /// The tool the replay calls and its arguments.
    pub call: String,
    pub arguments: Value,
    pub offset_s: f64,
    pub run: Run,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ReplayPlan {
    pub steps: Vec<Step>,
    /// Calls that returned an error in the session: (seq, tool).
    pub errored: Vec<(u64, String)>,
    /// Calls a replay cannot run, or not whole: (seq, tool, why).
    pub unreplayable: Vec<(u64, String, &'static str)>,
}

impl ReplayPlan {
    /// How many calls the replay makes.
    fn calls(&self) -> usize {
        self.steps.iter().filter(|s| s.run != Run::LeaveOut).count()
    }
}

/// Why a call cannot run again from its manifest line, if it cannot. A replay is a job and one job
/// runs at a time, so a call that starts a job is refused in one. `plays` says whether opening the
/// performance of a name does ([`opens_a_job`]).
fn unreplayable(tool: &str, args: &Value, plays: &dyn Fn(&str) -> bool) -> Option<&'static str> {
    // A stop runs whatever its call carried, so it needs no arguments kept.
    if args.get(NOT_KEPT).is_some() && !matches!(tool, "stop_trajectory_and_panic" | "cancel_job") {
        return Some("its arguments were too large for the log and were not kept");
    }
    match tool {
        "run_policy" | "update_policy" => Some(
            "a policy follows the live voice, keyboard and time and runs as a job of its own; replay_session runs as \
             one job and starts no other",
        ),
        "replay_voice" => Some(
            "it runs a policy on a recorded voice as a job of its own; replay_session runs as one job and starts no other. \
             Call replay_voice again with the same file",
        ),
        "search_patch" | "search_propose" | "search_chain" => {
            Some("a search picks its takes from what it measures, so a second run is a different run")
        }
        "run_swarm" => Some("the walk runs as a job of its own; replay_session runs as one job and starts no other"),
        "performances" if args["action"] == "open" && args["name"].as_str().is_some_and(plays) => {
            Some("what plays the performance runs as a job of its own; replay_session runs as one job and starts no other")
        }
        "verify_cords" => Some("it checks cords the person at the synth plugs in"),
        "set_settings" => Some("it changes the saved settings, which outlive the session; set them again with set_settings"),
        "scenes" => Some("the scenes may have changed since, and a scene's mode follows the live voice; change to it again with scenes"),
        "looper" => Some("a loop holds what was played live, and a replay is recorded from the synth input alone; its sound is in loop.wav"),
        "explore_region" => Some(
            "it runs as a job of its own and adds its points to an atlas; replay_session runs as one job and starts no \
             other",
        ),
        "hold_beating_drone" => Some(
            "the drone trims FINE from the beats it hears and runs as a job of its own; replay_session runs as one job and \
             starts no other",
        ),
        "replay_session" => Some("a replay inside a replay; replay the session that manifest names instead"),
        "select_midi_port" => Some("the MIDI port belongs to the setup the session ran on, not to the session"),
        "start_job" if !args["tool"].as_str().is_some_and(|t| JOB_TOOLS.contains(&current_call(t, &Value::Null).0.as_str())) => {
            Some("start_job names no tool a replay knows")
        }
        _ if follows(tool, args) => {
            Some("the movement that follow starts runs as a job of its own; replay_session runs as one job and starts no other")
        }
        _ => None,
    }
}

/// `args` without the keys a replay must not pass on. A replay writes its own take and changes no
/// other file.
fn replay_arguments(tool: &str, args: &Value, run: &mut Run) -> (Value, Option<String>) {
    let mut a = args.clone();
    let mut notes: Vec<String> = Vec::new();
    if tool == "performances" && matches!(args["action"].as_str(), Some("save" | "export")) {
        *run = Run::LeaveOut;
        notes.push("left out: it only writes a file, and a replay writes none but its own take".into());
    }
    if tool == "calibrate_tuning" {
        notes.push("the tuning it measures is used and not saved; calibrate_first saves the one it measures".into());
    }
    if let Some(m) = a.as_object_mut() {
        let mut given = |key: &str| m.remove(key).is_some_and(|v| !v.is_null());
        if tool == "keep" && given("phrase") {
            notes.push("phrase dropped, so the sentence is not saved a second time".into());
        }
        if tool == "apply_semantic_patch" && given("follow") {
            notes.push("follow dropped: the change is made without the movement".into());
        }
        if m.remove("save_wav").is_some() {
            notes.push("save_wav dropped, so the session's saved takes are not overwritten".into());
        }
        // The session took the name, and a name in use has the whole call refused.
        if m.remove("save_expression").is_some() {
            notes.push("save_expression dropped, so the movement the session kept is left as it is".into());
        }
        if tool == "suggest_patch_cables" && m.get("await_human") == Some(&Value::Bool(true)) {
            m.insert("await_human".into(), Value::Bool(false));
            notes.push("await_human off: nobody is asked about the cords during a replay".into());
        }
        if tool == "suggest_patch_cables" && m.get("confirm_cable_ids").and_then(Value::as_array).is_some_and(|ids| !ids.is_empty()) {
            m.remove("confirm_cable_ids");
            notes.push("confirm_cable_ids dropped because the person must confirm the current wiring".into());
            // Without its ids a confirmation-only call would clear the banner and could replace every cord.
            if m.get("cables").and_then(Value::as_array).is_none_or(Vec::is_empty) {
                *run = Run::LeaveOut;
            }
        }
    }
    (a, (!notes.is_empty()).then(|| notes.join("; ")))
}

/// How rmcp's answer to a call whose arguments serde refused begins. The refusal comes before the
/// tool runs, so a refused call did nothing.
const REFUSED_ARGUMENTS: &str = "failed to deserialize parameters:";

/// `tool`, called with `args` by `call`, as a replay calls it. A manifest holds each call's
/// arguments as they were sent, so a key the tool took then and has since dropped is refused by
/// serde today. Each key serde refuses is taken out by the walk a preset file's lenient read uses
/// (`ps3300_core::preset::drop_refused_key`), against the tool's schema, and the call is made
/// again, until serde takes what is left. A key serde takes stays, an alias included (a keyframe's
/// `patch`, a cord's `acknowledged`), which a walk over the schema alone cannot see: schemars
/// writes no alias. Each try that goes again took out at least one key, so the tries end. The
/// note names each key dropped by its JSON path, and a warn line logs it.
async fn without_refused_keys<F, Fut>(tool: &str, mut args: Value, mut call: F) -> (Result<CallToolResult, ErrorData>, Option<String>)
where
    F: FnMut(Value) -> Fut,
    Fut: std::future::Future<Output = Result<CallToolResult, ErrorData>>,
{
    let schema = Ps3300McpServer::full_input_schema(tool).map(|s| Value::Object((*s).clone()));
    let mut dropped = Vec::new();
    loop {
        let answer = call(args.clone()).await;
        let refusal = match &answer {
            Ok(r) if r.is_error == Some(true) => r.content.first().and_then(|c| c.as_text()).and_then(|t| t.text.strip_prefix(REFUSED_ARGUMENTS)).map(|m| m.trim_start().to_string()),
            _ => None,
        };
        let again = match (refusal, &schema) {
            (Some(message), Some(schema)) => ps3300_core::preset::drop_refused_key(schema, &mut args, &message, &mut dropped),
            _ => false,
        };
        if !again {
            let note = (!dropped.is_empty()).then(|| {
                let why = format!("{} dropped: {tool} no longer takes {}", dropped.join(", "), if dropped.len() == 1 { "it" } else { "them" });
                tracing::warn!("replay of an old manifest: {why}");
                why
            });
            return (answer, note);
        }
    }
}

/// Add `note` to a replay row's note.
fn add_note(row: &mut Value, note: Option<String>) {
    let Some(note) = note else { return };
    row["note"] = json!(match row["note"].as_str() {
        Some(before) => format!("{before}; {note}"),
        None => note,
    });
}

/// Whether a call is a change of the sound that brings a movement with it.
fn follows(tool: &str, args: &Value) -> bool {
    tool == "apply_semantic_patch" && args.get("follow").is_some_and(|f| !f.is_null())
}

/// Whether such a call asks for more than the movement.
fn changes_too(args: &Value) -> bool {
    let of_the_movement = ["patch_name", "rationale", "leave", "follow", "dry_run"];
    let asks = |v: &Value| !(v.is_null() || *v == json!(false) || v.as_object().is_some_and(|o| o.is_empty()));
    args.as_object().is_some_and(|m| m.iter().any(|(k, v)| !of_the_movement.contains(&k.as_str()) && asks(v)))
}

/// The calls a replay of `manifest` makes, in the order they started. Refused when the manifest
/// holds a write_program_slot: a replay never writes a slot. `plays` is [`unreplayable`]'s.
pub fn plan_replay(manifest: &Manifest, plays: &dyn Fn(&str) -> bool) -> Result<ReplayPlan, String> {
    let writes: Vec<u64> = manifest.events.iter().filter(|e| e.tool == "write_program_slot").map(|e| e.seq).collect();
    if !writes.is_empty() {
        return Err(format!(
            "the manifest holds write_program_slot (event {}), and a replay never writes a program slot. Nothing was played",
            writes.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")
        ));
    }
    let mut events: Vec<&ManifestEvent> = manifest.events.iter().collect();
    events.sort_by(|a, b| a.offset_s.total_cmp(&b.offset_s).then(a.seq.cmp(&b.seq)));
    let mut plan = ReplayPlan::default();
    for e in events {
        if e.is_error {
            plan.errored.push((e.seq, e.tool.clone()));
            continue;
        }
        if let Some(why) = unreplayable(&e.tool, &e.arguments, plays) {
            plan.unreplayable.push((e.seq, e.tool.clone(), why));
            // The calls after it were played on the change that came with the movement, so that is made.
            if !(follows(&e.tool, &e.arguments) && changes_too(&e.arguments)) {
                continue;
            }
        }
        let (call, args, mut run) = match e.tool.as_str() {
            "start_job" => {
                let tool = e.arguments["tool"].as_str().unwrap_or_default().to_string();
                let args = if e.arguments["arguments"].is_object() { e.arguments["arguments"].clone() } else { json!({}) };
                (tool, args, Run::Alongside)
            }
            "stop_trajectory_and_panic" | "cancel_job" => ("stop_trajectory_and_panic".to_string(), json!({}), Run::Panic),
            t => (t.to_string(), e.arguments.clone(), Run::Inline),
        };
        let (call, args) = current_call(&call, &args);
        let (arguments, note) = replay_arguments(&call, &args, &mut run);
        plan.steps.push(Step { seq: e.seq, tool: e.tool.clone(), call, arguments, offset_s: e.offset_s, run, note });
    }
    Ok(plan)
}

// ---------------------------------------------------------------------------
// Where sessions live
// ---------------------------------------------------------------------------

/// Opens a device input: (device hint, 0-based channel).
pub type InputOpener = Arc<dyn Fn(Option<&str>, u16) -> Result<Arc<HubInput>, String> + Send + Sync>;

/// A session name: 1 to 64 letters, digits, '-' or '_', not starting with '-'.
pub(crate) fn check_name(name: &str) -> Result<&str, String> {
    let n = name.trim();
    let fine = !n.is_empty() && n.len() <= 64 && !n.starts_with('-') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if fine { Ok(n) } else { Err(format!("session name {name:?} refused: use 1 to 64 letters, digits, '-' or '_', not starting with '-'")) }
}

/// One stem recording.
struct StemTake {
    name: String,
    file: String,
    take: FileTake,
    before: HubStats,
}

impl StemTake {
    /// Compare the exact input feeding this file. A different reader falling behind
    /// the ring cannot affect this take. Its own overwrites are in `lost_samples`.
    fn input_warning(before: HubStats, now: HubStats) -> Option<String> {
        let gaps = now.dropped_callbacks.saturating_sub(before.dropped_callbacks);
        let frames = now.dropped_frames.saturating_sub(before.dropped_frames);
        let errors = now.stream_errors.saturating_sub(before.stream_errors);
        let mut warnings = Vec::new();
        if gaps != 0 || frames != 0 {
            // The two gap counters can be read on opposite sides of a callback.
            let count = match gaps {
                0 => "input gap".to_string(),
                1 => "1 input gap".to_string(),
                _ => format!("{gaps} input gaps"),
            };
            warnings.push(if frames == 0 { count } else { format!("{count} (about {frames} frames missing)") });
        }
        if errors != 0 {
            warnings.push(if errors == 1 { "1 stream error".to_string() } else { format!("{errors} stream errors") });
        }
        (!warnings.is_empty()).then(|| format!("{}. Check timing before comparing takes.", warnings.join(", ")))
    }
}

/// A session recording in progress.
struct Active {
    name: String,
    /// Started in the window by the person, so only they end it.
    persons: bool,
    dir: PathBuf,
    /// The synth stem's first sample: offsets are counted from here.
    started: Instant,
    started_unix_ms: u64,
    stems: Vec<StemTake>,
    /// The looper behind the loop stem.
    looper: Option<Arc<Looper>>,
    manifest: Manifest,
}

impl Active {
    /// Whether the loop stem has a loop in it.
    fn looped(&self) -> bool {
        self.looper.as_ref().is_some_and(|l| l.sounded_since(self.started))
    }
}

/// Where a start or a stop under way tells its end: what a stop came to, in full, for everyone who
/// waits on it. A start leaves it empty, and it closes once the recorder's state is set.
type Ended = watch::Receiver<Option<Result<Value, String>>>;

/// Wait until that start or stop is over. `None` from a start, or a stop that ended part way.
async fn wait_over(mut ended: Ended) -> Option<Result<Value, String>> {
    ended.wait_for(Option::is_some).await.ok().and_then(|r| r.clone())
}

enum State {
    Idle,
    Starting(String, Ended),
    Recording(Box<Active>),
    Stopping(String, Ended),
}

/// Held through a start or a stop, and [`settled`](Self::settled) by it at its end. A start or stop
/// that ends without settling (it panicked, or the runtime dropped it) puts the recorder back to
/// idle here, so the next start is not refused for the rest of the process.
struct Unwedge {
    sessions: Option<Sessions>,
    /// Closed after the state is set, for a field is dropped after `drop` has run.
    told: watch::Sender<Option<Result<Value, String>>>,
}

impl Unwedge {
    /// Put `state`, which is `sessions`' own, in `changing` (starting or stopping) as `name`.
    fn over(sessions: &Sessions, state: &mut State, name: &str, changing: fn(String, Ended) -> State) -> Self {
        let (told, ended) = watch::channel(None);
        *state = changing(name.to_string(), ended);
        Self { sessions: Some(sessions.clone()), told }
    }

    /// Put the recorder in `next`, the state this start or stop ends in, and then tell whoever
    /// waits what a stop came to.
    fn settled(mut self, next: State, outcome: Option<Result<Value, String>>) {
        if let Some(sessions) = self.sessions.take() {
            *sessions.lock() = next;
        }
        self.told.send_replace(outcome);
    }
}

impl Drop for Unwedge {
    fn drop(&mut self) {
        let Some(sessions) = self.sessions.take() else { return };
        let mut state = sessions.lock();
        if let State::Starting(name, _) | State::Stopping(name, _) = &*state {
            tracing::warn!("session {name}: its start or stop ended part way, so the recorder is idle again. What it wrote is kept");
            *state = State::Idle;
        }
    }
}

/// Stop each take and keep nothing of it: a recording that did not begin.
fn remove_takes(stems: Vec<StemTake>) {
    for t in stems {
        discard(t.take);
    }
}

/// Stop `take` and keep nothing of it. A file that stays is logged.
fn discard(take: FileTake) {
    if let Err(e) = take.discard() {
        tracing::warn!("a take that is not kept: {e}");
    }
}

/// Whether opening the performance `kept` holds as `name` starts a job: a policy plays it.
fn opens_a_job(kept: Option<&Performances>, name: &str) -> bool {
    kept.is_some_and(|kept| kept.load(name).is_ok_and(|p| p.policy.is_some()))
}

/// Close the stems of `s`, which stopped at `at`, and write its manifest with the `calls` made
/// while it ran (`lost` when some were dropped from the log). `plays` is [`plan_replay`]'s. What
/// record_session stop answers.
fn finish_session(
    s: Active,
    at: Instant,
    (calls, lost): (Vec<LoggedCall>, bool),
    end_patch: Value,
    stopped_by: &str,
    plays: &dyn Fn(&str) -> bool,
) -> Result<Value, String> {
    let looped = s.looped();
    let Active { name, dir, started, started_unix_ms, stems, mut manifest, .. } = s;
    let mut errors = Vec::new();
    for StemTake { name: stem, file, take, before } in stems {
        if stem == LOOP_STEM && !looped {
            discard(take);
            continue;
        }
        match stop_take(&stem, take, at, Some(before)) {
            Ok((s, trouble)) => {
                if let Some(t) = &trouble {
                    tracing::warn!("session {name}: stem {stem}: {t}");
                }
                manifest.stems.push(stem_entry(&stem, &file, &s, trouble));
            }
            Err(e) => {
                tracing::warn!("session {name}: stem {stem}: {e}");
                errors.push(format!("stem {stem}: {e}"));
            }
        }
    }
    manifest.state = "stopped".into();
    manifest.started_unix_ms = started_unix_ms;
    manifest.duration_s = r3(at.saturating_duration_since(started).as_secs_f64());
    manifest.end_patch = end_patch;
    manifest.events = calls
        .into_iter()
        .map(|c| ManifestEvent {
            seq: c.seq,
            tool: c.tool,
            session: c.session,
            offset_s: r3(c.at.saturating_duration_since(started).as_secs_f64()),
            unix_ms: c.unix_ms,
            duration_ms: c.duration_ms,
            arguments: c.arguments,
            is_error: c.is_error,
            error: c.error,
        })
        .collect();
    manifest.events_lost = lost;
    (manifest.presets_loaded, manifest.trajectories, manifest.policies) = summaries(&manifest.events);
    let plan = plan_replay(&manifest, plays);
    manifest.unreplayable = match &plan {
        Ok(p) => p.unreplayable.iter().map(|(seq, tool, why)| json!({ "seq": seq, "tool": tool, "why": why })).collect(),
        Err(e) => vec![json!({ "why": e })],
    };
    let manifest_path = dir.join(MANIFEST_FILE);
    if let Err(e) = write_manifest(&manifest_path, &manifest) {
        tracing::warn!("session {name}: the stems are kept and the manifest was not finished: {e}");
        return Err(format!("the stems are kept in {} and the manifest was not finished: {e}", dir.display()));
    }
    Ok(json!({
        "stopped": name,
        "stopped_by": stopped_by,
        "manifest": manifest_path.display().to_string(),
        "duration_s": manifest.duration_s,
        "stems": manifest.stems,
        "stem_errors": errors,
        "events": manifest.events.len(),
        "events_lost": lost,
        "presets_loaded": manifest.presets_loaded,
        "trajectories": manifest.trajectories,
        "policies": manifest.policies,
        "replayable": plan.as_ref().is_ok_and(|p| p.unreplayable.is_empty()),
        "unreplayable": manifest.unreplayable,
    }))
}

/// A WAV in `dir`, if it holds one.
fn first_wav(dir: &Path) -> Option<PathBuf> {
    let is_wav = |p: &PathBuf| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav"));
    std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok().map(|e| e.path())).find(is_wav)
}

/// How a recording is going ([`Sessions::going`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Going {
    pub name: String,
    /// Starting or stopping: the rest is not known yet, or no longer.
    pub changing: bool,
    pub elapsed: Duration,
    /// The files being written, by stem name.
    pub tracks: Vec<String>,
    pub sample_rate: u32,
    /// Samples lost on the way to the disk, written as silence.
    pub lost_samples: u64,
    /// A track reached its length and writes nothing more.
    pub capped: bool,
    /// A track's file cannot be written, or its input has stopped delivering.
    pub trouble: Option<String>,
    /// A track's file cannot be written: nothing more will be.
    pub failed: bool,
}

/// The session recorder, shared by every clone.
#[derive(Clone)]
pub struct Sessions {
    state: Arc<Mutex<State>>,
    /// Where sessions are kept. None disables session storage.
    root: Option<PathBuf>,
    open: InputOpener,
}

impl Default for Sessions {
    fn default() -> Self {
        Self { state: Arc::new(Mutex::new(State::Idle)), root: None, open: Arc::new(HubInput::open) }
    }
}

impl Sessions {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keep sessions under `dir` (tests use a temp directory).
    pub fn with_root(mut self, dir: PathBuf) -> Self {
        self.root = Some(dir);
        self
    }

    /// Open device inputs with `open` (tests use synthetic inputs).
    pub fn with_opener(mut self, open: InputOpener) -> Self {
        self.open = open;
        self
    }

    pub(crate) fn root(&self) -> Option<PathBuf> {
        self.root.clone()
    }

    fn jail(&self, ext: &'static str) -> SaveJail {
        SaveJail::new("session", self.root(), Vec::new()).require_extension(ext)
    }

    /// How the recording is going, for the window; `None` when nothing records.
    pub fn going(&self) -> Option<Going> {
        match &*self.lock() {
            State::Idle => None,
            State::Starting(n, _) | State::Stopping(n, _) => Some(Going { name: n.clone(), changing: true, ..Default::default() }),
            State::Recording(a) => Some(Going {
                name: a.name.clone(),
                changing: false,
                elapsed: a.started.elapsed(),
                tracks: a.stems.iter().filter(|t| t.name != LOOP_STEM || a.looped()).map(|t| t.name.clone()).collect(),
                sample_rate: a.stems.first().map_or(0, |t| t.take.input().sample_rate),
                lost_samples: a.stems.iter().map(|t| t.take.lost_samples()).sum(),
                capped: a.stems.iter().any(|t| t.take.reached_cap()),
                trouble: a.stems.iter().find_map(|t| t.take.error().or_else(|| t.take.input().not_live_reason()).map(|e| format!("{}: {e}", t.name))),
                failed: a.stems.iter().any(|t| t.take.error().is_some()),
            }),
        }
    }

    /// `<session>/<file>` resolved through the jail.
    pub(crate) fn path(&self, name: &str, file: &str) -> Result<PathBuf, String> {
        let ext = if file.ends_with(".json") { "json" } else { "wav" };
        self.jail(ext).resolve(&format!("{name}/{file}")).map_err(|e| e.to_string())
    }

    /// Longest session a manifest may claim, seconds: a week. Stems stop writing at
    /// `MAX_SESSION_S`, but a session stays open until record_session stop, so a manifest can
    /// honestly run past an hour; a week covers a session left open over a weekend, and keeps the
    /// waits replay_session builds from a manifest far inside what `Duration` and `Instant` hold.
    pub const MAX_MANIFEST_S: f64 = 7.0 * 86_400.0;

    /// The session's manifest, read through the jail. A refusal names the session and none of the
    /// folders it lies in, and is logged. One a newer app recorded is refused before the rest of it is
    /// read, since only that app knows what it means.
    ///
    /// Refused also when `duration_s` is not a time from 0 to `MAX_MANIFEST_S` or an event's `offset_s`
    /// lies outside 0 to `duration_s`: replay_session turns both into waits (`Duration::from_secs_f64`,
    /// then `Instant + Duration`), where the 2026-12-13 review found a hand-edited `duration_s` of 1e300
    /// panics after admit. A recording writes both from one clock, every offset inside the session.
    pub fn read_manifest(&self, name: &str) -> Result<(Manifest, PathBuf), String> {
        self.manifest_of(name).inspect_err(|why| tracing::warn!("session manifest refused: {why}"))
    }

    fn manifest_of(&self, name: &str) -> Result<(Manifest, PathBuf), String> {
        #[derive(Deserialize)]
        struct Head {
            #[serde(default)]
            format: String,
            #[serde(default)]
            version: u64,
        }
        let name = check_name(name)?;
        // Resolving creates the directory, so a name never recorded is answered before it.
        if self.root().is_none_or(|r| std::fs::symlink_metadata(r.join(name)).is_err()) {
            return Err(format!("no session {name} has been recorded"));
        }
        let path = self.path(name, MANIFEST_FILE).map_err(|e| crate::shown::names_only(&e).into_owned())?;
        let text = std::fs::read_to_string(&path).map_err(|e| format!("session {name}: {MANIFEST_FILE} does not open: {e}"))?;
        let broken = |e| format!("session {name}: {MANIFEST_FILE} does not read as a session manifest: {e}");
        let head: Head = serde_json::from_str(&text).map_err(broken)?;
        if head.format != MANIFEST_FORMAT {
            return Err(format!("session {name}: {MANIFEST_FILE} is not a {MANIFEST_FORMAT} manifest"));
        }
        if head.version > MANIFEST_VERSION.into() {
            return Err(format!(
                "session {name} was recorded by a newer app (file version {}, and this app reads up to {MANIFEST_VERSION}). Update the app to replay it",
                head.version
            ));
        }
        let m: Manifest = serde_json::from_str(&text).map_err(broken)?;
        if !(0.0..=Self::MAX_MANIFEST_S).contains(&m.duration_s) {
            return Err(format!("session {name}: duration_s {:?} is not a session length from 0 to {:?} s", m.duration_s, Self::MAX_MANIFEST_S));
        }
        if let Some(e) = m.events.iter().find(|e| !(0.0..=m.duration_s).contains(&e.offset_s)) {
            return Err(format!(
                "session {name}: event {} ({}) has offset_s {:?}, outside the session's 0 to {:?} s",
                e.seq, e.tool, e.offset_s, m.duration_s
            ));
        }
        Ok((m, path))
    }

    /// The name of the session recording now, if any.
    pub fn recording(&self) -> Option<String> {
        match &*self.lock() {
            State::Recording(a) => Some(a.name.clone()),
            State::Starting(n, _) | State::Stopping(n, _) => Some(n.clone()),
            State::Idle => None,
        }
    }
}

/// The whole patch in the shape apply_semantic_patch takes: every panel and the mixer, every
/// field. A `SemanticPatch` serialized as it is ({"panels": [...]}) would be read as no change.
/// query_atlas returns its knobs through this too.
pub(crate) fn full_partial(s: &SemanticPatch) -> Value {
    let [p1, p2, p3] = &s.panels;
    json!(PartialSemanticPatch {
        all_panels: None,
        panel_1: Some(p1.to_partial()),
        panel_2: Some(p2.to_partial()),
        panel_3: Some(p3.to_partial()),
        mixer: Some(s.mixer.to_partial()),
    })
}

fn write_manifest(path: &Path, m: &Manifest) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
    write_replacing(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// What a stem that ran for `ran` lacks, if anything: `stopped` is why its input did not deliver at
/// the stop. A stall leaves no silence in the file, so what came after it stands earlier than it
/// sounded. Vocoder and the loop end by themselves, and a stem at its cap is said to be.
fn missing_sound(name: &str, s: &FileTakeSummary, ran: Duration, stopped: Option<String>) -> Option<String> {
    if [VOCODER_STEM, LOOP_STEM].contains(&name) || s.reached_cap {
        return None;
    }
    let ran = ran.as_secs_f64();
    let short = ran - s.seconds() > STALL_AFTER.as_secs_f64() + ran * SOAK_RATE_TOLERANCE;
    let why = stopped.or_else(|| short.then(|| format!("{} stopped delivering for a time", s.device)))?;
    Some(format!("{why}; the file holds {:.1} s of {ran:.1} s", s.seconds()))
}

/// Stop the stem `name`, which was to end at `at`, and what it lacks ([`missing_sound`]).
fn stop_take(name: &str, take: FileTake, at: Instant, shared_start: Option<HubStats>) -> Result<(FileTakeSummary, Option<String>), String> {
    // Read before the stop, which closes an input opened for this take.
    let (ran, stopped) = (at.saturating_duration_since(take.started()), take.input().not_live_reason());
    let (s, opened, drained) = take.stop_with_input_stats()?;
    let stall = missing_sound(name, &s, ran, stopped);
    let warning = StemTake::input_warning(shared_start.unwrap_or(opened), drained);
    let trouble = match (stall, warning) {
        (Some(stall), Some(warning)) => Some(format!("{stall}. {warning}")),
        (stall, warning) => stall.or(warning),
    };
    Ok((s, trouble))
}

/// A writer fills lost samples with zeros. A full-length WAV can still be
/// unsuitable for onset alignment. A recording limit alone proves no loss,
/// but leaves the length of the intended performance uncertain.
fn score_warning(track: &StemEntry, label: &str) -> Option<String> {
    let mut reasons = Vec::new();
    if let Some(why) = &track.trouble {
        reasons.push(why.clone());
    }
    if track.lost_samples > 0 {
        reasons.push(format!("{} lost samples", track.lost_samples));
    }
    if track.reached_cap {
        reasons.push("recording limit reached".into());
    }
    (!reasons.is_empty()).then(|| format!("{label}: {}", reasons.join(", ")))
}

fn stem_entry(name: &str, file: &str, s: &FileTakeSummary, trouble: Option<String>) -> StemEntry {
    StemEntry {
        name: name.to_string(),
        file: file.to_string(),
        device: s.device.clone(),
        channel: s.channel + 1,
        sample_rate: s.sample_rate,
        samples: s.samples,
        seconds: r3(s.seconds()),
        lost_samples: s.lost_samples,
        reached_cap: s.reached_cap,
        trouble,
    }
}

// ---------------------------------------------------------------------------
// Tool parameters
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionAction {
    /// Start recording a session.
    Start,
    /// Stop the session recording and write its manifest.
    Stop,
    /// Report the session recording now, if any.
    Status,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StemSpec {
    /// The stem's name, used for its file: 1 to 64 letters, digits, '-' or '_'. Not synth or mic.
    pub name: String,
    /// 1-based channel of the input device, e.g. 3 for a third input carrying the CENTER panel's output.
    pub channel: u16,
    /// Input device by name or part of it. Default: the device of the hub's synth input.
    #[serde(default)]
    pub device: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordSessionParams {
    /// start, stop or status.
    pub action: SessionAction,
    /// start: the session's name, 1 to 64 letters, digits, '-' or '_'. Its files go to
    /// recordings/sessions/<name>/ in the app data directory; a name already recorded is refused.
    #[serde(default)]
    pub name: Option<String>,
    /// start: more stems, each one channel of an input device (at most 6), e.g. [{"name": "center", "channel": 3}]
    /// when the interface has a channel per panel output. The synth input is always recorded as the synth stem.
    #[serde(default)]
    pub stems: Vec<StemSpec>,
    /// Include an open mic. Defaults to off without permission. True requires recording permission for live audio.
    #[serde(default)]
    pub include_mic: Option<bool>,
    /// start: longest the session records, 1 to 3600 s. Default 3600; each stem stops writing there.
    #[serde(default)]
    pub max_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReplaySessionParams {
    /// The recorded session's name, as record_session was given it.
    pub name: String,
    /// true runs calibrate_tuning first, with calibrate_arguments (default {"apply": true}), so the replay plays on
    /// this unit's tuning now. It calibrates on the replay's own calibration patch (sawtooth at 4', cutoff 0.5, no
    /// modulation, em_release 0.2, every channel on), not on whatever is live; the patch restored after it has each
    /// calibrated panel's FINE and TEMPERAMENT moved from the correction the manifest recorded to the fresh one, so a
    /// detune between panels or a temperament the session played stays; a pot with a gain measured by pot_gains, in
    /// either correction, is read and moved by its gain, and a pot with no gain through the shared pot law, as
    /// set_microtuning moves it. Default false.
    #[serde(default)]
    pub calibrate_first: Option<bool>,
    /// calibrate_tuning's arguments for calibrate_first, exactly as a direct call takes them. Arguments that do not
    /// fit calibrate_tuning are refused before anything plays. The job's expected_s counts the sound they ask for:
    /// the takes (four with pot_gains) at the gap calibrate_tuning's release check gives on the calibration patch.
    #[serde(default)]
    pub calibrate_arguments: Option<Value>,
    /// true runs the replay without the calls it cannot run again (policies, performances one plays, a movement that
    /// follows a change, searches, walks, drones, cord checks and the other calls that ran as a job of their own), and
    /// lists them with the reason. Default false: such a manifest is refused, naming them.
    #[serde(default)]
    pub skip_unreplayable: Option<bool>,
    /// true (default) applies the session's start patch as one undo step before the first call. After a
    /// calibration its FINE and TEMPERAMENT move from the recorded correction to the fresh one. false keeps the live
    /// patch (after a calibration, the patch that was live before it, moved the same way).
    #[serde(default)]
    pub restore_start_patch: Option<bool>,
}

// ---------------------------------------------------------------------------
// The tools
// ---------------------------------------------------------------------------

#[tool_router(router = session_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// record_session's description in full, served under the guide's Tool details.
    pub(crate) const RECORD_SESSION_DETAILS: &str = "Record a long session to disk, with a manifest that can play it again. action start: records \
            the hub's synth input as the synth stem (refused while none is open), the mic stem when open and permitted, and any channels \
            named in stems, each to a WAV under recordings/sessions/<name>/ in the app data directory, and returns once \
            every stem is writing (at most 3600 s). action stop is refused for a recording the person started in the \
            window: ask them to press Stop. Otherwise it closes the stems and writes manifest.json beside them: \
            the unit's identity, firmware and MIDI mode, the tuning calibration in use and its age, the patch at the \
            start and at the end, and every tool call from any session that played, changed the patch or stopped the \
            sound while it recorded, with its arguments and its offset from the first recorded sample, plus the \
            presets loaded and the trajectories and policies run. action status: the recording now. One mono input \
            carries the mix of all three panels, so a stem per panel needs an input device with a channel per panel \
            output, given in stems. Plays nothing and changes nothing on the synth. replay_session plays a manifest \
            again.";

    #[tool(
        description = "Record a session for replay. action start records the hub's \
            synth input, the mic when open and permitted and any channels named in stems, each to a WAV under recordings/sessions/<name>/ in \
            the app data directory (at most 3600 s). action stop closes the stems and writes manifest.json: the unit, the \
            tuning calibration, the patch at start and end, and every tool call that played, edited or stopped, with its \
            offset; refused for a recording the person started. action status: the recording now. Plays and changes nothing \
            on the synth. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn record_session(&self, params: Parameters<RecordSessionParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("record_session");
        let p = params.0;
        let r = match p.action {
            SessionAction::Start => self.start_session(p, false).await,
            SessionAction::Stop => self.stop_session(false).await,
            SessionAction::Status => Ok(self.session_status()),
        };
        match r {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }

    /// replay_session's description in full, served under the guide's Tool details.
    pub(crate) const REPLAY_SESSION_DETAILS: &str = "Play a recorded session again as a job and score it against the original. Reads the manifest \
            record_session wrote, optionally runs calibrate_tuning first (calibrate_first) on the replay's own \
            calibration patch (sawtooth at 4', no modulation, a 40 ms release), applies the session's start patch as \
            one undo step (after a calibration, each calibrated panel's FINE and TEMPERAMENT are moved from the \
            correction the manifest recorded to the fresh one, each pot by its own gain where pot_gains measured one \
            and through the shared pot law where not, so \
            a detune or temperament the session played stays), sends every panel's pots and FINE again at the values \
            the restored patch reads (multi-channel mode), so pots a pot_resolution fine playback left between 7-bit \
            steps sound that patch, waits until \
            the synth input has been within 6 dB of its noise floor for 0.3 s (at most 6 s; the wait is reported as \
            quiet_before_take) so no patch-change thump or release tail is in the take, then makes each call the \
            session made at its offset from the start, while \
            a new take of the synth input records to replay-<time>.wav in the session's directory. A start_job runs \
            its tool directly, alongside the calls after it. That take is the only file a replay writes: save_wav, \
            save_expression and keep's phrase are dropped, performances with save or export is left out, and what a \
            replayed calibrate_tuning measures is used and not saved (calibrate_first saves what it measures). Replayed \
            cord suggestions start pending. The replay skips recorded confirmations and never asks the person to plug in cords. It \
            goes on past a call that is refused: refused counts them and gives the first one's reason, reading begins with \
            the same, and the jobs list shows it. At the \
            end comparison.error replaces the score for an interrupted replay, a synth input change or a reported loss, \
            input fault or recording limit on either synth track. Otherwise compare_gesture scores the two (pitch RMS, \
            percent within half a semitone, level RMS, onsets, from aligned onsets, the first 300 s). Refused when the \
            manifest holds a write_program_slot: a replay never writes a slot. What ran as a job of its own cannot run \
            again from a manifest (policies, a performance one plays, a movement that follows a change, searches, \
            run_swarm, verify_cords, hold_beating_drone, explore_region), nor can scenes, looper, set_settings and \
            select_midi_port: such a manifest is refused unless skip_unreplayable is true. A change that a movement followed \
            is then made without the movement, and skipped lists every call that was not made, or not whole, and why. Each call \
            passes admit and the governor as it would directly; needs control of the synth. get_job shows the \
            progress; cancel_job stops it.";

    #[tool(
        description = "Play a recorded session again as a job and score it against the original: optionally calibrates first \
            (calibrate_first), applies the session's start patch as one undo step, waits for quiet, then makes each call at its \
            offset while a new take records, the only file it writes. At the end compare_gesture scores the two synth tracks if \
            reliable: check refused (calls refused, and why the first was) and comparison.error. A manifest with a \
            write_program_slot is refused, and one with calls that cannot run again unless skip_unreplayable. cancel_job \
            stops it. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn replay_session(&self, params: Parameters<ReplaySessionParams>, ctx: RequestContext<RoleServer>) -> Result<CallToolResult, ErrorData> {
        self.mark("replay_session");
        let p = params.0;
        let (manifest, manifest_path) = match self.sessions().read_manifest(&p.name) {
            Ok(m) => m,
            Err(e) => return fail(format!("{e}. Nothing was played")),
        };
        if manifest.state != "stopped" {
            return fail(format!("session {} is still recording or was never stopped. Nothing was played", manifest.name));
        }
        let plan = match plan_replay(&manifest, &|name| opens_a_job(self.performance_store(), name)) {
            Ok(plan) => plan,
            Err(e) => return fail(e),
        };
        if !plan.unreplayable.is_empty() && !p.skip_unreplayable.unwrap_or(false) {
            let list: Vec<String> = plan.unreplayable.iter().map(|(seq, tool, why)| format!("event {seq} {tool}: {why}")).collect();
            return fail(format!(
                "the session holds calls a replay cannot run again: {}. Pass skip_unreplayable true to replay without them. \
                 Nothing was played",
                list.join("; ")
            ));
        }
        let dir = manifest_path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut matches = manifest.stems.iter().filter(|s| s.name.eq_ignore_ascii_case(SYNTH_STEM) || s.file.eq_ignore_ascii_case("synth.wav"));
        let Some(original) = matches.next().filter(|s| s.name == SYNTH_STEM && s.file == "synth.wav" && matches.next().is_none()) else {
            return fail("Replay needs exactly one synth stem named synth.wav in the manifest. Nothing was played");
        };
        let reference_warning = score_warning(original, "session's synth stem");
        let reference = dir.join("synth.wav");
        if !reference.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return fail(format!("session {} has no synth stem on disk to score the replay against. Nothing was played", manifest.name));
        }
        if let Err(e) = self.require_connected() {
            return fail(format!("{e}. Nothing was played"));
        }
        let Some((synth, synth_version)) = self.hub().versioned_input(Role::Synth).filter(|(i, _)| i.is_live()) else {
            return fail("the audio hub has no live synth input to record the replay from. Nothing was played");
        };
        let calibrate = p.calibrate_first.unwrap_or(false).then(|| p.calibrate_arguments.clone().unwrap_or_else(|| json!({"apply": true})));
        if let Some(a) = &calibrate
            && !a.is_object()
        {
            return fail("calibrate_arguments is an object of calibrate_tuning's arguments. Nothing was played");
        }
        let calibration = match calibrate.as_ref().map(|a| serde_json::from_value::<CalibrateTuningParams>(a.clone())) {
            None => Duration::ZERO,
            Some(Ok(q)) => self.engine().read(|s| calibration_sound(&q, &s.semantic())),
            Some(Err(e)) => return fail(format!("calibrate_arguments do not fit calibrate_tuning: {e}. Nothing was played")),
        };
        let take_path = match self.sessions().path(&manifest.name, &format!("replay-{}.wav", unix_ms())) {
            Ok(t) => t,
            Err(e) => return fail(format!("{e}. Nothing was played")),
        };
        if let Some(why) = self.take_in_progress() {
            return fail(format!("{why}. Nothing was played"));
        }
        let admitted = match self.admit(Use::Edit) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let expected = Duration::from_secs_f64(manifest.duration_s.max(0.0)) + QUIET_MAX_WAIT + calibration;
        let live = Arc::new(Mutex::new(json!({ "session": manifest.name, "note": "starting" })));
        let replay = Replay {
            job: self.for_job(),
            ctx,
            panics: self.engine().panic_count(),
            synth,
            synth_version,
            reference_warning,
            plan,
            calibrate,
            restore: p.restore_start_patch.unwrap_or(true),
            manifest,
            reference,
            take_path,
            live: live.clone(),
        };
        let (steps, skipped) = (replay.plan.calls(), replay.plan.unreplayable.len());
        let call: JobFuture = Box::pin(run_replay(replay));
        match self.launch_admitted_job(&admitted, "replay_session", expected, call, Some(live)) {
            Ok(id) => ok(json!({
                "job_id": id,
                "calls": steps,
                "skipped_unreplayable": skipped,
                "expected_s": (expected.as_secs_f64() * 10.0).round() / 10.0,
                "note": "Runs on its own. get_job shows each call and the score or comparison.error. cancel_job stops it.",
            })),
            Err(why) => fail(why),
        }
    }
}

// ---------------------------------------------------------------------------
// Recording
// ---------------------------------------------------------------------------

/// A stem to open: name, input, whether it was opened for the session only.
type Planned = (String, Arc<HubInput>, bool);

impl Ps3300McpServer {
    /// The player's own sound, as a manifest keeps it: a replay lays it as theirs, so what a policy's
    /// run has moved is not in it.
    fn own_sound(&self) -> Value {
        full_partial(&SemanticPatch::from_hardware(&self.engine().read(|s| s.own_patch())))
    }

    /// The manifest's opening: who, which unit, which mode, which tuning, which patch.
    fn manifest_head(&self, name: &str, started_unix_ms: u64) -> Manifest {
        let unit = self.unit();
        let mode = self.midi_mode();
        let corrections = self.corrections();
        let calibration: Vec<Value> = corrections
            .iter()
            .map(|c| {
                c.as_ref().map_or(Value::Null, |c| {
                    json!({
                        "source": c.source,
                        "age_s": c.age_s,
                        "fine_cents": c.correction.fine_cents,
                        "pot_cents": c.correction.pot_cents,
                        "pot_gain": c.correction.pot_gain,
                        "target_cents": c.correction.target_cents,
                        "minutes_since_power_on": c.minutes_since_power_on,
                    })
                })
            })
            .collect();
        Manifest {
            format: MANIFEST_FORMAT.into(),
            version: MANIFEST_VERSION,
            name: name.to_string(),
            state: "recording".into(),
            started_unix_ms,
            duration_s: 0.0,
            recorded_by: self.session_label(),
            firmware: unit.as_ref().map_or(Value::Null, |u| json!(u.firmware)),
            unit: unit.map_or(Value::Null, |u| json!(u)),
            midi_mode: json!({ "mode": mode.name(), "read_from_synth": mode.read_from_synth }),
            calibration: json!(calibration),
            latest_calibration_age_s: corrections.iter().flatten().map(|c| c.age_s).min(),
            start_patch: self.own_sound(),
            end_patch: Value::Null,
            stems: Vec::new(),
            stems_note: STEMS_NOTE.into(),
            events: Vec::new(),
            events_lost: false,
            presets_loaded: Vec::new(),
            trajectories: Vec::new(),
            policies: Vec::new(),
            unreplayable: Vec::new(),
        }
    }

    /// The Synth input a session records. None is opened in its place: one nobody chose can be the
    /// microphone.
    fn session_synth(hub: &AudioHub) -> Result<Arc<HubInput>, String> {
        hub.input(Role::Synth).filter(|i| i.is_open()).ok_or_else(|| {
            let why = "no Synth audio input is open, and a recording opens none in its place, since it could be the microphone. The \
                       person chooses it in the window's Settings";
            tracing::warn!("record_session refused: {why}");
            why.to_string()
        })
    }

    /// The inputs a session records. A stem the hub has no input for is opened, which blocks on
    /// CoreAudio, so this runs on a blocking thread, not on the async worker
    /// ([`Ps3300McpServer::start_stems`]); it takes the hub and the sessions it reads, not the
    /// server.
    fn plan_stems(hub: &AudioHub, sessions: &Sessions, stems: &[StemSpec], include_mic: bool) -> Result<Vec<Planned>, String> {
        if stems.len() > MAX_EXTRA_STEMS {
            return Err(format!("{} stems asked; at most {MAX_EXTRA_STEMS} besides synth and mic", stems.len()));
        }
        let mut names: Vec<String> = OWN_STEMS.map(String::from).into();
        for s in stems {
            let n = check_name(&s.name).map_err(|e| format!("stem {e}"))?.to_ascii_lowercase();
            if names.contains(&n) {
                return Err(format!("stem name {n} is taken: each stem has its own name, and synth, mic, vocoder and loop are kept for the hub's own"));
            }
            if s.channel == 0 {
                return Err(format!("stem {n}: channel is 1-based"));
            }
            names.push(n);
        }
        let synth = Self::session_synth(hub)?;
        let mut out: Vec<Planned> = vec![(SYNTH_STEM.into(), synth.clone(), false)];
        if include_mic && let Some(mic) = hub.input(Role::Mic).filter(|i| i.is_open()) {
            out.push((MIC_STEM.into(), mic, false));
        }
        // While Vocoder runs its sound is what is heard, so a recording always has it.
        if let Some(v) = hub.vocoded() {
            out.push((VOCODER_STEM.into(), v, false));
        }
        // From the start, for a loop may begin at any time; dropped at the stop when none did.
        if let Some(l) = hub.looper() {
            out.push((LOOP_STEM.into(), l.track().clone(), false));
        }
        for (s, name) in stems.iter().zip(names.iter().skip(OWN_STEMS.len())) {
            let device = s.device.clone().unwrap_or_else(|| synth.device.clone());
            let channel = s.channel - 1;
            if out.iter().any(|(_, i, _)| i.channel == channel && i.device == device) {
                return Err(format!("stem {name}: channel {} of {device} is already recorded as another stem", s.channel));
            }
            match hub.find(Some(&device), channel) {
                Some(i) => out.push((name.clone(), i, false)),
                None => out.push((name.clone(), (sessions.open)(Some(&device), channel)?, true)),
            }
        }
        Ok(out)
    }

    /// Start a recording, the person's own when `by_person` (`Active::persons`). The start runs on
    /// a task of its own, so a caller that goes away (rmcp drops an unkeyed call its client
    /// cancels) cannot leave the recorder starting for ever. A start nobody waited for is undone:
    /// its files are removed and the name is free.
    pub(crate) async fn start_session(&self, p: RecordSessionParams, by_person: bool) -> Result<Value, String> {
        let server = self.clone();
        let (answer, waiting) = tokio::sync::oneshot::channel();
        let start = async move {
            let started = server.start_session_now(p, by_person).await;
            let name = started.as_ref().ok().and_then(|v| v["recording"].as_str()).map(str::to_string);
            if answer.send(started).is_err()
                && let Some(name) = name
            {
                server.discard_session(&name).await;
            }
        };
        tokio::spawn(start.with_current_subscriber());
        waiting.await.unwrap_or_else(|_| Err("the start ended before it answered; see the log".into()))
    }

    /// Stop the recording `name` and remove what it wrote: its caller went away before it began.
    async fn discard_session(&self, name: &str) {
        let sessions = self.sessions().clone();
        let (active, unwedge) = {
            let mut state = sessions.lock();
            match std::mem::replace(&mut *state, State::Idle) {
                State::Recording(a) if a.name == name => (a, Unwedge::over(&sessions, &mut state, name, State::Stopping)),
                other => {
                    *state = other;
                    return;
                }
            }
        };
        tracing::warn!("session {name}: the call that started it was cancelled before it answered, so the recording is stopped and removed");
        let manifest = active.dir.join(MANIFEST_FILE);
        let removed = crate::jobs::blocking(move || {
            remove_takes(active.stems);
            if let Err(e) = std::fs::remove_file(&manifest) {
                tracing::warn!("{} was not removed: {e}", manifest.display());
            }
        });
        if let Err(e) = removed.await {
            tracing::warn!("session {name}: the stem thread failed: {e}");
        }
        unwedge.settled(State::Idle, Some(Err(format!("session {name} was removed: the call that started it was cancelled"))));
    }

    async fn start_session_now(&self, p: RecordSessionParams, by_person: bool) -> Result<Value, String> {
        const NOTHING: &str = "Nothing was recorded";
        let name = check_name(p.name.as_deref().unwrap_or_default()).map_err(|e| format!("{e}. {NOTHING}"))?.to_string();
        let max_s = p.max_s.unwrap_or(MAX_SESSION_S);
        if !(1..=MAX_SESSION_S).contains(&max_s) {
            return Err(format!("max_s {max_s} is outside 1 to {MAX_SESSION_S}. {NOTHING}"));
        }
        // Resolving a new manifest creates its directory, so refuse before resolution.
        let hub = self.hub();
        let synth = Self::session_synth(hub).map_err(|e| format!("{e}. {NOTHING}"))?;
        let include_mic = p.include_mic.unwrap_or_else(|| by_person || hub.agent_record_mic.allowed() || hub.replaying_voice());
        let needs_permission = !by_person && (!p.stems.is_empty()
            || synth.was_microphone()
            || hub.looper().is_some_and(|l| l.track().was_microphone())
            || hub.vocoded().is_some_and(|v| hub.vocoder_replay_carrier(&v).is_none_or(|s| s.was_microphone()))
            || (include_mic && !hub.replaying_voice()));
        let grant = needs_permission.then(|| hub.agent_record_mic.require("record_session")).transpose()?;
        let sessions = self.sessions().clone();
        let manifest_path = sessions.path(&name, MANIFEST_FILE).map_err(|e| format!("{e}. {NOTHING}"))?;
        if std::fs::symlink_metadata(&manifest_path).is_ok() {
            return Err(format!("a session named {name} is already recorded at {}; pick another name. {NOTHING}", manifest_path.display()));
        }
        // Stems without a manifest (it was deleted, or never written) are still a recording, and
        // each take is renamed onto its stem's name.
        if let Some(wav) = manifest_path.parent().and_then(first_wav) {
            tracing::warn!("record_session refused {name}: {} is already there", wav.display());
            return Err(format!("{} is already there, and a recording named {name} could replace it; pick another name. {NOTHING}", wav.display()));
        }
        let unwedge = {
            let mut state = sessions.lock();
            if let Some(other) = match &*state {
                State::Idle => None,
                State::Recording(a) => Some(a.name.clone()),
                State::Starting(n, _) | State::Stopping(n, _) => Some(n.clone()),
            } {
                return Err(format!("session {other} is recording now, and one session records at a time. Stop it first. {NOTHING}"));
            }
            Unwedge::over(&sessions, &mut state, &name, State::Starting)
        };
        match self.start_stems(&sessions, &name, &p, max_s, by_person, grant).await {
            Ok((active, v)) => {
                unwedge.settled(State::Recording(Box::new(Active { persons: by_person, ..active })), None);
                Ok(v)
            }
            Err(e) => {
                unwedge.settled(State::Idle, None);
                Err(format!("{e}. {NOTHING}"))
            }
        }
    }

    /// Open every stem, wait until each file holds samples, write the opening manifest. The opens
    /// and the waits run on blocking threads, never on the async worker, which serves every other
    /// call meanwhile.
    async fn start_stems(&self, sessions: &Sessions, name: &str, p: &RecordSessionParams, max_s: u64, by_person: bool,
                         grant: Option<ps3300_audio::consent::Grant>) -> Result<(Active, Value), String> {
        use ps3300_audio::consent::{Recording, Source};
        let (hub, opening, stems) = (self.hub().clone(), sessions.clone(), p.stems.clone());
        let include_mic = p.include_mic.unwrap_or_else(|| by_person || hub.agent_record_mic.allowed() || hub.replaying_voice());
        // An extra device may be a microphone under another name.
        if !by_person && (!stems.is_empty() || (include_mic && !hub.replaying_voice())) {
            hub.agent_record_mic.require("record_session")?;
        }
        let loops = self.loop_desk();
        let planned = crate::jobs::blocking(move || {
            // So the first loop played while it records is in it. With no synth input open there is
            // none, and the recording goes on without.
            let _ = loops.looper();
            Self::plan_stems(&hub, &opening, &stems, include_mic)
        })
            .await
            .map_err(|e| format!("the stem thread failed: {e}"))??;
        if let Some(grant) = grant {
            grant.check()?;
        }
        let mut targets = Vec::new();
        for (stem, input, _) in &planned {
            let file = format!("{stem}.wav");
            let source = match stem.as_str() {
                MIC_STEM => Source::input(self.hub(), Role::Mic, input),
                SYNTH_STEM => Source::input(self.hub(), Role::Synth, input),
                // Local loop and vocoder stems can pick up private audio mid-session.
                _ => Source::Unclassified,
            };
            let recording = if by_person {
                Recording::local(source)
            } else if matches!(stem.as_str(), LOOP_STEM | SYNTH_STEM) {
                Recording::agent_input(self.hub(), Role::Synth, input, "record_session")?
            } else if stem == VOCODER_STEM && let Some(carrier) = self.hub().vocoder_replay_carrier(input) {
                // Watch the run's original carrier even if Synth has since moved.
                let mut take = Recording::agent_input(self.hub(), Role::Synth, &carrier, "record_session")?;
                if !take.source.private() {
                    take.source = Source::Replay;
                }
                take
            } else {
                Recording::agent(self.hub(), source, "record_session")?
            };
            targets.push((sessions.path(name, &file)?, file, recording));
        }
        let manifest_path = sessions.path(name, MANIFEST_FILE)?;
        let dir = manifest_path.parent().map(Path::to_path_buf).unwrap_or_default();
        let opened = crate::jobs::blocking(move || -> Result<Vec<StemTake>, String> {
            let mut takes: Vec<StemTake> = Vec::new();
            let mut failed = None;
            // All stems start at the same instant. Opening a file can block while a later
            // stem is already capturing, so sample every input before opening the first.
            let planned: Vec<_> = planned.into_iter().map(|(stem, input, private)| (stem, input.stats(), input, private)).collect();
            let at = Some(Instant::now());
            for ((stem, before, input, private), (path, file, recording)) in planned.into_iter().zip(targets) {
                let max = max_s * u64::from(input.sample_rate);
                match FileTake::start(input, private, &path, max, OPEN_TIMEOUT, at, recording) {
                    Ok(take) => takes.push(StemTake { name: stem, file, take, before }),
                    Err(e) => {
                        failed = Some(format!("stem {stem}: {e}"));
                        break;
                    }
                }
            }
            if failed.is_none() {
                failed = takes.iter().find(|t| !t.take.wait_writing(WRITING_TIMEOUT)).map(|t| {
                    format!("stem {}: no samples reached {} within {} ms", t.name, t.take.part_path().display(), WRITING_TIMEOUT.as_millis())
                });
            }
            if let Some(e) = failed {
                remove_takes(takes);
                return Err(e);
            }
            Ok(takes)
        })
        .await
        .map_err(|e| format!("the stem thread failed: {e}"))??;
        let started = opened.iter().find(|t| t.name == SYNTH_STEM).map_or_else(Instant::now, |t| t.take.started());
        let started_unix_ms = unix_ms().saturating_sub(started.elapsed().as_millis() as u64);
        let manifest = self.manifest_head(name, started_unix_ms);
        if let Err(e) = write_manifest(&manifest_path, &manifest) {
            remove_takes(opened);
            return Err(e);
        }
        let v = json!({
            "recording": name,
            "directory": dir.display().to_string(),
            "manifest": manifest_path.display().to_string(),
            "max_s": max_s,
            "stems": opened.iter().map(|t| json!({
                "name": t.name,
                "file": t.file,
                "device": t.take.input().device,
                "channel": t.take.input().channel + 1,
                "sample_rate": t.take.input().sample_rate,
                "samples_written": t.take.samples_written(),
            })).collect::<Vec<_>>(),
            "confirmed_writing": true,
            "stems_note": STEMS_NOTE,
            "note": "Every call that plays, changes the patch or stops the sound is noted from now. record_session stop \
                     closes the stems and writes the manifest.",
        });
        Ok((Active { name: name.to_string(), persons: false, dir, started, started_unix_ms, stems: opened, looper: self.hub().looper(), manifest }, v))
    }

    /// Stop the session recording and write its manifest. `by_person` when they pressed Stop in the
    /// window: an agent may not end the one they started. While another call's stop is under way
    /// this waits for that one and answers what it came to.
    pub(crate) async fn stop_session(&self, by_person: bool) -> Result<Value, String> {
        let mut out = self.stop_or_join(by_person).await?.ok_or("no session is recording")?;
        // The stems are on disk now: say so when they leave the folders over the disk budget.
        if let Some(over) = self.recordings_over_budget("record_session").await {
            out["disk_budget"] = over;
        }
        Ok(out)
    }

    /// Stop the recording, or wait for the stop under way. `None` when nothing records.
    async fn stop_or_join(&self, by_person: bool) -> Result<Option<Value>, String> {
        let Some(ended) = self.begin_stop(by_person)? else { return Ok(None) };
        wait_over(ended).await.unwrap_or_else(|| Err("the stop ended part way; see the log".into())).map(Some)
    }

    /// Start stopping the recording, on a thread of its own, or find the stop under way. The thread
    /// writes the manifest whatever becomes of the caller and of its runtime; only the end of the
    /// program cuts it short, so an exit waits for it ([`close_recorder`](Self::close_recorder)).
    /// The recorder stays stopping until the manifest is written, so the session is never seen
    /// idle while its manifest still says recording.
    fn begin_stop(&self, by_person: bool) -> Result<Option<Ended>, String> {
        let sessions = self.sessions().clone();
        let (active, unwedge) = {
            let mut state = sessions.lock();
            if let State::Recording(a) = &*state
                && a.persons
                && !by_person
            {
                tracing::warn!("{} did not stop recording {}: the person started it in the window", self.session_label(), a.name);
                return Err(format!(
                    "recording {} is the person's, started in the window, and an agent may not end it. It goes on, and nothing \
                     was stopped. Ask the person to press Stop in the window",
                    a.name
                ));
            }
            match std::mem::replace(&mut *state, State::Idle) {
                State::Recording(a) => {
                    let unwedge = Unwedge::over(&sessions, &mut state, &a.name, State::Stopping);
                    (a, unwedge)
                }
                other => {
                    let answer = match &other {
                        State::Starting(n, _) => Err(format!("session {n} is still starting")),
                        State::Stopping(_, ended) => Ok(Some(ended.clone())),
                        _ => Ok(None),
                    };
                    *state = other;
                    return answer;
                }
            }
        };
        let ended = unwedge.told.subscribe();
        let at = Instant::now();
        let calls = self.events().between(active.started, at);
        let end_patch = self.own_sound();
        let stopped_by = self.session_label();
        let kept = self.performance_store().cloned();
        let log = tracing::dispatcher::get_default(Clone::clone);
        let stop = move || {
            tracing::dispatcher::with_default(&log, || {
                let outcome = finish_session(*active, at, calls, end_patch, &stopped_by, &|name| opens_a_job(kept.as_ref(), name));
                unwedge.settled(State::Idle, Some(outcome));
            });
        };
        std::thread::Builder::new().name("ps3300-session-stop".into()).spawn(stop).map_err(|e| format!("the stop's thread did not start: {e}"))?;
        Ok(Some(ended))
    }

    /// The program is closing: let a recording that is starting start, then stop what records or
    /// wait for the stop under way, whoever asked for either, so its manifest is written before
    /// the program ends. Gives up after `wait`, with a warning in the log.
    pub async fn close_recorder(&self, wait: Duration) {
        let close = async {
            loop {
                let starting = match &*self.sessions().lock() {
                    State::Starting(_, ended) => Some(ended.clone()),
                    _ => None,
                };
                let Some(ended) = starting else { break };
                wait_over(ended).await;
            }
            // The person's own recording too: closing the program is their act.
            self.stop_or_join(true).await
        };
        match tokio::time::timeout(wait, close).await {
            Ok(Ok(None)) => {}
            Ok(Ok(Some(v))) => tracing::info!("the recording was closed with the program: {}", v["manifest"]),
            Ok(Err(e)) => tracing::warn!("the recording was not closed with the program: {e}"),
            Err(_) => tracing::warn!("the recording did not close within {} s", wait.as_secs_f64()),
        }
    }

    fn session_status(&self) -> Value {
        let state = self.sessions().lock();
        match &*state {
            State::Recording(a) => {
                let (calls, lost) = self.events().between(a.started, Instant::now());
                json!({
                    "recording": a.name,
                    "elapsed_s": r3(a.started.elapsed().as_secs_f64()),
                    "events_so_far": calls.len(),
                    "events_lost": lost,
                    "stems": a.stems.iter().map(|t| json!({
                        "name": t.name,
                        "samples_written": t.take.samples_written(),
                        "reached_cap": t.take.reached_cap(),
                        "error": t.take.error(),
                    })).collect::<Vec<_>>(),
                })
            }
            State::Starting(n, _) => json!({ "recording": n, "note": "starting" }),
            State::Stopping(n, _) => json!({ "recording": n, "note": "stopping" }),
            State::Idle => json!({ "recording": null, "note": "no session is recording" }),
        }
    }
}

// ---------------------------------------------------------------------------
// Replaying
// ---------------------------------------------------------------------------

/// Everything a replay job needs.
struct Replay {
    job: Ps3300McpServer,
    ctx: RequestContext<RoleServer>,
    panics: u64,
    synth: Arc<HubInput>,
    synth_version: u64,
    reference_warning: Option<String>,
    plan: ReplayPlan,
    calibrate: Option<Value>,
    restore: bool,
    manifest: Manifest,
    reference: PathBuf,
    take_path: PathBuf,
    live: Arc<Mutex<Value>>,
}

/// A call's result as a replay reports it: is_error and the start of an error's text. The call can be one
/// another session made, on a file that session named.
fn outcome(r: &Result<CallToolResult, ErrorData>) -> (bool, Option<String>) {
    match r {
        Ok(r) if r.is_error == Some(true) => {
            let t: String = r.content.iter().filter_map(|c| c.as_text()).map(|t| t.text.as_str()).collect();
            (true, Some(start_of(&t)))
        }
        Ok(_) => (false, None),
        Err(e) => (true, Some(start_of(&e.message))),
    }
}

/// How many of the calls in a replay's `rows` were refused and the first of them, and the same in a
/// sentence when one was.
fn refusals(rows: &[Value]) -> (Value, Option<String>) {
    let made: Vec<&Value> = rows.iter().filter(|r| r["skipped"] != true).collect();
    let refused: Vec<&Value> = made.iter().copied().filter(|r| r["is_error"] == true).collect();
    let first = refused.first().map(|r| json!({ "seq": r["seq"], "tool": r["tool"], "why": r["error"] }));
    let says = first.as_ref().map(|f| {
        let (tool, why) = (f["tool"].as_str().unwrap_or_default(), f["why"].as_str().unwrap_or("it gave no reason"));
        format!("Refused: {} of {} calls. The first was event {}, {tool}: {}", refused.len(), made.len(), f["seq"], why.trim_end_matches('.'))
    });
    (json!({ "count": refused.len(), "of": made.len(), "first": first }), says)
}

/// Wait until `until`, checking every 10 ms that the replay may go on.
async fn wait_until(job: &Ps3300McpServer, panics: u64, until: Instant) -> Result<(), String> {
    loop {
        if let Some(why) = job.lost_control(panics) {
            return Err(why);
        }
        let now = Instant::now();
        if now >= until {
            return Ok(());
        }
        tokio::time::sleep((until - now).min(Duration::from_millis(10))).await;
    }
}

/// Score the new take against the session's synth stem, from aligned onsets. A take with a sample
/// at or above `CLIP_DBFS` is refused, naming `input` (device, 0-based channel): its flattened
/// peaks would move the level and pitch it is scored on.
///
/// The stem is the score's reference and is read as compare_gesture reads one: through
/// `server::reference_wav` (a regular file of at most 256 MiB), and refused where its scored span
/// holds `measure::REFERENCE_CLIP_RUN` samples in a row at the clip line. Both refusals come after
/// the replay played, so each says the replay is not scored, not that nothing played, and each is
/// logged (the cap by `reference_wav`, the clip here). A stem is
/// mono 32-bit float, so the cap is 1398 s of session at 48 kHz and 349.5 s at 192 kHz; the score
/// reads only the first `MAX_COMPARE_S`, but `wav::read_mono` reads a file whole.
///
/// The take a replay records can be a whole session long, so it is read the bounded way:
/// `read_mono_head_and_peak` holds only the first `MAX_COMPARE_S` and walks the rest sample by
/// sample for the clip gate, so a 3600 s session at 192 kHz is scored without holding ~2.8 GB.
fn score(reference: &Path, take: &Path, input: (&str, u16)) -> Result<Value, String> {
    let len = |x: &[f32], sr: u32| (x.len() as f64 / f64::from(sr.max(1))).min(MAX_COMPARE_S) as f32;
    let not_scored = |e: &str| format!("the session's synth stem: {}. The replay ran and is not scored", measure::clause(e.trim_end().trim_end_matches("Nothing was played.")));
    let reference = crate::server::reference_wav(reference).map_err(|e| not_scored(&e))?;
    let (r, rsr) = wav::read_mono(&reference, None)?;
    if let Some(e) = measure::gesture_reference_clip_error(&reference, None, &r, rsr, 0.0, len(&r, rsr)) {
        let e = not_scored(&e);
        tracing::warn!("replay_session: {e}");
        return Err(e);
    }
    let (t, peak, tsr) = wav::read_mono_head_and_peak(take, None, MAX_COMPARE_S)?;
    // The peak is already the whole take's largest absolute sample, so the
    // one-sample slice is exactly what the whole take would have given.
    if let Some(e) = measure::clip_error("the replay take", ps3300_audio::hub::peak_dbfs(&[peak]), input.0, input.1) {
        return Err(e);
    }
    let rc = Clip { samples: &r, sample_rate: rsr, from_s: 0.0, to_s: len(&r, rsr) };
    let tc = Clip { samples: &t, sample_rate: tsr, from_s: 0.0, to_s: len(&t, tsr) };
    let c = measure::analyze_gesture(&rc, &tc, None)?;
    let mut v = json!(c);
    if let Some(m) = v.as_object_mut() {
        m.remove("path");
    }
    Ok(v)
}

/// The panic count a replay expects after it replays a stop_trajectory_and_panic: the count it
/// expected before, plus the one panic that call sends when it runs. Any more is a cancel_job or
/// another PANIC that landed since the last check, and the replay stops. Taking the engine's count
/// as the new baseline instead would absorb that panic, and the replay would play on.
fn after_replayed_stop(engine: &ps3300_midi::Engine, panics: u64, is_error: bool) -> Result<u64, String> {
    let expected = if is_error { panics } else { panics + 1 };
    if engine.panic_count() == expected && (is_error || ps3300_midi::operation::Operation::resume_after_own_stop(engine, panics)) { Ok(expected) } else { Err(measure::STOPPED_BY.to_string()) }
}

/// The patch a replay calibrates on: every panel a plain sawtooth at 4' with the filter half open,
/// no modulation and a 40 ms release (EM_RELEASE at 0.2), every mixer channel on at 0.79 (the
/// 2026-12-10 JI recheck's setup). FINE and the TEMPERAMENT pots are left for calibrate_tuning.
fn calibration_patch() -> Value {
    json!({
        "all_panels": {
            "sg_waveform": "sawtooth", "scale": "ft4", "coarse_semitones": 0.0,
            "sg_mod_on": false, "cutoff_mod_on": false, "amp_mod_on": false, "reso_mg2_mod_on": false,
            "cutoff": 0.5, "peak": 0.0, "expand": 0.0, "kbd_filter_balance": 0.0, "kbd_volume_balance": 0.0,
            "reso_intensity": 0.0, "em_attack": 0.0, "em_decay": 1.0, "em_sustain": 1.0, "em_release": 0.2,
        },
        "mixer": {
            "ch1_on": true, "ch2_on": true, "ch3_on": true,
            "ch1_volume": 0.79, "ch2_volume": 0.79, "ch3_volume": 0.79,
        },
    })
}

/// The sound calibrate_first's calibrate_tuning call plays on the replay's calibration patch over
/// `live`: its takes (four with pot_gains) at the gap its release check gives, as start_job counts
/// a calibrate_tuning job; none for a dry run.
fn calibration_sound(q: &CalibrateTuningParams, live: &SemanticPatch) -> Duration {
    if q.dry_run.unwrap_or(false) {
        return Duration::ZERO;
    }
    let on = serde_json::from_value::<PartialSemanticPatch>(calibration_patch()).map_or(*live, |cal| live.applied(&cal));
    q.sound(q.checked_gap(&on))
}

/// The 0-based panels a calibrate_tuning result says it wrote.
fn written_panels(calibration: &Value) -> Vec<usize> {
    calibration["written"]
        .as_array()
        .map(|w| w.iter().filter_map(|p| p["panel"].as_u64()).filter(|p| (1..=3).contains(p)).map(|p| p as usize - 1).collect())
        .unwrap_or_default()
}

/// A panel's tuning correction: FINE, each TEMPERAMENT pot's offset from the target the
/// calibration was asked for, that target, and each pot's own gain where calibrate_tuning's
/// pot_gains measured it.
type Correction = TuningCorrection;

/// One calibrated panel as the calibration left it: the panel (0-based), its FINE and pots, and
/// each pot's gain in the correction now in use (None where none was measured).
type Kept = (usize, f32, [f32; 12], [Option<f32>; 12]);

/// Per panel, the correction a manifest's `calibration` says was in use when the session started;
/// None where it names none. A manifest written before per-pot gains names no gain and no target:
/// none and zero.
fn recorded_corrections(calibration: &Value) -> [Option<Correction>; 3] {
    let twelve = |v: &Value| -> Option<[f32; 12]> { v.as_array()?.iter().map(|x| x.as_f64().map(|x| x as f32)).collect::<Option<Vec<_>>>()?.try_into().ok() };
    std::array::from_fn(|i| {
        let c = &calibration[i];
        let fine_cents = c["fine_cents"].as_f64()? as f32;
        let pot_cents = twelve(&c["pot_cents"])?;
        let pot_gain = c["pot_gain"].as_array().filter(|a| a.len() == 12).map_or([None; 12], |a| std::array::from_fn(|k| a[k].as_f64().map(|g| g as f32)));
        let target_cents = twelve(&c["target_cents"]).unwrap_or([0.0; 12]);
        let table_offset_cents = twelve(&c["table_offset_cents"]);
        Some(Correction { fine_cents, pot_cents, pot_gain, target_cents, table_offset_cents })
    })
}

/// A panel's pot law and, under a measured table, the table offsets of the correction now in use
/// (`TuningCorrection::table_offset_cents`).
type PanelLaw = (PotLaw, Option<[f32; 12]>);

/// `patch` with each calibrated panel's FINE and TEMPERAMENT moved from the correction in use when
/// the patch was taken (`before`; none is taken as no correction) to the fresh one, so what the
/// patch meant on top of its correction (a detune between panels, a temperament) stays and only
/// the unit's drift is taken up. Each `kept` entry is a calibrated panel ([`Kept`]); `target` is
/// the target_cents the calibration was given, which its pots sound. Each pot is read and placed as
/// every pot plan reads and places it ([`scala::pot_sounds`], [`scala::pot_for`]): the start pot
/// sounded its correction's target plus its distance from that correction's proposed pot times
/// the pot's gain, or, with no gain measured or applied, that distance read through the panel's pot
/// law (`laws`, each panel's, from `Engine::pot_law`); the fresh pot is the calibrated one moved
/// by that sound's distance from `target` the same way, over the fresh gain or back through the
/// law. Under a measured table a pot is its level plus the key's offset, the fresh correction's
/// from `laws`, the old one's from `before`. A field the patch names neither per panel nor in
/// all_panels takes the calibrated value as it is. Returns the patch and the fields that passed
/// +/-100 cents and stopped there.
fn keep_calibration(patch: &Value, kept: &[Kept], target: &[f32; 12], before: &[Option<Correction>; 3], laws: [PanelLaw; 3]) -> (Value, Vec<String>) {
    const TRAVEL: f32 = 100.0;
    let mut out = patch.clone();
    let mut clamped = Vec::new();
    let Some(o) = out.as_object_mut() else { return (out, clamped) };
    for &(i, fine_now, pots_now, gains_now) in kept {
        let key = format!("panel_{}", i + 1);
        let named = |field: &str| [&patch[&key][field], &patch["all_panels"][field]].into_iter().find(|v| !v.is_null()).cloned();
        let old = before[i].unwrap_or_default();
        // The calibration now in use, as pot plans read it: its pots sound `target`.
        let fresh = Correction {
            fine_cents: fine_now,
            pot_cents: std::array::from_fn(|k| pots_now[k] - target[k]),
            pot_gain: gains_now,
            target_cents: *target,
            table_offset_cents: laws[i].1,
        };
        let mut stop = |what: String, x: f32, past_end: bool| {
            if past_end || x.abs() > TRAVEL {
                clamped.push(what);
            }
            x.clamp(-TRAVEL, TRAVEL)
        };
        let fine = match named("fine_cents").and_then(|v| v.as_f64()) {
            Some(start) => stop(format!("{} FINE", PANEL_NAMES[i]), start as f32 - old.fine_cents + fine_now, false),
            None => fine_now,
        };
        let start_pots: Option<Vec<f32>> = named("temperament_cents").and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect()));
        let pots: [f32; 12] = match start_pots.filter(|p| p.len() == 12) {
            Some(start) => std::array::from_fn(|k| {
                let law = laws[i].0;
                let (pot, range) = scala::pot_for(law, scala::pot_sounds(law, start[k], k, Some(&old)), k, Some(&fresh));
                stop(format!("{} TEMPERAMENT {}", PANEL_NAMES[i], measure::PITCH_CLASSES[k]), pot as f32, range == Range::Clamped)
            }),
            None => pots_now,
        };
        let panel = o.entry(key).or_insert_with(|| json!({}));
        if !panel.is_object() {
            *panel = json!({});
        }
        panel["fine_cents"] = json!(fine);
        panel["temperament_cents"] = json!(pots);
    }
    (out, clamped)
}

/// The newest `QUIET_SPAN` of an input, `x`, against its `floor`: its median and loudest 10 ms
/// windows, dBFS, and whether it is quiet (median within `QUIET_DB` of the floor and loudest
/// within `QUIET_PEAK_DB`).
pub(crate) fn is_quiet(x: &[f32], sample_rate: u32, floor: f32) -> (bool, f32, f32) {
    let median = ps3300_audio::median_window_dbfs(x, sample_rate);
    let loudest = ps3300_audio::loudest_dbfs(x, sample_rate);
    (median <= floor + QUIET_DB && loudest <= floor + QUIET_PEAK_DB, median, loudest)
}

/// Wait until the newest `QUIET_SPAN` of `input` is quiet against its floor (`is_quiet`; the
/// floor is the 5th percentile of the 10 ms windows the rewind holds), at least `QUIET_SPAN` and
/// at most `QUIET_MAX_WAIT`. Err when the replay lost control meanwhile; Ok with what was found either way.
/// explore_region waits the same way before each take, and calibrate_tuning before each panel's.
pub(crate) async fn wait_for_quiet(job: &Ps3300McpServer, panics: u64, input: &Arc<HubInput>) -> Result<Value, String> {
    let began = Instant::now();
    let sr = input.sample_rate;
    wait_until(job, panics, began + QUIET_SPAN).await?;
    let whole = input.clone();
    let floor = crate::jobs::blocking(move || ps3300_audio::floor_dbfs(&whole.last_seconds(ps3300_audio::REWIND_SECONDS as f32), sr))
        .await
        .map_err(|e| format!("the level reader failed: {e}"))?;
    let Some(floor) = floor else {
        return Ok(json!({ "quiet": false, "note": "the synth input holds only digital zeros, so no floor was read; the take starts now" }));
    };
    let r1 = |x: f32| (x * 10.0).round() / 10.0;
    loop {
        let (quiet, median, level) = is_quiet(&input.last_seconds(QUIET_SPAN.as_secs_f32()), sr, floor);
        let waited_ms = began.elapsed().as_millis() as u64;
        if quiet {
            return Ok(json!({ "quiet": true, "floor_dbfs": r1(floor), "median_dbfs": r1(median), "level_dbfs": r1(level), "waited_ms": waited_ms }));
        }
        if began.elapsed() >= QUIET_MAX_WAIT {
            return Ok(json!({
                "quiet": false, "floor_dbfs": r1(floor), "median_dbfs": r1(median), "level_dbfs": r1(level), "waited_ms": waited_ms,
                "note": format!(
                    "the synth input's last {} ms stayed more than {QUIET_DB} dB over its floor (median 10 ms window) or \
                     {QUIET_PEAK_DB} dB (loudest) for {} s, so the take started over sound; what sounded may move the \
                     score's onset",
                    QUIET_SPAN.as_millis(),
                    QUIET_MAX_WAIT.as_secs()
                ),
            }));
        }
        wait_until(job, panics, Instant::now() + Duration::from_millis(20)).await?;
    }
}

/// Apply `patch` through apply_semantic_patch as one undo step named for the replay.
async fn apply_for_replay(job: &Ps3300McpServer, ctx: &RequestContext<RoleServer>, session: &str, what: &str, why: &str, patch: Value) -> (bool, Option<String>) {
    let args = json!({ "patch_name": format!("Replay {session}: {what}"), "rationale": why, "patch": patch });
    outcome(&job.call_by_name("apply_semantic_patch", args, ctx).await)
}

/// The replay take in the engine status while this lives, so the window shows MEASURING from the
/// take's first sample to its last, between the replayed calls too. Dropped on every way out,
/// a cancelled or failed job included.
struct ReplayShown(Arc<ps3300_midi::Engine>);

impl ReplayShown {
    fn new(engine: Arc<ps3300_midi::Engine>, session: &str, duration_s: f64) -> Self {
        engine.set_replay_status(Some(ps3300_midi::ReplayStatus {
            session: session.to_string(),
            started_ms: crate::clock::unix_ms(),
            duration_ms: (duration_s.max(0.0) * 1000.0).round() as u64,
        }));
        Self(engine)
    }
}

impl Drop for ReplayShown {
    fn drop(&mut self) {
        self.0.set_replay_status(None);
    }
}

async fn run_replay(r: Replay) -> Result<CallToolResult, ErrorData> {
    let Replay { job, ctx, mut panics, synth, synth_version, reference_warning, plan, calibrate, restore, manifest, reference, take_path, live } = r;
    let set_live = |v: Value| *live.lock().unwrap_or_else(|e| e.into_inner()) = v;
    let mut report = json!({ "session": manifest.name, "reference": reference.display().to_string() });
    let finish = |mut report: Value, stopped: Option<String>| {
        report["stopped"] = json!(stopped);
        let text = vec![ContentBlock::text(serde_json::to_string_pretty(&report).unwrap_or_default())];
        Ok(if stopped.is_some() { CallToolResult::error(text) } else { CallToolResult::success(text) })
    };
    let mut before_calibration = None;
    let mut calibrated = Vec::new();
    let mut corrections_before: [Option<Correction>; 3] = [None; 3];
    if let Some(args) = calibrate {
        let live_patch = job.engine().read(|s| full_partial(&s.semantic()));
        corrections_before = job.corrections().map(|c| c.map(|c| c.correction));
        set_live(json!({ "session": manifest.name, "step": "calibration patch" }));
        let why = "A plain patch to calibrate on, so the readings do not depend on what was live.";
        if let (true, error) = apply_for_replay(&job, &ctx, &manifest.name, "calibration patch", why, calibration_patch()).await {
            return finish(report, Some(format!("the calibration patch was refused, so nothing was replayed: {}", error.unwrap_or_default())));
        }
        set_live(json!({ "session": manifest.name, "step": "calibrate_tuning" }));
        let res = job.call_by_name("calibrate_tuning", args, &ctx).await;
        let (is_error, error) = outcome(&res);
        report["calibration"] = match &res {
            Ok(r) => r.content.iter().filter_map(|c| c.as_text()).filter_map(|t| serde_json::from_str::<Value>(&t.text).ok()).next().unwrap_or(json!({ "is_error": is_error, "error": error })),
            Err(_) => json!({ "is_error": true, "error": error }),
        };
        if is_error {
            // Put back what was live, unless someone else has the synth now.
            if job.lost_control(panics).is_none() {
                let why = "The patch that was live before the replay's calibration.";
                apply_for_replay(&job, &ctx, &manifest.name, "patch before calibration", why, live_patch).await;
            }
            return finish(report, Some(format!("calibrate_tuning failed, so nothing was replayed: {}", error.unwrap_or_default())));
        }
        calibrated = written_panels(&report["calibration"]);
        before_calibration = Some(live_patch);
        panics = job.engine().panic_count();
    }
    let restoring = if restore && manifest.start_patch.is_object() {
        let before = recorded_corrections(&manifest.calibration);
        Some((manifest.start_patch.clone(), before, "session start", "The patch the recorded session started from."))
    } else {
        before_calibration.map(|p| (p, corrections_before, "patch before calibration", "The patch that was live before the replay's calibration."))
    };
    if let Some((patch, before, what, why)) = restoring {
        // The gains the correction now in use carries: this calibration's, or a pot's earlier
        // gain where this run did not measure it, as every later pot plan reads them.
        let in_use = job.corrections();
        let gains_now: [[Option<f32>; 12]; 3] = in_use.map(|c| c.map_or([None; 12], |c| c.correction.pot_gain));
        let pot_law = job.engine().pot_law();
        let laws: [PanelLaw; 3] = std::array::from_fn(|i| (pot_law.for_panel(i), in_use[i].and_then(|c| c.correction.table_offset_cents)));
        // Under a measured table a correction made by CC under the curve says nothing about the
        // table's levels; the session's start pots would be read through the wrong law.
        let unreadable: Vec<String> = calibrated
            .iter()
            .filter(|&&i| before[i].is_some_and(|c| !c.readable_under(laws[i].0)) || (laws[i].0.is_table() && laws[i].1.is_none()))
            .map(|&i| format!("{} ({})", i + 1, PANEL_NAMES[i]))
            .collect();
        if !unreadable.is_empty() {
            return finish(report, Some(format!(
                "panel {}: a calibration involved was made by CC under the curve, and the pot law in use is a measured table; \
                 keep_calibration cannot carry the session's pots across the two, so nothing was replayed",
                unreadable.join(", ")
            )));
        }
        // The pots the calibration left, as the synth holds them: under a table the 10-bit values
        // of the last dump, which the table reads (the live patch holds their 7-bit readings).
        let kept: Vec<Kept> = job.engine().read(|s| {
            let sem = s.semantic();
            calibrated.iter().map(|&i| (i, sem.panels[i].fine_cents, sem.panels[i].temperament_cents, gains_now[i])).collect()
        });
        let kept: Vec<Kept> = kept
            .into_iter()
            .map(|(i, fine, pots, gains)| {
                let on_synth = laws[i].0.is_table().then(|| job.engine().pots_on_synth(i)).flatten();
                (i, fine, on_synth.map_or(pots, |p| p.map(|x| ps3300_core::codec::ten_bit_to_bipolar(x, 100.0))), gains)
            })
            .collect();
        let target: [f32; 12] = report["calibration"]["target_cents"]
            .as_array()
            .filter(|a| a.len() == 12)
            .map_or([0.0; 12], |a| std::array::from_fn(|k| a[k].as_f64().unwrap_or(0.0) as f32));
        let (restored, clamped) = keep_calibration(&patch, &kept, &target, &before, laws);
        let table_pots: Vec<(usize, [f32; 12])> = if pot_law.table() {
            calibrated
                .iter()
                .filter_map(|&i| {
                    let a = restored[format!("panel_{}", i + 1)]["temperament_cents"].as_array()?;
                    let c: Vec<f32> = a.iter().filter_map(|x| x.as_f64().map(|x| x as f32)).collect();
                    Some((i, <[f32; 12]>::try_from(c).ok()?))
                })
                .collect()
        } else {
            Vec::new()
        };
        if let (true, error) = apply_for_replay(&job, &ctx, &manifest.name, what, why, restored).await {
            return finish(report, Some(format!("the patch to restore ({what}) was refused, so nothing was replayed: {}", error.unwrap_or_default())));
        }
        // Under a measured table the calibrated panels' pots go by 41h dump at the 10-bit values
        // keep_calibration placed them on (the restore put only their 7-bit readings in the live
        // patch), and the take waits until the dump has left.
        if !table_pots.is_empty() {
            if let Err(e) = job.pots_free("the restored tuning", &table_pots.iter().map(|&(i, _)| i).collect::<Vec<_>>()) {
                return finish(report, Some(format!("the restored pots were not set, so nothing was replayed: {e}")));
            }
            let ten: Vec<(usize, [u16; 12])> = table_pots.iter().map(|&(i, c)| (i, crate::server::ten_bit_pots(&c))).collect();
            let left = match job.engine().write_pots(&ten, |_| ()) {
                Ok((_, rx)) => crate::jobs::blocking(move || rx.recv_timeout(crate::server::POT_DUMP_WAIT)).await.ok().and_then(|r| r.ok()),
                Err(e) => return finish(report, Some(format!("the restored pots could not be set by dump, so nothing was replayed: {e}"))),
            };
            if !matches!(left, Some(Ok(_))) {
                return finish(report, Some("the restored pots' 41h dump did not leave in time, so nothing was replayed".to_string()));
            }
        }
        // A pot_resolution fine playback leaves pots, and a beat servo FINE, between the 7-bit
        // steps the live patch reads, and the restore sends no CC for a value whose reading it
        // already holds. Send every panel's pots and FINE again at their readings, as
        // calibrate_tuning does before its takes, so the take starts from the patch restored. A
        // tuned playback and the beat servo need multi-channel mode, and in single-channel mode
        // these per-channel CCs would not reach a panel.
        if job.midi_mode().per_panel {
            let live = job.engine().live_patch();
            let table = job.engine().pot_law().table();
            let ccs: Vec<[u8; 3]> = (0..3).flat_map(|pi| crate::server::on_grid_ccs(&live, pi, table)).collect();
            if let Err(e) = job.engine().send_channel_messages(&ccs) {
                return finish(report, Some(format!("the restored pots could not be sent again, so nothing was replayed: {e}")));
            }
        }
        report["restored"] = json!({
            "patch": what,
            "kept_fine_and_temperament_of_panels": calibrated.iter().map(|i| i + 1).collect::<Vec<_>>(),
            "correction_before": calibrated.iter().map(|&i| json!({
                "panel": i + 1,
                "fine_cents": before[i].map(|c| c.fine_cents),
                "pot_cents": before[i].map(|c| c.pot_cents),
                "pot_gain": before[i].map(|c| c.pot_gain),
                "target_cents": before[i].map(|c| c.target_cents),
            })).collect::<Vec<_>>(),
            "pot_gain_now": calibrated.iter().map(|&i| json!({ "panel": i + 1, "pot_gain": gains_now[i] })).collect::<Vec<_>>(),
            "clamped": clamped,
        });
    }
    set_live(json!({ "session": manifest.name, "step": "waiting for the synth input to fall quiet" }));
    report["quiet_before_take"] = match wait_for_quiet(&job, panics, &synth).await {
        Ok(v) => v,
        Err(why) => return finish(report, Some(format!("the replay stopped: {why}"))),
    };
    let max =(manifest.duration_s.max(0.0) as u64 + 5).min(MAX_SESSION_S) * u64::from(synth.sample_rate);
    let (input, path) = (synth.clone(), take_path.clone());
    let take = match crate::jobs::blocking(move || {
        let recording = ps3300_audio::consent::Recording::local(ps3300_audio::consent::Source::Unclassified);
        let t = FileTake::start(input, false, &path, max, OPEN_TIMEOUT, None, recording)?;
        if t.wait_writing(WRITING_TIMEOUT) {
            return Ok(t);
        }
        discard(t);
        Err(format!("the take never reached {}", path.display()))
    })
    .await
    {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return finish(report, Some(format!("the replay take did not start: {e}"))),
        Err(e) => return finish(report, Some(format!("the replay take did not start: {e}"))),
    };
    let t0 = take.started();
    let shown = ReplayShown::new(job.engine().clone(), &manifest.name, manifest.duration_s);
    let mut rows = Vec::new();
    let mut alongside = Vec::new();
    let mut stopped = None;
    let mut made = 0;
    let job = job.for_replayed_calls();
    for step in &plan.steps {
        if let Err(why) = wait_until(&job, panics, t0 + Duration::from_secs_f64(step.offset_s.max(0.0))).await {
            stopped = Some(format!("the replay stopped: {why}"));
            break;
        }
        let at_s = r3(t0.elapsed().as_secs_f64());
        if step.run != Run::LeaveOut {
            made += 1;
            set_live(json!({ "session": manifest.name, "call": made, "of": plan.calls(), "tool": step.call, "at_s": at_s }));
        }
        let mut row = json!({
            "seq": step.seq,
            "tool": step.tool,
            "offset_s": step.offset_s,
            "at_s": at_s,
            "late_ms": ((at_s - step.offset_s) * 1000.0).round(),
        });
        if step.call != step.tool {
            row["called"] = json!(step.call);
        }
        if let Some(n) = &step.note {
            row["note"] = json!(n);
        }
        match step.run {
            Run::LeaveOut => {
                tracing::info!("the replay left out event {} {}: {}", step.seq, step.tool, step.note.as_deref().unwrap_or_default());
                row["skipped"] = json!(true);
                row["is_error"] = json!(false);
            }
            Run::Alongside => {
                let (j, c, name, args) = (job.clone(), ctx.clone(), step.call.clone(), step.arguments.clone());
                alongside.push((
                    rows.len(),
                    crate::jobs::Part::spawn(async move {
                        let (answer, note) = without_refused_keys(&name, args, |a| j.call_by_name(&name, a, &c)).await;
                        (outcome(&answer), note)
                    }),
                ));
            }
            Run::Inline | Run::Panic => {
                let (answer, note) = without_refused_keys(&step.call, step.arguments.clone(), |a| job.call_by_name(&step.call, a, &ctx)).await;
                add_note(&mut row, note);
                let (is_error, error) = outcome(&answer);
                row["is_error"] = json!(is_error);
                if let Some(e) = error {
                    row["error"] = json!(e);
                }
                if step.run == Run::Panic {
                    match after_replayed_stop(job.engine(), panics, is_error) {
                        Ok(p) => panics = p,
                        Err(why) => {
                            stopped = Some(format!("the replay stopped: {why}"));
                            rows.push(row);
                            break;
                        }
                    }
                }
            }
        }
        rows.push(row);
    }
    if stopped.is_none() {
        let end = t0 + Duration::from_secs_f64(manifest.duration_s.max(0.0));
        if let Err(why) = wait_until(&job, panics, end).await {
            stopped = Some(format!("the replay stopped: {why}"));
        }
    }
    for (i, h) in alongside {
        let ((is_error, error), note) = h.ended().await.unwrap_or(((true, Some("the call's task failed".into())), None));
        add_note(&mut rows[i], note);
        rows[i]["is_error"] = json!(is_error);
        if let Some(e) = error {
            rows[i]["error"] = json!(e);
        }
    }
    let summary = crate::jobs::blocking(move || stop_take("replay", take, Instant::now(), None)).await;
    drop(shown);
    let (refused, says) = refusals(&rows);
    if let Some(says) = &says {
        tracing::warn!("replay_session {}: {says}", manifest.name);
    }
    // The jobs list shows this and not the report.
    live.lock().unwrap_or_else(|e| e.into_inner())["refused"] = refused.clone();
    report["refused"] = refused;
    report["calls"] = json!(rows);
    report["skipped"] = json!({
        "unreplayable": plan.unreplayable.iter().map(|(seq, tool, why)| json!({ "seq": seq, "tool": tool, "why": why })).collect::<Vec<_>>(),
        "left_out": plan.steps.iter().filter(|s| s.run == Run::LeaveOut).map(|s| json!({ "seq": s.seq, "tool": s.tool, "why": s.note })).collect::<Vec<_>>(),
        "errored_in_session": plan.errored.iter().map(|(seq, tool)| json!({ "seq": seq, "tool": tool })).collect::<Vec<_>>(),
    });
    let reading = |text: &str| match &says {
        Some(says) => format!("{says}. The take is without them. {text}"),
        None => text.to_string(),
    };
    let (summary, trouble) = match summary {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return finish(report, Some(stopped.unwrap_or(format!("the replay take failed: {e}")))),
        Err(e) => return finish(report, Some(stopped.unwrap_or(format!("the replay take failed: {e}")))),
    };
    let entry = stem_entry("replay", &take_path.file_name().unwrap_or_default().to_string_lossy(), &summary, trouble);
    report["take"] = json!(entry);
    report["take_path"] = json!(summary.path.display().to_string());
    // A FileTake holds its original stream even when the window switches
    // inputs. A switch away and back cannot be detected by the device name.
    let mut warnings: Vec<_> = reference_warning.into_iter().chain(score_warning(&entry, "replay take")).collect();
    if job.hub().versioned_input(Role::Synth).is_none_or(|(_, v)| v != synth_version) {
        warnings.push("synth input changed during replay".into());
    }
    if stopped.is_some() {
        warnings.push("replay interrupted".into());
    }
    if !warnings.is_empty() {
        let why = warnings.join(" / ");
        tracing::warn!("replay_session: no score: {why}");
        report["comparison"] = json!({ "error": why });
        report["reading"] = json!(reading("No score. Check comparison.error and the two synth recordings. late_ms still reports call timing."));
        return finish(report, stopped);
    }
    let (rp, tp, device, channel) = (reference.clone(), summary.path.clone(), summary.device.clone(), summary.channel);
    report["comparison"] = match crate::jobs::blocking(move || score(&rp, &tp, (&device, channel))).await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => json!({ "error": e }),
        Err(e) => json!({ "error": e.to_string() }),
    };
    report["reading"] = json!(reading(
        "comparison is the new take against the session's synth stem, from aligned onsets, by the compare_gesture \
         analysis: pitch_rms_semitones and within_half_semitone_pct for pitch, level_rms_db for loudness. Positive pitch \
         differences: the replay is sharp. late_ms is how far after its session offset each call started.",
    ));
    finish(report, stopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::pot_law::InUse;

    /// The quiet rule on silence that is not steady and on a release tail. Hiss at -80 dBFS
    /// gives the floor. A silent 300 ms with one 10 ms window 9 dB up, as the loudest window of
    /// the 2026-12-10 takes' silences reached 9.8 dB, is quiet; a tail falling 40 dB over 1.5 s
    /// is not while its middle sits 9 dB or more over the floor, and is at 3 dB. Seen failing
    /// with the loudest window held to 6 dB: the bursty silence read as sound.
    #[test]
    fn the_quiet_rule_passes_bursty_silence_and_holds_a_decaying_tail() {
        const SR: u32 = 16_000;
        let mut seed = 11u32;
        let mut hiss = |n: usize, rms: f32| -> Vec<f32> {
            (0..n)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * rms * 3f32.sqrt()
                })
                .collect()
        };
        let noise = 10f32.powf(-80.0 / 20.0);
        let floor = ps3300_audio::floor_dbfs(&hiss(2 * SR as usize, noise), SR).unwrap();
        let span = (SR as f32 * QUIET_SPAN.as_secs_f32()) as usize;
        let win = SR as usize / 100;

        let mut bursty = hiss(span, noise);
        let up = 10f32.powf(9.0 / 20.0);
        bursty[12 * win..13 * win].iter_mut().for_each(|v| *v *= up);
        let (quiet, median, loudest) = is_quiet(&bursty, SR, floor);
        assert!(loudest - floor > 8.0, "the burst is there: {loudest} over {floor}");
        assert!(quiet, "bursty silence: median {median}, loudest {loudest}, floor {floor}");

        // A tone falling 40 dB over 1.5 s (8 dB over the span) over the hiss, its middle `over`
        // dB above the floor.
        let mut tail = |over: f32| -> Vec<f32> {
            let h = hiss(span, noise);
            let mid = 10f32.powf((floor + over) / 20.0) * 2f32.sqrt();
            h.iter()
                .enumerate()
                .map(|(i, n)| {
                    let t = i as f32 / SR as f32;
                    let g = 10f32.powf(-(t - 0.15) * 40.0 / 1.5 / 20.0);
                    n + mid * g * (2.0 * std::f32::consts::PI * 220.0 * t).sin()
                })
                .collect()
        };
        for over in [20.0, 9.0] {
            let (quiet, median, loudest) = is_quiet(&tail(over), SR, floor);
            assert!(!quiet, "a tail {over} dB up: median {median}, loudest {loudest}, floor {floor}");
        }
        let (quiet, median, _) = is_quiet(&tail(3.0), SR, floor);
        assert!(quiet, "a tail 3 dB up: median {median}, floor {floor}");
    }

    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use rmcp::ServiceExt;
    use rmcp::model::{CallToolRequestParams, ClientConfig};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn event(seq: u64, tool: &str, offset_s: f64, arguments: Value) -> ManifestEvent {
        ManifestEvent { seq, tool: tool.into(), session: "s".into(), offset_s, unix_ms: 0, duration_ms: 0, arguments, is_error: false, error: None }
    }

    fn manifest(events: Vec<ManifestEvent>) -> Manifest {
        let mut m = Ps3300McpServer::new(None, Engine::start(EngineConfig { midi_enabled: false, ..Default::default() }), PresetLibrary::new(std::env::temp_dir()))
            .manifest_head("t", 0);
        m.events = events;
        m.state = "stopped".into();
        m
    }

    fn args(v: Value) -> JsonObject {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn the_log_takes_calls_that_play_or_edit_and_not_dry_runs_or_reads() {
        assert!(logged("apply_semantic_patch", Some(&args(json!({"patch_name": "x"})))));
        assert!(!logged("apply_semantic_patch", Some(&args(json!({"patch_name": "x", "dry_run": true})))));
        assert!(!logged("get_synth_status_and_patch", None));
        assert!(!logged("record_session", Some(&args(json!({"action": "start"})))));
        assert!(logged("measure", Some(&args(json!({"notes": [{"midi": 60}]})))));
        assert!(logged("load_preset", Some(&args(json!({"name": "x"})))));
        assert!(logged("play_factory_gesture", Some(&args(json!({})))));
        assert!(!logged("list_presets", Some(&args(json!({})))));
        assert!(!logged("save_preset", Some(&args(json!({"name": "x"})))));
        assert!(!logged("render_take", Some(&args(json!({"take": "x"})))));
        assert!(logged("voice_to_trajectory", Some(&args(json!({"wav": "a.wav", "play": true})))));
        assert!(!logged("voice_to_trajectory", Some(&args(json!({"wav": "a.wav"})))));
        assert!(logged("write_program_slot", Some(&args(json!({"slot": "A-01"})))));
    }

    /// The split preset tools land in the manifest's summaries as their alias's actions do.
    #[test]
    fn the_summaries_name_presets_and_gestures_from_the_split_tools_and_the_alias() {
        let event = |seq: u64, tool: &str, arguments: Value| ManifestEvent {
            seq,
            tool: tool.into(),
            session: "s".into(),
            offset_s: seq as f64,
            unix_ms: 0,
            duration_ms: 0,
            arguments,
            is_error: false,
            error: None,
        };
        let events = [
            event(1, "load_preset", json!({"name": "Mellow Swell Brass"})),
            event(2, "manage_preset_library", json!({"action": "load", "name": "UFO"})),
            event(3, "play_factory_gesture", json!({})),
            event(4, "manage_preset_library", json!({"action": "play_factory_trajectory", "name": "brightening"})),
        ];
        let (presets, trajectories, _) = summaries(&events);
        let names = |v: &[Value]| v.iter().map(|x| x["name"].clone()).collect::<Vec<_>>();
        assert_eq!(names(&presets), [json!("Mellow Swell Brass"), json!("UFO")]);
        assert_eq!(names(&trajectories), [Value::Null, json!("brightening")]);
        assert_eq!(trajectories[0]["tool"], "play_factory_gesture");
    }

    #[test]
    fn the_log_keeps_the_window_in_start_order_and_says_when_it_dropped_some() {
        let log = EventLog::default();
        let t0 = Instant::now();
        let done = CallToolResult::success(vec![ContentBlock::text("{}")]);
        log.push("apply_semantic_patch", "s", json!({"n": 2}), t0 + Duration::from_millis(20), 0, &done);
        log.push("play_trajectory", "s", json!({"n": 1}), t0 + Duration::from_millis(10), 0, &done);
        log.push("cancel_job", "s", json!({}), t0 + Duration::from_millis(15), 0, &CallToolResult::success(vec![ContentBlock::text("{\"panic_sent\": false}")]));
        let (calls, lost) = log.between(t0, t0 + Duration::from_secs(1));
        assert_eq!(calls.iter().map(|c| c.tool.as_str()).collect::<Vec<_>>(), ["play_trajectory", "apply_semantic_patch"], "a cancel that stopped nothing is left out");
        assert!(!lost);
        for i in 0..MAX_EVENTS as u64 {
            log.push("set_note_swoop", "s", json!({}), t0 + Duration::from_millis(30 + i), 0, &done);
        }
        assert_eq!(log.len(), MAX_EVENTS);
        assert!(log.between(t0, t0 + Duration::from_secs(60)).1, "the two earliest calls were dropped");
        assert!(!log.between(t0 + Duration::from_millis(40), t0 + Duration::from_secs(60)).1, "a later window lost nothing");
    }

    /// What one session's call left in a manifest is read by whoever stops the recording or replays it:
    /// the files go by their names, and the arguments, which a replay needs and no tool shows, stay as
    /// they were sent. Seen failing with the error and the take's path kept as they came: both said
    /// /Users/ann.marlowe.
    #[test]
    fn what_a_recorded_call_leaves_to_read_names_no_folder() {
        let (log, t0) = (EventLog::default(), Instant::now());
        let wav = "/Users/ann.marlowe/Songs for Dr Vo/hum 4.wav";
        let said = |text: String| ContentBlock::text(text);
        log.push("voice_to_gesture", "a", json!({"wav": wav, "play": true}), t0, 0, &CallToolResult::success(vec![said("{}".into())]));
        let refusal = CallToolResult::error(vec![said(format!("{wav}: No such file or directory (os error 2). Nothing was played"))]);
        log.push("voice_to_gesture", "a", json!({"wav": wav, "play": true}), t0, 0, &refusal);
        let (calls, _) = log.between(t0, Instant::now());
        assert_eq!(calls[1].error.as_deref(), Some("hum 4.wav: No such file or directory (os error 2). Nothing was played"));
        assert!(calls.iter().all(|c| c.arguments["wav"] == wav), "a replay opens the file that was meant");
        let (_, played, _) = summaries(&[event(1, "voice_to_gesture", 0.0, calls[0].arguments.clone())]);
        assert_eq!(played[0]["wav"], "hum 4.wav", "{played:?}");
        assert_eq!(outcome(&Ok(refusal)).1.as_deref(), calls[1].error.as_deref(), "a replay reports it in the same words");
        let thrown = ErrorData::invalid_params(format!("wav {wav:?} is not a file"), None);
        assert_eq!(outcome(&Err(thrown)).1.as_deref(), Some("wav \"hum 4.wav\" is not a file"));
    }

    /// The log is bounded in memory, not only in calls. One call's arguments over the cap are
    /// replaced by their size and the call is named as one a replay cannot run, never run with
    /// what is left of them; calls that together pass the log's cap drop the oldest, and the
    /// window says so. Seen failing with neither cap checked: the large call kept its text.
    #[test]
    fn the_log_is_bounded_by_what_its_arguments_take() {
        let log = EventLog::default();
        let from = Instant::now();
        let done = CallToolResult::success(vec![]);
        let push = |tool: &str, bytes: usize| log.push(tool, "t", json!({"name": "x".repeat(bytes)}), Instant::now(), 0, &done);
        push("load_preset", MAX_CALL_BYTES);
        push("stop_trajectory_and_panic", MAX_CALL_BYTES);
        let (calls, lost) = log.between(from, Instant::now());
        assert!(calls.iter().all(|c| weight(&c.arguments) < 1024) && !lost, "{:?}", calls.iter().map(|c| weight(&c.arguments)).collect::<Vec<_>>());
        let m = manifest(calls.into_iter().map(|c| event(c.seq, &c.tool, 0.0, c.arguments)).collect());
        let plan = plan_replay(&m, &|_| false).unwrap();
        assert_eq!(plan.unreplayable.iter().map(|(seq, tool, _)| (*seq, tool.as_str())).collect::<Vec<_>>(), [(1, "load_preset")]);
        assert_eq!(plan.steps.iter().map(|s| &s.run).collect::<Vec<_>>(), [&Run::Panic], "a stop needs no arguments");

        let each = MAX_CALL_BYTES - 4096;
        for _ in 0..6 {
            push("load_preset", each);
        }
        let (calls, lost) = log.between(from, Instant::now());
        assert!(lost, "the window says older calls were dropped");
        assert!(calls.iter().map(|c| weight(&c.arguments)).sum::<usize>() <= MAX_LOG_BYTES);
        assert_eq!(calls.iter().map(|c| c.seq).collect::<Vec<_>>(), [5, 6, 7, 8], "the newest are kept");
    }

    /// A cancel_job (or the window's PANIC) that lands before a replayed stop_trajectory_and_panic
    /// returns stops the replay; the replayed stop alone does not.
    #[test]
    fn a_cancel_around_a_replayed_stop_is_not_taken_as_the_stop() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let baseline = engine.panic_count();
        engine.stop_and_panic(); // cancel_job, after the replay's last check
        engine.stop_and_panic(); // the replayed stop
        assert!(after_replayed_stop(&engine, baseline, false).is_err(), "the cancel is seen");
        let baseline = engine.panic_count();
        engine.stop_and_panic();
        assert_eq!(after_replayed_stop(&engine, baseline, false), Ok(baseline + 1), "the replay's own stop");
        assert_eq!(after_replayed_stop(&engine, baseline + 1, true), Ok(baseline + 1), "a refused stop sent nothing");
        engine.shutdown();
    }

    #[test]
    fn a_replay_runs_the_calls_in_start_order_and_maps_jobs_and_stops() {
        let m = manifest(vec![
            event(3, "play_trajectory", 2.0, json!({"trajectory": {"name": "riser"}})),
            event(1, "apply_semantic_patch", 0.5, json!({"patch_name": "a"})),
            event(4, "start_job", 2.5, json!({"tool": "measure_notes", "arguments": {"notes": [60], "save_wav": "x.wav"}})),
            event(5, "stop_trajectory_and_panic", 3.0, json!({})),
            event(2, "set_microtuning", 1.0, json!({"mode": "equal"})),
            ManifestEvent { is_error: true, ..event(6, "audition_chord", 3.5, json!({})) },
        ]);
        let plan = plan_replay(&m, &|_| false).unwrap();
        let order: Vec<(u64, &str, &str)> = plan.steps.iter().map(|s| (s.seq, s.tool.as_str(), s.call.as_str())).collect();
        assert_eq!(
            order,
            [
                (1, "apply_semantic_patch", "apply_semantic_patch"),
                (2, "set_microtuning", "set_microtuning"),
                (3, "play_trajectory", "play_trajectory"),
                (4, "start_job", "measure"),
                (5, "stop_trajectory_and_panic", "stop_trajectory_and_panic"),
            ]
        );
        assert_eq!(plan.steps[3].run, Run::Alongside);
        assert_eq!(plan.steps[3].arguments, json!({"notes": [60]}), "save_wav is dropped");
        assert_eq!(plan.steps[4].run, Run::Panic);
        assert_eq!(plan.errored, [(6, "audition_chord".to_string())]);
        assert!(plan.unreplayable.is_empty());
    }

    /// A replay plays and keeps nothing: an argument named save_ is taken out of every call it makes,
    /// and the call's note names it. One that keeps a file under another word needs its own line in
    /// `replay_arguments`, as `keep`'s phrase has, or is not in a session's list, as the two calls that
    /// make a recording playable from a key are not. Seen failing with voice_to_gesture's save_expression
    /// passed on, with the phrase, and with every call of voice_to_gesture in the list.
    #[test]
    fn a_replay_passes_on_no_argument_that_saves() {
        let mut dropped = Vec::new();
        for tool in LOGGED_TOOLS {
            let schema = Ps3300McpServer::full_input_schema(tool).unwrap();
            let fields = schema.get("properties").and_then(Value::as_object).into_iter().flat_map(|p| p.keys());
            for field in fields.filter(|f| f.starts_with("save_")) {
                let plan = plan_replay(&manifest(vec![event(1, tool, 0.1, json!({ field: "Mine" }))]), &|_| false).unwrap();
                for step in plan.steps {
                    let named = step.note.as_deref().is_some_and(|n| n.contains(&format!("{field} dropped")));
                    assert!(step.arguments == json!({}) && named, "{tool} is called with {}, and the note is {:?}", step.arguments, step.note);
                    dropped.push(format!("{tool} {field}"));
                }
            }
        }
        assert!(dropped.contains(&"voice_to_gesture save_expression".into()), "{dropped:?}");
        let plan = plan_replay(&manifest(vec![event(1, "keep", 0.1, json!({"keep": ["left"], "phrase": "Mine"}))]), &|_| false).unwrap();
        let kept = (&plan.steps[0].arguments, plan.steps[0].note.as_deref());
        assert_eq!(kept, (&json!({"keep": ["left"]}), Some("phrase dropped, so the sentence is not saved a second time")));
        for key in ["play_from_a_key", "say_from_a_key"] {
            assert!(!logged("voice_to_gesture", json!({"wav": "hum.wav", key: {"name": "Mine"}}).as_object()), "{key} keeps a file");
        }
    }

    /// A manifest written before measure_notes and compare_to_reference became measure, and before
    /// manage_preset_library was dropped, replays under the tools that took their place, with the
    /// arguments those take. Seen failing without `current_call` in plan_replay: the start_job of
    /// compare_to_reference was unreplayable and the inline calls kept their old names.
    #[test]
    fn an_old_manifest_replays_under_the_tools_that_replaced_its_names() {
        let notes = json!([{"midi": 60, "ref_start_s": 0.2, "ref_end_s": 1.2}]);
        let m = manifest(vec![
            event(1, "measure_notes", 0.1, json!({"notes": [{"midi": 60}], "gap_ms": 300})),
            event(2, "compare_to_reference", 0.2, json!({"reference_wav": "ref.wav", "notes": notes.clone()})),
            event(3, "start_job", 0.3, json!({"tool": "compare_to_reference", "arguments": {"reference_wav": "ref.wav", "notes": notes.clone()}})),
            event(4, "manage_preset_library", 0.4, json!({"action": "load", "name": "UFO", "category": null})),
            event(5, "manage_preset_library", 0.5, json!({"action": "play_factory_trajectory"})),
        ]);
        let plan = plan_replay(&m, &|_| false).unwrap();
        assert!(plan.unreplayable.is_empty(), "{:?}", plan.unreplayable);
        let calls: Vec<(&str, &str, Value)> = plan.steps.iter().map(|s| (s.tool.as_str(), s.call.as_str(), s.arguments.clone())).collect();
        assert_eq!(
            calls,
            [
                ("measure_notes", "measure", json!({"notes": [{"midi": 60}], "gap_ms": 300})),
                ("compare_to_reference", "measure", json!({"reference_wav": "ref.wav", "notes": notes.clone()})),
                ("start_job", "measure", json!({"reference_wav": "ref.wav", "notes": notes})),
                ("manage_preset_library", "load_preset", json!({"name": "UFO"})),
                ("manage_preset_library", "play_factory_gesture", json!({})),
            ]
        );
    }

    /// A replayed call answered as rmcp answers one: serde reads the arguments as the tool's input
    /// `T`, and a refusal comes back as an error result whose text begins with
    /// [`REFUSED_ARGUMENTS`]. Returns the arguments the call that went through held, and the note.
    async fn replayed<T: serde::de::DeserializeOwned>(step: &Step) -> (Value, Option<String>) {
        let took = Mutex::new(Value::Null);
        let (answer, note) = without_refused_keys(&step.call, step.arguments.clone(), |a: Value| {
            let parsed = serde_json::from_value::<T>(a.clone());
            *took.lock().unwrap() = a;
            std::future::ready(Ok(match parsed {
                Ok(_) => CallToolResult::success(vec![]),
                Err(e) => CallToolResult::error(vec![ContentBlock::text(format!("{REFUSED_ARGUMENTS} {e}"))]),
            }))
        })
        .await;
        assert_eq!(answer.unwrap().is_error, Some(false), "{}: what was left still refused", step.call);
        (took.into_inner().unwrap(), note)
    }

    /// Every tool input refuses a key it does not know, so a manifest recorded when a call held a
    /// key the tool has since dropped replays without it, at any depth, each dropped key named in
    /// the call's note; what is left parses as the tool's input, where the recorded arguments are
    /// refused. A key in a trajectory keyframe goes the same way: the keyframe's type is closed
    /// too. The plan passes the recorded arguments on; the keys go when serde refuses them. Seen
    /// failing with the refused key not taken out (`drop_refused_key` not called): the call stayed
    /// refused.
    #[tokio::test]
    async fn an_old_manifest_replays_without_the_keys_its_tools_no_longer_take() {
        use crate::server::{ApplySemanticPatchParams, CompareGestureParams, MeasureParams, PlayTrajectoryParams};
        let patch = json!({"patch_name": "old", "legacy_flag": true, "patch": {"panel_1": {"cutoff": 0.5, "old_knob": 3}, "mixer": {"ch1_volume": 0.5}}});
        let take = json!({"notes": [{"midi": 60, "velocity": 100}], "gain": 2});
        let gesture = json!({"reference_wav": "r.wav", "ref_start_s": 0.1, "ref_end_s": 1.0, "note": {"midi": 60, "legato": true}, "old": 1});
        let trajectory = json!({"trajectory": {"name": "t", "duration_ms": 500, "keyframes": [{"time_norm": 1.0, "zz_extra": "kept"}]}});
        let m = manifest(vec![
            event(1, "apply_semantic_patch", 0.1, patch.clone()),
            event(2, "measure_notes", 0.2, take.clone()),
            event(3, "start_job", 0.3, json!({"tool": "compare_gesture", "arguments": gesture.clone()})),
            event(4, "play_trajectory", 0.4, trajectory.clone()),
        ]);
        let plan = plan_replay(&m, &|_| false).unwrap();
        assert_eq!(plan.steps.iter().map(|s| (&s.arguments, s.note.as_deref())).collect::<Vec<_>>(), [(&patch, None), (&take, None), (&gesture, None), (&trajectory, None)]);
        let steps = [
            replayed::<ApplySemanticPatchParams>(&plan.steps[0]).await,
            replayed::<MeasureParams>(&plan.steps[1]).await,
            replayed::<CompareGestureParams>(&plan.steps[2]).await,
            replayed::<PlayTrajectoryParams>(&plan.steps[3]).await,
        ];
        assert_eq!(steps[0].0, json!({"patch_name": "old", "patch": {"panel_1": {"cutoff": 0.5}, "mixer": {"ch1_volume": 0.5}}}));
        assert_eq!(steps[0].1.as_deref(), Some("legacy_flag, patch.panel_1.old_knob dropped: apply_semantic_patch no longer takes them"));
        assert_eq!(steps[1].0, json!({"notes": [{"midi": 60}]}));
        assert!(steps[1].1.as_deref().is_some_and(|n| n.contains("gain") && n.contains("notes[0].velocity")), "{:?}", steps[1].1);
        assert_eq!(steps[2].0["note"], json!({"midi": 60}));
        assert!(steps[2].1.as_deref().is_some_and(|n| n.contains("old") && n.contains("note.legato") && n.contains("dropped: compare_gesture")), "{:?}", steps[2].1);
        assert_eq!(steps[3].0, json!({"trajectory": {"name": "t", "duration_ms": 500, "keyframes": [{"time_norm": 1.0}]}}));
        assert_eq!(steps[3].1.as_deref(), Some("trajectory.keyframes[0].zz_extra dropped: play_trajectory no longer takes it"));
        assert!(serde_json::from_value::<PlayTrajectoryParams>(trajectory).is_err(), "the recorded keyframe is refused today");
        assert!(serde_json::from_value::<ApplySemanticPatchParams>(patch).is_err(), "the recorded call is refused today");
        assert!(serde_json::from_value::<MeasureParams>(take).is_err());
        assert!(serde_json::from_value::<CompareGestureParams>(gesture).is_err());
    }

    /// A recorded key spelt as serde's alias for a field replays as it was recorded: a keyframe's
    /// `patch` (patch_target), a cord's `acknowledged` (acknowledged_by_user), apply_semantic_patch's
    /// `changes` (patch). schemars writes no alias into a schema, so a walk over the schema alone
    /// took each for a key the tool no longer takes. A key serde refuses beside them still goes.
    /// Seen failing with the keys dropped by the schema at plan time: the keyframe replayed with no
    /// patch target, the cord unconfirmed and the patch empty.
    #[tokio::test]
    async fn a_replayed_key_spelt_with_an_alias_keeps_its_value() {
        use crate::server::{ApplySemanticPatchParams, PlayTrajectoryParams, SuggestPatchCablesParams};
        let trajectory = json!({"trajectory": {"name": "t", "duration_ms": 500, "keyframes": [{"time_norm": 1.0, "patch": {"all_panels": {"cutoff": 0.7}}, "zz_extra": 1}]}});
        let cords = json!({"cables": [{"from": {"mg2_out": 1}, "to": {"ext_pwm_control": 2}, "acknowledged": true, "colour": "#3a7be0"}]});
        let edit = json!({"patch_name": "spelt", "changes": {"all_panels": {"cutoff": 0.3}}});
        let m = manifest(vec![event(1, "play_trajectory", 0.1, trajectory), event(2, "suggest_patch_cables", 0.2, cords), event(3, "apply_semantic_patch", 0.3, edit.clone())]);
        let plan = plan_replay(&m, &|_| false).unwrap();
        let (keyframe, note) = replayed::<PlayTrajectoryParams>(&plan.steps[0]).await;
        assert_eq!(keyframe["trajectory"]["keyframes"][0], json!({"time_norm": 1.0, "patch": {"all_panels": {"cutoff": 0.7}}}));
        assert_eq!(note.as_deref(), Some("trajectory.keyframes[0].zz_extra dropped: play_trajectory no longer takes it"));
        let p: PlayTrajectoryParams = serde_json::from_value(keyframe).unwrap();
        assert_eq!(p.trajectory.keyframes[0].patch_target.all_panels.as_ref().and_then(|a| a.cutoff), Some(0.7), "the patch target came through");
        let (cable, note) = replayed::<SuggestPatchCablesParams>(&plan.steps[1]).await;
        assert_eq!(note.as_deref(), Some("cables[0].colour dropped: suggest_patch_cables no longer takes it"));
        let p: SuggestPatchCablesParams = serde_json::from_value(cable).unwrap();
        assert!(p.cables[0].acknowledged_by_user, "the recorded flag survives argument parsing");
        let (kept, note) = replayed::<ApplySemanticPatchParams>(&plan.steps[2]).await;
        assert_eq!((kept, note), (edit, None));
    }

    #[test]
    fn a_manifest_with_a_slot_write_is_refused_and_policies_are_named() {
        let m = manifest(vec![event(1, "apply_semantic_patch", 0.1, json!({})), event(2, "write_program_slot", 1.0, json!({"slot": "A-01"}))]);
        let err = plan_replay(&m, &|_| false).unwrap_err();
        assert!(err.contains("write_program_slot (event 2)") && err.contains("never writes"), "{err}");
        // Refused even when the write returned an error in the session.
        let m = manifest(vec![ManifestEvent { is_error: true, ..event(7, "write_program_slot", 1.0, json!({})) }]);
        assert!(plan_replay(&m, &|_| false).is_err());
        let m = manifest(vec![event(1, "run_policy", 0.1, json!({"factory": "talkbox"})), event(2, "search_patch", 1.0, json!({}))]);
        let plan = plan_replay(&m, &|_| false).unwrap();
        assert_eq!(plan.unreplayable.iter().map(|u| u.1.as_str()).collect::<Vec<_>>(), ["run_policy", "search_patch"]);
        assert!(plan.steps.is_empty());
    }

    /// A drone runs as a job of its own and a replay starts no other, so hold_beating_drone is named
    /// and never run, also when a hand-edited start_job names it. explore_modulation is a take like
    /// measure_notes, and runs inline and through start_job.
    #[test]
    fn a_drone_is_named_and_explore_modulation_runs_again() {
        let fm = json!({"panel": 1, "rate_hz": 500.0, "keys": [96]});
        let m = manifest(vec![
            event(1, "hold_beating_drone", 0.1, json!({"notes": [{"panel": 1, "key": 60}, {"panel": 2, "key": 67}], "target_hz": 3.0})),
            event(2, "start_job", 0.2, json!({"tool": "hold_beating_drone", "arguments": {}})),
            event(3, "start_job", 0.3, json!({"tool": "verify_cords", "arguments": {}})),
            event(4, "explore_modulation", 0.4, fm.clone()),
            event(5, "start_job", 0.5, json!({"tool": "explore_modulation", "arguments": fm.clone()})),
        ]);
        let plan = plan_replay(&m, &|_| false).unwrap();
        assert_eq!(plan.unreplayable.iter().map(|u| (u.0, u.1.as_str())).collect::<Vec<_>>(), [(1, "hold_beating_drone"), (2, "start_job"), (3, "start_job")]);
        assert_eq!(plan.steps.iter().map(|s| (s.call.as_str(), s.run.clone())).collect::<Vec<_>>(), [
            ("explore_modulation", Run::Inline),
            ("explore_modulation", Run::Alongside)
        ]);
        assert!(logged("hold_beating_drone", None) && logged("explore_modulation", None), "both reach the manifest");
    }

    /// A replay is a job and one job runs at a time, so a call that starts one is refused in it. Every
    /// tool whose code starts one is left out by the plan: `start_job` runs its tool beside the replay
    /// in its place, and the two callers of `start_policy_on` are asked about by their arguments. Seen
    /// failing with run_swarm and search_chain off the list, as they were: it named both.
    #[test]
    fn a_replay_calls_nothing_that_starts_a_job() {
        let (mut starters, mut unread, mut players) = (Vec::new(), Vec::new(), Vec::new());
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(folder) = folders.pop() {
            for path in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    // A folder called tests holds no tool, and its files carry no mark of it inside.
                    if path.file_name().is_some_and(|name| name != "tests") {
                        folders.push(path);
                    }
                    continue;
                }
                let src = std::fs::read_to_string(&path).unwrap();
                let code = src.split_once("\n#[cfg(test)]").map_or(src.as_str(), |(code, _)| code);
                let own = code.split_once("const TOOL: &str = \"").and_then(|(_, rest)| rest.split('"').next());
                for start in ["self.launch_job(", "self.launch_admitted_job(", "self.launch_admitted_job_with("] {
                    for (at, _) in code.match_indices(start) {
                        let given: Vec<&str> = code[at + start.len()..].split(", ").take(2).collect();
                        let named = given.iter().find_map(|a| if *a == "TOOL" { own } else { a.strip_prefix('"')?.strip_suffix('"') });
                        match named {
                            Some(tool) => starters.push(tool.to_string()),
                            None => unread.push(given.join(", ")),
                        }
                    }
                }
                if code.contains(".start_policy_on(") {
                    players.push(path.file_name().unwrap().to_string_lossy().into_owned());
                }
            }
        }
        for seen in ["run_swarm", "replay_session", "run_policy"] {
            assert!(starters.contains(&seen.to_string()), "the scan reads each of the three ways to start one: {starters:?}");
        }
        unread.sort_unstable();
        assert_eq!(unread, ["&p.tool, expected", "admitted, tool"], "start_job's, and one launch passing on to the other");
        let called: Vec<&String> = starters.iter().filter(|tool| unreplayable(tool, &json!({}), &|_| false).is_none()).collect();
        assert!(called.is_empty(), "each starts a job, and a replay calls it: {called:?}");

        players.sort_unstable();
        assert_eq!(players, ["follow.rs", "performance_tools.rs"], "what starts a policy has its line in `unreplayable`");
        assert!(unreplayable("apply_semantic_patch", &json!({"follow": "Rising hum"}), &|_| false).is_some());
        assert!(unreplayable("performances", &json!({"action": "open", "name": "Played"}), &|name| name == "Played").is_some());
        assert!(unreplayable("performances", &json!({"action": "open", "name": "Sound"}), &|name| name == "Played").is_none(), "a sound alone is an edit");
    }

    /// The movement that follows a change runs as a job, so a replay leaves it out, and makes the change
    /// all the same: what comes after was played on it. A call that asks for the movement alone is left
    /// out whole, and so is one whose arguments were not kept. Seen failing with `follow` passed on, as it
    /// was, and with the change left out too.
    #[test]
    fn a_replay_makes_a_change_without_the_movement_that_followed_it() {
        let bright = json!({"patch_name": "Bright", "patch": {"all_panels": {"cutoff": 0.8}}, "leave": [3]});
        let quick = json!({"patch_name": "Quick", "keep": "attack from take 1"});
        let followed = |change: &Value| {
            let mut asked = change.clone();
            asked["follow"] = json!("Rising hum, 0.5");
            asked
        };
        let only_moves = json!({"patch_name": "Hum", "rationale": "slow", "patch": {}, "physical": null, "clear_cables": false, "leave": [3], "follow": "Rising hum"});
        let plan = plan_replay(&manifest(vec![
            event(1, "apply_semantic_patch", 0.1, only_moves),
            event(2, "apply_semantic_patch", 0.2, followed(&bright)),
            event(3, "apply_semantic_patch", 0.3, followed(&quick)),
            event(4, "apply_semantic_patch", 0.4, json!({ NOT_KEPT: "too large" })),
            event(5, "apply_semantic_patch", 0.5, json!({"patch_name": "Bright", "follow": null})),
        ]), &|_| false)
        .unwrap();
        assert_eq!(plan.unreplayable.iter().map(|u| u.0).collect::<Vec<_>>(), [1, 2, 3, 4]);
        let made: Vec<(u64, &Value, Option<&str>)> = plan.steps.iter().map(|s| (s.seq, &s.arguments, s.note.as_deref())).collect();
        let without = Some("follow dropped: the change is made without the movement");
        assert_eq!(made, [(2, &bright, without), (3, &quick, without), (5, &json!({"patch_name": "Bright"}), None)]);
    }

    #[test]
    fn session_names_are_bare_and_stay_in_the_jail() {
        let root = std::env::temp_dir().join(format!("ps3300-sessions-jail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let s = Sessions::default().with_root(root.clone());
        for bad in ["", "../x", "a/b", "-x", ".hidden", "x y", &"n".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
            assert!(s.read_manifest(bad).unwrap_err().contains("refused"), "{bad:?}");
        }
        assert!(s.read_manifest("never").unwrap_err().contains("no session never"));
        assert!(!root.join("never").exists(), "asking for a session creates nothing");
        let p = s.path("ok_1", "synth.wav").unwrap();
        assert_eq!(p, root.canonicalize().unwrap().join("ok_1").join("synth.wav"));
        #[cfg(unix)]
        {
            let outside = root.with_extension("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
            let err = s.path("escape", "synth.wav").unwrap_err();
            assert!(err.contains("outside the allowed directories"), "{err}");
            std::fs::write(outside.join("manifest.json"), b"{}").unwrap();
            assert!(s.read_manifest("escape").is_err(), "a manifest reached through a symlink is not read");
            let _ = std::fs::remove_dir_all(&outside);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    // -----------------------------------------------------------------------
    // Through a client, on the offline engine and synthetic hub inputs
    // -----------------------------------------------------------------------

    const SR: u32 = 16_000;

    struct Rig {
        server: Ps3300McpServer,
        client: rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>,
        root: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// A 220 Hz tone at -26 dBFS on the synth input and a quieter one on the mic, both fed in
    /// real time until the rig drops; extra synthetic inputs for stems on channels 3 and 4.
    async fn rig(tag: &str) -> Rig {
        rig_on(tag, FakeSynth::new()).await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn microphone_permission_precedes_session_creation() {
        let r = rig("private-start").await;
        r.server.hub().agent_record_mic.set_from_window(false);
        let (failed, reply) = call_raw(&r, "record_session", json!({"action":"start","name":"denied","include_mic":true})).await;
        if !failed {
            call(&r, "record_session", json!({"action":"stop"})).await;
        }
        assert!(failed && reply.contains("permission"), "{reply}");
        assert!(!r.root.join("recordings/sessions/denied").exists());
    }

    // The loop survives moving Synth off the microphone. Check the retained audio,
    // independently of whatever the player selected after recording it.
    fn one_layer(l: &Looper) {
        let advance = |n| assert!(l.track().wait_for_audio(l.track().written() + n, Duration::from_secs(3)));
        advance(800);
        l.press(Instant::now()).unwrap();
        advance(u64::from(SR) / 3);
        l.press(Instant::now()).unwrap();
        advance(1600);
        assert_eq!(l.status().layers, 1);
    }

    async fn retained_mic_loop(tag: &str) -> Rig {
        let r = rig(tag).await;
        let hub = r.server.hub();
        hub.agent_record_mic.set_from_window(false);
        let synth = hub.input(Role::Synth).unwrap();
        hub.insert(Role::Synth, hub.input(Role::Mic).unwrap());
        let l = crate::loop_tools::quiet_looper(hub);
        one_layer(&l);
        hub.insert(Role::Synth, synth);
        assert!(l.track().wait_for_audio(l.track().written() + 1600, Duration::from_secs(3)));
        assert_eq!(l.status().state, ps3300_audio::looper::LoopState::Stopped);
        r
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retained_mic_loop_needs_permission_to_export() {
        let r = retained_mic_loop("loop-save").await;
        let saved = r.root.join("recordings/loops");
        assert!(r.server.hub().looper().unwrap().sounds_for_export(false).is_err());
        let save = |name: &str| json!({"action":"save","name":name});
        let (failed, reply) = call_raw(&r, "looper", save("denied")).await;
        assert!(failed && reply.contains("permission"), "{reply}");
        assert!(!saved.join("denied").exists());
        let hub = r.server.hub();
        hub.agent_record_mic.set_from_window(true);
        call(&r, "looper", save("allowed")).await;
        for file in ["layer-1.wav", "loop.wav"] {
            assert!(ps3300_audio::wav::file_source(&saved.join("allowed").join(file)).private());
        }
        hub.agent_record_mic.set_from_window(false);
        let l = hub.looper().unwrap();
        l.clear();
        one_layer(&l);
        call(&r, "looper", save("clean")).await;
        assert!(saved.join("clean/loop.wav").is_file());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retained_mic_loop_needs_permission_for_a_session_without_a_mic_stem() {
        let r = retained_mic_loop("loop-session").await;
        let start = json!({"action":"start","name":"denied","include_mic":false});
        let (failed, reply) = call_raw(&r, "record_session", start).await;
        if !failed {
            call(&r, "record_session", json!({"action":"stop"})).await;
        }
        assert!(failed && reply.contains("permission"), "{reply}");
        assert!(!r.root.join("recordings/sessions/denied").exists());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retained_mic_loop_cannot_join_a_clean_session_mid_take() {
        let r = rig("loop-entry").await;
        let hub = r.server.hub();
        hub.agent_record_mic.set_from_window(false);
        let l = crate::loop_tools::quiet_looper(hub);
        call(&r, "record_session", json!({"action":"start","name":"clean","include_mic":false})).await;
        hub.insert(Role::Synth, hub.input(Role::Mic).unwrap());
        one_layer(&l);
        let stopped = call(&r, "record_session", json!({"action":"stop"})).await;
        let folder = r.root.join("recordings/sessions/clean");
        assert!(folder.join("synth.wav").is_file());
        assert!(!folder.join("loop.wav").exists());
        assert!(stopped["stem_errors"].to_string().contains("stem loop"), "{stopped}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_vocoder_stem_checks_its_original_voice_and_carrier() {
        let r = rig("retained-vocoder").await;
        let hub = r.server.hub();
        hub.agent_record_mic.set_from_window(false);
        let _l = crate::loop_tools::quiet_looper(hub);
        let hear = crate::loop_tools::quiet_hear;
        let (file, _writer) = HubInput::replay_voice("clip", SR);
        let live = hub.start_vocoder(hear()).unwrap();
        let original = hub.try_swap_replay_mic(file.clone()).unwrap();
        let start = |name: &str| json!({"action":"start","name":name,"include_mic":false});
        let (failed, reply) = call_raw(&r, "record_session", start("live")).await;
        if !failed {
            call(&r, "record_session", json!({"action":"stop"})).await;
        }
        assert!(failed && reply.contains("permission"), "{reply}");
        drop(live);
        let synth = hub.input(Role::Synth).unwrap();
        hub.insert(Role::Synth, original.clone().unwrap());
        let _private_carrier = hub.start_vocoder_on(hear(), Some(file.clone())).unwrap();
        hub.insert(Role::Synth, synth);
        let (failed, reply) = call_raw(&r, "record_session", start("carrier")).await;
        if !failed {
            call(&r, "record_session", json!({"action":"stop"})).await;
        }
        assert!(hub.restore_replay_mic(&file, original));
        assert!(failed && reply.contains("permission"), "{reply}");
    }

    /// What the synth input hears: given the engine and a block's first sample index and length,
    /// the block's samples.
    type Source = Box<dyn FnMut(&Engine, usize, usize) -> Vec<f32> + Send>;

    /// The rig on the fake synth given, for a test that needs it to answer as a known unit.
    async fn rig_on(tag: &str, fake: FakeSynth) -> Rig {
        rig_fed(tag, fake, None).await
    }

    /// The rig with the synth input fed by `source` instead of the steady tone.
    async fn rig_fed(tag: &str, fake: FakeSynth, source: Option<Source>) -> Rig {
        rig_under(tag, fake, source, ps3300_core::pot_law::InUse::startup()).await
    }

    /// The rig under the pot law `pot_law`.
    async fn rig_under(tag: &str, fake: FakeSynth, mut source: Option<Source>, pot_law: ps3300_core::pot_law::InUse) -> Rig {
        let root = ps3300_core::test_dir::fresh(&format!("sessions-{tag}"));
        std::fs::create_dir_all(&root).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), pot_law, ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        hub.agent_record_mic.set_from_window(true);
        let stop = Arc::new(AtomicBool::new(false));
        let mut writers = Vec::new();
        let (synth, mut synth_writer) = HubInput::synthetic("Test Synth", 0, SR);
        hub.insert(Role::Synth, synth);
        let (mic, w) = HubInput::synthetic("Test Mic", 0, SR);
        hub.insert(Role::Mic, mic);
        writers.push((w, 0.01));
        let mut extra = Vec::new();
        for ch in [2u16, 3] {
            let (input, w) = HubInput::synthetic("Test Synth", ch, SR);
            extra.push(input);
            writers.push((w, 0.02));
        }
        let flag = stop.clone();
        let heard = engine.clone();
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 0usize;
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as usize + 160;
                while pushed < due {
                    let block: Vec<f32> = (pushed..pushed + 160).map(|i| (std::f32::consts::TAU * 220.0 * i as f32 / SR as f32).sin()).collect();
                    match source.as_mut() {
                        Some(s) => synth_writer.push(&s(&heard, pushed, 160)),
                        None => synth_writer.push(&block.iter().map(|v| v * 0.05).collect::<Vec<_>>()),
                    }
                    for (w, a) in &mut writers {
                        let b: Vec<f32> = block.iter().map(|v| v * *a).collect();
                        w.push(&b);
                    }
                    pushed += 160;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let opener: InputOpener = Arc::new(move |device: Option<&str>, channel: u16| {
            extra
                .iter()
                .find(|i| i.channel == channel && device.is_none_or(|d| i.device.contains(d)))
                .cloned()
                .ok_or_else(|| format!("no test input on channel {}", channel + 1))
        });
        // The disk budget's three folders in the rig's own folder, with the sessions under the
        // recordings as by default, so a stop reads none of the app data directory.
        let recordings = root.join("recordings");
        let server = Ps3300McpServer::with_hub(Some(&root), engine, PresetLibrary::new(root.join("presets")), hub)
            .with_capture_jail(SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav"))
            .with_sessions(Sessions::default().with_root(recordings.join("sessions")).with_opener(opener));
        let until = Instant::now() + Duration::from_secs(3);
        while !server.engine().status().connection.is_connected() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (server_end, client_end) = tokio::io::duplex(1 << 20);
        let served = server.clone();
        tokio::spawn(async move {
            if let Ok(s) = served.serve(server_end).await {
                let _ = s.waiting().await;
            }
        });
        let client = ClientConfig::default().serve(client_end).await.unwrap();
        Rig { server, client, root, stop }
    }

    async fn call_raw(r: &Rig, tool: &'static str, args: Value) -> (bool, String) {
        let res = r.client.call_tool(CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone())).await.unwrap();
        let text = res.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
        (res.is_error == Some(true), text)
    }

    async fn call(r: &Rig, tool: &'static str, args: Value) -> Value {
        let (err, text) = call_raw(r, tool, args).await;
        assert!(!err, "{tool} refused: {text}");
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{tool}: {e}: {text}"))
    }

    async fn ended(r: &Rig, id: &str) -> Value {
        for _ in 0..1500 {
            let v = call(r, "get_job", json!({"job_id": id})).await;
            if !matches!(v["state"].as_str(), Some("running" | "cancelling")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("job {id} never ended");
    }

    /// With no Synth input open, every tool that takes `input_device` refuses a call that names
    /// none, before it plays or counts a take, with recording allowed too: what it would open can be
    /// the microphone. A tool that comes to take one has to be called here. Seen failing with an
    /// unnamed input sent on as the first channel of anything, as it was.
    #[tokio::test(flavor = "multi_thread")]
    async fn no_tool_takes_an_input_nobody_named() {
        let fake = FakeSynth::new();
        let r = rig_on("unnamed", fake.clone()).await;
        let hub = r.server.hub();
        let recordings = r.root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        let reference = recordings.join("ref.wav");
        let tone: Vec<f32> = (0..SR).map(|i| 0.2 * (std::f32::consts::TAU * 220.0 * i as f32 / SR as f32).sin()).collect();
        // Marked as the synth's own sound, so the person's say over their takes does not come into it.
        let synths = ps3300_audio::consent::Recording::local(ps3300_audio::consent::Source::Synth);
        wav::write_recording(&reference, &tone, SR, &synths).unwrap();
        let gesture = json!({"reference_wav": reference, "ref_start_s": 0.0, "ref_end_s": 1.0, "note": {"midi": 57}});
        let held = json!({"reference_wav": reference, "notes": [{"midi": 57, "ref_start_s": 0.0, "ref_end_s": 1.0}]});
        let knobs = json!([{"field": "panel_1.cutoff"}]);
        let calls = [
            ("measure", json!({"notes": [{"midi": 57}]})),
            ("compare_gesture", gesture.clone()),
            ("calibrate_tuning", json!({})),
            ("explore_modulation", json!({"panel": 1, "rate_hz": 100})),
            ("verify_cords", json!({})),
            ("search_patch", json!({"compare_gesture": gesture, "params": knobs})),
            ("search_patch", json!({"compare_to_reference": held, "params": knobs})),
            ("explore_region", json!({"params": knobs})),
            ("hold_beating_drone", json!({"notes": [{"panel": 1, "key": 60}, {"panel": 2, "key": 60}], "target_hz": 1})),
        ];
        let listed = r.client.list_all_tools().await.unwrap();
        let mut take_one: Vec<&str> = listed.iter().filter(|t| json!(t.input_schema).to_string().contains("\"input_device\"")).map(|t| t.name.as_ref()).collect();
        let mut called: Vec<&str> = calls.iter().map(|(tool, _)| *tool).collect();
        take_one.sort_unstable();
        called.sort_unstable();
        called.dedup();
        assert_eq!(take_one, called, "each tool that takes input_device is called here");

        hub.close(Role::Synth);
        assert!(hub.agent_record_mic.allowed() && hub.input(Role::Mic).is_some());
        for (tool, arguments) in &calls {
            for blank in [Value::Null, json!(" ")] {
                let mut arguments = arguments.clone();
                let whose = match *tool {
                    "search_patch" if arguments.get("compare_gesture").is_some() => &mut arguments["compare_gesture"],
                    "search_patch" => &mut arguments["compare_to_reference"],
                    _ => &mut arguments,
                };
                whose["input_device"] = blank;
                let (refused, why) = call_raw(&r, tool, arguments).await;
                assert!(refused && why.contains("no Synth audio input is open") && why.contains("Nothing was played"), "{tool}: {why}");
            }
        }
        assert_eq!(r.server.budget().takes_used, 0);
        assert!(!fake.received().iter().any(|m| m[0] & 0xF0 == 0x90 && m[2] > 0), "no key was struck");
        assert!(hub.input(Role::Synth).is_none(), "nothing took the synth's place");
    }

    /// A take that names no input records the one chosen for the synth, on the channel chosen. Seen
    /// failing with the first channel taken for a call that gives none, as it was.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_take_records_the_synth_on_the_channel_chosen_for_it() {
        let r = rig("second").await;
        let (input, mut w) = HubInput::synthetic("Test Synth", 1, SR);
        r.server.hub().insert(Role::Synth, input);
        let (engine, stop) = (r.server.engine().clone(), r.stop.clone());
        std::thread::spawn(move || {
            let (start, mut pushed) = (Instant::now(), 0u32);
            while !stop.load(Ordering::SeqCst) {
                let now = crate::clock::unix_ms();
                let sounds = engine.status().audition.is_some_and(|a| (a.started_ms..a.until_ms).contains(&now));
                let level = if sounds { 0.2 } else { 0.0 };
                while f64::from(pushed) < start.elapsed().as_secs_f64() * f64::from(SR) {
                    let block: Vec<f32> = (pushed..pushed + 160).map(|i| level * (std::f32::consts::TAU * 220.0 * i as f32 / SR as f32).sin()).collect();
                    w.push(&block);
                    pushed += 160;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let v = call(&r, "measure", json!({"notes": [{"midi": 57, "hold_ms": 800}], "gap_ms": 200, "expect_offset_semitones": 0})).await;
        assert_eq!((&v["notes"][0]["measured"]["verdict"], &v["input"]["device"]), (&json!("ok"), &json!("Test Synth")), "{v:#}");
    }

    // The same ten-millisecond blocks reach the WAV in each case. A clock gap skips
    // input time without overwriting the ring. A stream error need not stop callbacks.
    async fn recorded_input_warning(case: &'static str) -> Option<String> {
        let r = rig(case).await;
        let (input, mut w) = HubInput::synthetic("Recorded synth", 0, SR);
        let block = [0.05; 160];
        w.push_timed(&block, Duration::ZERO);
        w.push_timed(&block, Duration::from_millis(30));
        w.stream_error(); // Both counters are nonzero before Record.
        r.server.hub().insert(Role::Synth, input.clone());
        let server = r.server.clone();
        let start = tokio::spawn(async move { server.window_record("keys", false).await });
        let mut ms = 40;
        while !start.is_finished() {
            w.push_timed(&block, Duration::from_millis(ms));
            ms += 10;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        start.await.unwrap().unwrap();
        input.note_reader_overrun(); // An unrelated reader fell behind.
        match case {
            "clock-gap" => ms += 20,
            "stream-error" => w.stream_error(),
            _ => (),
        }
        w.push_timed(&block, Duration::from_millis(ms));
        w.push_timed(&block, Duration::from_millis(ms + 10));
        assert!(input.is_live());
        let saved = r.server.window_record_stop().await.unwrap();
        let (m, _) = r.server.sessions().read_manifest("keys").unwrap();
        let stem = m.stems.iter().find(|s| s.name == SYNTH_STEM).unwrap();
        assert_eq!((stem.lost_samples, stem.reached_cap), (0, false));
        assert_eq!(saved.trouble, stem.trouble.as_ref().map(|t| format!("synth: {t}")));
        stem.trouble.clone()
    }

    #[tokio::test]
    async fn session_input_gap_survives_recovery() {
        let why = recorded_input_warning("clock-gap").await.expect("a stream clock gap must survive Stop");
        assert!(why.contains("1 input gap") && why.contains("320 frames") && !why.contains("stream error"), "{why}");
    }

    #[tokio::test]
    async fn session_input_error_survives_recovery() {
        let why = recorded_input_warning("stream-error").await.expect("a stream error must survive Stop");
        assert!(why.contains("1 stream error") && !why.contains("input gap"), "{why}");
    }

    #[tokio::test]
    async fn session_input_ignores_earlier_faults_and_other_readers() {
        assert_eq!(recorded_input_warning("clean-input").await, None);
    }

    /// Both files contain the same tone. Only the evidence about their timing
    /// changes. Inject a new fault only after the replay writer has started.
    async fn replay_comparison(case: &'static str) -> Value {
        let (input, mut writer) = HubInput::synthetic("Timed synth", 0, SR);
        let mut ms = 40;
        writer.push_timed(&[0.0; 160], Duration::ZERO);
        writer.push_timed(&[0.0; 160], Duration::from_millis(30));
        writer.stream_error();
        let mut fired = false;
        let source: Source = Box::new(move |engine, first, n| {
            if !fired && engine.status().replay.is_some() {
                fired = true;
                match case {
                    "gap" | "both" => ms += 20,
                    "error" => writer.stream_error(),
                    _ => (),
                }
            }
            let samples: Vec<_> = (first..first + n).map(|i| 0.05 * (std::f32::consts::TAU * 220.0 * i as f32 / SR as f32).sin()).collect();
            writer.push_timed(&samples, Duration::from_millis(ms));
            ms += 10;
            samples
        });
        let r = rig_fed(&format!("comparison-{case}"), FakeSynth::new(), Some(source)).await;
        let hub = r.server.hub();
        hub.insert(Role::Synth, input.clone());
        call(&r, "record_session", json!({"action": "start", "name": "tone"})).await;
        tokio::time::sleep(Duration::from_millis(650)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let (mut m, path) = r.server.sessions().read_manifest("tone").unwrap();
        let stem = m.stems.iter_mut().find(|s| s.name == SYNTH_STEM).unwrap();
        assert_eq!((&stem.trouble, stem.lost_samples, stem.reached_cap), (&None, 0, false));
        match case {
            "old" => stem.trouble = Some("1 input gap".into()),
            "both" => stem.lost_samples = 17,
            "cap" => stem.reached_cap = true,
            _ => (),
        }
        m.stems.iter_mut().find(|s| s.name == MIC_STEM).unwrap().trouble = Some("mic only".into());
        write_manifest(&path, &m).unwrap();
        let job = call(&r, "replay_session", json!({"name": "tone", "restore_start_patch": false})).await;
        let until = Instant::now() + Duration::from_secs(10);
        while r.server.engine().status().replay.is_none() {
            assert!(Instant::now() < until, "replay never started");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        input.note_reader_overrun();
        if case == "switch" {
            hub.insert(Role::Synth, HubInput::synthetic("Timed synth", 0, SR).0);
            hub.insert(Role::Synth, input.clone());
        } else if case == "interrupt" {
            tokio::time::sleep(Duration::from_millis(320)).await;
            r.server.engine().stop_and_panic();
        }
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        let report = &done["result"]["content"];
        if case == "interrupt" {
            assert!(report["stopped"].is_string(), "{done:#}");
        } else {
            assert_eq!(done["state"], "done", "{done:#}");
            assert!(report["stopped"].is_null());
        }
        assert!(Path::new(report["take_path"].as_str().unwrap()).is_file());
        assert!(r.server.engine().status().replay.is_none());
        assert_eq!(report["take"]["lost_samples"], 0);
        assert!(input.is_live());
        assert_eq!(input.stats().dropped_frames, if matches!(case, "gap" | "both") { 640 } else { 320 });
        assert_eq!(input.stats().stream_errors, if case == "error" { 2 } else { 1 });
        report.clone()
    }

    fn unscored(report: &Value) -> &str {
        let cmp = &report["comparison"];
        let error = cmp["error"].as_str().unwrap_or_else(|| panic!("unexpected score: {cmp}"));
        assert_eq!(cmp.as_object().unwrap().len(), 1);
        assert!(!error.contains("mic only"));
        assert!(report["reading"].as_str().unwrap().contains("No score"));
        error
    }

    #[tokio::test]
    async fn replay_score_ignores_old_counters_mic_and_another_reader() {
        let report = replay_comparison("clean").await;
        assert!(report["take"]["trouble"].is_null());
        assert!(report["comparison"]["within_half_semitone_pct"].as_f64().is_some_and(|p| p >= 95.0), "{report}");
    }

    #[tokio::test]
    async fn replay_score_checks_the_original_synth_track() {
        let report = replay_comparison("old").await;
        assert!(report["take"]["trouble"].is_null());
        assert!(unscored(&report).contains("session's synth stem: 1 input gap"));
    }

    #[tokio::test]
    async fn replay_score_checks_recording_limit() {
        let report = replay_comparison("cap").await;
        assert!(unscored(&report).contains("session's synth stem: recording limit reached"));
    }

    #[tokio::test]
    async fn replay_score_checks_temporary_synth_switch() {
        let report = replay_comparison("switch").await;
        assert!(unscored(&report).contains("synth input changed"));
    }

    #[tokio::test]
    async fn replay_score_checks_partial_take_after_panic() {
        let report = replay_comparison("interrupt").await;
        assert!(unscored(&report).contains("interrupted"));
    }

    #[tokio::test]
    async fn replay_score_refuses_an_ambiguous_reference_before_start() {
        let r = rig("ambiguous-synth").await;
        call(&r, "record_session", json!({"action":"start","name":"pair"})).await;
        call(&r, "record_session", json!({"action":"stop"})).await;
        let (mut m, path) = r.server.sessions().read_manifest("pair").unwrap();
        let mut duplicate = m.stems.iter().find(|s| s.name == SYNTH_STEM).unwrap().clone();
        duplicate.trouble = Some("input gap".into());
        m.stems.push(duplicate);
        write_manifest(&path, &m).unwrap();
        let (err, why) = call_raw(&r, "replay_session", json!({"name":"pair"})).await;
        assert!(err && why.contains("one synth stem") && why.contains("Nothing was played"), "{why}");
        m.stems.pop();
        m.stems.iter_mut().find(|s| s.name == SYNTH_STEM).unwrap().file = "mic.wav".into();
        write_manifest(&path, &m).unwrap();
        let (err, why) = call_raw(&r, "replay_session", json!({"name":"pair"})).await;
        assert!(err && why.contains("synth.wav") && why.contains("Nothing was played"), "{why}");
    }

    #[tokio::test]
    async fn replay_score_checks_recovered_gap() {
        let report = replay_comparison("gap").await;
        assert!(unscored(&report).contains("replay take: 1 input gap"));
        assert!(report["take"]["trouble"].as_str().unwrap().contains("320 frames"));
    }

    #[tokio::test]
    async fn replay_score_checks_recovered_device_error() {
        let report = replay_comparison("error").await;
        assert!(unscored(&report).contains("replay take: 1 stream error"));
        assert!(report["take"]["trouble"].as_str().unwrap().contains("1 stream error"));
    }

    #[tokio::test]
    async fn replay_score_distinguishes_both_sides() {
        let report = replay_comparison("both").await;
        let why = unscored(&report);
        assert!(why.contains("session's synth stem: 17 lost samples") && why.contains("replay take: 1 input gap"), "{why}");
        assert!(!report["take"]["trouble"].as_str().unwrap().contains("17 lost samples"));
    }

    /// A drift reading taken while a session records names the session; one taken after the stop
    /// does not. Read back from the unit's drift log file, as the calibration resource reads it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_drift_entry_names_the_session_recording() {
        use ps3300_core::drift::{DriftEntry, PairDrift};
        let fake = FakeSynth::new();
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let r = rig_on("drift", fake).await;
        r.server.engine().device_inquiry();
        let until = Instant::now() + Duration::from_secs(5);
        while r.server.engine().status().capabilities.is_none() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let entry = |at: u64| DriftEntry {
            at_unix_s: at,
            minutes_since_power_on: None,
            source: "hold_beating_drone".into(),
            panels: [None, None, None],
            pair: Some(PairDrift { panel: 2, against: 1, cents: 1.5, keys: None }),
            session: None,
        };
        call(&r, "record_session", json!({"action": "start", "name": "gig"})).await;
        assert_eq!(r.server.append_drift(&entry(1))["appended"], true);
        call(&r, "record_session", json!({"action": "stop"})).await;
        assert_eq!(r.server.append_drift(&entry(2))["appended"], true);
        let (entries, skipped) = r.server.drift_log().unwrap().read().unwrap();
        let sessions: Vec<(u64, Option<&str>)> = entries.iter().map(|e| (e.at_unix_s, e.session.as_deref())).collect();
        assert_eq!((sessions, skipped), (vec![(1, Some("gig")), (2, None)], 0));
    }

    /// A session's input opens block (CoreAudio's), and they run off the async worker. On a
    /// runtime with one worker thread, a task that wakes every 5 ms goes on waking while a stem's
    /// open takes 400 ms, and the session starts. Seen failing with `plan_stems` called inline in
    /// `start_stems`: the task went 409 ms without a wake.
    #[tokio::test(flavor = "current_thread")]
    async fn a_slow_stem_open_leaves_the_async_worker_free() {
        let r = rig("slowopen").await;
        let inner = r.server.sessions().open.clone();
        let slow: InputOpener = Arc::new(move |device: Option<&str>, channel: u16| {
            std::thread::sleep(Duration::from_millis(400));
            inner(device, channel)
        });
        let server = r.server.clone().with_sessions(Sessions::default().with_root(r.root.join("recordings").join("sessions")).with_opener(slow));
        let (gaps, done) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let ticker = {
            let (gaps, done) = (gaps.clone(), done.clone());
            tokio::spawn(async move {
                let mut last = Instant::now();
                while !done.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    gaps.lock().unwrap().push(last.elapsed());
                    last = Instant::now();
                }
            })
        };
        let start: RecordSessionParams = serde_json::from_value(json!({"action": "start", "name": "slow", "stems": [{"name": "center", "channel": 3}]})).unwrap();
        // The task wakes a few times first, so its clock runs before the start: a spawned task
        // runs only once this one waits.
        while gaps.lock().unwrap().len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let began = Instant::now();
        let started = server.start_session(start, false).await;
        let took = began.elapsed();
        done.store(true, Ordering::SeqCst);
        ticker.await.unwrap();
        let stop: RecordSessionParams = serde_json::from_value(json!({"action": "stop"})).unwrap();
        let stopped = server.record_session(Parameters(stop)).await.unwrap();
        assert!(started.is_ok(), "{started:?}");
        assert!(stopped.is_error != Some(true), "{stopped:?}");
        assert!(took >= Duration::from_millis(400), "the open's wait was in the start: {took:?}");
        let worst = gaps.lock().unwrap().iter().max().copied().unwrap_or_default();
        assert!(worst < Duration::from_millis(200), "the async worker ran other tasks through the open; longest gap {worst:?}");
    }

    /// Wait until the recorder is idle, at most 10 s.
    async fn idle(sessions: &Sessions) -> bool {
        let until = Instant::now() + Duration::from_secs(10);
        while sessions.going().is_some() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        sessions.going().is_none()
    }

    /// A client that cancels a record_session start or stop has its call dropped where it waits.
    /// The start is undone (no file is left and the name is free) and the stop runs to its end (the
    /// manifest reads stopped), and the recorder starts again after each. Seen failing with
    /// `start_session`, and then `stop_session`, run in the caller's own task and `Unwedge` doing
    /// nothing when dropped: still changing after the 10 s waited, each time.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_or_stop_whose_caller_goes_away_leaves_the_recorder_usable() {
        let r = rig("dropped").await;
        let root = r.root.join("recordings").join("sessions");
        let inner = r.server.sessions().open.clone();
        let slow: InputOpener = Arc::new(move |device: Option<&str>, channel: u16| {
            std::thread::sleep(Duration::from_millis(200));
            inner(device, channel)
        });
        let server = r.server.clone().with_sessions(Sessions::default().with_root(root.clone()).with_opener(slow));
        let start = || serde_json::from_value::<RecordSessionParams>(json!({"action": "start", "name": "gig", "stems": [{"name": "center", "channel": 3}]})).unwrap();

        let cut = tokio::time::timeout(Duration::from_millis(50), server.start_session(start(), false)).await;
        assert!(cut.is_err(), "the start was cut while the stem opened: {cut:?}");
        assert!(server.sessions().going().is_some_and(|g| g.changing), "the start was under way when it was cut");
        assert!(idle(server.sessions()).await, "still {:?} after a cancelled start", server.sessions().going());
        let left: Vec<_> = std::fs::read_dir(root.join("gig")).unwrap().filter_map(|e| e.ok().map(|e| e.file_name())).collect();
        assert!(left.is_empty(), "the undone start left {left:?}");

        server.start_session(start(), false).await.expect("the same name starts after a cancelled start");
        let cut = tokio::time::timeout(Duration::ZERO, server.stop_session(false)).await;
        assert!(cut.is_err(), "the stop was cut before it finished: {cut:?}");
        assert!(idle(server.sessions()).await, "still {:?} after a cancelled stop", server.sessions().going());
        let (m, _) = server.sessions().read_manifest("gig").unwrap();
        assert_eq!((m.state.as_str(), m.stems.len()), ("stopped", 3), "the cancelled stop finished the recording");

        // Stems whose manifest is gone are not recorded over.
        std::fs::remove_file(root.join("gig").join(MANIFEST_FILE)).unwrap();
        let again = server.start_session(start(), false).await.unwrap_err();
        assert!(again.contains("is already there"), "{again}");
        assert!(server.sessions().going().is_none());
    }

    /// The recorder is seen idle only once the manifest reads stopped. Seen failing with the state
    /// set to idle before the manifest is written: the manifest still read "recording".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_reads_as_stopping_until_its_manifest_is_written() {
        let r = rig("stopping").await;
        call(&r, "record_session", json!({"action": "start", "name": "gig"})).await;
        // A long log takes a while to write out, so the gap is wide enough to see.
        let result = CallToolResult::success(vec![]);
        for _ in 0..2000 {
            r.server.events().push("set_microtuning", "t", json!({"note": "x".repeat(4000)}), Instant::now(), 0, &result);
        }
        let sessions = r.server.sessions().clone();
        let watcher = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(30);
            while sessions.going().is_some() && Instant::now() < until {
                std::hint::spin_loop();
            }
            sessions.read_manifest("gig").map(|(m, _)| m.state)
        });
        call(&r, "record_session", json!({"action": "stop"})).await;
        assert_eq!(watcher.join().unwrap().as_deref(), Ok("stopped"));
    }

    /// A start or stop that ends without settling puts the recorder back to idle; one that settled
    /// leaves a later start alone. Seen failing with the drop of `Unwedge` doing nothing: starting.
    #[test]
    fn a_start_that_ends_part_way_leaves_the_recorder_idle() {
        let s = Sessions::default();
        for changing in [State::Starting, State::Stopping] {
            let unwedge = Unwedge::over(&s, &mut s.lock(), "a", changing);
            assert!(s.going().is_some_and(|g| g.changing));
            drop(unwedge);
            assert!(s.going().is_none(), "{:?}", s.going());
        }
        let unwedge = Unwedge::over(&s, &mut s.lock(), "b", State::Starting);
        unwedge.settled(State::Starting("c".into(), watch::channel(None).1), None);
        assert_eq!(s.recording().as_deref(), Some("c"));
    }

    /// The program closing while an agent's start or stop is under way waits for it, and the
    /// manifest is whole when the wait ends, though the runtime the stop was called on has gone;
    /// an agent's second stop gets the first one's answer. Seen failing with a stop under way
    /// answered by an error (the second stop got it, and the closing left "stop" stopping), and
    /// with the wait for a start taken out (the closing left "start" starting).
    #[test]
    fn the_program_closing_waits_for_a_start_or_stop_under_way() {
        let rt = || tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let (window, agent) = (rt(), rt());
        let r = window.block_on(rig("closing"));
        let start = |name: &str| serde_json::from_value::<RecordSessionParams>(json!({"action": "start", "name": name})).unwrap();
        let whole = |name: &str, events: usize| {
            assert!(r.server.sessions().going().is_none(), "{name}: {:?}", r.server.sessions().going());
            let (m, _) = r.server.sessions().read_manifest(name).unwrap();
            assert_eq!((m.state.as_str(), m.stems.len(), m.events.len()), ("stopped", 2, events), "{name}");
        };
        // A long log takes a while to write out, so the stop is under way for long enough.
        let play = || {
            for _ in 0..2000 {
                r.server.events().push("set_microtuning", "t", json!({"note": "x".repeat(4000)}), Instant::now(), 0, &CallToolResult::success(vec![]));
            }
        };
        agent.block_on(r.server.start_session(start("twice"), false)).unwrap();
        play();
        let (one, two) = agent.block_on(async { tokio::join!(r.server.stop_session(false), r.server.stop_session(false)) });
        assert_eq!(one, two);
        assert_eq!(one.unwrap()["events"], 2000);
        whole("twice", 2000);

        let server = r.server.clone();
        agent.spawn(async move { server.start_session(start("start"), false).await });
        while r.server.sessions().going().is_none() {
            std::thread::yield_now();
        }
        window.block_on(r.server.close_recorder(Duration::from_secs(20)));
        whole("start", 0);

        agent.block_on(r.server.start_session(start("stop"), false)).unwrap();
        play();
        let cut = agent.block_on(async { tokio::time::timeout(Duration::ZERO, r.server.stop_session(false)).await });
        assert!(cut.is_err() && r.server.sessions().going().is_some_and(|g| g.changing), "{cut:?}");
        agent.shutdown_background();
        window.block_on(r.server.close_recorder(Duration::from_secs(20)));
        whole("stop", 2000);
        window.block_on(r.server.close_recorder(Duration::from_secs(20)));
    }

    /// A record_session stop whose stems leave the disk budget's three folders over it says so in
    /// its result and the log, counting the search logs and slot backups with the recordings (here
    /// a 1 MiB backup takes them over a 512 KiB budget the stems alone sit under); a stop under the
    /// budget adds nothing. Seen failing with the check in stop_session switched off: the stop had
    /// no disk_budget.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_stop_over_the_disk_budget_says_so() {
        let r = rig("budget").await;
        std::fs::create_dir_all(r.root.join("backups")).unwrap();
        std::fs::write(r.root.join("backups/A-01-1000.syx"), vec![0u8; 1 << 20]).unwrap();
        let session = |s: &Ps3300McpServer, a: Value| {
            let s = s.clone();
            async move {
                let res = s.record_session(Parameters(serde_json::from_value(a).unwrap())).await.unwrap();
                let text = res.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
                assert!(res.is_error != Some(true), "{text}");
                serde_json::from_str::<Value>(&text).unwrap()
            }
        };
        let (roomy, tight) = (r.server.clone().with_disk_budget(1 << 30), r.server.clone().with_disk_budget(512 * 1024));
        let (lines, _guard) = crate::test_log::capture();
        session(&roomy, json!({"action": "start", "name": "roomy"})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let under = session(&roomy, json!({"action": "stop"})).await;
        assert!(under.get("disk_budget").is_none(), "under the budget: {under:#}");
        session(&tight, json!({"action": "start", "name": "tight"})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let over = session(&tight, json!({"action": "stop"})).await;
        let budget = over.get("disk_budget").unwrap_or_else(|| panic!("no disk_budget with a 1 MiB backup against 512 KiB: {over:#}"));
        let (used, recordings) = (budget["used_bytes"].as_u64().unwrap(), budget["recordings_bytes"].as_u64().unwrap());
        assert!(recordings > 0 && recordings < 512 * 1024 && used == recordings + (1 << 20), "the stems count, and the backup with them: {budget:#}");
        assert_eq!(lines.with(&["WARN", "record_session", "over the disk budget"]).len(), 1, "{:?}", lines.all());
    }

    fn trajectory() -> Value {
        json!({"trajectory": {"name": "riser", "duration_ms": 300, "keyframes": [{"time_norm": 1.0, "patch_target": {"all_panels": {"cutoff": 0.7}}}]}})
    }

    /// A session that begins and ends while a run has LEFT's CUT OFF and volume somewhere else keeps the
    /// player's own sound at both ends. A replay lays the start patch as the player's own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_in_a_run_keeps_the_players_own_sound() {
        use ps3300_core::cc::{mixer, panel};
        use ps3300_core::hardware::CcTarget;
        let (cutoff, volume) = ((CcTarget::Panel(0), panel::DLPF_CUTOFF), (CcTarget::Mixer, mixer::CH1_VOLUME));
        let r = rig("in-a-run").await;
        let engine = r.server.engine();
        engine.write(|s| s.edit("mine", |hw| [(cutoff, 70), (volume, 90)].into_iter().for_each(|((t, cc), v)| hw.set(t, cc, v))));
        let own = engine.read(|s| full_partial(&s.semantic()));
        engine.write(|s| {
            s.begin_run();
            s.set_run_ccs(&[(cutoff.0, cutoff.1, 20), (volume.0, volume.1, 5)]);
        });
        call(&r, "record_session", json!({"action": "start", "name": "sung"})).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let (m, _) = r.server.sessions().read_manifest("sung").unwrap();
        engine.read(|s| assert_eq!(s.live_patch.get(cutoff.0, cutoff.1), 20, "the run has it still"));
        assert_eq!([m.start_patch == own, m.end_patch == own], [true; 2], "{:#}", m.start_patch);
    }

    /// A scripted session through the client: the manifest lists exactly the calls that played
    /// or edited, in order, with their arguments and offsets, and every stem reached its file.
    /// replay_session then makes the same calls in the same order and scores its take.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_session_is_captured_in_its_manifest_and_replays_in_order() {
        let r = rig("capture").await;
        let started = call(&r, "record_session", json!({"action": "start", "name": "take_one", "stems": [{"name": "center", "channel": 3}]})).await;
        assert_eq!(started["confirmed_writing"], true);
        let stems: Vec<&str> = started["stems"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
        assert_eq!(stems, ["synth", "mic", "loop", "center"]);
        assert!(started["stems"].as_array().unwrap().iter().all(|s| s["samples_written"].as_u64().unwrap() > 0), "{started:#}");
        let (busy, why) = call_raw(&r, "record_session", json!({"action": "start", "name": "other"})).await;
        assert!(busy && why.contains("one session records at a time"), "{why}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "apply_semantic_patch", json!({"patch_name": "Dark", "patch": {"all_panels": {"cutoff": 0.2}}})).await;
        call(&r, "apply_semantic_patch", json!({"patch_name": "Dry run", "patch": {"all_panels": {"cutoff": 0.9}}, "dry_run": true})).await;
        call(&r, "get_synth_status_and_patch", json!({})).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        call(&r, "load_preset", json!({"name": "Mellow Swell Brass"})).await;
        call(&r, "play_trajectory", trajectory()).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "stop_trajectory_and_panic", json!({})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "set_note_swoop", json!({"semitones": 0})).await;
        let both = json!({"patch_name": "Both", "patch": {"all_panels": {"cutoff": 0.5}}, "physical": {"all_panels": {"cutoff_hz": 2000}}});
        let (refused, why) = call_raw(&r, "apply_semantic_patch", both).await;
        assert!(refused, "{why}");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let status = call(&r, "record_session", json!({"action": "status"})).await;
        assert_eq!(status["recording"], "take_one");
        let stopped = call(&r, "record_session", json!({"action": "stop"})).await;
        assert_eq!(stopped["replayable"], true, "{stopped:#}");

        let (m, path) = r.server.sessions().read_manifest("take_one").unwrap();
        let tools: Vec<&str> = m.events.iter().map(|e| e.tool.as_str()).collect();
        assert_eq!(
            tools,
            ["apply_semantic_patch", "load_preset", "play_trajectory", "stop_trajectory_and_panic", "set_note_swoop", "apply_semantic_patch"],
            "{:#?}",
            m.events
        );
        assert_eq!(m.events.iter().map(|e| e.is_error).collect::<Vec<_>>(), [false, false, false, false, false, true]);
        assert_eq!(m.events[0].arguments["patch_name"], "Dark");
        assert_eq!(m.events[2].arguments["trajectory"]["name"], "riser");
        let offsets: Vec<f64> = m.events.iter().map(|e| e.offset_s).collect();
        assert!(offsets[0] >= 0.15 && offsets.windows(2).all(|w| w[0] <= w[1]) && offsets[1] - offsets[0] >= 0.1, "{offsets:?}");
        assert!(m.duration_s >= 1.0 && m.duration_s > offsets[5], "{}", m.duration_s);
        assert_eq!(m.presets_loaded, [json!({"offset_s": offsets[1], "name": "Mellow Swell Brass"})]);
        assert_eq!(m.trajectories[0]["name"], "riser");
        assert_eq!(m.midi_mode["mode"], "multi_channel");
        assert!(m.start_patch["panel_1"]["cutoff"].is_number(), "in the shape apply_semantic_patch takes: {}", m.start_patch);
        assert_ne!(m.start_patch, m.end_patch);
        assert_eq!(m.state, "stopped");
        let dir = path.parent().unwrap();
        for s in &m.stems {
            let (x, sr) = wav::read_mono(&dir.join(&s.file), None).unwrap();
            assert_eq!((x.len() as u64, sr), (s.samples, SR), "{}", s.name);
            assert!((s.seconds - m.duration_s).abs() < 0.2, "{} lasts {} s of {}", s.name, s.seconds, m.duration_s);
        }
        assert_eq!(m.stems.iter().map(|s| (s.name.as_str(), s.channel)).collect::<Vec<_>>(), [("synth", 1), ("mic", 1), ("center", 3)]);
        let (again, why) = call_raw(&r, "record_session", json!({"action": "start", "name": "take_one"})).await;
        assert!(again && why.contains("already recorded"), "{why}");

        // The replay: the same calls in the same order, its take scored against the synth stem. The
        // preset line is rewritten the way an older build logged it (manage_preset_library, action
        // load), so the replay runs an old manifest too: the "Load:" label below shows it ran.
        let mut old = m.clone();
        old.events[1].tool = "manage_preset_library".into();
        old.events[1].arguments = json!({"action": "load", "name": "Mellow Swell Brass"});
        write_manifest(&path, &old).unwrap();
        let tools: Vec<&str> = old.events.iter().map(|e| e.tool.as_str()).collect();
        r.server.engine().write(|s| s.apply_semantic("elsewhere", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.95}})).unwrap()));
        let job = call(&r, "replay_session", json!({"name": "take_one"})).await;
        assert_eq!(job["calls"], 5);
        // The engine status names the take while it records, gaps between calls included, so the
        // window shows MEASURING for all of it; it is cleared when the take ends.
        let mut shown = Vec::new();
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until && shown.len() < 40 {
            if let Some(s) = r.server.engine().status().replay {
                shown.push(s);
            } else if !shown.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(shown.len() >= 40, "shown through the first 0.4 s of the take: {} readings", shown.len());
        assert_eq!((shown[0].session.as_str(), shown[0].duration_ms), ("take_one", (m.duration_s * 1000.0).round() as u64));
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done:#}");
        assert!(r.server.engine().status().replay.is_none(), "cleared at the end of the take");
        // The replay records the synth for its whole length, so the window's strip stays on
        // replay_session (a recording tool: MEASURING, hands off) and not on the calls it makes.
        assert_eq!(r.server.engine().read(|s| s.assistant_banner.last_tool.clone()), "replay_session");
        let rep = &done["result"]["content"];
        let replayed: Vec<&str> = rep["calls"].as_array().unwrap().iter().map(|c| c["tool"].as_str().unwrap()).collect();
        // The replayed stop is the session's own: the replay goes on past it.
        assert_eq!(replayed, tools[..5], "the call refused in the session is not made again");
        assert_eq!(rep["skipped"]["errored_in_session"][0]["seq"], m.events[5].seq);
        assert!(rep["calls"].as_array().unwrap().iter().all(|c| c["is_error"] == false), "{rep:#}");
        for (c, e) in rep["calls"].as_array().unwrap().iter().zip(&m.events) {
            assert!(c["at_s"].as_f64().unwrap() >= e.offset_s - 0.01 && c["late_ms"].as_f64().unwrap() < 300.0, "{c} for {}", e.offset_s);
        }
        // Newest first: the replayed edits land after the start patch, in the session's order.
        let labels = r.server.engine().read(|s| s.history.recent_labels(5));
        let agent = |what: &str| r.server.undo_label(what);
        assert_eq!(labels, ["Trajectory: riser".into(), "Load: Mellow Swell Brass".into(), agent("Dark"), agent("Replay take_one: session start"), "elsewhere".into()]);
        let cmp = &rep["comparison"];
        assert!(cmp["pitch_rms_semitones"].as_f64().is_some_and(|p| p < 0.1), "the same tone in both takes: {cmp:#}");
        assert!(cmp.get("path").is_none());
        assert!(PathBuf::from(rep["take_path"].as_str().unwrap()).starts_with(dir));
        assert_eq!(r.server.events().between(Instant::now() - Duration::from_secs(60), Instant::now()).0.iter().filter(|c| c.tool == "replay_session").count(), 1);
    }

    /// A manifest holding a slot write, or a policy, is refused before anything plays or is
    /// charged; a stop with nothing recording says so.
    #[tokio::test(flavor = "multi_thread")]
    async fn replay_refuses_slot_writes_and_unreplayable_calls_before_anything_plays() {
        let r = rig("refuse").await;
        let (err, why) = call_raw(&r, "record_session", json!({"action": "stop"})).await;
        assert!(err && why.contains("no session is recording"), "{why}");
        let (err, why) = call_raw(&r, "replay_session", json!({"name": "../x"})).await;
        assert!(err && why.contains("refused"), "{why}");
        call(&r, "record_session", json!({"action": "start", "name": "short"})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let (mut m, path) = r.server.sessions().read_manifest("short").unwrap();
        m.events.push(event(1, "write_program_slot", 0.1, json!({"slot": "A-01", "confirm": "A-01"})));
        write_manifest(&path, &m).unwrap();
        let takes = r.server.budget().takes_used;
        let (err, why) = call_raw(&r, "replay_session", json!({"name": "short"})).await;
        assert!(err && why.contains("never writes a program slot") && why.contains("Nothing was played"), "{why}");
        m.events = vec![event(1, "run_policy", 0.1, json!({"factory": "talkbox"}))];
        write_manifest(&path, &m).unwrap();
        let (err, why) = call_raw(&r, "replay_session", json!({"name": "short"})).await;
        assert!(err && why.contains("event 1 run_policy") && why.contains("skip_unreplayable"), "{why}");
        assert_eq!(r.server.budget().takes_used, takes, "a refusal charges nothing");
        assert!(r.server.jobs().list().is_empty(), "no job started");
        assert!(r.server.engine().read(|s| s.history.recent_labels(1)).is_empty(), "nothing was edited");
        let job = call(&r, "replay_session", json!({"name": "short", "skip_unreplayable": true, "restore_start_patch": false})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        assert_eq!(done["result"]["content"]["skipped"]["unreplayable"][0]["tool"], "run_policy", "{done:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replay_leaves_cable_confirmations_to_the_person_and_skips_confirmation_only_edits() {
        let r = rig("cords").await;
        call(&r, "record_session", json!({"action": "start", "name": "wiring"})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let (mut m, path) = r.server.sessions().read_manifest("wiring").unwrap();
        m.events = vec![
            event(1, "suggest_patch_cables", 0.05, json!({"cables": [
                {"id": "a", "from": {"mg1_out": 1}, "to": {"ext_freq_control": 2}},
                {"id": "b", "from": {"mg2_out": 2}, "to": {"ext_pwm_control": 1}}
            ]})),
            event(2, "suggest_patch_cables", 0.10, json!({
                "cables": [{"id": "c", "from": {"mg1_out": 3}, "to": {"ext_cutoff_control": 3}}],
                "instructions": "Wire the filter", "confirm_cable_ids": ["a"]
            })),
            event(3, "suggest_patch_cables", 0.15, json!({"confirm_cable_ids": ["b"], "replace_existing": true})),
        ];
        write_manifest(&path, &m).unwrap();
        let job = call(&r, "replay_session", json!({"name": "wiring", "restore_start_patch": false})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done:#}");
        let cables = r.server.engine().live_patch().virtual_cables;
        assert_eq!(cables.iter().map(|c| (c.id.as_str(), c.acknowledged_by_user)).collect::<Vec<_>>(), [("a", false), ("b", false), ("c", false)]);
        assert_eq!(r.server.engine().read(|s| s.assistant_banner.cable_instructions.clone()), "Wire the filter");
        let rows = &done["result"]["content"]["calls"];
        for i in [1, 2] {
            assert_eq!(rows[i]["is_error"], false, "{rows:#}");
            assert!(rows[i]["note"].as_str().unwrap().contains("confirm_cable_ids"), "{rows:#}");
        }
    }

    /// Through the client and the router: a session whose trajectory keyframe is spelt `patch` and
    /// whose cord is spelt `acknowledged`, each beside a key serde refuses. Only the refused
    /// keys go in the call notes. The patch target takes effect but replaying a suggestion
    /// cannot confirm today's physical connection.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_keeps_keys_spelt_with_an_alias_and_drops_what_serde_refuses() {
        let r = rig("alias").await;
        call(&r, "record_session", json!({"action": "start", "name": "spelt"})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let (mut m, path) = r.server.sessions().read_manifest("spelt").unwrap();
        let trajectory = json!({"trajectory": {"name": "spelt", "duration_ms": 100, "keyframes": [{"time_norm": 1.0, "patch": {"all_panels": {"cutoff": 0.71}}, "zz_extra": 1}]}});
        let cords = json!({"cables": [{"from": {"mg2_out": 1}, "to": {"ext_pwm_control": 2}, "purpose": "slow PWM", "acknowledged": true, "colour": "#3a7be0"}]});
        m.events = vec![event(1, "play_trajectory", 0.05, trajectory), event(2, "suggest_patch_cables", 0.1, cords)];
        write_manifest(&path, &m).unwrap();
        r.server.engine().write(|s| s.apply_semantic("before", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.2}})).unwrap()));
        let job = call(&r, "replay_session", json!({"name": "spelt", "restore_start_patch": false})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done:#}");
        let rows = done["result"]["content"]["calls"].as_array().unwrap().clone();
        assert!(rows.iter().all(|c| c["is_error"] == false), "{rows:#?}");
        let until = Instant::now() + Duration::from_secs(3);
        while r.server.engine().status().trajectory.is_some() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let cutoff = r.server.engine().read(|s| s.semantic().panels[0].cutoff);
        assert!((cutoff - 0.71).abs() < 0.01, "the keyframe's patch target reached the live patch: cutoff {cutoff}");
        let cables = r.server.engine().live_patch().virtual_cables;
        assert_eq!(cables.len(), 1, "{cables:?}");
        assert!(!cables[0].acknowledged_by_user, "a replayed suggestion needs confirmation: {cables:?}");
        assert_eq!(rows[0]["note"], "trajectory.keyframes[0].zz_extra dropped: play_trajectory no longer takes it");
        assert_eq!(rows[1]["note"], "cables[0].colour dropped: suggest_patch_cables no longer takes it");
    }

    /// Through the client and the router: a session that kept how a take moved and played it. The
    /// replay strikes the gesture's key at the synth again, and the kept movement stays as it is, here
    /// one changed by hand since. Seen failing with save_expression passed on: the name was in use, so
    /// the whole call was refused and no key was struck. With a store that replaces, as it did, the
    /// replay wrote over the change.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_plays_a_gesture_again_and_leaves_its_kept_movement_alone() {
        use ps3300_audio::consent::{Recording, Source};
        use ps3300_audio::voice::synthetic::{AH, voice};
        let fake = FakeSynth::new();
        let r = rig_on("gesture", fake.clone()).await;
        let strikes = || fake.received().iter().filter(|m| m[0] & 0xF0 == 0x90 && m[1] == 55 && m[2] > 0).count();
        let recordings = r.root.join("recordings");
        std::fs::create_dir_all(&recordings).unwrap();
        // Marked as the synth's own sound, so the person's say over their takes does not come into it.
        let hum = voice(SR, 0.5, |_| Some(52.0), |_| 0.8, |_| AH.to_vec(), None);
        wav::write_recording(&recordings.join("hum.wav"), &hum, SR, &Recording::local(Source::Synth)).unwrap();
        call(&r, "record_session", json!({"action": "start", "name": "hummed"})).await;
        call(&r, "voice_to_gesture", json!({"wav": "hum.wav", "key": 55, "save_expression": "Mine", "play": true})).await;
        let until = Instant::now() + Duration::from_secs(5);
        while r.server.engine().status().trajectory.is_some() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        call(&r, "record_session", json!({"action": "stop"})).await;
        let in_session = strikes();
        let kept = r.root.join("expressions/Mine.expression.json");
        assert!(in_session > 0 && kept.is_file(), "{in_session} strikes in the session");
        std::fs::write(&kept, "changed by hand").unwrap();

        let job = call(&r, "replay_session", json!({"name": "hummed"})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        let rows = &done["result"]["content"]["calls"];
        assert_eq!((&rows[0]["tool"], &rows[0]["is_error"]), (&json!("voice_to_gesture"), &json!(false)), "{done:#}");
        assert_eq!(rows[0]["note"], "save_expression dropped, so the movement the session kept is left as it is");
        assert_eq!(strikes(), 2 * in_session, "the gesture sounds in the replay as in the session");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "changed by hand");
    }

    /// A session called `name` that was recorded for a moment, its manifest holding `events`.
    async fn session_of(r: &Rig, name: &str, events: Vec<ManifestEvent>) {
        call(r, "record_session", json!({"action": "start", "name": name})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        call(r, "record_session", json!({"action": "stop"})).await;
        let (mut m, path) = r.server.sessions().read_manifest(name).unwrap();
        m.events = events;
        write_manifest(&path, &m).unwrap();
    }

    /// Every file under `dir` with what is in it, by its path from there.
    fn files_under(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        let (mut files, mut folders) = (std::collections::BTreeMap::new(), vec![dir.to_path_buf()]);
        while let Some(folder) = folders.pop() {
            for path in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    folders.push(path);
                } else {
                    files.insert(path.strip_prefix(dir).unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap());
                }
            }
        }
        files
    }

    /// A replay changes no file but its take, and says which calls it left out and why. The session kept
    /// what a movement played, and its sound alone, wrote it out as MIDI, opened both, and changed the
    /// sound with a movement. The manifest calls that a session a replay cannot make whole, and a replay
    /// told to go on opens the sound, makes the change, and keeps nothing a second time. Seen failing with
    /// save and export made again, as they were: "Played 2", "Sound 2" and two files of an export were new.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_changes_no_saved_file_and_says_what_it_left_out() {
        let r = rig("files").await;
        call(&r, "record_session", json!({"action": "start", "name": "set"})).await;
        let hum = json!({"policy": {"name": "hum", "gesture": {"expression": "Rising hum"}}, "duration_s": 1});
        let run = call(&r, "run_policy", hum).await;
        ended(&r, run["job_id"].as_str().unwrap()).await;
        call(&r, "performances", json!({"action": "save", "name": "Played"})).await;
        call(&r, "performances", json!({"action": "save", "name": "Sound", "sound_only": true})).await;
        call(&r, "performances", json!({"action": "export", "name": "Played"})).await;
        call(&r, "performances", json!({"action": "open", "name": "Sound"})).await;
        let run = call(&r, "performances", json!({"action": "open", "name": "Played", "duration_s": 1})).await;
        ended(&r, run["job_id"].as_str().unwrap()).await;
        let bright = json!({"patch_name": "Bright", "patch": {"all_panels": {"cutoff": 0.8}}, "follow": "Rising hum"});
        call(&r, "apply_semantic_patch", bright).await;
        call(&r, "stop_trajectory_and_panic", json!({})).await;
        let stopped = call(&r, "record_session", json!({"action": "stop"})).await;

        let cannot = |v: &Value| v["unreplayable"].as_array().unwrap().iter().map(|u| (u["seq"].as_u64().unwrap(), u["tool"].as_str().unwrap().to_owned())).collect::<Vec<_>>();
        let whole_runs = [(1, "run_policy".to_owned()), (6, "performances".into()), (7, "apply_semantic_patch".into())];
        assert_eq!((&stopped["replayable"], cannot(&stopped)), (&json!(false), whole_runs.to_vec()), "{stopped:#}");
        let (refused, why) = call_raw(&r, "replay_session", json!({"name": "set"})).await;
        assert!(refused && why.contains("event 6 performances: what plays the performance runs as a job") && why.contains("Nothing was played"), "{why}");

        r.server.engine().write(|s| s.apply_semantic("elsewhere", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.1}})).unwrap()));
        let before = files_under(&r.root);
        let job = call(&r, "replay_session", json!({"name": "set", "skip_unreplayable": true})).await;
        assert_eq!((&job["calls"], &job["skipped_unreplayable"]), (&json!(3), &json!(3)), "opens the sound, makes the change and stops");
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done:#}");
        let report = &done["result"]["content"];

        let mut after = files_under(&r.root);
        let take = Path::new(report["take_path"].as_str().unwrap()).strip_prefix(r.root.canonicalize().unwrap()).unwrap().to_string_lossy().into_owned();
        assert!(after.remove(&take).is_some_and(|take| !take.is_empty()), "{take} is among {:?}", after.keys());
        let changed: Vec<&String> = after.keys().chain(before.keys()).filter(|name| before.get(*name) != after.get(*name)).collect();
        assert!(changed.is_empty(), "the replay changed {changed:?}");
        assert!(before.contains_key("performances/Played.performance.json") && before.keys().any(|f| f.ends_with(".mid")), "{:?}", before.keys());

        assert_eq!(cannot(&report["skipped"]), whole_runs);
        let left: Vec<u64> = report["skipped"]["left_out"].as_array().unwrap().iter().map(|l| l["seq"].as_u64().unwrap()).collect();
        assert_eq!(left, [2, 3, 4], "{:#}", report["skipped"]);
        assert_eq!(report["skipped"]["left_out"][0]["why"], "left out: it only writes a file, and a replay writes none but its own take");
        assert_eq!(report["refused"], json!({"count": 0, "of": 3, "first": null}), "{:#}", report["calls"]);
        assert!(report["reading"].as_str().unwrap().starts_with("comparison is the new take"), "{}", report["reading"]);
        let cutoff = r.server.engine().read(|s| s.semantic().panels[0].cutoff);
        assert!((cutoff - 0.8).abs() < 0.01, "the change was made without its movement: cutoff {cutoff}");
    }

    /// A replay goes on past a call that is refused, and its end says how many were and why the first was:
    /// in the report, in the words beside the score, in the jobs list and in the log. The calls it left out
    /// are not counted. Here a preset is gone and a performance was never kept. Seen failing with each of the
    /// four places left out in turn.
    #[tokio::test]
    async fn a_replay_says_at_its_end_how_many_calls_were_refused() {
        let (lines, _guard) = crate::test_log::capture();
        let r = rig("refusals").await;
        session_of(&r, "gone", vec![
            event(1, "set_note_swoop", 0.05, json!({"semitones": 0})),
            event(2, "performances", 0.1, json!({"action": "save", "name": "Again"})),
            event(3, "load_preset", 0.15, json!({"name": "Gone"})),
            event(4, "performances", 0.2, json!({"action": "open", "name": "Never kept"})),
        ])
        .await;
        let job = call(&r, "replay_session", json!({"name": "gone"})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        let report = &done["result"]["content"];
        let refused = &report["refused"];
        assert_eq!((&refused["count"], &refused["of"], &refused["first"]["seq"], &refused["first"]["tool"]), (&json!(2), &json!(3), &json!(3), &json!("load_preset")), "{report:#}");
        let why = refused["first"]["why"].as_str().unwrap();
        assert!(why.contains("Gone"), "{why}");
        let says = format!("Refused: 2 of 3 calls. The first was event 3, load_preset: {}", why.trim_end_matches('.'));
        assert!(report["reading"].as_str().unwrap().starts_with(&says), "{}", report["reading"]);
        assert_eq!(done["state"], "done", "a replay that ran to its end is done");
        let listed = call(&r, "get_job", json!({})).await;
        assert_eq!(&listed["jobs"][0]["live"]["refused"], refused, "{listed:#}");
        assert_eq!(lines.with(&["WARN", "replay_session gone", &says]).len(), 1, "{:?}", lines.all());
    }

    /// A session a newer app recorded is not replayed as one of this app's, also where this app could not
    /// have read the rest of it. Like a manifest cut short or a file that is no manifest, it is refused by
    /// the session's name, with none of the folders it lies in, and the refusal says that nothing was
    /// played and is logged. Seen failing without the look at the version (the session was replayed) and
    /// with the file's path in place of the session's name.
    #[tokio::test]
    async fn a_session_this_app_cannot_read_is_refused_by_its_name() {
        let (lines, _guard) = crate::test_log::capture();
        let r = rig("unread").await;
        session_of(&r, "mine", vec![event(1, "set_note_swoop", 0.05, json!({"semitones": 0}))]).await;
        let (mine, path) = r.server.sessions().read_manifest("mine").unwrap();
        let with = |changes: Value| {
            let mut m = serde_json::to_value(&mine).unwrap();
            m.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
            m.to_string()
        };
        let later = "session mine was recorded by a newer app (file version 2, and this app reads up to 1). Update the app to replay it";
        let broken = "session mine: manifest.json does not read as a session manifest: ";
        for (text, says) in [
            (with(json!({"version": 2})), later),
            (with(json!({"version": 2, "stems": {"synth": "synth.wav"}})), later),
            (with(json!({"format": "a list"})), "session mine: manifest.json is not a ps3300-session manifest"),
            (with(json!({"stems": {"synth": "synth.wav"}})), broken),
            (with(json!({}))[..200].to_owned(), broken),
        ] {
            std::fs::write(&path, text).unwrap();
            let logged = lines.with(&["WARN", "session manifest refused", says]).len();
            let (refused, why) = call_raw(&r, "replay_session", json!({"name": "mine"})).await;
            assert!(refused && why.starts_with(says) && why.ends_with(". Nothing was played"), "{why}");
            assert!(!why.contains('/'), "{why}");
            assert_eq!(lines.with(&["WARN", "session manifest refused", says]).len(), logged + 1, "{:?}", lines.all());
        }
        assert_eq!(call(&r, "get_job", json!({})).await["jobs"], json!([]));
    }

    /// The synth input as calibrate_tuning reads it: each key that is auditioned, 10 cents sharp, over hiss.
    fn keys_sounded() -> Source {
        let (mut phase, mut seed) = (0f64, 5u32);
        Box::new(move |engine: &Engine, _: usize, len: usize| {
            let now = crate::clock::unix_ms();
            let key = engine.status().audition.filter(|a| (a.started_ms..a.until_ms).contains(&now)).and_then(|a| a.notes.first().copied());
            let moved = f64::from(measure::sounding_offset(&engine.read(|s| s.semantic()), Some(2)));
            let hz = key.map_or(0.0, |k| 440.0 * 2f64.powf((f64::from(k) + moved + 0.1 - 69.0) / 12.0));
            let level = if key.is_some() { 0.2 } else { 0.0 };
            let one = |_| {
                phase = (phase + std::f64::consts::TAU * hz / f64::from(SR)) % std::f64::consts::TAU;
                (level * phase.sin()) as f32 + HISS * hiss(&mut seed)
            };
            (0..len).map(one).collect()
        })
    }

    /// A calibration made again by a replay is used and not saved: the unit's profile and its drift log
    /// hold what `calibrate_first` measured, which was asked for with the replay, and nothing after it. Seen
    /// failing with the calls made on the job's own clone, as they were (the profile had the target of the
    /// one made again), and with `calibrate_first` on the clone that saves nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_saves_the_calibration_asked_for_with_it_and_none_it_makes_again() {
        let fake = FakeSynth::new();
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let r = rig_under("tuned", fake, Some(keys_sounded()), InUse::CURVE).await;
        r.server.engine().device_inquiry();
        let until = Instant::now() + Duration::from_secs(5);
        while r.server.unit().is_none() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let quick = json!({"panels": [3], "hold_ms": 600, "gap_ms": 200});
        let mut again = quick.clone();
        again["target_cents"] = json!(vec![3.0; 12]);
        session_of(&r, "tuned", vec![event(1, "calibrate_tuning", 0.05, again)]).await;
        let job = call(&r, "replay_session", json!({"name": "tuned", "calibrate_first": true, "calibrate_arguments": quick})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        let report = &done["result"]["content"];
        assert_eq!((&done["state"], &report["refused"]["count"]), (&json!("done"), &json!(0)), "{done:#}");
        assert_eq!(report["calibration"]["profile"]["saved"], true, "{:#}", report["calibration"]);
        assert_eq!(report["calls"][0]["note"], "the tuning it measures is used and not saved; calibrate_first saves the one it measures");

        let file = std::fs::read(report["calibration"]["profile"]["path"].as_str().unwrap()).unwrap();
        let profile: ps3300_core::profile::UnitProfile = serde_json::from_slice(&file).unwrap();
        assert_eq!(profile.tuning[2].as_ref().unwrap().target_cents, [0.0; 12], "the profile has the one asked for");
        let in_use = r.server.corrections()[2].expect("RIGHT is calibrated");
        assert_eq!(in_use.correction.target_cents, [3.0; 12], "the calls after it play on the one made again");
        let (entries, _) = r.server.drift_log().unwrap().read().unwrap();
        assert_eq!(entries.len(), 1, "{entries:?}");
    }

    // -----------------------------------------------------------------------
    // The shapes the 2026-12-10 replays met (reference/measured-response.md, session record and
    // replay): a 25 Hz thump after the start patch at -43 dBFS for 50 ms, and a calibration
    // release tail at -40 dBFS, at the head of the take.
    // -----------------------------------------------------------------------

    /// The input's own noise, about -80 dBFS RMS, from a fixed seed.
    fn hiss(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
    }
    const HISS: f32 = 1.0e-4 * 1.732;

    /// The played notes: A3 for 0.3 s then B3 for 0.3 s, h2 at half h1, about -15 dBFS RMS. t in s.
    fn melody(t: f32) -> f32 {
        if !(0.0..0.6).contains(&t) {
            return 0.0;
        }
        let (hz, t0) = if t < 0.3 { (220.0, 0.0) } else { (246.94, 0.3) };
        let p = std::f32::consts::TAU * hz * (t - t0);
        0.225 * (p.sin() + 0.5 * (2.0 * p).sin())
    }

    /// A release tail of B4 from -40 dBFS RMS, falling 20 dB over 0.6 s, then nothing.
    fn tail(t: f32) -> f32 {
        if !(0.0..0.6).contains(&t) {
            return 0.0;
        }
        0.0141 * 10f32.powf(-20.0 * t / 0.6 / 20.0) * (std::f32::consts::TAU * 493.88 * t).sin()
    }

    /// A 25 Hz thump, -43 dBFS RMS for 50 ms.
    fn thump(t: f32) -> f32 {
        if !(0.0..0.05).contains(&t) {
            return 0.0;
        }
        0.01 * std::f32::consts::SQRT_2 * (std::f32::consts::TAU * 25.0 * t).sin()
    }

    /// A sound's shape over time, s.
    type Shape = fn(f32) -> f32;

    /// `len_s` of hiss with each (shape, start s) added.
    fn take(len_s: f32, parts: &[(Shape, f32)]) -> Vec<f32> {
        let mut seed = 7u32;
        (0..(len_s * SR as f32) as usize)
            .map(|i| {
                let t = i as f32 / SR as f32;
                HISS * hiss(&mut seed) + parts.iter().map(|(f, at)| f(t - at)).sum::<f32>()
            })
            .collect()
    }

    /// The replay's score with a thump and a release tail in the gate before the first note is
    /// the score of the same take without them.
    #[test]
    fn a_take_with_a_thump_and_a_tail_before_the_first_note_scores_as_a_clean_one() {
        let dir = std::env::temp_dir().join(format!("ps3300-replay-score-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reference = take(1.5, &[(melody, 0.4)]);
        let clean = take(1.5, &[(melody, 0.4)]);
        let dirty = take(1.7, &[(tail, 0.0), (thump, 0.25), (melody, 0.6)]);
        let s = |a: f32, b: f32| &dirty[(a * SR as f32) as usize..(b * SR as f32) as usize];
        let peak = ps3300_audio::loudest_dbfs(s(0.6, 1.2), SR);
        // The shapes this test is about: both inside the 30 dB gate, the tail pitched in the band.
        assert!(ps3300_audio::loudest_dbfs(s(0.0, 0.1), SR) > peak - 30.0 + 3.0, "tail");
        assert!(ps3300_audio::loudest_dbfs(s(0.25, 0.3), SR) > peak - 30.0 + 1.0, "thump");
        let paths: Vec<PathBuf> = ["reference", "clean", "dirty"].iter().map(|n| dir.join(format!("{n}.wav"))).collect();
        for (p, x) in paths.iter().zip([&reference, &clean, &dirty]) {
            wav::write_mono(p, x, SR).unwrap();
        }
        let want = score(&paths[0], &paths[1], ("test", 0)).unwrap();
        let got = score(&paths[0], &paths[2], ("test", 0)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!((got["take_onset_s"].as_f64().unwrap() - want["take_onset_s"].as_f64().unwrap() - 0.2).abs() < 0.006, "{got:#}");
        assert_eq!(want["within_half_semitone_pct"], 100.0, "{want:#}");
        for k in ["within_half_semitone_pct", "pitch_rms_semitones", "voiced_frames"] {
            assert_eq!(got[k], want[k], "{k}: {got:#}");
        }
        assert!((got["level_rms_db"].as_f64().unwrap() - want["level_rms_db"].as_f64().unwrap()).abs() <= 0.2, "{got:#}");
    }

    /// A replay take that clipped is refused in place of its score, naming the input. The score
    /// read it for pitch and level like any other take; one just under the clip line still scores.
    #[test]
    fn a_clipped_replay_take_is_refused_in_place_of_its_score() {
        let dir = std::env::temp_dir().join(format!("ps3300-replay-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let reference = take(1.5, &[(melody, 0.4)]);
        let gained = |g: f32| -> Vec<f32> { reference.iter().map(|v| (v * g).clamp(-1.0, 1.0)).collect() };
        let (loud, clipped) = (gained(3.2), gained(4.5));
        assert!(ps3300_audio::hub::peak_dbfs(&loud) < ps3300_audio::analysis::CLIP_DBFS, "the loud take stays under the line");
        let paths: Vec<PathBuf> = ["reference", "loud", "clipped"].iter().map(|n| dir.join(format!("{n}.wav"))).collect();
        for (p, x) in paths.iter().zip([&reference, &loud, &clipped]) {
            wav::write_mono(p, x, SR).unwrap();
        }
        let loud = score(&paths[0], &paths[1], ("microAUDIO 22", 0));
        let clipped = score(&paths[0], &paths[2], ("microAUDIO 22", 0));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(loud.is_ok(), "{loud:?}");
        let e = clipped.expect_err("a clipped take is not scored");
        assert!(e.contains("the replay take peaked at") && e.contains("microAUDIO 22 input 1") && e.contains("INPUT GAIN"), "{e}");
    }

    /// A session's synth stem that clips is not scored against, as a take that clips is not: the
    /// stem is the score's reference, so it passes the check compare_gesture's reference
    /// passes. The refusal says the replay ran, not that nothing played. The take is clean, so
    /// only the stem's check can refuse. Seen failing with the stem's clip check removed from
    /// `score`: the clipped stem was scored. The refusal leaves one warn line holding
    /// it; seen failing with that line taken out of `score`: no line.
    #[test]
    fn a_clipped_session_stem_is_not_scored_against() {
        let dir = std::env::temp_dir().join(format!("ps3300-replay-stem-clip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clean = take(1.5, &[(melody, 0.4)]);
        let clipped: Vec<f32> = clean.iter().map(|v| (v * 4.5).clamp(-1.0, 1.0)).collect();
        let paths: Vec<PathBuf> = ["stem", "take"].iter().map(|n| dir.join(format!("{n}.wav"))).collect();
        for (p, x) in paths.iter().zip([&clipped, &clean]) {
            wav::write_mono(p, x, SR).unwrap();
        }
        let (lines, _guard) = crate::test_log::capture();
        let got = score(&paths[0], &paths[1], ("microAUDIO 22", 0));
        let _ = std::fs::remove_dir_all(&dir);
        let e = got.expect_err("a clipped stem is not scored against");
        assert!(e.starts_with("the session's synth stem: the reference clips: the span (0.00-1.50 s"), "{e}");
        assert!(e.ends_with("The replay ran and is not scored") && !e.contains("Nothing was played"), "{e}");
        assert_eq!(lines.with(&["WARN", "replay_session", &e]).len(), 1, "{:?}", lines.all());
    }

    /// A session's synth stem over `server::reference_wav`'s cap is not read: the score reads its
    /// stem through that check, as every reader of a reference WAV does. The stem is a clean one
    /// padded (sparse) past the cap, so its header still says 1.5 s and, read unchecked, it
    /// scores. Seen failing with `score` reading the stem's path unchecked: it scored.
    #[test]
    fn a_session_stem_over_the_cap_is_not_read() {
        let dir = std::env::temp_dir().join(format!("ps3300-replay-stem-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clean = take(1.5, &[(melody, 0.4)]);
        let paths: Vec<PathBuf> = ["stem", "take"].iter().map(|n| dir.join(format!("{n}.wav"))).collect();
        for p in &paths {
            wav::write_mono(p, &clean, SR).unwrap();
        }
        std::fs::OpenOptions::new().write(true).open(&paths[0]).unwrap().set_len(crate::server::MAX_REFERENCE_WAV_BYTES + 1).unwrap();
        let got = score(&paths[0], &paths[1], ("microAUDIO 22", 0));
        let _ = std::fs::remove_dir_all(&dir);
        let e = got.expect_err("a stem over the cap is not read");
        assert!(e.contains("bytes; a reference or voice WAV is at most") && e.ends_with("The replay ran and is not scored"), "{e}");
    }

    /// The keep_calibration tests below need the curve: their figures are its shape.
    const CURVE: [PanelLaw; 3] = [(PotLaw::Curve, None); 3];

    /// The pot law LEFT's pots are planned through in these tests, the curve: cents sounded for
    /// cents sent.
    fn law(sent: f32) -> f64 {
        InUse::CURVE.for_panel(0).sounds(0, f64::from(sent)).value
    }

    /// The pot LEFT's law sends for `sounded` cents.
    fn by_law(sounded: f64) -> f32 {
        InUse::CURVE.for_panel(0).sent_for(0, sounded).knob as f32
    }

    /// After a calibration, the restored patch carries the fresh correction of the panels it wrote
    /// and every other field as recorded, also over all_panels. What the start patch meant on top
    /// of the correction it was recorded with stays: LEFT detuned 7 cents and in just intonation
    /// over a recorded correction of FINE 3 and pots +1 comes back detuned 7 and in just
    /// intonation over the fresh one, not flat to equal temperament, each pot read and placed
    /// through the shared pot law (within 0.2 cents of one to one at these offsets). CENTER, with
    /// no correction recorded, keeps all_panels' 6 cents on top of the fresh one.
    #[test]
    fn the_restored_patch_keeps_the_fresh_calibration_and_the_sessions_own_offsets() {
        let ji: [f32; 12] = [0.0, 11.73, 3.91, 15.64, -13.69, -1.96, -9.78, 1.96, 13.69, -15.64, 17.6, -11.73];
        let recorded_pots: [f32; 12] = [1.0; 12];
        let start = json!({
            "all_panels": {"fine_cents": 6.0},
            "panel_1": {"fine_cents": 3.0 + 7.0, "temperament_cents": std::array::from_fn::<f32, 12, _>(|k| ji[k] + recorded_pots[k]), "cutoff": 0.3},
            "panel_3": {"cutoff": 0.7},
            "mixer": {"ch1_volume": 0.5},
        });
        let manifest_calibration = json!([{"source": "profile", "fine_cents": 3.0, "pot_cents": recorded_pots}, null, null]);
        let before = recorded_corrections(&manifest_calibration);
        assert_eq!(before, [Some(Correction { fine_cents: 3.0, pot_cents: recorded_pots, ..Default::default() }), None, None]);
        let calibration = json!({"applied": true, "written": [{"panel": 1}, {"panel": 2}]});
        let written = written_panels(&calibration);
        assert_eq!(written, [0, 1]);
        // calibrate_tuning centred each panel on equal temperament (target all 0).
        let kept: Vec<Kept> = written.iter().map(|&i| (i, -13.7 + i as f32, [2.0; 12], [None; 12])).collect();
        let (restored, clamped) = keep_calibration(&start, &kept, &[0.0; 12], &before, CURVE);
        assert!(clamped.is_empty(), "{clamped:?}");
        let near = |v: &Value, want: f32| v.as_f64().is_some_and(|x| (x - f64::from(want)).abs() < 1e-4);
        assert!(near(&restored["panel_1"]["fine_cents"], 7.0 - 13.7), "LEFT keeps its 7 cent detune: {restored:#}");
        let left_pot = |k: usize| by_law(law(ji[k] + 1.0) - law(1.0) + law(2.0));
        for k in 0..12 {
            assert!((left_pot(k) - (ji[k] + 2.0)).abs() < 0.2, "the law is near one to one here: {} at {k}", left_pot(k));
            assert!(near(&restored["panel_1"]["temperament_cents"][k], left_pot(k)), "LEFT keeps its temperament at {k}: {restored:#}");
        }
        assert_eq!(restored["panel_1"]["cutoff"], 0.3, "the rest is restored");
        assert!(near(&restored["panel_2"]["fine_cents"], 6.0 - 12.7), "CENTER keeps all_panels' 6 cents: {restored:#}");
        assert!(near(&restored["panel_2"]["temperament_cents"][0], 2.0), "CENTER names no pots, so they take the fresh ones: {restored:#}");
        assert!(restored["panel_3"].get("fine_cents").is_none(), "a panel not calibrated takes the recorded FINE");
        assert_eq!(restored["all_panels"], start["all_panels"]);
        assert_eq!(restored["mixer"], start["mixer"]);
        let p: PartialSemanticPatch = serde_json::from_value(restored).unwrap();
        let sem = SemanticPatch::default().applied(&p);
        assert!((sem.panels[0].fine_cents - (7.0 - 13.7)).abs() < 1e-4 && (sem.panels[0].temperament_cents[4] - left_pot(4)).abs() < 1e-4);
        assert_eq!(sem.panels[2].fine_cents, 6.0);
        // A calibration given a target puts its pots at target plus correction; only the correction moves.
        let at_target: Vec<Kept> = vec![(0, -13.7, std::array::from_fn(|k| ji[k] + 2.0), [None; 12])];
        let (restored, _) = keep_calibration(&start, &at_target, &ji, &before, CURVE);
        let want = by_law(law(ji[4] + 1.0) - law(1.0) - f64::from(ji[4]) + law(ji[4] + 2.0));
        assert!((want - (ji[4] + 2.0)).abs() < 0.2 && near(&restored["panel_1"]["temperament_cents"][4], want), "{want}: {restored:#}");
        // An offset that would pass a pot's travel stops there and is named.
        let (_, clamped) = keep_calibration(&json!({"panel_1": {"fine_cents": 95.0}}), &[(0, 20.0, [0.0; 12], [None; 12])], &[0.0; 12], &before, CURVE);
        assert_eq!(clamped, ["LEFT FINE"]);
        assert!(written_panels(&json!({"applied": false, "written": []})).is_empty());
    }

    /// keep_calibration under a measured table: the session's start pots sounded their level plus
    /// the recorded calibration's offsets (read from the manifest), and the restored pots sound the
    /// same, within half a level, at their level plus the fresh calibration's offsets. Seen failing
    /// with the fresh offsets left out of the fresh correction (`table_offset_cents: None`): the
    /// restored pot sounded the start's pitch off by the offsets' change. Runs under the synthetic
    /// table and the one that ships.
    #[test]
    fn keep_calibration_under_a_table_carries_each_pot_across_the_offsets() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for path in [root.join("crates/ps3300-core/tests/fixtures/pot_law_synthetic.json"), root.join(ps3300_core::pot_law::TABLE_PATH)] {
            keep_calibration_under(&path);
        }
    }

    fn keep_calibration_under(path: &std::path::Path) {
        let in_use = ps3300_core::pot_law::InUse::read(path);
        let law = in_use.for_panel(0);
        assert!(law.is_table(), "{:?}", in_use.error());
        let old_off: [f32; 12] = std::array::from_fn(|k| 3.0 - 0.7 * k as f32);
        let fresh_off: [f32; 12] = std::array::from_fn(|k| -6.0 + 1.3 * k as f32);
        let zero = [0.0f32; 12];
        let manifest = json!([{ "fine_cents": 0.0, "pot_cents": zero, "table_offset_cents": old_off }, null, null]);
        let before = recorded_corrections(&manifest);
        assert_eq!(before[0].and_then(|c| c.table_offset_cents), Some(old_off), "the manifest's offsets are read");
        let start_pots: [f32; 12] = std::array::from_fn(|k| -20.0 + 3.5 * k as f32);
        let start = json!({ "panel_1": { "temperament_cents": start_pots } });
        let laws: [PanelLaw; 3] = [(law, Some(fresh_off)), (PotLaw::Curve, None), (PotLaw::Curve, None)];
        let (restored, clamped) = keep_calibration(&start, &[(0, 0.0, [0.0; 12], [None; 12])], &[0.0; 12], &before, laws);
        assert!(clamped.is_empty(), "{clamped:?}");
        for k in 0..12 {
            let was = law.sounds(k, f64::from(start_pots[k])).value + f64::from(old_off[k]);
            let pot = restored["panel_1"]["temperament_cents"][k].as_f64().unwrap();
            let now = law.sounds(k, pot).value + f64::from(fresh_off[k]);
            assert!((now - was).abs() <= ps3300_core::pot_law::LEVEL_CENTS_MEASURED / 2.0 + 0.05, "key {k}: {now} against {was}");
        }
    }

    /// Per-pot gains (calibrate_tuning pot_gains) reach the replay: the manifest records each pot's
    /// gain and the correction's target, and the restored pots read the start pot through the
    /// recorded gain and move it by the fresh one. In just intonation LEFT's A (-15.64) was sent
    /// through a recorded gain of 0.9 and its E (-13.69) is now planned through a fresh gain of
    /// 0.8; adding the cents as sent, as before, puts both pots where their gains do not place them.
    #[test]
    fn the_restored_patch_reads_and_moves_each_pot_by_its_own_gain() {
        let ji: [f32; 12] = [0.0, 11.73, 3.91, 15.64, -13.69, -1.96, -9.78, 1.96, 13.69, -15.64, 17.6, -11.73];
        let (e, a) = (4, 9);
        let mut old_gain = [None; 12];
        old_gain[a] = Some(0.9);
        let old = Correction { fine_cents: 3.0, pot_cents: [1.0; 12], pot_gain: old_gain, target_cents: [0.0; 12], table_offset_cents: None };

        // The manifest keeps the gains and the target, and reads them back.
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        engine.record_session_tuning([Some(old), None, None], std::time::Instant::now(), Some(520.0));
        let head = Ps3300McpServer::new(None, engine, PresetLibrary::new(std::env::temp_dir())).manifest_head("t", 0);
        let before = recorded_corrections(&head.calibration);
        assert_eq!(before, [Some(old), None, None], "{:#}", head.calibration);
        // And the minutes since power-on the run was given (null in every 2026-12-10 manifest).
        assert_eq!(head.calibration[0]["minutes_since_power_on"].as_f64(), Some(520.0), "{:#}", head.calibration);

        // The start pots as set_microtuning sent them over that correction: A through its gain.
        let start_pots: [f32; 12] = std::array::from_fn(|k| if k == a { 1.0 + ji[k] / 0.9 } else { ji[k] + 1.0 });
        let start = json!({"panel_1": {"fine_cents": 3.0, "temperament_cents": start_pots}});
        let mut fresh_gain = [None; 12];
        fresh_gain[e] = Some(0.8);
        let (restored, clamped) = keep_calibration(&start, &[(0, -10.0, [2.0; 12], fresh_gain)], &[0.0; 12], &before, CURVE);
        assert!(clamped.is_empty(), "{clamped:?}");
        let pot = |k: usize| restored["panel_1"]["temperament_cents"][k].as_f64().unwrap() as f32;
        // E had no recorded gain, so it is read through the law, then moved by its fresh gain.
        let e_want = 2.0 + (law(ji[e] + 1.0) - law(1.0)) as f32 / 0.8;
        assert!((pot(e) - e_want).abs() < 1e-3, "E moves by its fresh gain: {} for {e_want}", pot(e));
        // A sounded its JI offset through its recorded gain, and has no fresh gain: placed by the law.
        let a_want = by_law(f64::from(ji[a]) + law(2.0));
        assert!((pot(a) - a_want).abs() < 1e-3, "A read through its recorded gain: {} for {a_want}", pot(a));
        for k in (0..12).filter(|&k| k != e && k != a) {
            let want = by_law(law(ji[k] + 1.0) - law(1.0) + law(2.0));
            assert!((pot(k) - want).abs() < 1e-3, "a pot with no gain moves through the law at {k}: {} for {want}", pot(k));
        }
        // A manifest written before per-pot gains names neither: no gain, target zero.
        let older = json!([{"source": "profile", "fine_cents": 3.0, "pot_cents": old.pot_cents}, null, null]);
        assert_eq!(recorded_corrections(&older)[0], Some(Correction { pot_gain: [None; 12], ..old }));
    }

    /// Past about -19 cents the shared pot law's slope is about 0.83, not 1: a start pot at -40
    /// with no correction recorded sounded about -36.3, and with the fresh calibration's pot at -10
    /// the law places it near -52, as set_microtuning would. Moving it one to one put it at -50.
    /// Seen failing with the one-to-one rule (-50.0).
    #[test]
    fn a_pot_with_no_gain_is_read_and_placed_through_the_shared_pot_law() {
        let (at_40, at_90) = ([-40.0f32; 12], [-90.0f32; 12]);
        let start = json!({"panel_2": {"temperament_cents": at_40}});
        let (restored, clamped) = keep_calibration(&start, &[(1, 0.0, [-10.0; 12], [None; 12])], &[0.0; 12], &[None; 3], CURVE);
        assert!(clamped.is_empty(), "{clamped:?}");
        let want = by_law(law(-40.0) + law(-10.0));
        assert!((want + 52.0).abs() < 0.1, "the law places it near -52: {want}");
        for k in 0..12 {
            let got = restored["panel_2"]["temperament_cents"][k].as_f64().unwrap() as f32;
            assert!((got - want).abs() < 1e-3, "{} at {k} for {want}", got);
        }
        // A pot the law would send past its end stops there and is named.
        let (_, clamped) = keep_calibration(&json!({"panel_1": {"temperament_cents": at_90}}), &[(0, 0.0, [-30.0; 12], [None; 12])], &[0.0; 12], &[None; 3], CURVE);
        assert_eq!(clamped.len(), 12, "{clamped:?}");
        assert_eq!(clamped[0], "LEFT TEMPERAMENT C");
    }

    /// calibrate_first calibrates on the replay's own patch, not on what is live, and a
    /// calibration that fails puts the live patch back and replays nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_calibrates_on_its_own_patch_and_puts_the_live_one_back_when_that_fails() {
        let r = rig("calpatch").await;
        call(&r, "record_session", json!({"action": "start", "name": "cal"})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        r.server.engine().write(|s| {
            s.apply_semantic("live", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.95, "em_release": 0.74, "sg_waveform": "pwm"}})).unwrap())
        });
        let before = r.server.engine().read(|s| s.semantic());
        let job = call(&r, "replay_session", json!({"name": "cal", "calibrate_first": true, "calibrate_arguments": {"panels": [4]}})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        let rep = &done["result"]["content"];
        assert!(rep["stopped"].as_str().is_some_and(|s| s.contains("calibrate_tuning failed")), "{done:#}");
        assert!(rep.get("quiet_before_take").is_none() && rep.get("take_path").is_none(), "nothing was replayed: {rep:#}");
        let labels = r.server.engine().read(|s| s.history.recent_labels(3));
        let agent = |what: &str| r.server.undo_label(what);
        assert_eq!(labels, [agent("Replay cal: patch before calibration"), agent("Replay cal: calibration patch"), "live".into()]);
        let after = r.server.engine().read(|s| s.semantic());
        assert_eq!(after, before, "the live patch is back");
        // On its own patch calibrate_tuning keeps the default gap, though the live release (0.74) would not.
        let cal: PartialSemanticPatch = serde_json::from_value(calibration_patch()).unwrap();
        assert_eq!(crate::server::release_gap(&before.applied(&cal), &[0, 1, 2], 400), (400, None));
        assert!(crate::server::release_gap(&before, &[0, 1, 2], 400).1.is_some());
    }

    /// A replay's expected time counts the calibration calibrate_arguments asks for, not a flat
    /// 60 s: with pot_gains on all three panels at the defaults, 3 x 12 keys x 1.4 s x 4 takes,
    /// 201.6 s; at gap_ms 2000, 432 s. The gap is the one the release check gives on the
    /// calibration patch (em_release 0.2), not on the live patch's long release. Arguments that do
    /// not fit calibrate_tuning are refused before anything plays. Seen failing with the flat 60 s.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_expects_the_calibration_it_asks_for() {
        let q = |v: Value| serde_json::from_value::<CalibrateTuningParams>(v).unwrap();
        let mut live = SemanticPatch::default();
        live.panels[0].em_release = 0.74;
        assert!(crate::server::release_gap(&live, &[0], 400).0 > 400, "the live release would lengthen the gap");
        let secs = |v: Value| calibration_sound(&q(v), &live).as_secs_f64();
        assert!((secs(json!({"apply": true})) - 50.4).abs() < 0.05, "one take: {}", secs(json!({"apply": true})));
        assert!((secs(json!({"pot_gains": true})) - 201.6).abs() < 0.05, "{}", secs(json!({"pot_gains": true})));
        assert!((secs(json!({"pot_gains": true, "gap_ms": 2000})) - 432.0).abs() < 0.05);
        assert!((secs(json!({"panels": [1], "hold_ms": 600, "gap_ms": 200})) - 9.6).abs() < 0.05);
        assert_eq!(secs(json!({"pot_gains": true, "dry_run": true})), 0.0, "a dry run plays nothing");

        let r = rig("calexpect").await;
        call(&r, "record_session", json!({"action": "start", "name": "est"})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let duration = r.server.sessions().read_manifest("est").unwrap().0.duration_s;
        let (err, why) = call_raw(&r, "replay_session", json!({"name": "est", "calibrate_first": true, "calibrate_arguments": {"gap_ms": "long"}})).await;
        assert!(err && why.contains("calibrate_arguments do not fit calibrate_tuning") && why.ends_with("Nothing was played"), "{why}");
        let args = json!({"name": "est", "calibrate_first": true, "calibrate_arguments": {"apply": true, "pot_gains": true}});
        let job = call(&r, "replay_session", args).await;
        let id = job["job_id"].as_str().unwrap();
        call(&r, "cancel_job", json!({"job_id": id})).await;
        ended(&r, id).await;
        let want = duration + QUIET_MAX_WAIT.as_secs_f64() + 201.6;
        assert!((job["expected_s"].as_f64().unwrap() - want).abs() < 0.11, "{want} s: {job}");
    }

    /// A tuned playback left LEFT's pots between 7-bit steps: a 41h sets each 3 of 1023 off the
    /// grid point its 7-bit reading names, as a pot_resolution fine retune does, and the live
    /// patch holds the readings. A replay without calibrate_first restores a start patch that names
    /// the same readings, so the restore alone sends no CC for them; the replay sends every pot
    /// and FINE again at its reading before the take. Seen failing with that send left out: no
    /// TEMPERAMENT CC for LEFT reached the wire.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_puts_pots_a_playback_left_between_steps_back_on_the_grid() {
        use ps3300_core::cc::{PANEL_CHANNELS, panel::{SG_FINE, TEMPERAMENT}};
        use ps3300_core::hardware::CcTarget;
        use ps3300_midi::sysex;
        let fake = FakeSynth::new();
        // The curve: under a table pots never go by CC, so there is no grid to put them back on.
        let r = rig_under("ongrid", fake.clone(), None, ps3300_core::pot_law::InUse::CURVE).await;
        let pots = json!({"panel_1": {"temperament_cents": [0.0, 11.73, 3.91, 15.64, -13.69, -1.96, -9.78, 1.96, 13.69, -15.64, 17.6, -11.73]}});
        call(&r, "apply_semantic_patch", json!({"patch_name": "JI", "patch": pots})).await;
        call(&r, "record_session", json!({"action": "start", "name": "grid"})).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let engine = r.server.engine();
        let live = engine.live_patch();
        let left = PANEL_CHANNELS[0];
        let mut image = sysex::ProgramImage::from_patch(&live);
        for (k, &cc) in TEMPERAMENT.iter().enumerate() {
            let v = live.get(CcTarget::Panel(left), cc);
            let x = if k % 2 == 0 { sysex::cc_to_10bit(v) + 3 } else { sysex::cc_to_10bit(v) - 3 };
            assert_eq!(sysex::tenbit_to_cc(x), v, "the same 7-bit reading");
            image.set_ten_bit(CcTarget::Panel(left), cc, x);
        }
        let sent = engine.send_edit_buffer_dump(sysex::current_dump_image(0, &image)).unwrap();
        sent.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let from = fake.received().len();
        let job = call(&r, "replay_session", json!({"name": "grid"})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        assert_eq!(done["state"], "done", "{done:#}");
        let wire = fake.received_since(from);
        let resent = |cc: u8| wire.iter().any(|m| m.len() == 3 && m[0] == 0xB0 | left && m[1] == cc && m[2] == live.get(CcTarget::Panel(left), cc));
        let missing: Vec<&str> = (0..12).filter(|&k| !resent(TEMPERAMENT[k])).map(|k| measure::PITCH_CLASSES[k]).collect();
        assert!(missing.is_empty(), "LEFT's pots not sent again at their readings: {missing:?}");
        assert!(resent(SG_FINE), "LEFT's FINE sent again");
    }

    /// The synth input as the replay check met it: hiss; the played notes when the patch named
    /// Note is applied; a release tail and a thump when a replay restores its start patch.
    fn synth_on_cue() -> Source {
        let (mut seed, mut last, mut cues) = (11u32, String::new(), Vec::<(usize, bool)>::new());
        Box::new(move |engine: &Engine, from: usize, len: usize| {
            let label = engine.read(|s| s.history.recent_labels(1)).into_iter().next().unwrap_or_default();
            if label != last {
                if label.starts_with("Agent (") && label.ends_with("): Note") {
                    cues.push((from, true));
                } else if label.ends_with("session start") {
                    cues.push((from, false));
                }
                last = label;
            }
            (from..from + len)
                .map(|i| {
                    let mut v = HISS * hiss(&mut seed);
                    for &(at, note) in &cues {
                        let t = i.saturating_sub(at) as f32 / SR as f32;
                        if i >= at {
                            v += if note { melody(t) } else { tail(t) + thump(t) };
                        }
                    }
                    v
                })
                .collect()
        })
    }

    /// A replay's take starts once the restored start patch's thump and tail have died away, and
    /// says how long it waited; its head is at the input's floor and the notes score in tune.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_replay_take_starts_after_the_patch_change_has_died_away() {
        let r = rig_fed("quiet", FakeSynth::new(), Some(synth_on_cue())).await;
        call(&r, "record_session", json!({"action": "start", "name": "quiet"})).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        call(&r, "apply_semantic_patch", json!({"patch_name": "Note", "patch": {"all_panels": {"cutoff": 0.3}}})).await;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        call(&r, "record_session", json!({"action": "stop"})).await;
        let job = call(&r, "replay_session", json!({"name": "quiet"})).await;
        let done = ended(&r, job["job_id"].as_str().unwrap()).await;
        let rep = &done["result"]["content"];
        assert_eq!(done["state"], "done", "{done:#}");
        let quiet = &rep["quiet_before_take"];
        assert_eq!(quiet["quiet"], true, "{quiet:#}");
        assert!(quiet["waited_ms"].as_u64().unwrap() >= 600, "the tail lasts 0.6 s: {quiet:#}");
        let (x, sr) = wav::read_mono(Path::new(rep["take_path"].as_str().unwrap()), None).unwrap();
        let head = ps3300_audio::loudest_dbfs(&x[..(0.2 * sr as f32) as usize], sr);
        assert!(head <= quiet["floor_dbfs"].as_f64().unwrap() as f32 + QUIET_DB, "the take's first 0.2 s at {head} dBFS: {quiet:#}");
        let cmp = &rep["comparison"];
        assert!(cmp["within_half_semitone_pct"].as_f64().is_some_and(|p| p >= 95.0), "{cmp:#}");
    }

    /// A session's synth stem is a take: the default sessions folder lies under the recordings
    /// folder ps3300://takes lists and render_take reads, and a stem written where record_session
    /// writes it is listed as sessions/<name>/synth and reached through that id. So a
    /// Thirty-Six Strings run, recorded with record_session, can be rendered with render_take.
    #[test]
    fn a_session_stem_is_a_take_the_index_lists() {
        assert!(Sessions::default().root().is_none());
        let dir = std::env::temp_dir().join(format!("ps3300-session-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = dir.join("recordings");
        let sessions = Sessions::default().with_root(root.join("sessions"));
        let stem = sessions.path("thirty_six_strings", &format!("{SYNTH_STEM}.wav")).unwrap();
        std::fs::write(&stem, b"RIFF").unwrap();
        let jail = SaveJail::recordings("take", Some(&dir));
        assert_eq!(jail.default_root(), Some(root.as_path()));
        let listed = crate::resources::takes(&jail);
        let ids: Vec<&str> = listed["takes"].as_array().unwrap().iter().filter_map(|t| t["id"].as_str()).collect();
        assert_eq!(ids, ["sessions/thirty_six_strings/synth"], "{listed}");
        let found = crate::take_tools::resolve_take(&jail, ids[0]).unwrap();
        assert_eq!(found.canonicalize().unwrap(), stem.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
