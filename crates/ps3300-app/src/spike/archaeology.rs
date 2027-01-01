//! The archaeology probe: `ps3300 --spike archaeology` (all four sections) or
//! `archaeology-bytes`, `-ccs`, `-messages`, `-limits` (one), with `--max-minutes` as the
//! whole run's limit. It maps what the synth does that Korg did not document, unattended, under
//! a held three-key chord recorded from the synth's audio input (reference/frontier.md, 1).
//!
//! It touches only the edit buffer, through 41h dumps that the engine checks are 41h
//! (`Engine::send_edit_buffer_dump`), and channel messages through
//! `Engine::send_probe_messages`, which refuses a program change and SysEx. It never writes a
//! program slot. Every image it sends keeps R1's own bytes except the one under test, and passes
//! the speaker saver; every CC it sends passes the saver too; a live level guard stops an item
//! that gets loud.
//!
//! The plan and the scoring are in `archaeology_plan`. The run goes: refuse in single-channel
//! mode; read R1 (or, after a run that was killed, send back the R1 it saved); write `r1.syx`
//! and `manifest.json` with `in_progress: true`; load the base image and read it back; a
//! preflight batch checks attack and release and that every panel sounds; then the sections,
//! in batches under 300 s of recording each (the recorder's limit), each batch followed by a
//! drift check; then the confirm pass; then R1 goes back and is read back.
//!
//! Every way the run ends. The nearest existing job is a spike run, which
//! ends on Ctrl-C and on an error; the list below starts from it.
//! - Ctrl-C: the next wait (at most 5 ms later) stops the run; PANIC, then the channel reset
//!   (the put-back of an item stopped mid-way, sustain off, bend centred, pressure 0, RPN 0 to
//!   the range read when the RPN items ran: `archaeology_plan::channel_reset`), then R1 is sent
//!   and read back, three tries ([`Session::finish`]). Channel state is not in the image, so R1
//!   alone cannot undo it.
//! - An error on any step (a refused send, a base image the synth did not keep, a silent
//!   panel): the same, from the same place.
//! - A byte step after which the edit-buffer request goes unanswered, or the read-back differs
//!   anywhere but the probed byte: the run stops at once, the culprit goes in the manifest, the
//!   base is sent and read back, then as Ctrl-C; if R1 does not read back, the request goes out
//!   on all 16 channels and R1 is sent where the synth answers.
//! - A Rust panic: the drop guard on [`Session`] sends PANIC, the channel reset and R1 while
//!   unwinding.
//! - A PANIC from anywhere else in the process (the panic count moves without the probe asking)
//!   and the window taking control (the probe holds the control lease, so a takeover ends it and
//!   panics): stop at the next wait, then as Ctrl-C.
//! - The workstation app starting on the MCP port (checked every 2 s): it now owns the synth;
//!   stop, then as Ctrl-C.
//! - The synth unplugged: the batch stops; on reconnect within 10 minutes R1 goes back and is
//!   read back, the base is loaded and the batch runs again; after 10 minutes the run ends as
//!   on an error (the restore cannot reach the synth, so the manifest keeps `in_progress`).
//! - The recorder losing audio (an overrun in the batch): the batch runs again, once.
//! - The process killed or the power lost: the manifest still says `in_progress` and `r1.syx`
//!   holds R1, so the next start reads the edit buffer and saves it as `r0-<ms>.syx`; when it is
//!   an image this probe leaves behind it sends R1 back, reads it back, and resumes in the same
//!   folder, skipping the items already written; when it is not (someone used the synth since),
//!   it sends nothing and refuses, naming both files.
//! - The level guard (a step over -1 dBFS or 10 dB over the reference): PANIC, then the item's
//!   put-back, and the item is abandoned; the chord is struck again for the next baseline after
//!   300 ms. Inside a limit the limit ends and writes `loud_stopped`; the run goes on.
//! - The time limit: no batch starts that would run past it; the run ends as at its end.
//! - The end of the run: R1 back, read back equal or `restore_failed` in the summary.
//! - A trajectory, a MIDI file or an edit to a field the probe owns: none can start in this
//!   process (no MCP server, no window), and the app is refused while it runs.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, anyhow, bail};
use ps3300_audio::analysis::hz_to_midi;
use ps3300_audio::{Recorder, wav};
use ps3300_core::cc;
use ps3300_core::hardware::CcTarget;
use ps3300_core::semantic::{PanelParams, SemanticPatch};
use ps3300_midi::control::Claimant;
use ps3300_midi::{Engine, ProgramImage, WireLayout, messages, sysex};
use serde_json::{Value, json};

use super::analysis;
use super::archaeology_plan::{
    self as plan, Item, LOAD_SETTLE, Metrics, Notes, PANEL_PREFIX, RELEASE_AT_S, SHAPE_HARMONICS, STEADY_S, STEP, STRIKE_AT_S, Section,
    Send, Step, Verdict,
};

/// Most a batch is planned to record, under the recorder's 300 s.
const BATCH_BUDGET: Duration = Duration::from_secs(270);
/// How long the chord holds before a batch's first step.
const CHORD_SETTLE: Duration = Duration::from_millis(500);
/// The attack-gate limit: how long each set or clear of the bit holds, how long the chord is held
/// struck with it set, and the window of the level track (0.1 s resolves 40 Hz, a Hann main lobe).
const GATE_HOLD: Duration = Duration::from_secs(2);
const GATE_STRUCK_HOLD: Duration = Duration::from_secs(4);
const GATE_FRAME_S: f32 = 0.1;
/// How long the hold-echo item holds each strike: long enough for a slow pad attack to open.
const HOLD_ECHO_STRIKE: Duration = Duration::from_millis(1600);
/// A panel this far under its open level counts as held.
const HOLD_ECHO_HELD_DB: f32 = 20.0;
/// How long a read-back waits for the 41h.
const READ_BACK_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the channel scan waits on each channel. Read-backs take about 300 ms by the plan's
/// estimate (not measured), so this leaves room.
const SCAN_TIMEOUT: Duration = Duration::from_millis(800);
/// Level guard: how often it reads, and what stops an item.
const GUARD_EVERY: Duration = Duration::from_millis(50);
const GUARD_PEAK_DBFS: f32 = -1.0;
const GUARD_RISE_DB: f32 = 10.0;
/// Quiet time after a guard trip before the chord is struck again: the guard's window and the
/// base sound's release (about 150 ms to -40 dB, reference/measured-response.md) pass.
const AFTER_TRIP: Duration = Duration::from_millis(300);
/// Baselines the preflight measures, so a batch with too few of its own (the confirm pass, the
/// RPN items) has noise from at least eight differences to be scored against.
const PREFLIGHT_BASELINES: usize = 9;
/// Drift check: a change this large re-anchors the reference, and a panel this far down (or
/// silent) ends the run.
const DRIFT_CENTS: f32 = 5.0;
const DRIFT_DB: f32 = 1.0;
const PANEL_DOWN_DB: f32 = 6.0;
/// How long an unplugged synth is waited for.
const UNPLUG_WAIT: Duration = Duration::from_secs(600);
/// Analysis rate: recordings at a higher multiple are averaged down to this first.
const ANALYSIS_RATE: u32 = 48_000;
/// The time limit when `--max-minutes` is not given.
pub const DEFAULT_LIMIT: Duration = Duration::from_secs(150 * 60);
/// The lease the probe holds, so the window taking control is seen.
const PROBE_CLAIMANT_ID: u64 = 0xA2C4_E010;

/// One batch's recording.
pub struct Recorded {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// The moment of the first sample, on the clock `ProbeIo::now` reads.
    pub started: Instant,
    /// Audio was lost (a dropped callback, a stream error or a reader overrun).
    pub lost_audio: bool,
}

/// Everything the probe does to the synth and the audio input. The real one drives the engine
/// and the recorder; the tests' one drives the engine against a `FakeSynth` on a simulated
/// clock and renders the audio.
pub trait ProbeIo {
    fn layout(&self) -> WireLayout;
    fn now(&self) -> Instant;
    /// Let up to `d` pass.
    fn tick(&mut self, d: Duration);
    /// Send a 41h edit-buffer dump; the moment it left.
    fn send_dump(&mut self, msg: Vec<u8>) -> Result<Instant, String>;
    /// Send channel messages through the probe path; the moment they left.
    fn send_messages(&mut self, msgs: &[Vec<u8>]) -> Result<Instant, String>;
    /// Ask for the edit buffer and wait for it; `None` when nothing came in time.
    fn read_edit_buffer(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, String>;
    /// As [`ProbeIo::read_edit_buffer`] with the request (11h) sent on `channel` in place of the
    /// Global channel: for finding where a synth that stopped answering now listens.
    fn read_edit_buffer_on(&mut self, channel: u8, timeout: Duration) -> Result<Option<Vec<u8>>, String>;
    /// All notes off and all sound off, as the engine's PANIC.
    fn panic(&mut self);
    /// Why the run must stop now, if it must.
    fn interrupt(&mut self) -> Option<String>;
    fn connected(&mut self) -> bool;
    /// Start recording and confirm samples arrive.
    fn start_recording(&mut self) -> Result<(), String>;
    /// Peak and RMS over the last `last` of the recording, dBFS.
    fn live_level(&mut self, last: Duration) -> Option<(f32, f32)>;
    fn stop_recording(&mut self) -> Result<Recorded, String>;
}

/// The stops every `ProbeIo` shares: Ctrl-C, a PANIC the probe did not send, the window taking
/// control and the app appearing on its port.
pub struct Watch {
    engine: Arc<Engine>,
    abort: Arc<AtomicBool>,
    app_port: Option<u16>,
    expected_panics: u64,
    last_app_check: Option<Instant>,
    lease_held: bool,
}

impl Watch {
    /// Take the control lease for the probe and note the panic count.
    pub fn new(engine: Arc<Engine>, abort: Arc<AtomicBool>, app_port: Option<u16>, limit: Duration) -> Self {
        let who = Claimant { id: PROBE_CLAIMANT_ID, label: "the archaeology probe".into() };
        let lease_held = engine.claim_control(&who, true, limit + Duration::from_secs(3600)).is_ok();
        if !lease_held {
            tracing::warn!("archaeology: could not take the control lease; a window takeover will be seen only by its PANIC");
        }
        let expected_panics = engine.panic_count();
        Watch { engine, abort, app_port, expected_panics, last_app_check: None, lease_held }
    }

    pub fn panic(&mut self) {
        self.expected_panics = self.engine.panic_count() + 1;
        self.engine.stop_and_panic();
    }

    /// Why the run must stop, if it must. `now` is the probe's clock, which paces the app check.
    pub fn interrupt(&mut self, now: Instant) -> Option<String> {
        if self.abort.load(Ordering::SeqCst) {
            return Some("stopped by Ctrl-C".into());
        }
        if let Some(t) = self.engine.control_status().last_window_takeover {
            return Some(format!("the workstation window took control ({}) from {}", t.what, t.from));
        }
        if self.lease_held && self.engine.control_status().lease.is_none_or(|l| l.holder_id != PROBE_CLAIMANT_ID) {
            return Some("the probe lost the control lease".into());
        }
        let n = self.engine.panic_count();
        if n != self.expected_panics {
            return Some(format!("a PANIC from outside the probe (panic count {} against {})", n, self.expected_panics));
        }
        if let Some(port) = self.app_port
            && self.last_app_check.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(2))
        {
            self.last_app_check = Some(now);
            if super::app_is_listening(port) {
                return Some(format!("something now answers on 127.0.0.1:{port}: the workstation app owns the synth"));
            }
        }
        None
    }
}

/// The hardware side: the engine and the audio input.
pub struct EngineIo {
    pub engine: Arc<Engine>,
    pub watch: Watch,
    pub audio_input: Option<String>,
    pub audio_channel: u16,
    recorder: Option<(Recorder, u64)>,
}

impl EngineIo {
    pub fn new(engine: Arc<Engine>, abort: Arc<AtomicBool>, app_port: u16, audio_input: Option<String>, audio_channel: u16, limit: Duration) -> Self {
        let watch = Watch::new(engine.clone(), abort, Some(app_port), limit);
        EngineIo { engine, watch, audio_input, audio_channel, recorder: None }
    }
}

fn wait_sent(rx: std::sync::mpsc::Receiver<ps3300_midi::SentAt>) -> Result<Instant, String> {
    rx.recv_timeout(Duration::from_secs(1)).map_err(|_| "the MIDI worker did not answer".to_string())?
}

impl ProbeIo for EngineIo {
    fn layout(&self) -> WireLayout {
        self.engine.status().layout
    }
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn tick(&mut self, d: Duration) {
        std::thread::sleep(d.min(Duration::from_millis(5)));
    }
    fn send_dump(&mut self, msg: Vec<u8>) -> Result<Instant, String> {
        wait_sent(self.engine.send_edit_buffer_dump(msg)?)
    }
    fn send_messages(&mut self, msgs: &[Vec<u8>]) -> Result<Instant, String> {
        wait_sent(self.engine.send_probe_messages(msgs)?)
    }
    fn read_edit_buffer(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
        let channel = self.layout().global_channel;
        let asked = Instant::now();
        self.engine.try_request_current_dump()?;
        wait_edit_buffer(&self.engine, channel, asked, timeout)
    }
    fn read_edit_buffer_on(&mut self, channel: u8, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
        let asked = Instant::now();
        self.engine.request_current_dump_on(channel)?;
        wait_edit_buffer(&self.engine, channel, asked, timeout)
    }
    fn panic(&mut self) {
        self.watch.panic();
    }
    fn interrupt(&mut self) -> Option<String> {
        self.watch.interrupt(Instant::now())
    }
    fn connected(&mut self) -> bool {
        self.engine.status().connection.is_connected()
    }
    fn start_recording(&mut self) -> Result<(), String> {
        let rec = Recorder::start(self.audio_input.as_deref(), self.audio_channel)?;
        let before = rec.samples_recorded();
        std::thread::sleep(Duration::from_millis(200));
        if rec.samples_recorded() <= before {
            return Err(format!("the recorder on {} is not writing", rec.device));
        }
        let lost = rec.input().stats().overruns;
        self.recorder = Some((rec, lost));
        Ok(())
    }
    fn live_level(&mut self, last: Duration) -> Option<(f32, f32)> {
        let (rec, _) = self.recorder.as_ref()?;
        let now = rec.seconds_at(Instant::now());
        let x = rec.span(now - last.as_secs_f32(), now);
        if x.is_empty() {
            return None;
        }
        Some((analysis::peak_dbfs(&x), analysis::rms_db(&x, 1, 0.0, x.len() as f32)?))
    }
    fn stop_recording(&mut self) -> Result<Recorded, String> {
        let (rec, lost_before) = self.recorder.take().ok_or("no recording")?;
        let started = rec.started();
        let lost_audio = rec.input().stats().overruns > lost_before;
        let r = rec.stop()?;
        Ok(Recorded { samples: r.samples, sample_rate: r.sample_rate, started, lost_audio })
    }
}

/// The engine records 41h replies from every channel. A delayed reply from an earlier scan
/// can arrive during the next read window. Check the Korg 3g header before using it for R1.
fn reply_on_since(engine: &Engine, channel: u8, asked: Instant) -> Option<Vec<u8>> {
    let reply = engine.last_edit_buffer_dump()?;
    (reply.received_at >= asked && reply.raw.get(2) == Some(&(0x30 | (channel & 15)))).then_some(reply.raw)
}

fn wait_edit_buffer(engine: &Engine, channel: u8, asked: Instant, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
    while asked.elapsed() < timeout {
        if let Some(raw) = reply_on_since(engine, channel, asked) {
            return Ok(Some(raw));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(None)
}

/// The synth left the port mid-batch.
#[derive(Debug)]
struct Unplugged;

impl std::fmt::Display for Unplugged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the synth's MIDI port went away")
    }
}

impl std::error::Error for Unplugged {}

/// Options for one run.
pub struct ProbeConfig {
    pub sections: Vec<Section>,
    pub limit: Duration,
    /// The folder run folders go in (`--out`).
    pub out_root: PathBuf,
    /// Run only the items whose id passes (tests).
    pub only: Option<ItemFilter>,
}

pub type ItemFilter = Box<dyn Fn(&str) -> bool>;

/// Per rate: the rate, the same-dump sends and the alternating sends as (wanted, sent), the
/// read-back, and whether it stopped the climb.
type DumpRows = Vec<(u32, Vec<(Instant, Instant)>, Vec<(Instant, Instant)>, Value, bool)>;
/// The solo map as (panel, key, sent) and the held groups as (name, sent).
type KeyRows = (Vec<(usize, u8, Instant)>, Vec<(String, Instant)>);
/// Per rate: the rate, the sends as (when, how many), and the read-back.
type FloodRows = Vec<(u32, Vec<(Instant, usize)>, Value)>;

/// What a run produced.
#[derive(Debug)]
pub struct ProbeOutcome {
    pub dir: PathBuf,
    pub summary: Value,
    pub line: String,
}

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn write_json(path: &Path, v: &Value) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    std::fs::write(path, serde_json::to_vec_pretty(v)?).with_context(|| format!("write {}", path.display()))
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The newest run folder under `root` whose manifest still says `in_progress`.
pub fn find_interrupted(root: &Path) -> Option<PathBuf> {
    let mut found: Vec<(u64, PathBuf)> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("archaeology-")))
        .filter_map(|p| {
            let m = read_json(&p.join("manifest.json"))?;
            (m["in_progress"] == true && p.join("r1.syx").is_file()).then(|| (m["started_ms"].as_u64().unwrap_or(0), p))
        })
        .collect();
    found.sort();
    found.pop().map(|(_, p)| p)
}

/// One step as run: when, what it held, what it read back.
#[derive(Debug, Clone)]
struct StepLog {
    /// (item index in the batch, step index); `None` for a baseline.
    item: Option<(usize, usize)>,
    label: String,
    t0: Instant,
    /// When the release and the strike inside the step left, as the MIDI worker reported.
    released: Option<Instant>,
    struck: Option<Instant>,
    hz: [Option<f32>; 3],
    /// The keys held on LEFT when the step holds other keys than the chord, for the
    /// out-of-range reading.
    left_keys: Vec<u8>,
    loud: bool,
    read_back: Option<Value>,
}

impl StepLog {
    fn times(&self, secs: impl Fn(Instant) -> f32) -> StepTimes {
        let mut t = StepTimes::planned(secs(self.t0));
        if let (Some(r), Some(s)) = (self.released, self.struck) {
            t.released = secs(r);
            t.struck = secs(s);
        }
        t
    }
}

/// One batch's take and its log.
struct BatchTake {
    rec: Recorded,
    log: Vec<StepLog>,
    /// Per item: what its put-back read back, if it checks the image.
    put_back: Vec<Option<Value>>,
}

/// An item's scored result, kept for the summary and the confirm pass.
#[derive(Debug, Clone)]
struct ItemResult {
    id: String,
    section: Section,
    effect: f32,
    top_metric: Option<String>,
    top_step: Option<String>,
    verdicts: Vec<Verdict>,
    unsteady: Option<String>,
    click: bool,
    loud: bool,
    confirmed: Option<bool>,
    path: PathBuf,
}

/// A run in progress. Holds R1 and puts it back on drop unless [`Session::finish`] already did.
pub struct Session<'a> {
    io: &'a mut dyn ProbeIo,
    r1: Vec<u8>,
    restored: bool,
    layout: WireLayout,
    dir: PathBuf,
    base: ProgramImage,
    base_panels: [PanelParams; 3],
    chord: [u8; 3],
    /// Each panel's measured offset from the pitch the base image should sound, cents: read in
    /// the preflight ([`measured_tuning`]) and moved with the drift check, so every pitch search
    /// is centred where the panel really sounds.
    tuning_c: [f32; 3],
    held: Notes,
    reference: Option<Metrics>,
    deadline: Instant,
    stopped: Option<String>,
    results: Vec<ItemResult>,
    batches: usize,
    drift: Vec<Value>,
    limits: Vec<Value>,
    skipped_for_time: usize,
    only: Option<&'a dyn Fn(&str) -> bool>,
    /// The put-back of the item under way, sent by every stop before the channel reset: a stop
    /// mid-item skips the item's own.
    pending_put_back: Option<Send>,
    /// The bend range the RPN items put back, once they have started: the stop reset sends it.
    rpn_put_back: Option<u8>,
    /// The byte step after which the synth stopped answering or changed another byte.
    culprit: Option<Value>,
    /// Per section, the noise of its largest batch and how many baselines it had: a batch with
    /// too few baselines of its own (the confirm pass, the RPN items) is scored against it.
    sigma_pool: std::collections::BTreeMap<Section, (usize, Metrics)>,
    /// The noise of the preflight's baselines: the pool of last resort.
    preflight_sigma: Option<Metrics>,
}

/// Fewest baselines (so at least eight differences) a batch needs to be scored on its own noise.
const OWN_SIGMA_BASELINES: usize = 9;

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.restored {
            return;
        }
        tracing::warn!("archaeology: leaving without a restore (a panic); sending PANIC, the channel reset and R1");
        self.io.panic();
        let reset = self.stop_messages();
        if let Err(e) = self.io.send_messages(&reset) {
            tracing::warn!("archaeology: the channel reset could not be sent from the drop guard: {e}");
        }
        if let Err(e) = self.io.send_dump(self.r1.clone()) {
            tracing::warn!("archaeology: R1 could not be sent from the drop guard: {e}");
        }
    }
}

/// Run the probe. Returns once R1 is back and the summary is written, or with the error that
/// stopped it before anything was changed.
pub fn run_probe(io: &mut dyn ProbeIo, cfg: &ProbeConfig) -> anyhow::Result<ProbeOutcome> {
    let layout = io.layout();
    if !layout.multi_channel {
        tracing::warn!("archaeology refused: the synth is in single-channel mode; the probe needs multi-channel (Global mode PROG 11)");
        bail!("the archaeology probe needs multi-channel MIDI mode (Global mode PROG 11); the synth is in single-channel mode");
    }
    std::fs::create_dir_all(&cfg.out_root).with_context(|| format!("create {}", cfg.out_root.display()))?;
    let started = io.now();
    let (dir, r1, resumed) = match find_interrupted(&cfg.out_root) {
        Some(dir) => {
            let r1 = std::fs::read(dir.join("r1.syx")).context("reading the interrupted run's r1.syx")?;
            sysex::edit_buffer_image(&r1).map_err(|e| anyhow!("the interrupted run's r1.syx is not an edit buffer: {e}"))?;
            let r1_image = sysex::dump_image(&r1).map(|(_, i)| i).context("the interrupted run's r1.syx does not decode")?;
            // What the synth holds now is saved before anything is sent: if it is not an image
            // this probe leaves behind, someone has used the synth since and R1 would overwrite it.
            let now = io.read_edit_buffer(READ_BACK_TIMEOUT).map_err(|e| anyhow!(e))?.context("no edit buffer (41h) answered the request before the resume")?;
            let r0 = dir.join(format!("r0-{}.syx", wall_ms()));
            std::fs::write(&r0, &now).with_context(|| format!("write {}", r0.display()))?;
            let held = sysex::dump_image(&now).map(|(_, i)| i).context("the edit buffer read before the resume does not decode")?;
            if !plan::left_by_this_probe(&r1_image, &held) {
                tracing::warn!(dir = %dir.display(), r0 = %r0.display(), "archaeology refused: the synth holds an edit buffer this probe did not leave; not resuming");
                bail!(
                    "an earlier run in {} did not finish, but the synth now holds an edit buffer that run did not leave (saved as {}). \
                     Sending its {} would overwrite it, so nothing was sent. Load {} yourself to finish that run's restore, or move the folder aside to start a fresh run.",
                    dir.display(),
                    r0.display(),
                    dir.join("r1.syx").display(),
                    dir.join("r1.syx").display()
                );
            }
            tracing::warn!(dir = %dir.display(), "archaeology: an earlier run did not finish; sending its R1 back first");
            io.panic();
            io.send_dump(r1.clone()).map_err(|e| anyhow!("sending the interrupted run's R1 back: {e}"))?;
            settle(io, LOAD_SETTLE);
            let back = io.read_edit_buffer(READ_BACK_TIMEOUT).map_err(|e| anyhow!(e))?.context("no read-back after sending the earlier R1")?;
            if back != r1 {
                bail!("the edit buffer read back after sending the earlier run's R1 differs from it; stopping before any change");
            }
            (dir, r1, true)
        }
        None => {
            let r1 = io.read_edit_buffer(READ_BACK_TIMEOUT).map_err(|e| anyhow!(e))?.context("no edit buffer (41h) answered the request (R1)")?;
            sysex::edit_buffer_image(&r1).map_err(|e| anyhow!("R1 is not an edit buffer: {e}"))?;
            let dir = cfg.out_root.join(format!("archaeology-{}", wall_ms()));
            std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
            std::fs::write(dir.join("r1.syx"), &r1).context("write r1.syx")?;
            write_json(&dir.join("manifest.json"), &json!({
                "probe": "archaeology", "started_ms": wall_ms(), "in_progress": true, "r1_hex": hex(&r1), "layout": layout,
                "sections": cfg.sections, "limit_minutes": cfg.limit.as_secs_f32() / 60.0,
            }))?;
            (dir, r1, false)
        }
    };
    let r1_image = sysex::dump_image(&r1).map(|(_, i)| i).context("R1 does not decode")?;
    let base = plan::base_image(&r1_image);
    let base_panels = SemanticPatch::from_hardware(&base.patch()).panels;
    let chord = plan::chord_keys().context("no chord satisfies the harmonic rule")?;
    let mut s = Session {
        io,
        r1: r1.clone(),
        restored: false,
        layout,
        dir: dir.clone(),
        base,
        base_panels,
        chord,
        tuning_c: [0.0; 3],
        held: Notes::Chord,
        reference: None,
        deadline: started + cfg.limit,
        stopped: None,
        results: Vec::new(),
        batches: 0,
        drift: Vec::new(),
        limits: Vec::new(),
        skipped_for_time: 0,
        only: cfg.only.as_deref(),
        pending_put_back: None,
        rpn_put_back: None,
        culprit: None,
        sigma_pool: Default::default(),
        preflight_sigma: None,
    };
    let body = s.body(cfg, resumed);
    let restore = s.finish();
    let elapsed_min = s.io.now().saturating_duration_since(started).as_secs_f32() / 60.0;
    let restored = restore["read_back_equals_r1"] == true;
    let aborted = match &body {
        Err(e) => Some(format!("{e:#}")),
        Ok(()) => s.stopped.clone(),
    };
    if let Some(why) = &aborted {
        tracing::warn!("archaeology stopped: {why}");
    }
    let summary = s.summary(&restore, aborted.as_deref(), elapsed_min);
    write_json(&dir.join("summary.json"), &summary)?;
    let mut manifest = read_json(&dir.join("manifest.json")).unwrap_or_else(|| json!({}));
    manifest["in_progress"] = json!(!restored);
    manifest["finished_ms"] = json!(wall_ms());
    manifest["resumed"] = json!(resumed);
    if let Some(c) = &s.culprit {
        manifest["culprit"] = c.clone();
    }
    write_json(&dir.join("manifest.json"), &manifest)?;
    let confirmed = s.results.iter().filter(|r| r.confirmed == Some(true)).count();
    let changes = s.results.iter().filter(|r| r.effect >= 1.0).count();
    let line = format!(
        "archaeology: {} items, {changes} with an effect, {confirmed} confirmed; {}; restore {}; {:.1} min [{}]",
        s.results.len(),
        aborted.as_deref().unwrap_or("ran to the end"),
        if restored { "read back equal" } else { "FAILED" },
        elapsed_min,
        dir.join("summary.json").display()
    );
    Ok(ProbeOutcome { dir, summary, line })
}

/// Let `d` pass without checking for stops: for the restore, which must run whatever stopped
/// the run.
fn settle(io: &mut dyn ProbeIo, d: Duration) {
    let until = io.now() + d;
    while io.now() < until {
        let left = until.saturating_duration_since(io.now());
        io.tick(left);
    }
}

fn midi_to_hz(m: f32) -> f32 {
    440.0 * 2f32.powf((m - 69.0) / 12.0)
}

/// Average blocks of `x` down to [`ANALYSIS_RATE`] when its rate is a whole multiple above it.
fn decimate(x: Vec<f32>, sr: u32) -> (Vec<f32>, u32) {
    let k = (sr / ANALYSIS_RATE) as usize;
    if k < 2 || !sr.is_multiple_of(ANALYSIS_RATE) {
        return (x, sr);
    }
    (x.chunks(k).map(|c| c.iter().sum::<f32>() / c.len() as f32).collect(), ANALYSIS_RATE)
}

/// The moments, seconds into the take, a step's change, release and strike left: the release and
/// strike as the MIDI worker reported them, so attack and release are timed from the real send
/// and not the planned one (up to one wait tick plus one worker tick later).
#[derive(Debug, Clone, Copy)]
struct StepTimes {
    sent: f32,
    released: f32,
    struck: f32,
}

impl StepTimes {
    /// The planned moments, for a step whose release or strike was not sent.
    fn planned(sent: f32) -> Self {
        StepTimes { sent, released: sent + RELEASE_AT_S, struck: sent + STRIKE_AT_S }
    }
}

/// Per metric, the largest of `own` and every pool's noise.
fn widen_sigma(own: Metrics, pools: &[&Metrics]) -> Metrics {
    let mut out = own;
    for p in pools {
        for (k, v) in p.iter() {
            let e = out.entry(k.clone()).or_insert(0.0);
            *e = e.max(*v);
        }
    }
    out
}

/// What is wrong with a read-back, if anything: no answer, an answer that does not decode, or a
/// byte other than `probed` that differs from what was sent. A difference at the probed byte
/// itself is a finding (the synth rewrote it) and is kept in the item's JSON.
/// Whether a read-back kept the 10-bit field of `cc` (`None` when the synth did not answer or the
/// field is not a 10-bit one), and every other offset that differs.
fn flood_kept(rb: &Value, target: CcTarget, cc: u8) -> (Option<bool>, Vec<u64>) {
    let Some((at, _)) = sysex::ten_bit_field(target, cc) else { return (None, Vec::new()) };
    if rb["answered"] != true || (rb["equals_sent"] != true && rb["diffs"].as_array().is_none_or(|d| d.is_empty())) {
        return (None, Vec::new());
    }
    let field = [at as u64, at as u64 + 1];
    let offsets: Vec<u64> = rb["diffs"].as_array().map(|d| d.iter().filter_map(|x| x["offset"].as_u64()).collect()).unwrap_or_default();
    let kept = !offsets.iter().any(|o| field.contains(o));
    (Some(kept), offsets.into_iter().filter(|o| !field.contains(o)).collect())
}

/// One panel's level at `hz` over [from, to): 0.1 s windows every 0.05 s, as (window end, dB).
fn level_track(x: &[f32], sr: u32, hz: f32, from: f32, to: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let mut t = from.max(0.0);
    while t + GATE_FRAME_S <= to {
        if let Some(db) = analysis::harmonic_levels_db(x, sr, t, t + GATE_FRAME_S, hz, 1)[0] {
            out.push((t + GATE_FRAME_S, db));
        }
        t += GATE_FRAME_S / 2.0;
    }
    out
}

/// A dump sent at `at` s, read on the panel at `hz`: the level over the 0.45 s before it and over
/// 0.6 to 1.5 s after, and how long until a window's end first reads past the midpoint of the two.
fn gate_edge(x: &[f32], sr: u32, hz: f32, at: f32) -> (Option<f32>, Option<f32>, Option<f32>) {
    let lvl = |a: f32, b: f32| analysis::harmonic_levels_db(x, sr, a, b, hz, 1)[0];
    let (before, after) = (lvl(at - 0.5, at - 0.05), lvl(at + 0.6, at + 1.5));
    let change_ms = before.zip(after).and_then(|(b, a)| {
        let mid = (a + b) / 2.0;
        level_track(x, sr, hz, at - GATE_FRAME_S / 2.0, at + 0.6).into_iter().find(|&(t, db)| t > at && if a < b { db < mid } else { db > mid }).map(|(t, _)| (t - at) * 1000.0)
    });
    (before, after, change_ms)
}

/// Window of the entry-timing track: 40 ms at the analysis rate resolves 50 Hz either side, inside
/// the 110 Hz between LEFT and CENTER on the probe chord. Labelled at its centre, where a step in
/// level reads 6 dB under its final value.
const ENTRY_FRAME_S: f32 = 0.04;
const ENTRY_HOP_S: f32 = 0.005;

/// How a panel comes in after `t0` s, against its level `open_db`: when a window centre first
/// reads within 6 dB of it (the moment a step would cross), and the time from within 20 dB to
/// within 1 dB (the rise), both ms.
fn entry_times(x: &[f32], sr: u32, hz: f32, t0: f32, open_db: f32) -> (Option<f32>, Option<f32>) {
    let mut first = [None; 3];
    // The analysis reads no span under 1024 samples: at 48 kHz that is 21 ms, at 16 kHz 64 ms.
    let frame = ENTRY_FRAME_S.max(1030.0 / sr as f32);
    let mut t = t0 - 0.1;
    while t < t0 + 0.6 {
        if let Some(db) = analysis::harmonic_levels_db(x, sr, t - frame / 2.0, t + frame / 2.0, hz, 1)[0] {
            for (slot, under) in first.iter_mut().zip([20.0, 6.0, 1.0]) {
                if slot.is_none() && db >= open_db - under {
                    *slot = Some(t);
                }
            }
        }
        t += ENTRY_HOP_S;
    }
    (first[1].map(|t| (t - t0) * 1000.0), first[0].zip(first[2]).map(|(a, b)| (b - a) * 1000.0))
}

/// What the attack-gate readings say. "gate": every set dropped the panel 30 dB or more and every
/// clear brought it back within 3 dB of where it was, and struck with the bit set it stayed 30 dB
/// or more under that for the whole hold. "silent at strike": sets and clears under the held
/// chord moved it under 3 dB, and struck with the bit set it stayed 30 dB or more under. "slow
/// attack": struck with the bit set it rose 20 dB or more during the hold. Otherwise "unclear".
fn gate_verdict(sets: &[(f32, f32)], clears: &[(f32, f32)], open_db: f32, hold_first_db: f32, hold_last_db: f32) -> &'static str {
    let gated = !sets.is_empty() && sets.iter().all(|(b, a)| b - a >= 30.0);
    let back = !clears.is_empty() && clears.iter().all(|(_, a)| (a - open_db).abs() <= 3.0);
    let held = !sets.is_empty() && sets.iter().chain(clears).all(|(b, a)| (b - a).abs() < 3.0);
    let silent = open_db - hold_last_db >= 30.0;
    if hold_last_db - hold_first_db >= 20.0 {
        "slow attack"
    } else if gated && back && silent {
        "gate"
    } else if held && silent {
        "silent at strike"
    } else {
        "unclear"
    }
}

fn read_back_problem(rb: &Value, probed: Option<usize>) -> Option<String> {
    if rb["answered"] != true {
        return Some("stopped answering the edit-buffer request".into());
    }
    let diffs: Vec<u64> = rb["diffs"].as_array().map(|d| d.iter().filter_map(|x| x["offset"].as_u64()).collect()).unwrap_or_default();
    let others: Vec<u64> = diffs.iter().copied().filter(|&o| Some(o as usize) != probed).collect();
    if !others.is_empty() {
        return Some(format!("changed bytes it was not sent, at offsets {others:?}"));
    }
    (rb["equals_sent"] != true && diffs.is_empty()).then(|| "answered with an edit buffer that does not decode".into())
}

/// Range and step of the shared tuning scan, cents.
const TUNING_SCAN_CENTS: (f32, f32) = (100.0, 5.0);

/// How far each panel sounds from `hz`, cents, read over one steady span. All three panels
/// move together with the synth's warm-up and master tuning (about 30 cents flat on
/// 2026-12-12), so the shared offset comes first: of the offsets within
/// [`TUNING_SCAN_CENTS`], the one where the three fundamentals read loudest together. Each
/// panel is then read within [`analysis::CHORD_SEARCH_CENTS`] of its own pitch moved by that
/// offset. `None` when a panel is not found, or when two panels read within
/// [`plan::CHORD_MIN_GAP_HZ`] of each other (one peak taken for two).
fn measured_tuning(x: &[f32], sr: u32, a: f32, b: f32, hz: &[f32; 3]) -> Option<[f32; 3]> {
    let common = tuning_offset(x, sr, a, b, hz)?;
    let mut out = [0.0f32; 3];
    let mut found = [0.0f32; 3];
    for p in 0..3 {
        let centre = hz[p] * 2f32.powf(common / 1200.0);
        let midi = analysis::chord_pitch(x, sr, a, b, centre, analysis::CHORD_SEARCH_CENTS)?;
        out[p] = (midi - hz_to_midi(hz[p])) * 100.0;
        found[p] = midi_to_hz(midi);
    }
    let apart = (0..3).all(|p| ((p + 1)..3).all(|q| (found[p] - found[q]).abs() >= plan::CHORD_MIN_GAP_HZ));
    apart.then_some(out)
}

/// The shared offset of [`measured_tuning`], cents: of the offsets within [`TUNING_SCAN_CENTS`],
/// the one whose three moved fundamentals sum loudest, the last of equals winning (`max_by`).
///
/// All 41 offsets times 3 panels are read from one spectrum of the span
/// ([`analysis::harmonic_levels_db_many`]). Before, the scan computed that same spectrum 240
/// times a call: each of the 40 comparisons scored both sides, three panels each. The scores sum
/// in the same order and ties break the same way, so the offset is the one the 240-FFT scan chose.
fn tuning_offset(x: &[f32], sr: u32, a: f32, b: f32, hz: &[f32; 3]) -> Option<f32> {
    let (span, step) = TUNING_SCAN_CENTS;
    let n = (span / step) as i32;
    let offsets: Vec<f32> = (-n..=n).map(|i| i as f32 * step).collect();
    let f0s: Vec<f32> = offsets.iter().flat_map(|o| hz.iter().map(move |f| f * 2f32.powf(o / 1200.0))).collect();
    let levels = analysis::harmonic_levels_db_many(x, sr, a, b, &f0s, 1);
    let scores = levels.chunks(3).map(|panels| panels.iter().map(|l| l[0].unwrap_or(-200.0)).sum::<f32>());
    offsets.iter().copied().zip(scores).max_by(|p, q| p.1.total_cmp(&q.1)).map(|(o, _)| o)
}

/// The readings of one step, and whether a click sits at its send.
fn measure(x: &[f32], sr: u32, times: StepTimes, hz: &[Option<f32>; 3]) -> (Metrics, bool) {
    let s = times.sent;
    let (a, b) = (s + STEADY_S.0, s + STEADY_S.1);
    let mut m = Metrics::new();
    // A quarter of the steady span resolves two peaks only a full Hann main lobe apart
    // (4 / quarter s, 32 Hz). Closer panels make each quarter's pitch a neighbour's skirt, as
    // CENTER's 38 cent "wobble" was on 2026-12-12, so the wobble is not read at all then.
    let quarter = (b - a) / 4.0;
    let sounding: Vec<f32> = hz.iter().flatten().copied().collect();
    let closest = sounding.iter().enumerate().flat_map(|(i, x)| sounding[i + 1..].iter().map(move |y| (x - y).abs())).fold(f32::INFINITY, f32::min);
    let wobble_resolved = closest >= 4.0 / quarter;
    for (p, want) in hz.iter().enumerate() {
        let Some(want) = *want else { continue };
        let prefix = PANEL_PREFIX[p];
        let pitch = analysis::chord_pitch(x, sr, a, b, want, analysis::CHORD_SEARCH_CENTS);
        if let Some(mid) = pitch {
            m.insert(format!("{prefix}.pitch_c"), (mid - hz_to_midi(want)) * 100.0);
        }
        let f0 = pitch.map_or(want, midi_to_hz);
        let h = analysis::harmonic_levels_db(x, sr, a, b, f0, SHAPE_HARMONICS);
        let clear = plan::clear_harmonics(hz, p);
        // A harmonic the filter has taken away reads the analysis floor (LEFT's 7th and 8th read
        // -97 to -110 dB offline, a different number each step), so each is read no lower than
        // SHAPE_RANGE_DB under the panel's strongest: a real drop still shows, noise does not.
        let top = h.iter().enumerate().filter(|(k, _)| clear.contains(&(k + 1))).filter_map(|(_, l)| *l).fold(f32::NEG_INFINITY, f32::max);
        let mut power = 0.0f32;
        for (k, level) in h.iter().enumerate() {
            if !clear.contains(&(k + 1)) {
                continue;
            }
            if let Some(db) = level.map(|l| l.max(top - plan::SHAPE_RANGE_DB)) {
                m.insert(format!("{prefix}.h{}_db", k + 1), db);
                power += 10f32.powf(db / 10.0);
            }
        }
        if power > 0.0 {
            m.insert(format!("{prefix}.level_db"), 10.0 * power.log10());
        }
        if !wobble_resolved {
            continue;
        }
        let parts: Vec<f32> = (0..4)
            .filter_map(|i| analysis::chord_pitch(x, sr, a + quarter * i as f32, a + quarter * (i + 1) as f32, want, analysis::CHORD_SEARCH_CENTS))
            .map(|v| v * 100.0)
            .collect();
        if parts.len() == 4
            && let Some(st) = analysis::stats(&parts)
        {
            m.insert(format!("{prefix}.pitch_std_c"), st.sd);
        }
    }
    if let Some(c) = analysis::centroid_hz(x, sr, a, b) {
        m.insert("centroid_c".into(), 1200.0 * c.max(1.0).log2());
    }
    if let Some(l) = analysis::rms_db(x, sr, a, b) {
        m.insert("level_db".into(), l);
    }
    if let Some((l, c)) = analysis::track_std(x, sr, a, b) {
        m.insert("level_std_db".into(), l);
        m.insert("centroid_std_c".into(), c);
    }
    if let Some(t) = analysis::attack_t90_ms(x, sr, times.struck, s + STEP.as_secs_f32() - times.struck) {
        m.insert("attack_ms".into(), t);
    }
    if let Some(t) = analysis::release_t20_ms(x, sr, times.released, times.struck - times.released) {
        m.insert("release_ms".into(), t);
    }
    let click = analysis::clicks(x, sr, (s - 0.05).max(0.0), s + STEADY_S.0, &[s]).clicks_near_sends > 0;
    (m, click)
}

impl Session<'_> {
    fn note_channel(&self, panel: usize) -> u8 {
        cc::PANEL_CHANNELS[panel]
    }

    fn notes_messages(&self, notes: &Notes, on: bool) -> Vec<Vec<u8>> {
        let pairs: Vec<(u8, u8, u8)> = match notes {
            Notes::Chord => (0..3).map(|p| (self.note_channel(p), self.chord[p], plan::CHORD_VELOCITY)).collect(),
            Notes::Keys { keys, velocity } => keys.iter().map(|&(c, k)| (c, k, *velocity)).collect(),
        };
        pairs.into_iter().map(|(c, k, v)| if on { messages::note_on(c, k, v).to_vec() } else { messages::note_off(c, k).to_vec() }).collect()
    }

    /// Expected frequency per panel for what `notes` holds, from the base image's own SCALE,
    /// COARSE, FINE and TEMPERAMENT, moved by the panel's measured tuning.
    fn notes_hz(&self, notes: &Notes) -> ([Option<f32>; 3], Vec<u8>) {
        let tuned = |p: usize, key: u8| plan::sounding_hz(key, &self.base_panels[p]) * 2f32.powf(self.tuning_c[p] / 1200.0);
        match notes {
            Notes::Chord => (std::array::from_fn(|p| Some(tuned(p, self.chord[p]))), Vec::new()),
            Notes::Keys { keys, .. } => {
                let mut hz = [None; 3];
                let mut left = Vec::new();
                for &(c, k) in keys {
                    if let Some(p) = cc::PANEL_CHANNELS.iter().position(|&x| x == c)
                        && hz[p].is_none()
                    {
                        hz[p] = Some(tuned(p, k));
                    }
                    if c == cc::PANEL_CHANNELS[0] && !left.contains(&k) {
                        left.push(k);
                    }
                }
                (hz, left)
            }
        }
    }

    /// Send channel messages through the probe path; the moment they left (now, when there
    /// were none).
    fn send_raw_messages(&mut self, msgs: &[Vec<u8>]) -> anyhow::Result<Instant> {
        if msgs.is_empty() {
            return Ok(self.io.now());
        }
        let patch = self.base.patch();
        if let Some(why) = msgs.iter().find_map(|m| plan::message_refusal(&patch, &self.layout, m)) {
            tracing::warn!("archaeology refused a message: {why}");
            bail!("refused: {why}");
        }
        self.io.send_messages(msgs).map_err(|e| self.send_error(e))
    }

    /// What every stop sends after PANIC and before R1: the put-back of the item under way, then
    /// the fixed channel reset.
    fn stop_messages(&self) -> Vec<Vec<u8>> {
        let mut out = match &self.pending_put_back {
            Some(Send::Messages(m)) => m.clone(),
            _ => Vec::new(),
        };
        out.extend(plan::channel_reset(&self.layout, self.rpn_put_back));
        out
    }

    fn send_error(&mut self, e: String) -> anyhow::Error {
        if self.io.connected() { anyhow!(e) } else { anyhow::Error::new(Unplugged) }
    }

    fn send_image(&mut self, image: &ProgramImage) -> anyhow::Result<()> {
        if let Some(why) = plan::saver_refusal(image) {
            tracing::warn!("archaeology refused an image: {why}");
            bail!("the speaker saver refused an image: {why}");
        }
        let msg = sysex::current_dump_image(self.layout.global_channel, image);
        self.io.send_dump(msg).map(|_| ()).map_err(|e| self.send_error(e))
    }

    fn send(&mut self, send: &Send) -> anyhow::Result<()> {
        match send {
            Send::Nothing => Ok(()),
            Send::Image(img) => self.send_image(img),
            Send::Messages(m) => self.send_raw_messages(m).map(|_| ()),
        }
    }

    /// Held notes as no notes: after a PANIC, so the next "strike the chord if not held" strikes.
    fn nothing_held() -> Notes {
        Notes::Keys { keys: Vec::new(), velocity: 0 }
    }

    fn check_stop(&mut self) -> anyhow::Result<()> {
        if let Some(why) = self.io.interrupt() {
            bail!(why);
        }
        if !self.io.connected() {
            return Err(anyhow::Error::new(Unplugged));
        }
        Ok(())
    }

    /// Wait until `t`, stopping on any stop and watching the level. True when the level guard
    /// tripped: PANIC has then gone out first (every note off and sound off, whatever the item's
    /// put-back is, which for some items is nothing), then the item's put-back, and no note is
    /// held, so the caller abandons the item and the chord is struck again for the next baseline.
    fn watch_until(&mut self, t: Instant, put_back: &Send) -> anyhow::Result<bool> {
        let mut next_guard = self.io.now();
        loop {
            self.check_stop()?;
            let now = self.io.now();
            if now >= next_guard {
                next_guard = now + GUARD_EVERY;
                if let Some((peak, rms)) = self.io.live_level(GUARD_EVERY) {
                    let rise = self.reference.as_ref().and_then(|r| r.get("level_db")).is_some_and(|r| rms > r + GUARD_RISE_DB);
                    if peak > GUARD_PEAK_DBFS || rise {
                        tracing::warn!(peak, rms, "archaeology: loud; PANIC, putting the item back and going on");
                        self.io.panic();
                        self.held = Self::nothing_held();
                        self.send(put_back)?;
                        return Ok(true);
                    }
                }
            }
            if now >= t {
                return Ok(false);
            }
            self.io.tick(t.saturating_duration_since(now).min(Duration::from_millis(5)));
        }
    }

    fn strike(&mut self, notes: &Notes) -> anyhow::Result<Instant> {
        let m = self.notes_messages(notes, true);
        self.send_raw_messages(&m)
    }

    fn release(&mut self, notes: &Notes) -> anyhow::Result<Instant> {
        let m = self.notes_messages(notes, false);
        self.send_raw_messages(&m)
    }

    /// One 1.5 s step: send at t = 0, release at 0.75 s, strike at 1.0 s.
    fn run_step(&mut self, step: &Step, at: Option<(usize, usize)>, put_back: &Send) -> anyhow::Result<StepLog> {
        let t0 = self.io.now();
        self.send(&step.send)?;
        if step.notes != self.held {
            let old = self.held.clone();
            self.release(&old)?;
            self.held = step.notes.clone();
            self.strike(&step.notes)?;
        }
        let (hz, left_keys) = self.notes_hz(&step.notes);
        let mut log = StepLog { item: at, label: step.label.clone(), t0, released: None, struck: None, hz, left_keys, loud: false, read_back: None };
        let held = self.held.clone();
        for (until, then) in [(RELEASE_AT_S, false), (STRIKE_AT_S, true), (STEP.as_secs_f32(), true)] {
            if self.watch_until(t0 + Duration::from_secs_f32(until), put_back)? {
                log.loud = true;
                return Ok(log);
            }
            if until < STEP.as_secs_f32() {
                if then {
                    log.struck = Some(self.strike(&held)?);
                } else {
                    log.released = Some(self.release(&held)?);
                }
            }
        }
        Ok(log)
    }

    /// Read the edit buffer and compare it with `expected`: what came back, how long it took,
    /// and which bytes differ.
    fn read_back(&mut self, expected: &ProgramImage) -> anyhow::Result<Value> {
        let asked = self.io.now();
        let back = self.io.read_edit_buffer(READ_BACK_TIMEOUT).map_err(|e| self.send_error(e))?;
        let answer_ms = self.io.now().saturating_duration_since(asked).as_secs_f32() * 1000.0;
        let Some(raw) = back else {
            if !self.io.connected() {
                return Err(anyhow::Error::new(Unplugged));
            }
            return Ok(json!({ "answered": false, "answer_ms": answer_ms }));
        };
        let image = sysex::dump_image(&raw).map(|(_, i)| i);
        let diffs: Vec<Value> = image
            .as_ref()
            .map(|i| expected.diff(i).into_iter().map(|o| json!({ "offset": o, "sent": expected.as_bytes()[o], "read": i.as_bytes()[o] })).collect())
            .unwrap_or_default();
        Ok(json!({ "answered": true, "answer_ms": answer_ms, "equals_sent": image.as_ref() == Some(expected), "diffs": diffs }))
    }

    /// Send the base image, let it load and check the synth kept it byte for byte.
    fn load_base(&mut self) -> anyhow::Result<()> {
        let base = self.base.clone();
        self.send_image(&base)?;
        settle(self.io, LOAD_SETTLE);
        let rb = self.read_back(&base)?;
        if rb["equals_sent"] != true {
            bail!("the synth did not keep the base image: {rb}");
        }
        Ok(())
    }

    fn record_batch(&mut self, items: &[&Item]) -> anyhow::Result<BatchTake> {
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        let result = self.batch_steps(items);
        if result.is_err() {
            self.io.panic();
            self.held = Notes::Chord;
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e));
        let (log, put_back) = result?;
        Ok(BatchTake { rec: rec?, log, put_back })
    }

    fn batch_steps(&mut self, items: &[&Item]) -> anyhow::Result<(Vec<StepLog>, Vec<Option<Value>>)> {
        // In a batch whose steps send dumps, every baseline sends the base image at its start
        // too, so loading a dump is the same in the control as in the treatment, and the first
        // baseline follows a base dump and its read-back as every later one follows a put-back.
        let dump_control = items.iter().any(|i| i.steps.iter().any(|s| matches!(s.send, Send::Image(_))));
        let baseline = if dump_control {
            Step { label: "baseline (base dump)".into(), send: Send::Image(Box::new(self.base.clone())), notes: Notes::Chord, read_back: false }
        } else {
            Step::baseline()
        };
        if dump_control {
            let base = self.base.clone();
            self.send_image(&base)?;
            settle(self.io, LOAD_SETTLE);
            let rb = self.read_back(&base)?;
            if let Some(why) = read_back_problem(&rb, None) {
                bail!("before the batch's first baseline the synth {why}");
            }
        }
        self.held = Notes::Chord;
        self.strike(&Notes::Chord)?;
        let settle_until = self.io.now() + CHORD_SETTLE;
        self.watch_until(settle_until, &Send::Nothing)?;
        let mut log = vec![self.run_step(&baseline, None, &Send::Nothing)?];
        if items.is_empty() {
            // The preflight: baselines alone, for the reference and the noise floor.
            for _ in 1..PREFLIGHT_BASELINES {
                log.push(self.run_step(&baseline, None, &Send::Nothing)?);
            }
        }
        let mut put_backs = Vec::new();
        for (i, item) in items.iter().enumerate() {
            self.pending_put_back = Some(item.put_back.clone());
            let mut put_back_sent = false;
            for (j, step) in item.steps.iter().enumerate() {
                let mut entry = self.run_step(step, Some((i, j)), &item.put_back)?;
                if entry.loud {
                    put_back_sent = true;
                    log.push(entry);
                    break;
                }
                if step.read_back {
                    let expected = match &step.send {
                        Send::Image(img) => (**img).clone(),
                        _ => self.base.clone(),
                    };
                    let rb = self.read_back(&expected)?;
                    entry.read_back = Some(rb.clone());
                    let probed = item.about["offset"].as_u64().map(|o| o as usize);
                    if let Some(why) = read_back_problem(&rb, probed) {
                        return Err(self.stop_on_culprit(item, &step.label, &why, &rb));
                    }
                }
                log.push(entry);
            }
            if !put_back_sent {
                self.send(&item.put_back)?;
            } else {
                // After a trip the guard's window still holds the loud audio and the release
                // tail: let them pass before the chord is struck for the next baseline.
                settle(self.io, AFTER_TRIP);
            }
            if matches!(item.put_back, Send::Image(_)) {
                settle(self.io, LOAD_SETTLE);
            }
            let base = self.base.clone();
            let back = if item.check_image { Some(self.read_back(&base)?) } else { None };
            if let Some(rb) = &back
                && let Some(why) = read_back_problem(rb, None)
            {
                return Err(self.stop_on_culprit(item, "put-back (the base image)", &why, rb));
            }
            put_backs.push(back);
            self.pending_put_back = None;
            if self.held != Notes::Chord {
                let old = self.held.clone();
                self.release(&old)?;
                self.held = Notes::Chord;
                self.strike(&Notes::Chord)?;
            }
            log.push(self.run_step(&baseline, None, &Send::Nothing)?);
        }
        let held = self.held.clone();
        self.release(&held)?;
        Ok((log, put_backs))
    }

    /// A byte step left the synth deaf to the edit-buffer request, or changed bytes it was not
    /// sent: stop the whole run. PANIC, send the base and read it back; record the item, the
    /// value and what the read-back showed in the manifest at once, before the restore.
    fn stop_on_culprit(&mut self, item: &Item, step: &str, why: &str, rb: &Value) -> anyhow::Error {
        tracing::warn!(item = %item.id, step, why, "archaeology: stopping the run after a byte step the synth did not answer as sent");
        self.io.panic();
        self.held = Self::nothing_held();
        let base = self.base.clone();
        let after_base = match self.send_image(&base) {
            Ok(()) => {
                settle(self.io, LOAD_SETTLE);
                self.read_back(&base).unwrap_or_else(|e| json!({ "error": format!("{e:#}") }))
            }
            Err(e) => json!({ "error": format!("{e:#}") }),
        };
        let culprit = json!({
            "item": item.id, "offset": item.about["offset"], "block": item.about["block"], "offset_in_block": item.about["offset_in_block"],
            "step": step, "why": why, "read_back": rb, "base_sent_then_read_back": after_base,
        });
        let path = self.dir.join("manifest.json");
        let mut manifest = read_json(&path).unwrap_or_else(|| json!({}));
        manifest["culprit"] = culprit.clone();
        if let Err(e) = write_json(&path, &manifest) {
            tracing::warn!("archaeology: the culprit could not be written to the manifest: {e:#}");
        }
        self.culprit = Some(culprit);
        anyhow!("stopped: after {} step {step} the synth {why}", item.id)
    }

    /// Wait for the synth to come back, then put R1 back, read it back and load the base.
    fn wait_reconnect(&mut self) -> anyhow::Result<()> {
        tracing::warn!("archaeology: the synth is unplugged; waiting up to 10 minutes");
        let until = self.io.now() + UNPLUG_WAIT;
        while !self.io.connected() {
            if let Some(why) = self.io.interrupt() {
                bail!(why);
            }
            if self.io.now() >= until {
                bail!("the synth stayed unplugged for 10 minutes");
            }
            self.io.tick(Duration::from_millis(5));
        }
        tracing::info!("archaeology: the synth is back; restoring R1, then the base, then rerunning the batch");
        let r1 = self.r1.clone();
        self.io.send_dump(r1.clone()).map_err(|e| anyhow!(e))?;
        settle(self.io, LOAD_SETTLE);
        let back = self.io.read_edit_buffer(READ_BACK_TIMEOUT).map_err(|e| anyhow!(e))?;
        if back.as_deref() != Some(&r1[..]) {
            bail!("after the reconnect the edit buffer did not read back as R1");
        }
        self.load_base()
    }

    /// Record a batch, running it again after a reconnect or once after lost audio.
    fn run_batch(&mut self, items: &[&Item]) -> anyhow::Result<BatchTake> {
        let mut lost_once = false;
        loop {
            match self.record_batch(items) {
                Ok(take) if take.rec.lost_audio && !lost_once => {
                    tracing::warn!("archaeology: the recorder lost audio in a batch; running it again");
                    lost_once = true;
                }
                Ok(take) => return Ok(take),
                Err(e) if e.downcast_ref::<Unplugged>().is_some() => self.wait_reconnect()?,
                Err(e) => return Err(e),
            }
        }
    }

    /// Score a batch's items and write their JSON. Returns the results and the last baseline's
    /// readings for the drift check.
    fn analyze(&mut self, take: BatchTake, items: &[&Item], confirm: bool) -> anyhow::Result<(Vec<ItemResult>, Option<Metrics>)> {
        let BatchTake { rec, log, put_back } = take;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let measured: Vec<(Metrics, bool)> = log.iter().map(|e| measure(&x, sr, e.times(secs), &e.hz)).collect();
        let baselines: Vec<usize> = log.iter().enumerate().filter(|(_, e)| e.item.is_none()).map(|(i, _)| i).collect();
        let own = plan::batch_sigma(&baselines.iter().map(|&i| measured[i].0.clone()).collect::<Vec<_>>());
        let (sigma, sigma_from) = self.pooled_sigma(items, own, baselines.len(), confirm);
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let steps: Vec<usize> = log.iter().enumerate().filter(|(_, e)| e.item.is_some_and(|(a, _)| a == i)).map(|(k, _)| k).collect();
            let (Some(&first), Some(&last)) = (steps.first(), steps.last()) else { continue };
            let before = baselines.iter().rev().find(|&&b| b < first).copied();
            let after = baselines.iter().find(|&&b| b > last).copied();
            let (Some(before), Some(after)) = (before, after) else { continue };
            let (bm, am) = (&measured[before].0, &measured[after].0);
            let unsteady = if item.scored { plan::unsteady(bm, am, &sigma) } else { None };
            let base_click = measured[before].1 || measured[after].1;
            let mut verdicts = Vec::new();
            let mut step_json = Vec::new();
            let mut click = false;
            let loud = steps.iter().any(|&k| log[k].loud);
            let mut fold_levels = Vec::new();
            for &k in &steps {
                let e = &log[k];
                let (m, c) = &measured[k];
                let real_click = *c && !base_click;
                let times = e.times(secs);
                let mut row = json!({
                    "label": e.label, "sent_s": times.sent, "released_s": times.released, "struck_s": times.struck,
                    "loud_stopped": e.loud, "metrics": m, "read_back": e.read_back,
                });
                if item.scored {
                    let v = plan::effect_verdict(bm, am, m, &sigma);
                    click |= real_click;
                    row["click_at_send"] = json!(real_click);
                    row["verdict"] = json!(v);
                    verdicts.push(v);
                } else {
                    // Not scored against the chord: the level at the held key's own fundamental
                    // and at the folded key's, on LEFT.
                    let p = &self.base_panels[0];
                    for &key in &e.left_keys {
                        let targets = [plan::sounding_hz(key, p), plan::sounding_hz(plan::folded_key(key), p)];
                        let l = analysis::levels_at(&x, sr, secs(e.t0) + STEADY_S.0, secs(e.t0) + STEADY_S.1, &targets, 20.0);
                        row["levels"] = json!({ "key": key, "level_at_key_dbfs": l[0], "folded_key": plan::folded_key(key), "level_at_folded_dbfs": l[1] });
                        fold_levels.push((key, l[0], l[1]));
                    }
                }
                step_json.push(row);
            }
            let best = verdicts.iter().enumerate().max_by(|a, b| a.1.effect.total_cmp(&b.1.effect));
            let mut effect = best.map_or(0.0, |(_, v)| v.effect);
            if click {
                effect = effect.max(1.0);
            }
            let reading = (!item.scored).then(|| plan::fold_reading(&fold_levels));
            let top_step = best.map(|(k, _)| log[steps[k]].label.clone());
            let top_metric = best.and_then(|(_, v)| v.top_metric.clone());
            let path = self.dir.join("items").join(format!("{}.json", item.id));
            let mut wav_path = None;
            if effect >= 1.0 || click {
                let from = ((secs(log[before].t0) * sr as f32) as usize).min(x.len());
                let to = (((secs(log[after].t0) + STEP.as_secs_f32()) * sr as f32) as usize).clamp(from, x.len());
                let p = self.dir.join("wav").join(format!("{}{}.wav", item.id.replace('/', "_"), if confirm { "-confirm" } else { "" }));
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d)?;
                }
                wav::write_mono(&p, &x[from..to], sr).map_err(|e| anyhow!(e))?;
                wav_path = Some(p);
            }
            let doc = json!({
                "id": item.id, "section": item.section, "about": item.about,
                "effect": effect, "top_metric": top_metric, "top_step": top_step, "click_at_send": click, "loud_stopped": loud,
                "unsteady": unsteady, "before_baseline": bm, "after_baseline": am, "sigma": sigma, "sigma_from": sigma_from,
                "scored": item.scored, "reading": reading,
                "steps": step_json, "put_back_read_back": put_back.get(i).cloned().flatten(), "wav": wav_path,
                "loud_reading": "\"loud, stopped\": the input peaked over -1 dBFS or rose 10 dB over the reference; PANIC went out, then the item's put-back, and the item was abandoned",
            });
            if confirm {
                let mut existing = read_json(&path).unwrap_or_else(|| json!({}));
                existing["confirm"] = doc;
                write_json(&path, &existing)?;
            } else {
                write_json(&path, &doc)?;
            }
            out.push(ItemResult { id: item.id.clone(), section: item.section, effect, top_metric, top_step, verdicts, unsteady, click, loud, confirmed: None, path });
        }
        let last = baselines.last().map(|&i| measured[i].0.clone());
        let batch_doc = json!({ "batch": self.batches, "confirm": confirm, "items": items.iter().map(|i| &i.id).collect::<Vec<_>>(), "baselines": baselines.len(), "sigma": sigma, "sigma_from": sigma_from, "lost_audio": rec.lost_audio });
        write_json(&self.dir.join("batches").join(format!("{}.json", self.batches)), &batch_doc)?;
        self.batches += 1;
        Ok((out, last))
    }

    /// The noise a batch is scored against, and where it came from. A main-run batch with at
    /// least [`OWN_SIGMA_BASELINES`] baselines uses its own and becomes its section's pool when
    /// it has the most baselines so far. The confirm pass and a batch with fewer baselines (the
    /// RPN items have four) use, per metric, the larger of their own and the pool of their
    /// items' sections (any section's when those have none): with one to three baselines the
    /// median absolute deviation is about zero and the bare floor would decide.
    fn pooled_sigma(&mut self, items: &[&Item], own: Metrics, baselines: usize, confirm: bool) -> (Metrics, &'static str) {
        let section = items.first().map(|i| i.section);
        if !confirm && baselines >= OWN_SIGMA_BASELINES {
            if let Some(s) = section
                && self.sigma_pool.get(&s).is_none_or(|(n, _)| baselines > *n)
            {
                self.sigma_pool.insert(s, (baselines, own.clone()));
            }
            return (own, "batch");
        }
        let mut pools: Vec<&Metrics> = items.iter().filter_map(|i| self.sigma_pool.get(&i.section)).map(|(_, m)| m).collect();
        let mut from = "larger of batch and section pool";
        if pools.is_empty() {
            pools.extend(self.sigma_pool.values().map(|(_, m)| m));
            from = "larger of batch and another section's pool";
        }
        if pools.is_empty() {
            pools.extend(self.preflight_sigma.as_ref());
            from = "larger of batch and preflight";
        }
        if pools.is_empty() {
            return (own, "batch (too few baselines, no pool)");
        }
        (widen_sigma(own, &pools), from)
    }

    /// After a batch: the base goes back and must read back equal; the last baseline is compared
    /// with the reference. A small move re-anchors; a panel lost or 6 dB down ends the run.
    fn drift_check(&mut self, last: Option<Metrics>) -> anyhow::Result<()> {
        self.load_base()?;
        let (Some(last), Some(reference)) = (last, self.reference.clone()) else { return Ok(()) };
        let mut moved = Vec::new();
        for p in PANEL_PREFIX {
            let (pk, lk) = (format!("{p}.pitch_c"), format!("{p}.level_db"));
            let (Some(rl), Some(rp)) = (reference.get(&lk), reference.get(&pk)) else { continue };
            let (Some(l), Some(pc)) = (last.get(&lk), last.get(&pk)) else {
                bail!("drift check: panel {p} is silent or its pitch is lost");
            };
            if l - rl < -PANEL_DOWN_DB {
                bail!("drift check: panel {p} is {:.1} dB down on the reference", rl - l);
            }
            if (pc - rp).abs() > DRIFT_CENTS || (l - rl).abs() > DRIFT_DB {
                moved.push(format!("{p}: {:+.1} c, {:+.1} dB", pc - rp, l - rl));
            }
        }
        if !moved.is_empty() {
            tracing::warn!(moved = ?moved, "archaeology: drift; re-anchoring the reference");
            self.drift.push(json!({ "after_batch": self.batches, "moved": moved }));
            // The search follows a panel that moved: its tuning takes the move, and later
            // readings, centred there, read what the reference read before the move.
            let mut anchored = last;
            for (i, p) in PANEL_PREFIX.iter().enumerate() {
                let pk = format!("{p}.pitch_c");
                let (Some(&rp), Some(&pc)) = (reference.get(&pk), anchored.get(&pk)) else { continue };
                self.tuning_c[i] += pc - rp;
                anchored.insert(pk, rp);
            }
            self.reference = Some(anchored);
        }
        Ok(())
    }

    /// Run items in batches, skipping ones already written (a resumed run) or filtered out.
    fn run_items(&mut self, items: &[Item], confirm: bool) -> anyhow::Result<Vec<ItemResult>> {
        let todo: Vec<&Item> = items
            .iter()
            .filter(|i| self.only.is_none_or(|f| f(&i.id)))
            .filter(|i| confirm || !self.dir.join("items").join(format!("{}.json", i.id)).is_file())
            .collect();
        let mut all = Vec::new();
        let mut start = 0;
        while start < todo.len() {
            let mut end = start;
            let mut est = Duration::ZERO;
            while end < todo.len() && (end == start || est + todo[end].estimate() <= BATCH_BUDGET) {
                est += todo[end].estimate();
                end += 1;
            }
            if self.io.now() + est + STEP > self.deadline {
                self.skipped_for_time += todo.len() - start;
                self.stopped = Some("the time limit was reached".into());
                tracing::warn!(left = todo.len() - start, "archaeology: the time limit leaves no room for the next batch; stopping");
                break;
            }
            let batch = &todo[start..end];
            let take = self.run_batch(batch)?;
            let (results, last) = self.analyze(take, batch, confirm)?;
            self.drift_check(last)?;
            all.extend(results);
            start = end;
        }
        Ok(all)
    }

    fn preflight(&mut self) -> anyhow::Result<()> {
        let take = self.run_batch(&[])?;
        let BatchTake { rec, log, .. } = take;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        // Where each panel really sounds, as the median over the baselines, before anything is
        // read against it; the baselines are then read again centred there.
        let mut offsets: [Vec<f32>; 3] = Default::default();
        for e in &log {
            let (Some(l), Some(c), Some(r)) = (e.hz[0], e.hz[1], e.hz[2]) else { continue };
            let s = e.times(secs).sent;
            if let Some(o) = measured_tuning(&x, sr, s + STEADY_S.0, s + STEADY_S.1, &[l, c, r]) {
                for p in 0..3 {
                    offsets[p].push(o[p]);
                }
            }
        }
        let median = |v: &Vec<f32>| -> Option<f32> {
            let mut s = v.clone();
            s.sort_by(f32::total_cmp);
            s.get(s.len() / 2).copied()
        };
        let Some(tuning) = offsets.iter().map(median).collect::<Option<Vec<f32>>>() else {
            tracing::warn!("archaeology refused: the preflight could not tell the three panels apart");
            bail!("preflight: the three panels' pitches could not be read apart (a panel silent, or two on one peak)");
        };
        self.tuning_c = [tuning[0], tuning[1], tuning[2]];
        tracing::info!(left = tuning[0], center = tuning[1], right = tuning[2], "archaeology: measured tuning, cents from the base image's pitch");
        let tuned = |hz: &[Option<f32>; 3]| -> [Option<f32>; 3] { std::array::from_fn(|p| hz[p].map(|f| f * 2f32.powf(tuning[p] / 1200.0))) };
        let all: Vec<Metrics> = log.iter().map(|e| measure(&x, sr, e.times(secs), &tuned(&e.hz)).0).collect();
        let m = all.first().cloned().context("the preflight measured no baseline")?;
        self.preflight_sigma = Some(plan::batch_sigma(&all));
        let (lo, hi) = plan::PREFLIGHT_MS;
        let attack = m.get("attack_ms").copied();
        let release = m.get("release_ms").copied();
        let ok = |v: Option<f32>| v.is_some_and(|v| (lo..=hi).contains(&v));
        if !ok(attack) || !ok(release) {
            tracing::warn!(?attack, ?release, "archaeology refused: the base sound's attack or release is outside 30 to 200 ms");
            bail!("preflight: attack t90 {attack:?} ms and release t20 {release:?} ms must both lie in {lo} to {hi} ms");
        }
        for p in PANEL_PREFIX {
            if !m.contains_key(&format!("{p}.pitch_c")) {
                tracing::warn!(panel = p, "archaeology refused: a panel of the chord did not sound");
                bail!("preflight: panel {p} did not sound at its chord key (check the mixer and the patching)");
            }
        }
        write_json(&self.dir.join("preflight.json"), &json!({ "metrics": m, "chord": self.chord, "tuning_c": self.tuning_c, "baselines": all.len(), "sigma": self.preflight_sigma }))?;
        self.reference = Some(m);
        Ok(())
    }

    fn body(&mut self, cfg: &ProbeConfig, resumed: bool) -> anyhow::Result<()> {
        if let Some(why) = plan::saver_refusal(&self.base) {
            bail!("the base image fails the speaker saver: {why}");
        }
        self.load_base()?;
        std::fs::write(self.dir.join("base.syx"), sysex::current_dump_image(self.layout.global_channel, &self.base))?;
        let mut manifest = read_json(&self.dir.join("manifest.json")).unwrap_or_else(|| json!({}));
        manifest["base_hex"] = json!(hex(&sysex::current_dump_image(self.layout.global_channel, &self.base)));
        manifest["chord"] = json!(self.chord);
        manifest["chord_hz"] = json!((0..3).map(|p| plan::sounding_hz(self.chord[p], &self.base_panels[p])).collect::<Vec<_>>());
        manifest["thresholds"] = json!({
            "rule": "a change is real when |step - mean(before, after)| >= max(5 sigma, floor); sigma = 1.4826 MAD of consecutive baseline differences / sqrt 2",
            "floors": { "pitch_c": 1.5, "centroid_c": plan::one_percent_cents(), "level_db": 0.5, "shape_db": 1.0, "attack_release": "10% and at least 10 ms (two 5 ms frames)", "std": "3x baseline (|delta| >= 2x baseline)" },
            "sigma": "a batch with fewer than 9 baselines, and the confirm pass, use per metric the larger of their own and the section's pool (else the preflight's 9 baselines)",
        });
        if resumed {
            manifest["resumed_ms"] = json!(wall_ms());
        }
        write_json(&self.dir.join("manifest.json"), &manifest)?;
        self.preflight()?;
        for section in Section::ALL.into_iter().filter(|s| cfg.sections.contains(s)) {
            if self.stopped.is_some() {
                break;
            }
            match section {
                Section::Bytes => {
                    let items = plan::byte_items(&self.base);
                    let r = self.run_items(&items, false)?;
                    self.results.extend(r);
                }
                Section::Ccs => {
                    let setup = plan::cc_setup(&self.layout);
                    self.send_raw_messages(&setup)?;
                    let items = plan::cc_items(&self.layout);
                    for ch in plan::cc_channels(&self.layout) {
                        let mine: Vec<Item> = items.iter().filter(|i| i.about["channel"] == ch + 1 && i.about["block"] == "plain").cloned().collect();
                        let r = self.run_items(&mine, false)?;
                        self.results.extend(r);
                    }
                    let mode: Vec<Item> = items.iter().filter(|i| i.about["block"] == "mode").cloned().collect();
                    let r = self.run_items(&mode, false)?;
                    self.results.extend(r);
                }
                Section::Messages => {
                    let first = plan::message_items(&self.layout, self.chord);
                    let r = self.run_items(&first, false)?;
                    let range = r.iter().chain(&self.results).find(|x| x.id == "messages/pitch-bend-ch1").and_then(|x| self.bend_range(x));
                    self.results.extend(r);
                    match range {
                        Some(semitones) => {
                            tracing::info!(semitones, "archaeology: bend range read on channel 1; the RPN items put it back");
                            self.rpn_put_back = Some(semitones);
                            let r = self.run_items(&plan::rpn_items(semitones), false)?;
                            self.results.extend(r);
                        }
                        None => tracing::warn!("archaeology: the bend range was not read as a whole number of semitones on channel 1, so the RPN items are skipped and RPN 0 is never sent"),
                    }
                }
                Section::Limits => self.limits()?,
            }
        }
        self.confirm_pass()?;
        Ok(())
    }

    /// The bend range, whole semitones, from the channel 1 bend item's JSON
    /// ([`plan::bend_range_semitones`]).
    fn bend_range(&self, r: &ItemResult) -> Option<u8> {
        plan::bend_range_semitones(&read_json(&r.path)?)
    }

    /// Measure again every item that showed an effect or was unsteady, time allowing.
    fn confirm_pass(&mut self) -> anyhow::Result<()> {
        if self.stopped.is_some() {
            return Ok(());
        }
        let want: Vec<String> = self.results.iter().filter(|r| (r.effect >= 1.0 || r.unsteady.is_some()) && !r.loud).map(|r| r.id.clone()).collect();
        if want.is_empty() {
            return Ok(());
        }
        let mut items = plan::byte_items(&self.base);
        items.extend(plan::cc_items(&self.layout));
        items.extend(plan::message_items(&self.layout, self.chord));
        let range = self.results.iter().find(|x| x.id == "messages/pitch-bend-ch1").and_then(|x| self.bend_range(x));
        if let Some(r) = range {
            items.extend(plan::rpn_items(r));
            if want.iter().any(|id| id.starts_with("messages/rpn")) {
                self.rpn_put_back = Some(r);
            }
        }
        let again_items: Vec<Item> = items.into_iter().filter(|i| want.contains(&i.id)).collect();
        if !again_items.is_empty() {
            self.send_raw_messages(&plan::cc_setup(&self.layout))?;
        }
        let again = self.run_items(&again_items, true)?;
        for a in again {
            let Some(first) = self.results.iter_mut().find(|r| r.id == a.id) else { continue };
            if first.unsteady.is_some() && a.unsteady.is_none() {
                let keep_path = first.path.clone();
                *first = ItemResult { confirmed: Some(a.effect >= 1.0), path: keep_path, ..a.clone() };
            } else {
                let best = first.verdicts.iter().max_by(|x, y| x.effect.total_cmp(&y.effect));
                let at = first.verdicts.iter().position(|v| Some(v) == best);
                first.confirmed = Some(match (best, at.and_then(|k| a.verdicts.get(k))) {
                    (Some(b), Some(v)) => plan::confirms(b, v) || (first.click && a.click),
                    _ => false,
                });
            }
            let mut doc = read_json(&first.path).unwrap_or_else(|| json!({}));
            doc["confirmed"] = json!(first.confirmed);
            write_json(&first.path, &doc)?;
        }
        Ok(())
    }

    /// PANIC, then the channel reset (the put-back of an item stopped mid-way, sustain off, bend
    /// centred and the rest of [`plan::channel_reset`]), then R1 back and read back, up to three
    /// times. If R1 does not read back and the synth is still connected, the 11h request goes
    /// out on every channel; where one answers, R1 is sent with that channel in its header and
    /// read back there.
    fn finish(&mut self) -> Value {
        self.io.panic();
        let reset = self.stop_messages();
        let reset_sent = match self.io.send_messages(&reset) {
            Ok(_) => json!({ "sent": true, "messages": reset.len(), "item_put_back": self.pending_put_back.is_some(), "rpn_put_back": self.rpn_put_back }),
            Err(e) => {
                tracing::warn!("archaeology: the channel reset could not be sent: {e}");
                json!({ "sent": false, "error": e })
            }
        };
        self.pending_put_back = None;
        let mut out = self.restore_r1();
        out["channel_reset"] = reset_sent;
        out
    }

    fn restore_r1(&mut self) -> Value {
        let mut tries = Vec::new();
        for attempt in 1..=3 {
            let sent = self.io.send_dump(self.r1.clone());
            settle(self.io, LOAD_SETTLE);
            let back = match &sent {
                Ok(_) => self.io.read_edit_buffer(READ_BACK_TIMEOUT).ok().flatten(),
                Err(_) => None,
            };
            let equal = back.as_deref() == Some(&self.r1[..]);
            tries.push(json!({ "attempt": attempt, "sent": sent.is_ok(), "read_back": back.is_some(), "equal": equal }));
            if equal {
                self.restored = true;
                tracing::info!("archaeology: R1 is back and reads back equal");
                return json!({ "sent_r1": true, "read_back_equals_r1": true, "tries": tries });
            }
        }
        let scan = if self.io.connected() { self.scan_channels() } else { Value::Null };
        // The drop guard has nothing more to try.
        self.restored = true;
        if scan["read_back_equals_r1"] == true {
            tracing::warn!(channel = %scan["answers_on_channel"], "archaeology: R1 read back equal only on another channel; the synth's Global channel has moved");
            return json!({ "sent_r1": true, "read_back_equals_r1": true, "tries": tries, "channel_scan": scan });
        }
        tracing::warn!("archaeology: R1 could not be put back and read back equal; the manifest keeps in_progress so the next start sends it");
        json!({ "sent_r1": tries.iter().any(|t| t["sent"] == true), "read_back_equals_r1": false, "restore_failed": true, "tries": tries, "channel_scan": scan })
    }

    /// Ask for the edit buffer on each of the 16 channels; on the first that answers, send R1
    /// with that channel in its header and read it back there.
    fn scan_channels(&mut self) -> Value {
        let Some((_, r1)) = sysex::dump_image(&self.r1) else { return json!({ "error": "R1 does not decode" }) };
        for ch in 0u8..16 {
            let Ok(Some(_)) = self.io.read_edit_buffer_on(ch, SCAN_TIMEOUT) else { continue };
            tracing::warn!(channel = ch + 1, "archaeology: the synth answers the edit-buffer request on another channel; sending R1 there");
            let sent = self.io.send_dump(sysex::current_dump_image(ch, &r1));
            settle(self.io, LOAD_SETTLE);
            let back = match &sent {
                Ok(_) => self.io.read_edit_buffer_on(ch, READ_BACK_TIMEOUT).ok().flatten(),
                Err(_) => None,
            };
            let equal = back.as_deref().and_then(sysex::dump_image).is_some_and(|(_, i)| i == r1);
            if equal {
                self.restored = true;
            }
            return json!({ "answers_on_channel": ch + 1, "sent_r1": sent.is_ok(), "read_back_equals_r1": equal });
        }
        json!({ "answers_on_channel": null, "read_back_equals_r1": false })
    }

    fn summary(&self, restore: &Value, aborted: Option<&str>, elapsed_min: f32) -> Value {
        let mut ranked: Vec<&ItemResult> = self.results.iter().collect();
        ranked.sort_by(|a, b| {
            let rank = |r: &ItemResult| match r.confirmed {
                Some(true) => 0,
                _ if r.effect >= 1.0 => 1,
                _ => 2,
            };
            rank(a).cmp(&rank(b)).then(b.effect.total_cmp(&a.effect))
        });
        let row = |r: &&ItemResult| {
            json!({
                "id": r.id, "section": r.section, "effect": r.effect, "confirmed": r.confirmed, "top_metric": r.top_metric,
                "top_step": r.top_step, "click": r.click, "loud_stopped": r.loud, "unsteady": r.unsteady,
            })
        };
        let mut counts = serde_json::Map::new();
        for s in Section::ALL {
            let of: Vec<&ItemResult> = self.results.iter().filter(|r| r.section == s).collect();
            counts.insert(s.label().into(), json!({
                "measured": of.len(), "with_effect": of.iter().filter(|r| r.effect >= 1.0).count(),
                "confirmed": of.iter().filter(|r| r.confirmed == Some(true)).count(), "loud_stopped": of.iter().filter(|r| r.loud).count(),
            }));
        }
        json!({
            "probe": "archaeology",
            "ranked": ranked.iter().filter(|r| r.effect >= 1.0 || r.loud).map(row).collect::<Vec<_>>(),
            "no_effect": ranked.iter().filter(|r| r.effect < 1.0 && !r.loud).count(),
            "counts": counts,
            "limits": self.limits,
            "drift": self.drift,
            "skipped_for_time_limit": self.skipped_for_time,
            "restore": restore,
            "aborted": aborted,
            "elapsed_min": elapsed_min,
            "reading": "ranked: confirmed first, then effects not confirmed, by effect size (max over metrics of |delta| / threshold). Each item's JSON under items/ holds every step's readings, the two baselines and the read-backs.",
        })
    }

    // ---- limits ----

    fn limits(&mut self) -> anyhow::Result<()> {
        for (name, est) in [("dump-stream", 60u64), ("all-keys", 120), ("cc-flood", 30), ("attack-gate", 20), ("armed-entry", 15), ("hold-echo", 15)] {
            if self.only.is_some_and(|f| !f(&format!("limits/{name}"))) || self.dir.join(format!("items/limits/{name}.json")).is_file() {
                continue;
            }
            if self.io.now() + Duration::from_secs(est) > self.deadline {
                self.stopped = Some("the time limit was reached".into());
                self.skipped_for_time += 1;
                break;
            }
            let doc = match name {
                "dump-stream" => self.limit_dump_stream()?,
                "all-keys" => self.limit_all_keys()?,
                "cc-flood" => self.limit_cc_flood()?,
                "attack-gate" => self.limit_attack_gate()?,
                "armed-entry" => self.limit_armed_entry()?,
                _ => self.limit_hold_echo()?,
            };
            write_json(&self.dir.join(format!("items/limits/{name}.json")), &doc)?;
            self.limits.push(json!({ "name": name, "result": doc["summary"] }));
            self.load_base()?;
        }
        Ok(())
    }

    /// Wait until `t` with every stop and the level guard; the guard sends PANIC and the base.
    /// A trip inside a limit ends that limit, which writes what it measured with
    /// `loud_stopped`, and the run goes on to the next.
    fn limit_wait(&mut self, t: Instant) -> anyhow::Result<bool> {
        let base = Send::Image(Box::new(self.base.clone()));
        self.watch_until(t, &base)
    }

    /// Bit 7 of LEFT's EM ATTACK high byte (offset 65 of the block), which on 2026-12-12 took
    /// LEFT out of the chord's steady window. Under the held chord it is set and cleared twice,
    /// 2 s each; then the chord is struck again with it set and held 4 s, and it is cleared.
    /// Tells a gate (LEFT goes and comes back with each dump and stays out for the whole hold)
    /// from an attack past the knob's range (LEFT rises during the hold).
    fn limit_attack_gate(&mut self) -> anyhow::Result<Value> {
        let hi = ProgramImage::attack_hold_offset(0).ok_or_else(|| anyhow!("no attack hold on LEFT"))?;
        if self.base.attack_hold(0) {
            bail!("the base already has bit 7 of offset {hi} set ({:#04x}): no open state to compare", self.base.as_bytes()[hi]);
        }
        let gated = self.base.with_attack_hold(0, true);
        if let Some(why) = plan::saver_refusal(&gated) {
            bail!("attack gate image refused by the speaker saver: {why}");
        }
        let g = self.layout.global_channel;
        let dumps = [sysex::current_dump_image(g, &gated), sysex::current_dump_image(g, &self.base)];
        let hz = self.notes_hz(&Notes::Chord).0;
        let mut loud_stopped: Option<String> = None;
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        type GateRows = (Vec<(bool, Instant)>, Option<(Instant, Instant)>);
        let run = (|| -> anyhow::Result<GateRows> {
            let mut sends = Vec::new();
            self.strike(&Notes::Chord)?;
            let mut t = self.io.now() + CHORD_SETTLE;
            for k in 0..4 {
                if self.limit_wait(t)? {
                    loud_stopped = Some(format!("before send {k}"));
                    return Ok((sends, None));
                }
                let sent = self.io.send_dump(dumps[k % 2].clone()).map_err(|e| self.send_error(e))?;
                sends.push((k % 2 == 0, sent));
                t = sent + GATE_HOLD;
            }
            if self.limit_wait(t)? {
                loud_stopped = Some("after the last clear".into());
                return Ok((sends, None));
            }
            self.release(&Notes::Chord)?;
            let sent = self.io.send_dump(dumps[0].clone()).map_err(|e| self.send_error(e))?;
            sends.push((true, sent));
            if self.limit_wait(sent + LOAD_SETTLE)? {
                loud_stopped = Some("before the struck hold".into());
                return Ok((sends, None));
            }
            let struck = self.strike(&Notes::Chord)?;
            let end = struck + GATE_STRUCK_HOLD;
            let quiet = !self.limit_wait(end)?;
            let back = self.io.send_dump(dumps[1].clone()).map_err(|e| self.send_error(e))?;
            sends.push((false, back));
            if !quiet || self.limit_wait(back + Duration::from_secs(1))? {
                loud_stopped = Some("in the struck hold".into());
            }
            self.release(&Notes::Chord)?;
            Ok((sends, Some((struck, end))))
        })();
        if run.is_err() {
            self.io.panic();
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e))?;
        let (sends, hold) = run?;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let left = hz[0].ok_or_else(|| anyhow!("no LEFT pitch for the chord"))?;
        // The held-chord edges: the first four sends. The fifth (set with the chord released) and
        // the sixth (clear after the struck hold) are read through the hold instead.
        let mut edges = Vec::new();
        let (mut sets, mut clears) = (Vec::new(), Vec::new());
        for &(set, t) in sends.iter().take(4) {
            let at = secs(t);
            let panels: Vec<Value> = (0..3)
                .map(|p| {
                    let (b, a, ms) = hz[p].map_or((None, None, None), |f| gate_edge(&x, sr, f, at));
                    json!({ "panel": cc::PANEL_NAMES[p], "before_db": b, "after_db": a, "change_ms": ms })
                })
                .collect();
            let (b, a, _) = gate_edge(&x, sr, left, at);
            if let (Some(b), Some(a)) = (b, a) {
                if set { sets.push((b, a)) } else { clears.push((b, a)) }
            }
            edges.push(json!({ "set": set, "at_s": at, "panels": panels }));
        }
        let open_db = sets.first().map(|s| s.0);
        let cleared_at = sends.get(5).filter(|s| !s.0).map(|s| secs(s.1));
        let hold_json = hold.map(|(s, e)| {
            let (s, e) = (secs(s), secs(e));
            let track = level_track(&x, sr, left, s, e);
            let first = analysis::harmonic_levels_db(&x, sr, s + 0.2, s + 0.7, left, 1)[0];
            let last = analysis::harmonic_levels_db(&x, sr, e - 0.5, e, left, 1)[0];
            // The same keys still held, 0.3 to 0.95 s after the bit is cleared: does a key struck
            // silent come in?
            let after_clear = cleared_at.and_then(|c| analysis::harmonic_levels_db(&x, sr, c + 0.3, c + 0.95, left, 1)[0]);
            json!({ "from_s": s, "to_s": e, "first_db": first, "last_db": last, "after_clear_db": after_clear, "max_db": track.iter().map(|t| t.1).fold(f32::MIN, f32::max), "track": track.iter().map(|(t, db)| [*t, *db]).collect::<Vec<_>>() })
        });
        let verdict = match (open_db, hold_json.as_ref().and_then(|h| h["first_db"].as_f64().zip(h["last_db"].as_f64()))) {
            (Some(open), Some((f, l))) => gate_verdict(&sets, &clears, open, f as f32, l as f32),
            _ => "unclear",
        };
        Ok(json!({
            "summary": {
                "verdict": verdict,
                "set_drop_db": sets.iter().map(|(b, a)| b - a).collect::<Vec<_>>(),
                "clear_vs_open_db": clears.iter().map(|(_, a)| open_db.map(|o| a - o)).collect::<Vec<_>>(),
                "struck_hold_vs_open_db": open_db.zip(hold_json.as_ref().and_then(|h| h["last_db"].as_f64())).map(|(o, l)| l as f32 - o),
                "after_clear_vs_open_db": open_db.zip(hold_json.as_ref().and_then(|h| h["after_clear_db"].as_f64())).map(|(o, l)| l as f32 - o),
                "loud_stopped": loud_stopped,
            },
            "offset": hi, "left_hz": left, "edges": edges, "struck_hold": hold_json,
            "reading": "Levels are each panel's fundamental. change_ms is from the dump leaving to the end of the first 0.1 s window past the midpoint of the levels before and after, so it includes up to 100 ms of window. The struck hold reads LEFT from 0.2 s after the strike to the end of 4 s with the bit set.",
        }))
    }

    /// How fast an armed panel comes in. Five cycles: LEFT's attack hold set by dump, the chord
    /// struck (LEFT silent, CENTER and RIGHT sounding), the hold cleared 0.8 s later, the chord
    /// released 0.8 s after that. Per cycle: LEFT's level while armed, when it comes in after the
    /// clear and how long it takes to rise, and the same for CENTER from its strike, the panel's
    /// own attack as the reference.
    fn limit_armed_entry(&mut self) -> anyhow::Result<Value> {
        if self.base.attack_hold(0) {
            bail!("the base already has LEFT's attack hold set: no open state to compare");
        }
        let armed = self.base.with_attack_hold(0, true);
        if let Some(why) = plan::saver_refusal(&armed) {
            bail!("armed image refused by the speaker saver: {why}");
        }
        let g = self.layout.global_channel;
        let dumps = [sysex::current_dump_image(g, &armed), sysex::current_dump_image(g, &self.base)];
        let hz = self.notes_hz(&Notes::Chord).0;
        let mut loud_stopped: Option<String> = None;
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        // (struck, cleared) per cycle.
        let run = (|| -> anyhow::Result<Vec<(Instant, Instant)>> {
            let mut cycles = Vec::new();
            for k in 0..5 {
                let sent = self.io.send_dump(dumps[0].clone()).map_err(|e| self.send_error(e))?;
                if self.limit_wait(sent + LOAD_SETTLE)? {
                    loud_stopped = Some(format!("arming cycle {k}"));
                    break;
                }
                let struck = self.strike(&Notes::Chord)?;
                if self.limit_wait(struck + Duration::from_millis(800))? {
                    loud_stopped = Some(format!("armed in cycle {k}"));
                    break;
                }
                let cleared = self.io.send_dump(dumps[1].clone()).map_err(|e| self.send_error(e))?;
                let loud = self.limit_wait(cleared + Duration::from_millis(800))?;
                self.release(&Notes::Chord)?;
                cycles.push((struck, cleared));
                if loud {
                    loud_stopped = Some(format!("after the entry in cycle {k}"));
                    break;
                }
                if self.limit_wait(self.io.now() + Duration::from_millis(250))? {
                    loud_stopped = Some(format!("after cycle {k}"));
                    break;
                }
            }
            Ok(cycles)
        })();
        if run.is_err() {
            self.io.panic();
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e))?;
        let cycles = run?;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let (left, center) = (hz[0].ok_or_else(|| anyhow!("no LEFT pitch"))?, hz[1].ok_or_else(|| anyhow!("no CENTER pitch"))?);
        let lvl = |f: f32, a: f32, b: f32| analysis::harmonic_levels_db(&x, sr, a, b, f, 1)[0];
        let rows: Vec<Value> = cycles
            .iter()
            .map(|&(s, c)| {
                let (s, c) = (secs(s), secs(c));
                let open = lvl(left, c + 0.4, c + 0.75);
                let armed = lvl(left, s + 0.2, c - 0.05);
                let (entry_ms, rise_ms) = open.map_or((None, None), |o| entry_times(&x, sr, left, c, o));
                let c_open = lvl(center, s + 0.4, c - 0.05);
                let (c_entry_ms, c_rise_ms) = c_open.map_or((None, None), |o| entry_times(&x, sr, center, s, o));
                json!({
                    "struck_s": s, "cleared_s": c, "left_open_db": open, "left_armed_vs_open_db": armed.zip(open).map(|(a, o)| a - o),
                    "left_entry_ms": entry_ms, "left_rise_ms": rise_ms, "center_entry_ms": c_entry_ms, "center_rise_ms": c_rise_ms,
                })
            })
            .collect();
        let col = |k: &str| -> Vec<f32> { rows.iter().filter_map(|r| r[k].as_f64().map(|v| v as f32)).collect() };
        Ok(json!({
            "summary": {
                "cycles": rows.len(),
                "left_entry_ms": analysis::stats(&col("left_entry_ms")),
                "left_rise_ms": analysis::stats(&col("left_rise_ms")),
                "center_entry_ms": analysis::stats(&col("center_entry_ms")),
                "center_rise_ms": analysis::stats(&col("center_rise_ms")),
                "left_armed_vs_open_db_max": col("left_armed_vs_open_db").into_iter().fold(None, |m: Option<f32>, v| Some(m.map_or(v, |m| m.max(v)))),
                "loud_stopped": loud_stopped,
            },
            "cycles": rows,
            "reading": "entry_ms: from the dump (LEFT) or the strike (CENTER) leaving to the centre of the first 40 ms window within 6 dB of the panel's open level, where a step would cross. rise_ms: from within 20 dB to within 1 dB. Both carry the 40 ms window's smear, about 20 ms on a step.",
        }))
    }

    /// Arms one panel at a time by dump (attack hold, bit 7 of its EM ATTACK high byte), reads
    /// back the edit buffer the synth then holds, and strikes the chord to hear which panels the
    /// hold silences; the base, struck the same way, gives each panel's open level. On the unit
    /// (2026-12-13), with a library preset loaded, CENTER obeyed the hold while LEFT and RIGHT
    /// sounded at the strike: this tells a hold the synth drops from one it keeps and ignores.
    fn limit_hold_echo(&mut self) -> anyhow::Result<Value> {
        if let Some(p) = (0..3).find(|&p| self.base.attack_hold(p)) {
            bail!("the base already has panel {p}'s attack hold set: no open state to compare");
        }
        let hz = self.notes_hz(&Notes::Chord).0;
        let mut loud_stopped: Option<String> = None;
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        // (armed panel or None for the base, read-back, strike)
        let run = (|| -> anyhow::Result<Vec<(Option<u8>, Value, Instant)>> {
            let mut takes = Vec::new();
            for p in [Some(0), Some(1), Some(2), None] {
                let image = p.map_or_else(|| self.base.clone(), |p| self.base.with_attack_hold(p, true));
                self.send_image(&image)?;
                settle(self.io, LOAD_SETTLE);
                let rb = self.read_back(&image)?;
                let struck = self.strike(&Notes::Chord)?;
                let loud = self.limit_wait(struck + HOLD_ECHO_STRIKE)?;
                self.release(&Notes::Chord)?;
                takes.push((p, rb, struck));
                if loud || self.limit_wait(self.io.now() + Duration::from_millis(400))? {
                    loud_stopped = Some(format!("{p:?}"));
                    break;
                }
            }
            Ok(takes)
        })();
        if run.is_err() {
            self.io.panic();
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e))?;
        let takes = run?;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let end = HOLD_ECHO_STRIKE.as_secs_f32();
        let levels = |s: f32| -> Vec<Option<f32>> {
            hz.iter().map(|h| h.and_then(|h| analysis::harmonic_levels_db(&x, sr, s + end - 0.45, s + end - 0.05, h, 1)[0])).collect()
        };
        let open = takes.iter().find(|t| t.0.is_none()).map(|t| levels(secs(t.2)));
        let mut kept = [None; 3];
        let mut held = [None; 3];
        let rows: Vec<Value> = takes
            .iter()
            .map(|(p, rb, s)| {
                let lv = levels(secs(*s));
                if let Some(p) = *p {
                    let at = ProgramImage::attack_hold_offset(p).unwrap_or(0);
                    let diffs = rb["diffs"].as_array().cloned().unwrap_or_default();
                    kept[usize::from(p)] = (rb["answered"] == true).then(|| !diffs.iter().any(|d| d["offset"] == at));
                    held[usize::from(p)] = open.as_ref().and_then(|o| o[usize::from(p)]).map(|o| lv[usize::from(p)].is_none_or(|a| a < o - HOLD_ECHO_HELD_DB));
                }
                json!({ "armed_panel": p, "read_back": rb, "struck_s": secs(*s), "panel_db": lv })
            })
            .collect();
        Ok(json!({
            "summary": { "echo_kept_hold": kept, "held": held, "open_db": open, "loud_stopped": loud_stopped },
            "takes": rows,
            "reading": "echo_kept_hold: the edit buffer read back after each arming dump still had that panel's bit 7. held: that panel's own note sat more than 20 dB under its level in the unarmed take, over the last 0.4 s of the strike.",
        }))
    }

    /// The same dump at 20, 40, 60 and 100 a second, then a dump alternating LEFT CUTOFF
    /// between two 10-bit values, 3 s each; a read-back after each rate. Climbing stops at the
    /// first rate with a click or no read-back.
    fn limit_dump_stream(&mut self) -> anyhow::Result<Value> {
        let (alt, x0) = plan::dump_alt_image(&self.base);
        let mut loud_stopped: Option<String> = None;
        for img in [&self.base, &alt] {
            if let Some(why) = plan::saver_refusal(img) {
                bail!("dump stream image refused by the speaker saver: {why}");
            }
        }
        let g = self.layout.global_channel;
        let dumps = [sysex::current_dump_image(g, &self.base), sysex::current_dump_image(g, &alt)];
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        let run = (|| -> anyhow::Result<DumpRows> {
            self.strike(&Notes::Chord)?;
            let t = self.io.now() + CHORD_SETTLE;
            let mut rows = Vec::new();
            if self.limit_wait(t)? {
                loud_stopped = Some("the chord before the first rate".into());
                return Ok(rows);
            }
            'rates: for rate in [20u32, 40, 60, 100] {
                let period = Duration::from_secs_f64(1.0 / f64::from(rate));
                let mut segs = [Vec::new(), Vec::new()];
                for (seg, alternate) in [(0usize, false), (1, true)] {
                    let start = self.io.now();
                    for k in 0u32.. {
                        let want = start + period * k;
                        if want >= start + Duration::from_secs(3) {
                            break;
                        }
                        if self.limit_wait(want)? {
                            loud_stopped = Some(format!("{rate} a second"));
                            break 'rates;
                        }
                        let msg = dumps[if alternate { (k % 2) as usize } else { 0 }].clone();
                        let at = self.io.send_dump(msg).map_err(|e| self.send_error(e))?;
                        segs[seg].push((want, at));
                    }
                }
                let base = self.base.clone();
                self.send_image(&base)?;
                settle(self.io, LOAD_SETTLE);
                let rb = self.read_back(&base)?;
                let stop = rb["answered"] != true;
                let t = self.io.now() + STEP;
                let loud = self.limit_wait(t)?;
                let [a, b] = segs;
                rows.push((rate, a, b, rb, stop));
                if loud {
                    loud_stopped = Some(format!("after {rate} a second"));
                }
                if stop || loud {
                    break;
                }
            }
            self.release(&Notes::Chord)?;
            Ok(rows)
        })();
        if run.is_err() {
            self.io.panic();
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e))?;
        let rows = run?;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let mut out = Vec::new();
        let mut first_bad = None;
        for (rate, same, alt, rb, no_rb) in rows {
            let mut segs = Vec::new();
            let mut clicked = false;
            for (name, sends) in [("same_dump", &same), ("alternating_cutoff", &alt)] {
                let (Some(f), Some(l)) = (sends.first(), sends.last()) else { continue };
                let (from, to) = (secs(f.1), secs(l.1) + 1.0 / rate as f32);
                let at: Vec<f32> = sends.iter().map(|s| secs(s.1)).collect();
                let c = analysis::clicks(&x, sr, from, to, &at);
                let d = analysis::dips(&x, sr, from, to, &at);
                clicked |= c.clicks_near_sends > 0;
                let lag: Vec<f32> = sends.iter().map(|(w, g)| g.saturating_duration_since(*w).as_secs_f32() * 1000.0).collect();
                let achieved = (sends.len() > 1).then(|| (sends.len() - 1) as f32 / l.1.saturating_duration_since(f.1).as_secs_f32().max(1e-3));
                segs.push(json!({ "segment": name, "sends": sends.len(), "achieved_rate_hz": achieved, "send_lag_ms": analysis::stats(&lag), "clicks": c, "dips": d, "track_std": analysis::track_std(&x, sr, from, to) }));
            }
            if (clicked || no_rb) && first_bad.is_none() {
                first_bad = Some(rate);
            }
            out.push(json!({ "rate_hz": rate, "segments": segs, "read_back": rb }));
        }
        Ok(json!({
            "summary": { "first_rate_with_a_click_or_no_read_back": first_bad, "loud_stopped": loud_stopped },
            "rates": out,
            "cutoff_ten_bit": [x0, (x0 + 16).min(1023)],
            "reading": "track_std is (level dB, centroid cents) over the segment: a centroid that follows the alternating dump shows as a larger centroid std in alternating_cutoff than in same_dump.",
        }))
    }

    /// Every key alone (the level map), then 49 keys at once on each panel, then all 147 with
    /// CENTER 1/3 and RIGHT 2/3 of a semitone up and the mixer lowered. A key in the lowest
    /// octave (whose fundamental no other key's harmonic reaches) counts as sounding when the
    /// level within 20 cents of its fundamental is within 6 dB of its solo level.
    fn limit_all_keys(&mut self) -> anyhow::Result<Value> {
        let image = plan::all_keys_image(&self.base);
        // The pitch each key sounds at, from the image as sent (COARSE as the codec put it).
        let panels = SemanticPatch::from_hardware(&image.patch()).panels;
        self.send_image(&image)?;
        settle(self.io, LOAD_SETTLE);
        let keys: Vec<u8> = (cc::NOTE_MIN..=cc::NOTE_MAX).collect();
        let mut loud_stopped: Option<String> = None;
        let mut guard_refs: Vec<(String, Option<f32>)> = Vec::new();
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        let run = (|| -> anyhow::Result<KeyRows> {
            let mut solo = Vec::new();
            // Each key's level as the guard reads it, to set the guard for the held groups.
            let mut solo_power = [0.0f32; 3];
            'solo: for (p, power) in solo_power.iter_mut().enumerate() {
                for &k in &keys {
                    let ch = self.note_channel(p);
                    let at = self.io.now();
                    self.send_raw_messages(&[messages::note_on(ch, k, plan::CHORD_VELOCITY).to_vec()])?;
                    let t = at + Duration::from_millis(300);
                    if self.limit_wait(t)? {
                        loud_stopped = Some(format!("solo {} key {k}", cc::PANEL_NAMES[p]));
                        break 'solo;
                    }
                    if let Some((_, rms)) = self.io.live_level(Duration::from_millis(150)) {
                        *power += 10f32.powf(rms / 10.0);
                    }
                    self.send_raw_messages(&[messages::note_off(ch, k).to_vec()])?;
                    let t = at + Duration::from_millis(400);
                    self.limit_wait(t)?;
                    solo.push((p, k, at));
                }
            }
            let mut groups = Vec::new();
            if loud_stopped.is_some() {
                return Ok((solo, groups));
            }
            // The chord's reference would trip on any group: 49 keys are about 12 dB over three
            // and 147 about 17 dB, at equal levels. While a group is held, the guard's reference
            // is the power sum of its keys' solo levels, so a trip means 10 dB over what the
            // voices predict.
            let reference = self.reference.clone();
            for (name, ps) in [("LEFT", vec![0usize]), ("CENTER", vec![1]), ("RIGHT", vec![2]), ("all", vec![0, 1, 2])] {
                let sum: f32 = ps.iter().map(|&p| solo_power[p]).sum();
                let group_ref = (sum > 0.0).then(|| 10.0 * sum.log10());
                guard_refs.push((name.to_string(), group_ref));
                if let (Some(r), Some(mut m)) = (group_ref, reference.clone()) {
                    m.insert("level_db".into(), r);
                    self.reference = Some(m);
                }
                let ons: Vec<Vec<u8>> = ps.iter().flat_map(|&p| keys.iter().map(move |&k| (p, k))).map(|(p, k)| messages::note_on(self.note_channel(p), k, plan::CHORD_VELOCITY).to_vec()).collect();
                let offs: Vec<Vec<u8>> = ps.iter().flat_map(|&p| keys.iter().map(move |&k| (p, k))).map(|(p, k)| messages::note_off(self.note_channel(p), k).to_vec()).collect();
                let at = self.io.now();
                self.send_raw_messages(&ons)?;
                let loud = self.limit_wait(at + Duration::from_secs(3));
                self.reference = reference.clone();
                let loud = loud?;
                self.send_raw_messages(&offs)?;
                groups.push((name.to_string(), at));
                if loud {
                    loud_stopped = Some(format!("{name} keys held"));
                    break;
                }
                let t = at + Duration::from_secs(4);
                self.limit_wait(t)?;
            }
            Ok((solo, groups))
        })();
        if run.is_err() {
            self.io.panic();
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e))?;
        let (solo, groups) = run?;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let hz = |p: usize, k: u8| plan::sounding_hz(k, &panels[p]);
        let solo_db: Vec<(usize, u8, Option<f32>, Option<f32>)> = solo
            .iter()
            .map(|&(p, k, at)| {
                let s = secs(at);
                (p, k, analysis::levels_at(&x, sr, s + 0.1, s + 0.3, &[hz(p, k)], 20.0)[0], analysis::rms_db(&x, sr, s + 0.1, s + 0.3))
            })
            .collect();
        let mut group_rows = Vec::new();
        for (name, at) in &groups {
            let s = secs(*at);
            let ps: Vec<usize> = match name.as_str() {
                "LEFT" => vec![0],
                "CENTER" => vec![1],
                "RIGHT" => vec![2],
                _ => vec![0, 1, 2],
            };
            let low: Vec<(usize, u8)> = ps.iter().flat_map(|&p| (cc::NOTE_MIN..cc::NOTE_MIN + 12).map(move |k| (p, k))).collect();
            let targets: Vec<f32> = low.iter().map(|&(p, k)| hz(p, k)).collect();
            let got = analysis::levels_at(&x, sr, s + 0.5, s + 3.0, &targets, 20.0);
            let sounding = low
                .iter()
                .zip(&got)
                .filter(|((p, k), g)| {
                    let solo = solo_db.iter().find(|s| s.0 == *p && s.1 == *k).and_then(|s| s.2);
                    matches!((g, solo), (Some(g), Some(s)) if *g >= s - 6.0)
                })
                .count();
            let expected_power: f32 = solo_db.iter().filter(|s| ps.contains(&s.0)).filter_map(|s| s.3).map(|d| 10f32.powf(d / 10.0)).sum();
            let measured = analysis::rms_db(&x, sr, s + 0.5, s + 3.0);
            let onset = analysis::onset(&x, sr, s, 0.25);
            let from = ((s * sr as f32) as usize).min(x.len());
            let to = (((s + 3.0) * sr as f32) as usize).clamp(from, x.len());
            group_rows.push(json!({
                "keys": name, "lowest_octave_sounding": sounding, "lowest_octave_keys": low.len(),
                "level_dbfs": measured, "solo_power_sum_dbfs": 10.0 * expected_power.max(1e-20).log10(),
                "onset": onset, "peak_dbfs": analysis::peak_dbfs(&x[from..to]),
            }));
        }
        let all = group_rows.iter().find(|g| g["keys"] == "all").cloned().unwrap_or(Value::Null);
        Ok(json!({
            "summary": {
                "all_147_lowest_octave_sounding": all["lowest_octave_sounding"], "of": all["lowest_octave_keys"],
                "level_vs_solo_sum_db": all["level_dbfs"].as_f64().zip(all["solo_power_sum_dbfs"].as_f64()).map(|(a, b)| a - b),
                "loud_stopped": loud_stopped,
            },
            "groups": group_rows,
            "guard_reference_db": guard_refs.iter().map(|(n, r)| json!({ "keys": n, "level_db": r })).collect::<Vec<_>>(),
            "solo": solo_db.iter().map(|s| json!({ "panel": cc::PANEL_NAMES[s.0], "key": s.1, "level_at_fundamental_dbfs": s.2, "rms_dbfs": s.3 })).collect::<Vec<_>>(),
            "coarse_semitones": [panels[0].coarse_semitones, panels[1].coarse_semitones, panels[2].coarse_semitones],
            "reading": "Only the lowest octave per panel is read key by key: above it every fundamental is a harmonic of a lower key. level_vs_solo_sum_db near 0 means the voices add as the solo levels predict; far under it, voices were dropped or the output compresses.",
        }))
    }

    /// LEFT CUTOFF by CC at 100 to 3000 messages a second, alternating around its base value
    /// and ending on it, sent in 5 ms batches as given (no dedupe). Per rate: the rate achieved,
    /// clicks, how long the sound takes to settle after the last message, and whether the edit
    /// buffer reads back the final value.
    fn limit_cc_flood(&mut self) -> anyhow::Result<Value> {
        let cut = ps3300_core::cc::panel::DLPF_CUTOFF;
        let v0 = self.base.patch().get(CcTarget::Panel(0), cut);
        let (lo, hi) = (v0.saturating_sub(10), (v0 + 10).min(127));
        let ch = self.note_channel(0);
        // The control: the final CC sent once, slowly, and the edit buffer read back. The synth
        // maps a CC to 10 bits with its own map, not the codec's, so this read-back, not the
        // codec's image, is what each rate's must equal.
        self.send_raw_messages(&[messages::control_change(ch, cut, v0).to_vec()])?;
        settle(self.io, Duration::from_millis(600));
        let control = self.io.read_edit_buffer(READ_BACK_TIMEOUT).map_err(|e| self.send_error(e))?.and_then(|raw| sysex::dump_image(&raw).map(|(_, i)| i));
        let control_from = if control.is_some() { "read back after one slow CC" } else { "the codec's image (the control read-back did not answer)" };
        let want_img = control.unwrap_or_else(|| {
            let mut w = self.base.clone();
            w.set_cc(CcTarget::Panel(0), cut, v0);
            w
        });
        let mut loud_stopped: Option<String> = None;
        self.io.start_recording().map_err(|e| anyhow!(e))?;
        let run = (|| -> anyhow::Result<FloodRows> {
            self.strike(&Notes::Chord)?;
            let t = self.io.now() + CHORD_SETTLE;
            let mut rows = Vec::new();
            if self.limit_wait(t)? {
                loud_stopped = Some("the chord before the first rate".into());
                return Ok(rows);
            }
            'rates: for rate in [100u32, 200, 500, 1000, 2000, 3000] {
                let start = self.io.now();
                let mut owed = 0.0f32;
                let mut k = 0usize;
                let mut sends = Vec::new();
                for b in 0u32..200 {
                    let want = start + Duration::from_millis(5) * b;
                    if self.limit_wait(want)? {
                        loud_stopped = Some(format!("{rate} a second"));
                        break 'rates;
                    }
                    owed += rate as f32 * 0.005;
                    let n = owed.floor() as usize;
                    owed -= n as f32;
                    if n == 0 {
                        continue;
                    }
                    let msgs: Vec<Vec<u8>> = (0..n).map(|i| messages::control_change(ch, cut, if (k + i).is_multiple_of(2) { lo } else { hi }).to_vec()).collect();
                    k += n;
                    let at = self.send_raw_messages(&msgs)?;
                    sends.push((at, n));
                }
                let at = self.send_raw_messages(&[messages::control_change(ch, cut, v0).to_vec()])?;
                sends.push((at, 1));
                let t = self.io.now() + Duration::from_millis(600);
                let loud = self.limit_wait(t)?;
                let mut rb = self.read_back(&want_img)?;
                let (kept, other) = flood_kept(&rb, CcTarget::Panel(0), cut);
                rb["cutoff_kept"] = json!(kept);
                rb["other_offsets_changed"] = json!(other);
                rows.push((rate, sends, rb));
                if loud {
                    loud_stopped = Some(format!("after {rate} a second"));
                    break;
                }
            }
            self.release(&Notes::Chord)?;
            Ok(rows)
        })();
        if run.is_err() {
            self.io.panic();
        }
        let rec = self.io.stop_recording().map_err(|e| anyhow!(e))?;
        let rows = run?;
        let (x, sr) = decimate(rec.samples, rec.sample_rate);
        let secs = |t: Instant| t.saturating_duration_since(rec.started).as_secs_f32();
        let out: Vec<Value> = rows
            .iter()
            .map(|(rate, sends, rb)| {
                let (f, l) = (sends.first().map_or(0.0, |s| secs(s.0)), sends.last().map_or(0.0, |s| secs(s.0)));
                let n: usize = sends.iter().map(|s| s.1).sum();
                let at: Vec<f32> = sends.iter().map(|s| secs(s.0)).collect();
                json!({
                    "rate_asked": rate, "messages": n, "achieved_rate": (l > f).then(|| n as f32 / (l - f)),
                    "clicks": analysis::clicks(&x, sr, f, l + 0.05, &at), "settle_ms": analysis::settle_ms(&x, sr, l, l + 0.6),
                    "read_back": rb,
                })
            })
            .collect();
        Ok(json!({
            "summary": {
                "rates": out.iter().map(|r| json!({ "asked": r["rate_asked"], "achieved": r["achieved_rate"], "final_value_kept": r["read_back"]["cutoff_kept"], "other_bytes_changed": r["read_back"]["other_offsets_changed"] })).collect::<Vec<_>>(),
                "loud_stopped": loud_stopped,
            },
            "rates": out, "cc": cut, "values": [lo, hi], "final": v0, "expected_from": control_from,
            "reading": "achieved_rate counts messages handed to the MIDI worker per second of sending; the worker sends each 5 ms batch at its next 10 ms tick. A final value kept means CUTOFF's two bytes in the edit buffer after the flood equal those read back after the final CC sent once, slowly, before it (the synth's own CC map, not the codec's). other_bytes_changed lists every other offset that differs from that read-back.",
        }))
    }
}

/// Run the probe on the hardware: the spike module's refusals have passed and the engine is
/// connected with the mode detected.
pub fn run_on_engine(engine: Arc<Engine>, abort: Arc<AtomicBool>, app_port: u16, audio_input: Option<String>, audio_channel: u16, cfg: &ProbeConfig) -> anyhow::Result<ProbeOutcome> {
    let mut io = EngineIo::new(engine, abort, app_port, audio_input, audio_channel, cfg.limit);
    run_probe(&mut io, cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_midi::{EngineConfig, FakeSynth};
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    const SR: u32 = 16_000;

    /// A scheduled event in a fake run, at a virtual time from its start.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Event {
        CtrlC,
        Panic,
        Takeover,
        AppAppears,
        RustPanic,
        /// Unplugged for this long.
        Unplug(Duration),
        LoseAudio,
    }

    type Effect = Box<dyn Fn(&ProgramImage) -> ([f32; 3], f32)>;
    /// (channel, key, on, off)
    type HeldNote = (u8, u8, Duration, Option<Duration>);

    /// The tests' ProbeIo: the real engine against a `FakeSynth`, a simulated clock, and audio
    /// rendered from the notes and dumps sent: a sawtooth-like tone per held key at the pitch
    /// the image in the edit buffer gives it, with a 60 ms attack and an 80 ms release. `effect`
    /// maps the edit buffer to a detune per panel (cents) and a gain, for planting a hidden
    /// parameter.
    struct FakeIo {
        engine: Arc<Engine>,
        fake: FakeSynth,
        watch: Watch,
        abort: Arc<AtomicBool>,
        origin: Instant,
        offset: Duration,
        events: Vec<(Duration, Event)>,
        unplugged_until: Option<Duration>,
        listener: Option<std::net::TcpListener>,
        app_port: u16,
        images: Vec<(Duration, ProgramImage)>,
        notes: RefCell<Vec<HeldNote>>,
        recording: Option<Duration>,
        lose_audio: bool,
        effect: Effect,
        /// Pitch bend: when set, the bend range in semitones each channel starts at, and the
        /// bends, RPN 0 changes and CC 7 values sent, as (when, channel, value).
        bend_range: Option<u8>,
        bends: Vec<(Duration, u8, u16)>,
        ranges: Vec<(Duration, u8, u8)>,
        rpn_select: [(u8, u8); 16],
        /// CC 7 = 127 multiplies the level by this (a CC the synth turns into gain).
        cc7_loud_gain: Option<f32>,
        volumes: Vec<(Duration, u8, u8)>,
        /// Loading any dump detunes every panel by this for 0.8 s.
        dump_bump_cents: f32,
        /// The synth stops answering the edit-buffer request on its Global channel while the
        /// edit buffer holds this (offset, value); with the channel, for good after that, and
        /// it then answers only there.
        deaf_on: Option<(usize, u8)>,
        deaf_for_good: Option<u8>,
        deaf: bool,
        /// Ctrl-C the moment this message is sent.
        abort_on_message: Option<Vec<u8>>,
        /// LEFT CUTOFF by CC is applied to the edit buffer with the fake's own 7-to-10-bit map
        /// (8 v + 5), which is not the codec's.
        own_cc_map: bool,
        /// Every LEFT CUTOFF CC after the first (the flood's slow control) sets this byte of the
        /// edit buffer to 1, as the synth did to LEFT block byte 4 in run
        /// archaeology-1797108252465.
        flood_sets_byte: Option<usize>,
        cutoff_ccs: usize,
        /// LEFT is silent while this byte of the edit buffer has bit 7 set: a gate, at once.
        left_gate_byte: Option<usize>,
    }

    impl FakeIo {
        fn new(r1: &ProgramImage, effect: Effect, events: Vec<(Duration, Event)>) -> Self {
            let fake = FakeSynth::new();
            fake.set_edit_buffer(r1.clone());
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            let abort = Arc::new(AtomicBool::new(false));
            // A free port nothing listens on, until AppAppears binds it.
            let app_port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let watch = Watch::new(engine.clone(), abort.clone(), Some(app_port), Duration::from_secs(3600));
            FakeIo {
                engine,
                fake,
                watch,
                abort,
                origin: Instant::now(),
                offset: Duration::ZERO,
                events,
                unplugged_until: None,
                listener: None,
                app_port,
                images: vec![(Duration::ZERO, r1.clone())],
                notes: RefCell::new(Vec::new()),
                recording: None,
                lose_audio: false,
                effect,
                bend_range: None,
                bends: Vec::new(),
                ranges: Vec::new(),
                rpn_select: [(127, 127); 16],
                cc7_loud_gain: None,
                volumes: Vec::new(),
                dump_bump_cents: 0.0,
                deaf_on: None,
                deaf_for_good: None,
                deaf: false,
                abort_on_message: None,
                own_cc_map: false,
                flood_sets_byte: None,
                cutoff_ccs: 0,
                left_gate_byte: None,
            }
        }

        /// Whether the synth ignores an edit-buffer request on its Global channel now.
        fn is_deaf(&mut self) -> bool {
            if let Some((at, v)) = self.deaf_on
                && self.image_at(self.offset).as_bytes()[at] == v
            {
                self.deaf = true;
                return true;
            }
            self.deaf && self.deaf_for_good.is_some()
        }

        /// The latest (when, channel, value) at or before `t` on `ch`.
        fn latest<T: Copy>(events: &[(Duration, u8, T)], ch: u8, t: Duration) -> Option<T> {
            events.iter().rev().find(|e| e.1 == ch && e.0 <= t).map(|e| e.2)
        }

        /// The bend on `ch` at `t`, cents.
        fn bend_cents(&self, ch: u8, t: Duration) -> f32 {
            let Some(start) = self.bend_range else { return 0.0 };
            let range = Self::latest(&self.ranges, ch, t).unwrap_or(start);
            let v = Self::latest(&self.bends, ch, t).unwrap_or(plan::BEND_CENTRE);
            (f32::from(v) - 8192.0) / 8192.0 * f32::from(range) * 100.0
        }

        fn is_unplugged(&self) -> bool {
            self.unplugged_until.is_some_and(|u| self.offset < u)
        }

        fn fire(&mut self) {
            let due: Vec<Event> = self.events.iter().filter(|(t, _)| *t <= self.offset).map(|e| e.1).collect();
            self.events.retain(|(t, _)| *t > self.offset);
            for e in due {
                match e {
                    Event::CtrlC => self.abort.store(true, Ordering::SeqCst),
                    Event::Panic => self.engine.stop_and_panic(),
                    Event::Takeover => {
                        self.engine.window_took_control("a knob in the test window");
                    }
                    Event::AppAppears => self.listener = Some(std::net::TcpListener::bind(("127.0.0.1", self.app_port)).unwrap()),
                    Event::RustPanic => panic!("a test panic mid-run"),
                    Event::Unplug(d) => self.unplugged_until = Some(self.offset + d),
                    Event::LoseAudio => self.lose_audio = true,
                }
            }
        }

        fn image_at(&self, t: Duration) -> &ProgramImage {
            &self.images.iter().rev().find(|(at, _)| *at <= t).unwrap_or(&self.images[0]).1
        }

        /// Render [from, to) at SR.
        fn render(&self, from: Duration, to: Duration) -> Vec<f32> {
            let n = ((to.saturating_sub(from)).as_secs_f64() * f64::from(SR)) as usize;
            let mut out = vec![0f32; n];
            // Only the notes sounding somewhere in [from, to): the all-keys limit leaves hundreds.
            let notes: Vec<HeldNote> = self.notes.borrow().iter().copied().filter(|n| n.2 < to && n.3.is_none_or(|o| o + Duration::from_millis(80) > from)).collect();
            let chunk = (SR / 100) as usize;
            let mut seed = 0x9E37_79B9u32 ^ (from.as_millis() as u32);
            for c0 in (0..n).step_by(chunk) {
                let t_chunk = from + Duration::from_secs_f64(c0 as f64 / f64::from(SR));
                let img = self.image_at(t_chunk);
                let panels = SemanticPatch::from_hardware(&img.patch()).panels;
                let (mut detune, mut gain) = (self.effect)(img);
                let last_dump = self.images.iter().rev().find(|(at, _)| *at <= t_chunk).map_or(Duration::ZERO, |d| d.0);
                if self.images.len() > 1 && t_chunk.saturating_sub(last_dump) < Duration::from_millis(800) {
                    detune = detune.map(|d| d + self.dump_bump_cents);
                }
                if let Some(g) = self.cc7_loud_gain
                    && Self::latest(&self.volumes, 0, t_chunk) == Some(127)
                {
                    gain *= g;
                }
                let bent: [f32; 3] = std::array::from_fn(|ch| self.bend_cents(ch as u8, t_chunk));
                let left_gated = self.left_gate_byte.is_some_and(|at| img.as_bytes()[at] & 0x80 != 0);
                for (i, sample) in out.iter_mut().enumerate().take((c0 + chunk).min(n)).skip(c0) {
                    let t = from.as_secs_f32() + i as f32 / SR as f32;
                    let mut v = 0.0f32;
                    for &(ch, key, on, off) in notes.iter() {
                        let (on, off) = (on.as_secs_f32(), off.map(|d| d.as_secs_f32()));
                        if t < on {
                            continue;
                        }
                        let env_on = ((t - on) / 0.06).min(1.0);
                        let env = match off {
                            Some(o) if t >= o => (env_on * (1.0 - (t - o) / 0.08)).max(0.0),
                            _ => env_on,
                        };
                        if env <= 0.0 {
                            continue;
                        }
                        let p = usize::from(ch.min(2));
                        if p == 0 && left_gated {
                            continue;
                        }
                        let hz = plan::sounding_hz(key, &panels[p]) * 2f32.powf((detune[p] + bent[p]) / 1200.0);
                        // Free-running, as the synth's divider-fed oscillators: a key does not
                        // reset the phase, so the panels' relative phase drifts as on hardware.
                        let phase = hz * t;
                        for k in 1..=6 {
                            v += env * 0.05 / k as f32 * (std::f32::consts::TAU * k as f32 * phase).sin();
                        }
                    }
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    *sample = v * gain + 1e-4 * ((seed as f32 / u32::MAX as f32) * 2.0 - 1.0);
                }
            }
            out
        }

        /// Ask the fake engine for the edit buffer, on `channel` or the Global channel.
        fn read_on(&mut self, channel: Option<u8>) -> Result<Option<Vec<u8>>, String> {
            let asked = Instant::now();
            match channel {
                Some(c) => self.engine.request_current_dump_on(c)?,
                None => self.engine.try_request_current_dump()?,
            }
            let expected = channel.unwrap_or_else(|| self.layout().global_channel);
            while asked.elapsed() < Duration::from_secs(2) {
                if let Some(raw) = reply_on_since(&self.engine, expected, asked) {
                    self.offset += Duration::from_millis(30);
                    return Ok(Some(raw));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Ok(None)
        }

        fn wait<R>(&self, rx: std::sync::mpsc::Receiver<ps3300_midi::SentAt>, r: R) -> Result<R, String> {
            rx.recv_timeout(Duration::from_secs(2)).map_err(|_| "worker".to_string())?.map(|_| r)
        }
    }

    impl ProbeIo for FakeIo {
        fn layout(&self) -> WireLayout {
            WireLayout::default()
        }
        fn now(&self) -> Instant {
            self.origin + self.offset
        }
        fn tick(&mut self, d: Duration) {
            self.offset += d.max(Duration::from_millis(1));
            self.fire();
        }
        fn send_dump(&mut self, msg: Vec<u8>) -> Result<Instant, String> {
            if self.is_unplugged() {
                return Err("no synth connected".into());
            }
            let rx = self.engine.send_edit_buffer_dump(msg.clone())?;
            self.wait(rx, ())?;
            if let Some((_, img)) = sysex::dump_image(&msg) {
                self.images.push((self.offset, img));
            }
            Ok(self.now())
        }
        fn send_messages(&mut self, msgs: &[Vec<u8>]) -> Result<Instant, String> {
            if self.is_unplugged() {
                return Err("no synth connected".into());
            }
            let rx = self.engine.send_probe_messages(msgs)?;
            self.wait(rx, ())?;
            if self.abort_on_message.as_ref().is_some_and(|a| msgs.contains(a)) {
                self.abort.store(true, Ordering::SeqCst);
            }
            if self.own_cc_map
                && let Some(m) = msgs.iter().rfind(|m| m.len() == 3 && m[0] == 0xB0 && m[1] == cc::panel::DLPF_CUTOFF)
                && let Some(mut img) = self.fake.edit_buffer()
            {
                img.set_ten_bit(CcTarget::Panel(0), cc::panel::DLPF_CUTOFF, u16::from(m[2]) * 8 + 5);
                self.cutoff_ccs += 1;
                if let Some(at) = self.flood_sets_byte.filter(|_| self.cutoff_ccs > 1) {
                    img = img.with_byte(at, 1).unwrap_or(img);
                }
                self.fake.set_edit_buffer(img);
            }
            let t = self.offset;
            let mut notes = self.notes.borrow_mut();
            for m in msgs {
                let ch = m[0] & 0x0F;
                match m[0] & 0xF0 {
                    0x90 if m[2] > 0 => notes.push((ch, m[1], t, None)),
                    0x80 | 0x90 => {
                        for n in notes.iter_mut().filter(|n| n.0 == ch && n.1 == m[1] && n.3.is_none()) {
                            n.3 = Some(t);
                        }
                    }
                    0xE0 => self.bends.push((t, ch, u16::from(m[1]) | u16::from(m[2]) << 7)),
                    0xB0 => match m[1] {
                        7 => self.volumes.push((t, ch, m[2])),
                        101 => self.rpn_select[usize::from(ch)].0 = m[2],
                        100 => self.rpn_select[usize::from(ch)].1 = m[2],
                        6 if self.rpn_select[usize::from(ch)] == (0, 0) => self.ranges.push((t, ch, m[2])),
                        _ => {}
                    },
                    _ => {}
                }
            }
            Ok(self.now())
        }
        fn read_edit_buffer(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
            if self.is_unplugged() {
                return Ok(None);
            }
            if self.is_deaf() {
                self.offset += timeout;
                return Ok(None);
            }
            self.read_on(None)
        }
        fn read_edit_buffer_on(&mut self, channel: u8, timeout: Duration) -> Result<Option<Vec<u8>>, String> {
            if self.is_unplugged() || (self.is_deaf() && self.deaf_for_good != Some(channel)) {
                self.offset += timeout;
                return Ok(None);
            }
            self.read_on(Some(channel))
        }
        fn panic(&mut self) {
            self.watch.panic();
            let t = self.offset;
            for n in self.notes.borrow_mut().iter_mut().filter(|n| n.3.is_none()) {
                n.3 = Some(t);
            }
        }
        fn interrupt(&mut self) -> Option<String> {
            let now = self.now();
            self.watch.interrupt(now)
        }
        fn connected(&mut self) -> bool {
            !self.is_unplugged()
        }
        fn start_recording(&mut self) -> Result<(), String> {
            self.recording = Some(self.offset);
            Ok(())
        }
        fn live_level(&mut self, last: Duration) -> Option<(f32, f32)> {
            self.recording?;
            let x = self.render(self.offset.saturating_sub(last), self.offset);
            Some((analysis::peak_dbfs(&x), analysis::rms_db(&x, 1, 0.0, x.len() as f32)?))
        }
        fn stop_recording(&mut self) -> Result<Recorded, String> {
            let from = self.recording.take().ok_or("not recording")?;
            let lost = std::mem::take(&mut self.lose_audio);
            Ok(Recorded { samples: self.render(from, self.offset), sample_rate: SR, started: self.origin + from, lost_audio: lost })
        }
    }

    impl Drop for FakeIo {
        fn drop(&mut self) {
            self.engine.shutdown();
        }
    }

    fn r1() -> ProgramImage {
        // An R1 with its unmapped bytes zero but three, and its names and texts set.
        let mut b = *ps3300_midi::fake_synth::filled_image(31, "Init Program").as_bytes();
        for (o, byte) in b.iter_mut().enumerate() {
            if sysex::byte_class(o) == Some(sysex::ByteClass::Unmapped) {
                *byte = 0;
            }
        }
        b[4] = 2;
        b[64 + 140] = 7;
        b[448 + 26] = 3;
        let img = ProgramImage::from_bytes(&b).unwrap();
        // A sound under the saver whatever the fill gave, darker than the base so R1 and the
        // base differ and a restore of the wrong one shows.
        let mut img = img.with_patch(&plan::base_patch(&img.patch()));
        for p in 0..3 {
            assert!(img.set_cc(CcTarget::Panel(p), cc::panel::DLPF_CUTOFF, 40));
        }
        assert_ne!(img, plan::base_image(&img));
        img
    }

    fn config(dir: &Path, sections: Vec<Section>, only: &'static [&'static str]) -> ProbeConfig {
        ProbeConfig { sections, limit: Duration::from_secs(3600), out_root: dir.to_path_buf(), only: Some(Box::new(move |id: &str| only.contains(&id))) }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = ps3300_core::test_dir::fresh(&format!("archaeology-{name}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn no_effect() -> Effect {
        Box::new(|_| ([0.0; 3], 1.0))
    }

    /// LEFT-024 is the planted byte; its neighbours are plain unmapped bytes.
    const BYTES: &[&str] = &["bytes/LEFT-024", "bytes/LEFT-025", "bytes/CENTER-005"];

    fn assert_restored(io: &FakeIo, r1: &ProgramImage) {
        assert_eq!(io.fake.edit_buffer().as_ref().map(|b| b.diff(r1)), Some(vec![]), "the fake's edit buffer is R1 byte for byte");
        assert!(io.fake.program_writes().is_empty(), "no program dump (4Dh) reached the synth");
        for m in io.fake.received() {
            if let Ok(k) = sysex::KorgExclusive::decode(&m, 3) {
                assert_ne!(k.function, sysex::FUNC_PROGRAM_DUMP, "no 4Dh was ever sent");
            }
            assert_ne!(m.first().map(|b| b & 0xF0), Some(0xC0), "no program change was sent");
        }
        let received = io.fake.received();
        let last_on = received.iter().rposition(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0);
        let last_all_off = received.iter().rposition(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == cc::CC_ALL_NOTES_OFF);
        if let Some(on) = last_on {
            assert!(last_all_off.is_some_and(|off| off > on), "every note released: All Notes Off after the last note-on");
        }
    }

    /// A clean run of three byte items: the fake's edit buffer ends as R1 byte for byte, no 4Dh
    /// or program change is sent, the notes are released, and every item and the summary are
    /// written with the manifest closed. Seen failing with `finish` sending the base in place of
    /// R1 ("the fake's edit buffer is R1 byte for byte": offsets 112, 113, 304, 305, 496, 497,
    /// the three CUTOFFs, differed).
    #[test]
    fn a_run_leaves_the_edit_buffer_as_it_found_it() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        let dir = temp_dir("clean");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        assert_restored(&io, &r1);
        assert_eq!(out.summary["restore"]["read_back_equals_r1"], true, "{}", out.summary["restore"]);
        assert_eq!(out.summary["aborted"], Value::Null, "{}", out.summary["aborted"]);
        for id in BYTES {
            let doc = read_json(&out.dir.join("items").join(format!("{id}.json"))).expect("item written");
            assert!(doc["effect"].as_f64().unwrap() < 1.0, "{id}: {}", doc["effect"]);
            assert_eq!(doc["put_back_read_back"]["equals_sent"], true, "{id} put back");
            assert!(doc["steps"].as_array().unwrap().iter().all(|s| s["read_back"]["equals_sent"] == true), "the fake keeps every byte");
        }
        assert_eq!(read_json(&out.dir.join("manifest.json")).unwrap()["in_progress"], false);
        assert_eq!(std::fs::read(out.dir.join("r1.syx")).unwrap(), sysex::current_dump_image(0, &r1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A byte planted to detune LEFT by 8 cents when it is not zero is found, ranked first,
    /// confirmed on the second pass, and read as LEFT's pitch going up; its neighbours show no
    /// effect. Seen failing with each step scored as its own before-baseline
    /// (`effect_verdict(bm, am, bm, ..)`): the top metric read "attack_ms", not "L.pitch_c".
    #[test]
    fn a_planted_detune_is_found_ranked_and_confirmed() {
        let r1 = r1();
        let at = 448 + 24;
        let mut io = FakeIo::new(&r1, Box::new(move |img: &ProgramImage| ([if img.as_bytes()[at] != 0 { 8.0 } else { 0.0 }, 0.0, 0.0], 1.0)), Vec::new());
        let dir = temp_dir("planted");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        let ranked = out.summary["ranked"].as_array().unwrap();
        assert_eq!(ranked.len(), 1, "{ranked:?}");
        assert_eq!(ranked[0]["id"], "bytes/LEFT-024");
        assert_eq!(ranked[0]["confirmed"], true, "{}", ranked[0]);
        assert_eq!(ranked[0]["top_metric"], "L.pitch_c");
        let doc = read_json(&out.dir.join("items/bytes/LEFT-024.json")).unwrap();
        let delta = doc["steps"][0]["verdict"]["changes"][0]["delta"].as_f64().unwrap();
        assert!((delta - 8.0).abs() < 1.5, "LEFT read {delta:.2} c up");
        assert!(out.dir.join("wav/bytes_LEFT-024.wav").is_file(), "the take of a found item is kept");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When the stop events below fire: inside the byte batch, past the preflight's nine
    /// baselines (about 14.5 s).
    const MID_RUN: Duration = Duration::from_secs(27);

    /// A stop mid-item ends the run at once with R1 back byte for byte and every note released:
    /// Ctrl-C, a PANIC from elsewhere, the window taking control, the app appearing on its port,
    /// and a Rust panic. Seen failing with the drop guard's R1 send removed (the Rust panic left
    /// a probe image in: "the fake's edit buffer is R1 byte for byte", 7 offsets) and with
    /// `finish` skipped when the run stopped (Ctrl-C, PANIC, takeover and the app appearing:
    /// "read_back_equals_r1" was null).
    ///
    /// The ways a run ends are one test each, the `every_way_the_run_ends_puts_r1_back_*` tests,
    /// so they run in parallel: as one test the nine runs went in series and were the suite's
    /// critical path. Each test gets its own folder: two tests sharing one at the same
    /// millisecond would resume each other's run.
    fn a_stop_mid_item_puts_r1_back(event: Event) {
        let r1 = r1();
        let mid = MID_RUN;
        let mut io = FakeIo::new(&r1, no_effect(), vec![(mid, event)]);
        let dir = temp_dir(&format!("stop-{event:?}"));
        let cfg = config(&dir, vec![Section::Bytes], BYTES);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_probe(&mut io, &cfg)));
        match (event, res) {
            (Event::RustPanic, Err(_)) => {}
            (Event::RustPanic, Ok(_)) => panic!("the test panic did not fire"),
            (_, Ok(Ok(out))) => {
                let why = out.summary["aborted"].as_str().unwrap_or_default().to_string();
                let want = match event {
                    Event::CtrlC => "Ctrl-C",
                    Event::Panic => "PANIC",
                    Event::Takeover => "window took control",
                    Event::AppAppears => "answers on 127.0.0.1",
                    _ => unreachable!(),
                };
                assert!(why.contains(want), "{event:?}: {why}");
                assert!(io.offset < mid + Duration::from_secs(3), "{event:?} stopped at once, not at {:?}", io.offset);
                assert_eq!(out.summary["restore"]["read_back_equals_r1"], true, "{event:?}");
            }
            (_, other) => panic!("{event:?}: {other:?}"),
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_ctrl_c() {
        a_stop_mid_item_puts_r1_back(Event::CtrlC);
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_panic() {
        a_stop_mid_item_puts_r1_back(Event::Panic);
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_takeover() {
        a_stop_mid_item_puts_r1_back(Event::Takeover);
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_app_appears() {
        a_stop_mid_item_puts_r1_back(Event::AppAppears);
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_rust_panic() {
        a_stop_mid_item_puts_r1_back(Event::RustPanic);
    }

    /// A short unplug and lost audio mid-batch: the batch runs again, the run ends normally with
    /// all three items measured, no batch is scored on the take that lost audio, and R1 is back.
    /// Seen failing with `run_batch`'s reconnect arm off (short unplug: "aborted" read "the
    /// synth's MIDI port went away") and with its lost-audio rerun off (lost audio: "batch 0 was
    /// scored on the take that lost audio"; the run still measured all three items, so the
    /// batch check is the only one that sees it).
    fn a_lost_batch_is_rerun_and_the_run_finishes(event: Event) {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), vec![(MID_RUN, event)]);
        let dir = temp_dir(&format!("rerun-{event:?}"));
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        assert_eq!(out.summary["aborted"], Value::Null, "{event:?}: {}", out.summary["aborted"]);
        assert_eq!(out.summary["counts"]["bytes"]["measured"], 3, "{event:?}");
        let batches: Vec<Value> = std::fs::read_dir(out.dir.join("batches")).unwrap().flatten().filter_map(|e| read_json(&e.path())).collect();
        assert!(!batches.is_empty(), "{event:?}: no batch written");
        for b in &batches {
            assert_eq!(b["lost_audio"], false, "{event:?}: batch {} was scored on the take that lost audio", b["batch"]);
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_short_unplug() {
        a_lost_batch_is_rerun_and_the_run_finishes(Event::Unplug(Duration::from_secs(30)));
    }

    #[test]
    fn every_way_the_run_ends_puts_r1_back_lost_audio() {
        a_lost_batch_is_rerun_and_the_run_finishes(Event::LoseAudio);
    }

    /// Unplugged for longer than 10 minutes: the run ends, the restore cannot reach the synth,
    /// the manifest keeps in_progress, and the next start, with the synth back, resumes in the
    /// same folder and puts R1 back. Seen failing with `finish` skipped when the run stopped
    /// ("restore_failed" was null) and with `find_interrupted` returning None ("resumed in the
    /// same folder"). Two runs in series, the second reading the first's folder, so this one
    /// cannot be split.
    #[test]
    fn every_way_the_run_ends_puts_r1_back_unplugged_for_good() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), vec![(MID_RUN, Event::Unplug(Duration::from_secs(3600)))]);
        let dir = temp_dir("unplugged");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        assert!(out.summary["aborted"].as_str().unwrap().contains("10 minutes"), "{}", out.summary["aborted"]);
        assert_eq!(out.summary["restore"]["restore_failed"], true);
        assert_eq!(read_json(&out.dir.join("manifest.json")).unwrap()["in_progress"], true);
        let probe_image = io.fake.edit_buffer().unwrap();
        assert_ne!(probe_image, r1, "the synth still holds a probe image");
        drop(io);
        let mut next = FakeIo::new(&probe_image, no_effect(), Vec::new());
        let again = run_probe(&mut next, &config(&dir, vec![Section::Bytes], BYTES)).expect("resumed");
        assert_eq!(again.dir, out.dir, "resumed in the same folder");
        assert_restored(&next, &r1);
        assert_eq!(read_json(&again.dir.join("manifest.json")).unwrap()["in_progress"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run killed mid-way (the manifest says in_progress, the synth holds a probe image)
    /// is put right at the next start: R1 from r1.syx goes back first and reads back, the
    /// items already written are not run again, and the run ends with R1 in place. Seen
    /// failing with `find_interrupted` returning None (a new run started in a new folder,
    /// "archaeology-<ms>" against "archaeology-1", taking the probe image left in as its R1).
    #[test]
    fn a_killed_run_is_restored_and_resumed_at_the_next_start() {
        let r1 = r1();
        let dir = temp_dir("killed");
        let run = dir.join("archaeology-1");
        std::fs::create_dir_all(run.join("items/bytes")).unwrap();
        std::fs::write(run.join("r1.syx"), sysex::current_dump_image(0, &r1)).unwrap();
        write_json(&run.join("manifest.json"), &json!({ "probe": "archaeology", "started_ms": 1, "in_progress": true })).unwrap();
        write_json(&run.join("items/bytes/LEFT-024.json"), &json!({ "id": "bytes/LEFT-024", "effect": 0.0 })).unwrap();
        let left_in = plan::base_image(&r1).with_byte(448 + 24, 0xFF).unwrap();
        let mut io = FakeIo::new(&left_in, no_effect(), Vec::new());
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("resumed");
        assert_eq!(out.dir, run);
        assert_restored(&io, &r1);
        assert_eq!(out.summary["counts"]["bytes"]["measured"], 2, "the written item was skipped");
        let first_dump = io.fake.received().into_iter().find_map(|m| sysex::dump_image(&m).filter(|(slot, _)| slot.is_none()).map(|(_, i)| i));
        assert_eq!(first_dump, Some(r1.clone()), "R1 is the first image sent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A byte that makes the synth loud is put back at once and marked "loud, stopped"; the run
    /// goes on to the next item. Seen failing with the level guard's test made never true (the
    /// item ran all four values 32 dB up: "loud_stopped" false).
    #[test]
    fn a_loud_item_is_put_back_at_once_and_the_run_goes_on() {
        let r1 = r1();
        let at = 448 + 25;
        let mut io = FakeIo::new(&r1, Box::new(move |img: &ProgramImage| ([0.0; 3], if img.as_bytes()[at] != 0 { 40.0 } else { 1.0 })), Vec::new());
        let dir = temp_dir("loud");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        let doc = read_json(&out.dir.join("items/bytes/LEFT-025.json")).unwrap();
        assert_eq!(doc["loud_stopped"], true, "{}", doc["steps"]);
        assert_eq!(doc["steps"].as_array().unwrap().len(), 1, "stopped on its first value");
        assert!(read_json(&out.dir.join("items/bytes/CENTER-005.json")).is_some(), "the next item ran");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The probe refuses single-channel mode before it reads or sends anything. Seen failing
    /// with the refusal never taken (`unwrap_err` on an Ok: the run went through 3 items).
    #[test]
    fn single_channel_mode_is_refused() {
        struct Single(FakeIo);
        let r1 = r1();
        let mut io = Single(FakeIo::new(&r1, no_effect(), Vec::new()));
        impl ProbeIo for Single {
            fn layout(&self) -> WireLayout {
                WireLayout { global_channel: 0, multi_channel: false }
            }
            fn now(&self) -> Instant { self.0.now() }
            fn tick(&mut self, d: Duration) { self.0.tick(d) }
            fn send_dump(&mut self, m: Vec<u8>) -> Result<Instant, String> { self.0.send_dump(m) }
            fn send_messages(&mut self, m: &[Vec<u8>]) -> Result<Instant, String> { self.0.send_messages(m) }
            fn read_edit_buffer(&mut self, t: Duration) -> Result<Option<Vec<u8>>, String> { self.0.read_edit_buffer(t) }
            fn read_edit_buffer_on(&mut self, c: u8, t: Duration) -> Result<Option<Vec<u8>>, String> { self.0.read_edit_buffer_on(c, t) }
            fn panic(&mut self) { self.0.panic() }
            fn interrupt(&mut self) -> Option<String> { self.0.interrupt() }
            fn connected(&mut self) -> bool { self.0.connected() }
            fn start_recording(&mut self) -> Result<(), String> { self.0.start_recording() }
            fn live_level(&mut self, l: Duration) -> Option<(f32, f32)> { self.0.live_level(l) }
            fn stop_recording(&mut self) -> Result<Recorded, String> { self.0.stop_recording() }
        }
        let dir = temp_dir("single");
        let err = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).unwrap_err();
        assert!(err.to_string().contains("multi-channel"), "{err}");
        assert!(io.0.fake.received().iter().all(|m| sysex::dump_image(m).is_none()), "nothing was sent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Sawtooth-like voices at the chord's three pitches, each moved by its own cents.
    fn detuned_chord(cents: [f32; 3], secs: f32, sr: u32) -> (Vec<f32>, [f32; 3]) {
        let p = PanelParams { scale: ps3300_core::codec::OctaveFootage::Ft8, ..PanelParams::default() };
        let keys = plan::chord_keys().unwrap();
        let hz: [f32; 3] = std::array::from_fn(|i| plan::sounding_hz(keys[i], &p));
        let x = (0..(secs * sr as f32) as usize)
            .map(|n| {
                let t = n as f32 / sr as f32;
                (0..3).map(|i| (1..=8).map(|k| 0.05 / k as f32 * (std::f32::consts::TAU * hz[i] * 2f32.powf(cents[i] / 1200.0) * k as f32 * t).sin()).sum::<f32>()).sum()
            })
            .collect();
        (x, hz)
    }

    /// The preflight finds each panel where it really sounds: a synth 30 cents flat (as on
    /// 2026-12-12), 70 cents flat, and 30 flat with LEFT 25 further down, each within 2 cents.
    /// Seen failing with the shared scan left out (the offset fixed at 0): "[-70.0, -70.0,
    /// -70.0]: no reading".
    #[test]
    fn the_preflight_reads_each_panels_real_tuning() {
        let sr = 22_050;
        for want in [[-30.0, -30.0, -30.0], [-70.0, -70.0, -70.0], [-55.0, -30.0, -30.0]] {
            let (x, hz) = detuned_chord(want, 0.8, sr);
            let got = measured_tuning(&x, sr, 0.2, 0.7, &hz).unwrap_or_else(|| panic!("{want:?}: no reading"));
            for p in 0..3 {
                assert!((got[p] - want[p]).abs() < 2.0, "{want:?}: panel {p} read {:+.1} c", got[p]);
            }
        }
    }

    /// The scan as it was before all offsets read one spectrum, kept as the reference: each offset
    /// scored by three `harmonic_levels_db` calls, three FFTs of the span. The scores are computed once per
    /// offset here, not twice per comparison as the old scan did; a score is the same number
    /// either way. Returns the offset the old scan chose and every offset's score.
    fn tuning_offset_by_offset(x: &[f32], sr: u32, a: f32, b: f32, hz: &[f32; 3]) -> (Option<f32>, Vec<f32>) {
        let (span, step) = TUNING_SCAN_CENTS;
        let n = (span / step) as i32;
        let score = |o: f32| -> f32 {
            hz.iter().map(|f| analysis::harmonic_levels_db(x, sr, a, b, f * 2f32.powf(o / 1200.0), 1)[0].unwrap_or(-200.0)).sum()
        };
        let scores: Vec<f32> = (-n..=n).map(|i| score(i as f32 * step)).collect();
        let at = |o: f32| scores[((o / step) as i32 + n) as usize];
        ((-n..=n).map(|i| i as f32 * step).max_by(|p, q| at(*p).total_cmp(&at(*q))), scores)
    }

    /// The tuning scan computes the steady span's spectrum once, not once per offset
    /// and panel per comparison, so a call costs one FFT for the scan and one per panel's pitch.
    /// Seen failing with `tuning_offset`'s body put back to the old scan (a `score` closure of
    /// three `harmonic_levels_db` calls inside `max_by`'s comparison): 243 spectra, not 4.
    #[test]
    fn the_tuning_scan_takes_one_spectrum_of_its_span() {
        let (x, hz) = detuned_chord([-30.0, -30.0, -30.0], 0.8, 22_050);
        let before = analysis::SPECTRA.with(|c| c.get());
        let got = measured_tuning(&x, 22_050, 0.2, 0.7, &hz);
        let spectra = analysis::SPECTRA.with(|c| c.get()) - before;
        assert!(got.is_some(), "a clean chord reads");
        assert_eq!(spectra, 1 + 3, "measured_tuning computed {spectra} spectra of one span: one for the scan, one per panel's pitch");
    }

    /// The one-spectrum scan picks the offset the 240-FFT scan picked, bit for bit: on
    /// detuned chords, on a span too short to read (every score ties at the floor) and on
    /// silence. At least one case has the loudest score shared by more than one offset (a peak
    /// inside neighbouring offsets' 0.5 percent windows reads the same bin), so the tie rule is
    /// checked too, not only the sums. Seen failing with the last of equals made the first
    /// (`min_by` on the reversed comparison): the -30 cent chord chose -40 where the 240-FFT
    /// scan chose -20, the two ends of the offsets its peak ties over.
    #[test]
    fn the_tuning_scan_chooses_the_offset_the_per_offset_scan_chose() {
        // 8 kHz keeps the reference's 123 FFTs a case short; the scan's arithmetic is the same.
        let sr = 8_000;
        let mut tied = Vec::new();
        let mut check = |name: String, x: &[f32], hz: &[f32; 3], a: f32, b: f32| {
            let (got, (reference, scores)) = (tuning_offset(x, sr, a, b, hz), tuning_offset_by_offset(x, sr, a, b, hz));
            assert_eq!(got.map(f32::to_bits), reference.map(f32::to_bits), "{name}: {got:?} against the 240-FFT scan's {reference:?}");
            let top = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            if scores.iter().filter(|s| **s == top).count() > 1 {
                tied.push(name);
            }
        };
        for want in [[-30.0, -30.0, -30.0], [-70.0, -70.0, -70.0], [-55.0, -30.0, -30.0], [0.0, 0.0, 0.0], [12.5, 12.5, 40.0], [95.0, 95.0, 95.0]] {
            let (x, hz) = detuned_chord(want, 0.8, sr);
            check(format!("{want:?}"), &x, &hz, 0.2, 0.7);
            check(format!("{want:?}, 10 ms"), &x, &hz, 0.2, 0.21);
        }
        let (_, hz) = detuned_chord([0.0; 3], 0.1, sr);
        check("silence".into(), &vec![0.0f32; sr as usize], &hz, 0.2, 0.7);
        assert!(tied.iter().any(|n| !n.contains("10 ms") && n != "silence"), "no sounding chord tied for the loudest offset, so the tie rule went unchecked: {tied:?}");
    }

    /// The messages section runs end to end against the fake: bend, aftertouch and velocity,
    /// with nothing refused and R1 back; the CC flood ends on the base CUTOFF. The fake ignores
    /// bend, as the synth did on 2026-12-12, so no bend range is read and the RPN items never
    /// run: no RPN 0 is sent. Seen failing with the flood's last CC sent at its low value ("the
    /// flood ends on the base CUTOFF": 66 against 76), and with a bend of no effect read as range
    /// 0 (the RPN 0 item ran).
    #[test]
    fn the_messages_and_limits_sections_run_offline() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        let dir = temp_dir("messages");
        let only: &'static [&'static str] = &["messages/pitch-bend-ch1", "messages/aftertouch-channel", "messages/rpn0-bend-range", "limits/cc-flood"];
        let out = run_probe(&mut io, &config(&dir, vec![Section::Messages, Section::Limits], only)).expect("ran");
        assert_eq!(out.summary["aborted"], Value::Null, "{}", out.summary["aborted"]);
        for id in ["messages/pitch-bend-ch1", "messages/aftertouch-channel", "limits/cc-flood"] {
            assert!(out.dir.join("items").join(format!("{id}.json")).is_file(), "{id}");
        }
        assert!(!out.dir.join("items/messages/rpn0-bend-range.json").is_file(), "a bend with no effect reads no range, so RPN 0 is not run");
        let rpn0_selected = io.fake.received().windows(2).any(|w| w[0].len() == 3 && w[0][0] & 0xF0 == 0xB0 && w[0][1] == 101 && w[0][2] == 0 && w[1].len() == 3 && w[1][1] == 100 && w[1][2] == 0);
        assert!(!rpn0_selected, "RPN 0 was selected on the wire");
        let flood = read_json(&out.dir.join("items/limits/cc-flood.json")).unwrap();
        assert_eq!(flood["rates"].as_array().unwrap().len(), 6);
        // The fake does not apply CCs to its edit buffer, so the flood's own end is checked on
        // the wire: the last CUTOFF the synth was sent is the base's.
        let cut = cc::panel::DLPF_CUTOFF;
        let want = plan::base_image(&r1).patch().get(CcTarget::Panel(0), cut);
        let last = io.fake.received().into_iter().rfind(|m| m.len() == 3 && m[0] == 0xB0 | cc::PANEL_CHANNELS[0] && m[1] == cut);
        assert_eq!(last.map(|m| m[2]), Some(want), "the flood ends on the base CUTOFF");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The CC flood's "final value kept" compares the read-back with the edit buffer read after
    /// the same CC sent once, slowly: the fake applies LEFT CUTOFF CCs with its own 10-bit map,
    /// not the codec's, and every rate still reads as kept. Seen failing with the codec's image
    /// as the expected one ("100 a second: final value kept false").
    #[test]
    fn the_cc_flood_is_judged_against_the_synths_own_cc_map() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.own_cc_map = true;
        let dir = temp_dir("flood");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/cc-flood"])).expect("ran");
        let flood = read_json(&out.dir.join("items/limits/cc-flood.json")).unwrap();
        assert_eq!(flood["expected_from"], "read back after one slow CC");
        for r in flood["summary"]["rates"].as_array().unwrap() {
            assert_eq!(r["final_value_kept"], true, "{} a second: final value kept {}", r["asked"], r["final_value_kept"]);
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A flood that keeps CUTOFF but moves another byte reads as kept, with that byte named. In
    /// run archaeology-1797108252465 the synth set LEFT block byte 4 (offset 452) at every rate,
    /// 100 a second included, and the whole-image comparison read every rate as lost.
    #[test]
    fn the_cc_flood_judges_only_the_floods_own_bytes() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.own_cc_map = true;
        io.flood_sets_byte = Some(452);
        let dir = temp_dir("flood-other-byte");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/cc-flood"])).expect("ran");
        let flood = read_json(&out.dir.join("items/limits/cc-flood.json")).unwrap();
        for r in flood["summary"]["rates"].as_array().unwrap() {
            assert_eq!(r["final_value_kept"], true, "{} a second: final value kept {}", r["asked"], r["final_value_kept"]);
            assert_eq!(r["other_bytes_changed"], json!([452]), "{} a second", r["asked"]);
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The attack-gate limit reads a planted gate on LEFT as a gate: each set drops LEFT, each
    /// clear brings it back, CENTER does not move, and the struck hold stays silent. Without the
    /// plant it reads "unclear", not a gate.
    #[test]
    fn the_attack_gate_limit_tells_a_gate() {
        let hi = sysex::ten_bit_field(CcTarget::Panel(0), cc::panel::EM_ATTACK).unwrap().0 + 1;
        // The test fill leaves 0xFD there; the unit's R1 had 0x01.
        let mut b = *r1().as_bytes();
        b[hi] &= 0x7F;
        let r1 = ProgramImage::from_bytes(&b).unwrap();
        for planted in [true, false] {
            let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
            io.left_gate_byte = planted.then_some(hi);
            let dir = temp_dir("attack-gate");
            let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/attack-gate"])).expect("ran");
            let doc = read_json(&out.dir.join("items/limits/attack-gate.json")).unwrap();
            let want = if planted { "gate" } else { "unclear" };
            assert_eq!(doc["summary"]["verdict"], want, "planted {planted}: {} {} {}", doc["summary"], doc["edges"], doc["left_hz"]);
            if planted {
                for e in doc["edges"].as_array().unwrap() {
                    let c = &e["panels"][1];
                    let moved = (c["after_db"].as_f64().unwrap() - c["before_db"].as_f64().unwrap()).abs();
                    assert!(moved < 1.0, "CENTER moved {moved:.1} dB at {e}");
                    assert!(e["panels"][0]["change_ms"].as_f64().is_some_and(|ms| ms <= 150.0), "LEFT change time at {e}");
                }
            }
            assert_eq!(doc["offset"], json!(hi));
            assert_restored(&io, &r1);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// The armed-entry limit times the fake's entries: LEFT, silent while armed, steps in at the
    /// clear (the fake's key is long past its 60 ms attack), so it crosses within one window;
    /// CENTER rises over its 60 ms attack from the strike, half amplitude at 30 ms.
    #[test]
    fn the_armed_entry_limit_times_each_entry() {
        let at = ProgramImage::attack_hold_offset(0).unwrap();
        let mut b = *r1().as_bytes();
        b[at] &= 0x7F;
        let r1 = ProgramImage::from_bytes(&b).unwrap();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.left_gate_byte = Some(at);
        let dir = temp_dir("armed-entry");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/armed-entry"])).expect("ran");
        let doc = read_json(&out.dir.join("items/limits/armed-entry.json")).unwrap();
        let s = &doc["summary"];
        assert_eq!(s["cycles"], 5, "{s}");
        assert!(s["left_armed_vs_open_db_max"].as_f64().is_some_and(|d| d < -40.0), "{s}");
        let (le, ce) = (s["left_entry_ms"]["max"].as_f64().unwrap_or(f64::NAN), s["center_entry_ms"]["mean"].as_f64().unwrap_or(f64::NAN));
        assert!((-5.0..=25.0).contains(&le), "LEFT entry {le} ms: {s}");
        assert!((15.0..=50.0).contains(&ce), "CENTER entry {ce} ms: {s}");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hold_echo_limit_reads_each_panels_echo_and_level() {
        let mut b = *r1().as_bytes();
        for p in 0..3 {
            b[ProgramImage::attack_hold_offset(p).unwrap()] &= 0x7F;
        }
        let r1 = ProgramImage::from_bytes(&b).unwrap();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.left_gate_byte = Some(ProgramImage::attack_hold_offset(0).unwrap());
        let dir = temp_dir("hold-echo");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/hold-echo"])).expect("ran");
        let doc = read_json(&out.dir.join("items/limits/hold-echo.json")).unwrap();
        let s = &doc["summary"];
        assert_eq!(s["echo_kept_hold"], json!([true, true, true]), "{s}");
        // The fake silences LEFT only while LEFT's bit is set.
        assert_eq!(s["held"], json!([true, false, false]), "{s}");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_gate_verdict_reads_a_rise_as_a_slow_attack() {
        assert_eq!(gate_verdict(&[(-40.0, -95.0)], &[(-95.0, -40.5)], -40.0, -95.0, -60.0), "slow attack");
        assert_eq!(gate_verdict(&[(-40.0, -95.0)], &[(-95.0, -40.5)], -40.0, -95.0, -94.0), "gate");
        // 2026-12-13 on the unit: held keys did not move, keys struck with the bit set stayed out.
        assert_eq!(gate_verdict(&[(-38.5, -38.4), (-38.4, -38.4)], &[(-38.4, -38.4), (-38.4, -38.4)], -38.5, -109.0, -112.2), "silent at strike");
        assert_eq!(gate_verdict(&[(-40.0, -95.0)], &[(-95.0, -50.0)], -40.0, -95.0, -94.0), "unclear");
    }

    /// Every RPN 0 value sent on `ch`, in order: the data entry after RPN 0 is selected.
    fn rpn0_values(received: &[Vec<u8>], ch: u8) -> Vec<u8> {
        let mut sel = (127u8, 127u8);
        let mut out = Vec::new();
        for m in received.iter().filter(|m| m.len() == 3 && m[0] == 0xB0 | ch) {
            match m[1] {
                101 => sel.0 = m[2],
                100 => sel.1 = m[2],
                6 if sel == (0, 0) => out.push(m[2]),
                _ => {}
            }
        }
        out
    }

    /// On a synth whose bend range is 2 semitones (the extremes leave the pitch search), the
    /// range is read as 2 and RPN 0 is put back to 2, not 0, on every panel channel, by the item
    /// and again by the stop reset. Seen failing with the old reading of the 16383 step and the
    /// stop reset off ("RPN 0 sent on channel 1: [12, 1, 12, 1]": the top step read a
    /// neighbour's partial inside the 45 cent window and put back 1 semitone).
    #[test]
    fn a_two_semitone_bend_range_is_read_and_put_back() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.bend_range = Some(2);
        let dir = temp_dir("bend");
        let only: &'static [&'static str] = &["messages/pitch-bend-ch1", "messages/rpn0-bend-range"];
        let out = run_probe(&mut io, &config(&dir, vec![Section::Messages], only)).expect("ran");
        assert_eq!(out.summary["aborted"], Value::Null, "{}", out.summary["aborted"]);
        assert!(out.dir.join("items/messages/rpn0-bend-range.json").is_file(), "the RPN items ran");
        let received = io.fake.received();
        for ch in 0..3u8 {
            let sent = rpn0_values(&received, ch);
            assert_eq!(sent.last(), Some(&2), "RPN 0 sent on channel {}: {sent:?}", ch + 1);
            assert!(!sent.contains(&0), "RPN 0 sent on channel {}: {sent:?}", ch + 1);
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A run stopped mid-item (Ctrl-C while CC 64 sustain is at 127) sends, after PANIC and
    /// before R1, the item's own put-back and the channel reset: sustain off and every bend
    /// centred. Seen failing with the stop sending PANIC and R1 alone ("last sustain on
    /// channel 1: Some(127)").
    #[test]
    fn a_stop_mid_item_lifts_the_channel_state_the_image_does_not_hold() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.abort_on_message = Some(vec![0xB0, 64, 127]);
        let dir = temp_dir("sustain");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Ccs], &["cc/ch1-cc064"])).expect("ran");
        assert!(out.summary["aborted"].as_str().unwrap_or_default().contains("Ctrl-C"), "{}", out.summary["aborted"]);
        assert_eq!(out.summary["restore"]["channel_reset"]["sent"], true, "{}", out.summary["restore"]);
        let received = io.fake.received();
        let last_sustain = received.iter().rfind(|m| m.len() == 3 && m[0] == 0xB0 && m[1] == 64).map(|m| m[2]);
        assert_eq!(last_sustain, Some(0), "last sustain on channel 1: {last_sustain:?}");
        for ch in 0..3u8 {
            let last_bend = received.iter().rfind(|m| m.len() == 3 && m[0] == 0xE0 | ch).cloned();
            assert_eq!(last_bend, Some(vec![0xE0 | ch, 0x00, 0x40]), "bend centred on channel {}", ch + 1);
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A CC 7 that makes the synth loud at 127 trips the guard, which sends PANIC and puts CC 7
    /// back at 100; the baseline after the item is back at the level before it. Seen failing
    /// with the put-back at 127 ("aborted": "drift check: panel L is silent or its pitch is
    /// lost": the put-back kept the synth loud, the guard tripped again in the next baseline and
    /// PANIC left it silent).
    #[test]
    fn a_loud_volume_step_is_put_back_quieter() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.cc7_loud_gain = Some(40.0);
        let dir = temp_dir("cc7");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Ccs], &["cc/ch1-cc007"])).expect("ran");
        assert_eq!(out.summary["aborted"], Value::Null, "{}", out.summary["aborted"]);
        let doc = read_json(&out.dir.join("items/cc/ch1-cc007.json")).unwrap();
        assert_eq!(doc["loud_stopped"], true, "{}", doc["steps"]);
        let (before, after) = (doc["before_baseline"]["level_db"].as_f64().unwrap(), doc["after_baseline"]["level_db"].as_f64().unwrap());
        assert!(after <= before + 1.0, "after the item {after:.1} dB against {before:.1} before");
        let last = io.fake.received().into_iter().rfind(|m| m.len() == 3 && m[0] == 0xB0 && m[1] == 7).map(|m| m[2]);
        assert_eq!(last, Some(100));
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A byte that leaves the synth deaf to the edit-buffer request stops the whole run at once:
    /// the culprit (item, offset, value) is in the manifest, the next item never runs, and R1
    /// goes back. When the synth stays deaf on its Global channel and answers on channel 6,
    /// the scan finds it and R1 is sent and read back there. Seen failing with an unanswered
    /// read-back taken as a result and the batch going on ("aborted": "").
    #[test]
    fn a_byte_that_deafens_the_synth_stops_the_run_and_names_it() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.deaf_on = Some((448 + 25, 64));
        let dir = temp_dir("deaf");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        let why = out.summary["aborted"].as_str().unwrap_or_default().to_string();
        assert!(why.contains("bytes/LEFT-025") && why.contains("stopped answering"), "\"aborted\": {why:?}");
        let culprit = &read_json(&out.dir.join("manifest.json")).unwrap()["culprit"];
        assert_eq!((culprit["offset"].as_u64(), culprit["step"].as_str()), (Some(448 + 25), Some("0x40")), "{culprit}");
        assert!(!out.dir.join("items/bytes/CENTER-005.json").is_file(), "the run stopped at the culprit");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);

        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.deaf_on = Some((448 + 25, 64));
        io.deaf_for_good = Some(5);
        let dir = temp_dir("deaf-moved");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        let scan = &out.summary["restore"]["channel_scan"];
        assert_eq!((scan["answers_on_channel"].as_u64(), scan["read_back_equals_r1"].as_bool()), (Some(6), Some(true)), "{scan}");
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Loading a dump detunes the fake by 6 cents for 0.8 s whatever the dump holds; byte steps
    /// send a dump and so do their baselines, so no step's readings score it on the byte. The
    /// click flag is not checked: the fake's phase runs from time zero, so its pitch jump is a
    /// phase jump a real oscillator does not make. Seen failing with the baselines sending
    /// nothing ("bytes/LEFT-024 step \"0x01\" scored 3.2 on \"R.pitch_c\"").
    #[test]
    fn loading_a_dump_by_itself_is_not_scored_on_the_byte() {
        let r1 = r1();
        let mut io = FakeIo::new(&r1, no_effect(), Vec::new());
        io.dump_bump_cents = 6.0;
        let dir = temp_dir("bump");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).expect("ran");
        for id in BYTES {
            let doc = read_json(&out.dir.join("items").join(format!("{id}.json"))).expect("item written");
            for s in doc["steps"].as_array().unwrap() {
                let v = &s["verdict"];
                assert!(v["effect"].as_f64().unwrap() < 1.0, "{id} step {} scored {:.1} on {}", s["label"], v["effect"], v["top_metric"]);
            }
        }
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The all-keys limit holds 49 and then 147 keys without the chord's guard reference
    /// stopping it: while a group is held the guard reads against the power sum of its keys'
    /// solo levels. A guard trip inside a limit is written with "loud_stopped" and the run goes
    /// on. The fake plays the all-keys image at twice the base's gain (0.2 against 0.1), so the
    /// chord reference sits 22 dB under the 147 keys. Seen failing with the chord reference
    /// kept ("loud_stopped": "LEFT keys held").
    #[test]
    fn all_keys_is_guarded_against_its_own_sum() {
        let r1 = r1();
        let gain = |quiet: f32, keys: f32| -> Effect {
            Box::new(move |img: &ProgramImage| ([0.0; 3], if SemanticPatch::from_hardware(&img.patch()).mixer.ch1_volume < 0.5 { keys } else { quiet }))
        };
        let mut io = FakeIo::new(&r1, gain(0.1, 0.2), Vec::new());
        let dir = temp_dir("allkeys");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/all-keys"])).expect("ran");
        assert_eq!(out.summary["aborted"], Value::Null, "{}", out.summary["aborted"]);
        let doc = read_json(&out.dir.join("items/limits/all-keys.json")).unwrap();
        assert_eq!(doc["summary"]["loud_stopped"], Value::Null, "\"loud_stopped\": {}", doc["summary"]["loud_stopped"]);
        assert_eq!(doc["groups"].as_array().unwrap().len(), 4);
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);

        // Loud enough to clip: the limit stops, says where, and the run still ends cleanly.
        let mut io = FakeIo::new(&r1, gain(0.1, 3.0), Vec::new());
        let dir = temp_dir("allkeys-loud");
        let out = run_probe(&mut io, &config(&dir, vec![Section::Limits], &["limits/all-keys"])).expect("ran");
        assert_eq!(out.summary["aborted"], Value::Null, "{}", out.summary["aborted"]);
        let doc = read_json(&out.dir.join("items/limits/all-keys.json")).unwrap();
        assert!(doc["summary"]["loud_stopped"].is_string(), "{}", doc["summary"]);
        assert_restored(&io, &r1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A killed run is not resumed over an edit buffer someone loaded since: the buffer is
    /// saved as r0-<ms>.syx, the refusal names it and r1.syx, and nothing is sent. Seen failing
    /// with the check skipped: the stale R1 was sent over the new buffer and the run then
    /// stopped on "the edit buffer read back after sending the earlier run's R1 differs from it".
    #[test]
    fn a_resume_does_not_overwrite_a_buffer_loaded_since() {
        let r1 = r1();
        let dir = temp_dir("stale");
        let run = dir.join("archaeology-1");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("r1.syx"), sysex::current_dump_image(0, &r1)).unwrap();
        write_json(&run.join("manifest.json"), &json!({ "probe": "archaeology", "started_ms": 1, "in_progress": true })).unwrap();
        let mut theirs = ps3300_midi::fake_synth::filled_image(5, "Brass Pad");
        assert!(theirs.set_cc(CcTarget::Panel(1), cc::panel::DLPF_CUTOFF, 20));
        let mut io = FakeIo::new(&theirs, no_effect(), Vec::new());
        let err = run_probe(&mut io, &config(&dir, vec![Section::Bytes], BYTES)).unwrap_err().to_string();
        assert!(err.contains("r1.syx") && err.contains("r0-"), "{err}");
        let r0: Vec<PathBuf> = std::fs::read_dir(&run).unwrap().flatten().map(|e| e.path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("r0-")).collect();
        assert_eq!(r0.len(), 1);
        assert_eq!(sysex::dump_image(&std::fs::read(&r0[0]).unwrap()).map(|(_, i)| i), Some(theirs.clone()));
        assert!(io.fake.received().iter().all(|m| sysex::dump_image(m).is_none()), "nothing was sent");
        assert_eq!(io.fake.edit_buffer(), Some(theirs));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Attack and release are timed from when the release and strike left, not when they were
    /// planned; a batch with too few baselines is scored against the wider of its own noise and
    /// its section's pool. Seen failing with `StepLog::times` returning the planned moments
    /// ("released at 0.75 against 0.76").
    #[test]
    fn steps_are_timed_from_the_sent_moments_and_small_batches_use_the_pool() {
        let t0 = Instant::now();
        let e = StepLog {
            item: None, label: "x".into(), t0, released: Some(t0 + Duration::from_millis(760)), struck: Some(t0 + Duration::from_millis(1012)),
            hz: [None; 3], left_keys: Vec::new(), loud: false, read_back: None,
        };
        let t = e.times(|i| i.saturating_duration_since(t0).as_secs_f32());
        assert!((t.released - 0.76).abs() < 1e-4, "released at {:.2} against 0.76", t.released);
        assert!((t.struck - 1.012).abs() < 1e-4, "struck at {:.3}", t.struck);
        let own: Metrics = [("attack_ms".to_string(), 0.0f32), ("level_db".to_string(), 0.3)].into_iter().collect();
        let pool: Metrics = [("attack_ms".to_string(), 2.0f32), ("level_db".to_string(), 0.1)].into_iter().collect();
        let w = widen_sigma(own, &[&pool]);
        assert_eq!((w["attack_ms"], w["level_db"]), (2.0, 0.3));
    }

    #[test]
    fn a_delayed_41h_cannot_answer_the_next_scan_or_global_read() {
        for next in [Some(2), None] {
            let fake = FakeSynth::new();
            let image = r1();
            fake.set_edit_buffer(image.clone());
            fake.set_hold_replies(true);
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            engine.request_current_dump_on(1).unwrap();
            let asked = Instant::now();
            match next {
                Some(channel) => engine.request_current_dump_on(channel).unwrap(),
                None => engine.try_request_current_dump().unwrap(),
            }
            let expected = next.unwrap_or(engine.status().layout.global_channel);
            while fake.replies_held() < 2 && asked.elapsed() < READ_BACK_TIMEOUT {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(fake.replies_held(), 2);
            assert!(fake.release_reply(0));
            let delayed = wait_edit_buffer(&engine, 1, asked, READ_BACK_TIMEOUT).unwrap().unwrap();
            assert_eq!(delayed, sysex::current_dump_image(1, &image));
            assert!(reply_on_since(&engine, expected, asked).is_none(), "late channel 2 satisfied channel {}", expected + 1);
            assert!(fake.release_reply(0));
            let wanted = wait_edit_buffer(&engine, expected, asked, READ_BACK_TIMEOUT).unwrap().unwrap();
            assert_eq!(wanted, sysex::current_dump_image(expected, &image));
            engine.shutdown();
        }
    }

    /// The probe's edit-buffer reads on a stopped worker fail with why at once, on the Global
    /// channel and on another, instead of reading as a synth that did not answer. Seen failing
    /// with both requests through the fire-and-forget sends: each read waited out its timeout and
    /// came back Ok(None).
    #[test]
    fn the_probe_s_reads_on_a_stopped_worker_say_why() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        assert!(engine.shutdown(), "the worker ended");
        let mut io = EngineIo::new(engine, Arc::new(AtomicBool::new(false)), 0, None, 0, Duration::from_secs(60));
        let asked = Instant::now();
        let global = io.read_edit_buffer(Duration::from_millis(500));
        let other = io.read_edit_buffer_on(3, Duration::from_millis(500));
        let took = asked.elapsed();
        for (what, r) in [("Global channel", global), ("channel 4", other)] {
            assert!(r.as_ref().is_err_and(|why| why.contains("the MIDI worker has stopped")), "{what}: {r:?}");
        }
        assert!(took < Duration::from_millis(500), "said at once, not after {took:?}");
    }

    /// No file of the probe names the slot-writing calls. The needles are built so this file
    /// does not match itself. Seen failing with a comment naming the program-write call added to
    /// archaeology_plan.rs (the plan file named the call once against none allowed).
    #[test]
    fn the_probe_source_has_no_slot_write() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/spike");
        let needles = [concat!("program", "_dump"), concat!("write", "_program"), concat!("FUNC_PROGRAM", "_DUMP"), concat!("Slot", "Write")];
        let mut seen = BTreeMap::new();
        for f in ["archaeology.rs", "archaeology_plan.rs"] {
            let text = std::fs::read_to_string(dir.join(f)).unwrap();
            for n in needles {
                seen.insert((f, n), text.matches(n).count());
            }
        }
        // The tests' own assert_restored names the 4Dh function constant once, to check none went out.
        let allowed = |f: &str, n: &str| usize::from(f == "archaeology.rs" && n == concat!("FUNC_PROGRAM", "_DUMP"));
        for ((f, n), count) in seen {
            assert_eq!(count, allowed(f, n), "{f} names {n}");
        }
    }
}
