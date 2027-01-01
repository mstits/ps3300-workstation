//! Phase 0 hardware spikes: `ps3300 --spike <name> [--out <dir>]`.
//!
//! Each spike owns the synth's MIDI port and an audio input for a few
//! seconds, so it refuses to start while anything answers on the MCP port
//! (the workstation app owns the synth while it runs). It connects with the
//! engine adopting the synth's edit buffer (nothing is pushed at connect),
//! reads the edit buffer once (R1), runs, puts R1 back byte for byte and
//! reads it again to check, then writes a JSON result (and a WAV or .syx
//! files where it has them) to the output folder and one summary line to
//! stderr. Only the edit buffer is ever written: the engine's raw-dump path
//! refuses anything but a 41h edit-buffer dump, and no spike asks for a
//! program write.

mod analysis;
mod archaeology;
mod archaeology_plan;

use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, anyhow, bail};
use clap::ValueEnum;
use ps3300_audio::{Recorder, Recording, wav};
use ps3300_core::cc::{self, panel};
use ps3300_core::codec::{OctaveFootage, SgWaveform};
use ps3300_core::hardware::HardwarePatch;
use ps3300_core::semantic::SemanticPatch;
use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, ReceivedEditBuffer, SentAt, WireLayout, messages, sequencer, sysex};
use serde_json::{Value, json};

use analysis::{ByteDiff, Onset, image_diffs, region_counts, stats};

/// The spikes `--spike` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SpikeName {
    /// Edit buffer read, written back as read, written back after decode and encode: which bytes survive.
    ProgramRoundtrip,
    /// One held note while the same edit-buffer dump is sent at 1, 5, 10 and 20 Hz: clicks and retriggers.
    CurrentDumpStream,
    /// One held note while only the data entry LSB (CC 38) of COARSE steps: does the sound move.
    NrpnLsb,
    /// 20 short notes: time from note-on send to sound in the recording.
    Latency,
    /// The archaeology probe, all four sections: unmapped bytes, CCs, messages, limits (about 2 h).
    Archaeology,
    /// The archaeology probe's unmapped and spare bytes of the edit buffer only.
    ArchaeologyBytes,
    /// The archaeology probe's CCs outside the implementation chart only.
    ArchaeologyCcs,
    /// The archaeology probe's velocity, pitch bend, RPN, aftertouch and out-of-range notes only.
    ArchaeologyMessages,
    /// The archaeology probe's dump and CC rates and all keys at once only.
    ArchaeologyLimits,
    /// Hidden from `--help`: the SIGINT path of a spike with no synth and no audio, for the
    /// process tests (`signal_drill`). Runs only with `--no-midi`.
    #[value(hide = true)]
    SignalDrill,
}

impl SpikeName {
    pub fn label(self) -> &'static str {
        match self {
            Self::ProgramRoundtrip => "program-roundtrip",
            Self::CurrentDumpStream => "current-dump-stream",
            Self::NrpnLsb => "nrpn-lsb",
            Self::Latency => "latency",
            Self::Archaeology => "archaeology",
            Self::ArchaeologyBytes => "archaeology-bytes",
            Self::ArchaeologyCcs => "archaeology-ccs",
            Self::ArchaeologyMessages => "archaeology-messages",
            Self::ArchaeologyLimits => "archaeology-limits",
            Self::SignalDrill => "signal-drill",
        }
    }

    /// The archaeology sections this name runs; empty for the other spikes.
    pub fn archaeology_sections(self) -> Vec<archaeology_plan::Section> {
        use archaeology_plan::Section;
        match self {
            Self::Archaeology => Section::ALL.to_vec(),
            Self::ArchaeologyBytes => vec![Section::Bytes],
            Self::ArchaeologyCcs => vec![Section::Ccs],
            Self::ArchaeologyMessages => vec![Section::Messages],
            Self::ArchaeologyLimits => vec![Section::Limits],
            _ => Vec::new(),
        }
    }
}

pub struct SpikeOptions {
    pub name: SpikeName,
    pub out_dir: PathBuf,
    /// The MCP port the app listens on while it runs.
    pub port: u16,
    pub engine: EngineConfig,
    /// Audio input by name or part of it; `None` picks the microAUDIO.
    pub audio_input: Option<String>,
    /// Audio input channel, 0-based.
    pub audio_channel: u16,
    /// The archaeology probe's time limit; `None` takes `archaeology::DEFAULT_LIMIT`.
    pub max_minutes: Option<u32>,
    /// Archaeology item id prefixes to run; empty runs every item.
    pub only: Vec<String>,
}

/// How long the app check waits for a connection.
const APP_PROBE_TIMEOUT: Duration = Duration::from_millis(300);
/// How long to wait for the synth's port and the MIDI mode probe.
const READY_TIMEOUT: Duration = Duration::from_secs(12);
/// How long to wait for an edit-buffer dump after asking.
const DUMP_TIMEOUT: Duration = Duration::from_secs(2);
/// Time given to the synth to load an edit-buffer dump before the next step.
const LOAD_SETTLE: Duration = Duration::from_millis(300);
/// The panel every spike note plays: LEFT, panel 1 in MCP terms.
const SPIKE_PANEL: u8 = 0;

/// Whether anything accepts a TCP connection on 127.0.0.1:`port`.
pub fn app_is_listening(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from(([127, 0, 0, 1], port)), APP_PROBE_TIMEOUT).is_ok()
}

/// Why a spike may not start, if it may not.
pub fn refusal(port: u16, midi_enabled: bool) -> Option<String> {
    if app_is_listening(port) {
        return Some(format!(
            "something answers on 127.0.0.1:{port}; the workstation app owns the synth while it runs. Quit it, then run the spike"
        ));
    }
    if !midi_enabled {
        return Some("a spike talks to the synth; run it without --no-midi".into());
    }
    None
}

/// A known, steady sound on LEFT alone: sustain full, attack and release at
/// zero, no modulation, resonators and peak off, CENTER and RIGHT muted.
/// Everything else is kept from `base`.
pub fn spike_patch(base: &HardwarePatch, wave: SgWaveform, cutoff: f32) -> HardwarePatch {
    let mut sem = SemanticPatch::from_hardware(base);
    let p = &mut sem.panels[usize::from(SPIKE_PANEL)];
    p.sg_waveform = wave;
    p.scale = OctaveFootage::Ft8;
    p.fine_cents = 0.0;
    p.coarse_semitones = 0.0;
    p.sg_mod_on = false;
    p.cutoff_mod_on = false;
    p.amp_mod_on = false;
    p.reso_mg2_mod_on = false;
    p.reso_intensity = 0.0;
    p.cutoff = cutoff;
    p.peak = 0.0;
    p.expand = 0.0;
    p.kbd_filter_balance = 0.0;
    p.kbd_volume_balance = 0.0;
    p.em_attack = 0.0;
    p.em_decay = 1.0;
    p.em_sustain = 1.0;
    p.em_release = 0.0;
    sem.mixer.ch1_on = true;
    sem.mixer.ch2_on = false;
    sem.mixer.ch3_on = false;
    // Under the speaker saver's clamp of 100.
    sem.mixer.ch1_volume = 0.75;
    let mut hw = base.clone();
    sem.write_into(&mut hw);
    hw
}

/// Sounding frequency of `key` at 8' with COARSE and FINE at zero.
fn ft8_hz(key: u8) -> f32 {
    440.0 * 2f32.powf((f32::from(key) - 12.0 - 69.0) / 12.0)
}

/// What a spike produced, before it is written out.
struct Outcome {
    result: Value,
    recording: Option<Recording>,
    /// (file name suffix, bytes) for extra files such as .syx dumps.
    files: Vec<(String, Vec<u8>)>,
    summary: String,
}

/// Run one spike end to end. Returns once the files are written. `abort` is [`CtrlC::abort`]:
/// set, the spike stops at its next pause and puts the edit buffer back.
pub fn run(opts: SpikeOptions, abort: Arc<AtomicBool>) -> anyhow::Result<()> {
    if opts.name == SpikeName::SignalDrill {
        return signal_drill(&opts, abort);
    }
    if let Some(why) = refusal(opts.port, opts.engine.midi_enabled) {
        bail!(why);
    }
    std::fs::create_dir_all(&opts.out_dir).with_context(|| format!("create {}", opts.out_dir.display()))?;
    let started_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    // Touch CoreMIDI from the main thread first. Without this the engine thread's first port
    // list came back empty in spike mode (2026-12-09), while the GUI and list_ports saw the synth.
    let seen = ps3300_midi::ports::list_output_ports();
    tracing::info!(ports = ?seen, "MIDI output ports at spike start");
    let engine = Engine::start(EngineConfig { adopt_edit_buffer: true, ..opts.engine.clone() });
    let mut session = Session { engine: engine.clone(), abort, opts: &opts, layout: WireLayout::default() };
    let sections = opts.name.archaeology_sections();
    if !sections.is_empty() {
        let result = session.wait_ready().and_then(|_| {
            let cfg = archaeology::ProbeConfig {
                sections,
                limit: opts.max_minutes.map_or(archaeology::DEFAULT_LIMIT, |m| Duration::from_secs(u64::from(m) * 60)),
                out_root: opts.out_dir.clone(),
                only: (!opts.only.is_empty()).then(|| {
                    let ids = opts.only.clone();
                    Box::new(move |id: &str| ids.iter().any(|p| id.starts_with(p.as_str()))) as archaeology::ItemFilter
                }),
            };
            archaeology::run_on_engine(engine.clone(), session.abort.clone(), opts.port, opts.audio_input.clone(), opts.audio_channel, &cfg)
        });
        engine.stop_and_panic();
        std::thread::sleep(Duration::from_millis(100));
        engine.shutdown();
        let out = result?;
        tracing::info!(dir = %out.dir.display(), found = out.summary["ranked"].as_array().map_or(0, Vec::len), "archaeology run written");
        eprintln!("{}", out.line);
        return Ok(());
    }
    let outcome = session.run();
    engine.stop_and_panic();
    std::thread::sleep(Duration::from_millis(100));
    engine.shutdown();
    let (port, mut outcome) = outcome?;

    let base = format!("{}-{started_ms}", opts.name.label());
    let mut written = Vec::new();
    if let Some(rec) = &outcome.recording {
        let path = opts.out_dir.join(format!("{base}.wav"));
        wav::write_mono(&path, &rec.samples, rec.sample_rate).map_err(|e| anyhow!(e))?;
        outcome.result["audio"] = json!({ "device": rec.device, "channel": rec.channel + 1, "sample_rate": rec.sample_rate, "wav": path });
        written.push(path);
    }
    for (suffix, bytes) in &outcome.files {
        let path = opts.out_dir.join(format!("{base}-{suffix}"));
        std::fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
        written.push(path);
    }
    let doc = json!({
        "spike": opts.name.label(),
        "started_ms": started_ms,
        "midi_port": port,
        "midi_layout": session.layout,
        "files": written,
        "result": outcome.result,
    });
    let path = opts.out_dir.join(format!("{base}.json"));
    std::fs::write(&path, serde_json::to_vec_pretty(&doc)?).with_context(|| format!("write {}", path.display()))?;
    eprintln!("{} [{}]", outcome.summary, path.display());
    Ok(())
}

/// SIGINT (Ctrl-C) while a spike runs. The spike owns it: `main` listens for SIGTERM and SIGHUP
/// only in spike mode, since tokio hands one SIGINT to every listener in the process. Every
/// SIGINT sets the run's abort flag and is logged, the first and each later one apart. The spike
/// stops at its next pause (at most 5 ms later), then puts the edit buffer back and reads it back
/// ([`Session::end`]; the archaeology probe's `Session::finish`). The restore reads no flag this
/// sets, so a SIGINT during the restore, the first or a later one, never cuts it short; `main`
/// exits with 130 once the spike has returned. SIGTERM ends the process at once, without the
/// restore.
pub struct CtrlC {
    abort: Arc<AtomicBool>,
    received: Arc<AtomicUsize>,
}

/// How long [`CtrlC::install`] waits for its listener to be in place.
const SIGINT_LISTEN_WAIT: Duration = Duration::from_secs(2);

impl CtrlC {
    /// Listen for SIGINT on a thread of its own, and return once the listener is in place, so a
    /// SIGINT from then on reaches it and not the default action (end the process at once). A
    /// failure to listen is logged; SIGINT then ends the spike without the restore.
    pub fn install() -> Self {
        let (abort, received) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let (a, r) = (abort.clone(), received.clone());
        let (ready, listening) = std::sync::mpsc::channel::<Result<(), String>>();
        let spawned = std::thread::Builder::new().name("ps3300-spike-sigint".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready.send(Err(format!("no runtime: {e}")));
                    return;
                }
            };
            rt.block_on(async move {
                #[cfg(unix)]
                let mut sigint = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()) {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready.send(Err(e.to_string()));
                        return;
                    }
                };
                let _ = ready.send(Ok(()));
                loop {
                    #[cfg(unix)]
                    let got = sigint.recv().await.is_some();
                    #[cfg(not(unix))]
                    let got = tokio::signal::ctrl_c().await.is_ok();
                    if !got {
                        return;
                    }
                    let n = r.fetch_add(1, Ordering::SeqCst) + 1;
                    a.store(true, Ordering::SeqCst);
                    if n == 1 {
                        tracing::warn!("SIGINT: the spike stops at its next pause; the edit buffer goes back and is read back before the process exits");
                    } else {
                        tracing::warn!("SIGINT again ({n} so far): the spike goes on putting the edit buffer back first; SIGTERM ends it now, without the restore");
                    }
                }
            });
        });
        let listening = spawned.map_err(|e| e.to_string()).and_then(|_| {
            listening.recv_timeout(SIGINT_LISTEN_WAIT).map_err(|_| format!("no listener within {SIGINT_LISTEN_WAIT:?}"))?
        });
        if let Err(e) = listening {
            tracing::warn!("no SIGINT handler ({e}); Ctrl-C will end the spike with its sound in the edit buffer");
        }
        CtrlC { abort, received }
    }

    /// The flag the spike's pauses read.
    pub fn abort(&self) -> Arc<AtomicBool> {
        self.abort.clone()
    }

    /// SIGINTs received so far.
    pub fn received(&self) -> usize {
        self.received.load(Ordering::SeqCst)
    }
}

/// How long the signal drill's body waits for SIGINT before it ends on its own, unless
/// [`DRILL_WAIT_VAR`] names another wait.
const DRILL_WAIT: Duration = Duration::from_secs(30);
/// Milliseconds for the signal drill's body to wait instead of [`DRILL_WAIT`]; `0` ends the body
/// at once, so the restore starts, as it does after a spike whose body ran to its end. Read by
/// the drill only.
const DRILL_WAIT_VAR: &str = "PS3300_SIGNAL_DRILL_WAIT_MS";
/// Settle pauses in the signal drill's stand-in restore, of [`LOAD_SETTLE`] each: time for a
/// test to send a SIGINT while the restore runs, 1.5 s from the first step's log line.
const DRILL_RESTORE_STEPS: u32 = 5;

/// The hidden `signal-drill` spike: a spike's SIGINT path with no synth, for the process tests in
/// `tests/spike_sigint.rs`. It refuses to run with MIDI on, so it never reaches the synth, and
/// opens no audio. It ends through [`Session::end`], as every spike does; its body waits for
/// SIGINT (at most [`DRILL_WAIT`], or [`DRILL_WAIT_VAR`]), and its restore stands in for
/// [`Session::restore`] with settle pauses, each logged, which a SIGINT taken as a stop would cut
/// short.
fn signal_drill(opts: &SpikeOptions, abort: Arc<AtomicBool>) -> anyhow::Result<()> {
    if app_is_listening(opts.port) {
        bail!("something answers on 127.0.0.1:{}; the signal drill runs on a port nothing holds", opts.port);
    }
    if opts.engine.midi_enabled {
        bail!("the signal drill sends nothing to the synth; run it with --no-midi");
    }
    let engine = Engine::start(EngineConfig { adopt_edit_buffer: true, ..opts.engine.clone() });
    let mut session = Session { engine: engine.clone(), abort, opts, layout: WireLayout::default() };
    let out = session.drill();
    engine.stop_and_panic();
    engine.shutdown();
    eprintln!("{}", out?.summary);
    Ok(())
}

struct Session<'a> {
    engine: Arc<Engine>,
    abort: Arc<AtomicBool>,
    opts: &'a SpikeOptions,
    layout: WireLayout,
}

/// One rate of the dump stream: its span and each send, scheduled and actual.
struct Segment {
    rate: u32,
    start: Instant,
    end: Instant,
    sends: Vec<(Instant, Instant)>,
}

/// One step of the LSB spike and what the recording says about it.
struct LsbRow {
    pass: &'static str,
    value: u8,
    pitch: Option<analysis::SpanPitch>,
    centroid: Option<f32>,
    /// Half the centroid difference between the step's two halves, Hz.
    centroid_noise: Option<f32>,
}

fn secs(started: Instant, t: Instant) -> f32 {
    t.saturating_duration_since(started).as_secs_f32()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn diff_json(diffs: &[ByteDiff]) -> Value {
    json!({ "bytes_differ": diffs.len(), "by_region": region_counts(diffs), "diffs": diffs })
}

impl Session<'_> {
    /// Connect, read R1, run the spike, put R1 back. Returns the port name and the outcome.
    fn run(&mut self) -> anyhow::Result<(String, Outcome)> {
        let port = self.wait_ready()?;
        let r1 = self.request_dump().context("reading the edit buffer before the spike (R1)")?;
        let body = match self.opts.name {
            SpikeName::ProgramRoundtrip => self.program_roundtrip(&r1),
            SpikeName::CurrentDumpStream => self.current_dump_stream(&r1),
            SpikeName::NrpnLsb => self.nrpn_lsb(&r1),
            SpikeName::Latency => self.latency(&r1),
            other => Err(anyhow!("{} runs through the archaeology module or on its own, not this session", other.label())),
        };
        let out = self.end(body, |s| s.restore(&r1))?;
        Ok((port, out))
    }

    /// How every spike that holds R1 ends, stopped or not. The session's pauses move to a flag of
    /// their own that nothing sets, so no SIGINT stops the restore, whether it is the one that
    /// stopped the body, a later one, or the first one arriving while the restore runs. The
    /// archaeology probe's restore (`Session::finish`) reads no stop flag either. Whether Ctrl-C
    /// stopped the body is read from the run's flag once, here. The spike's notes are released
    /// before the restore changes the sound under them; then `restore` runs. A restore that fails
    /// is logged here, since a body that failed too (Ctrl-C) is the error returned.
    fn end(&mut self, body: anyhow::Result<Outcome>, restore: impl FnOnce(&Self) -> anyhow::Result<Value>) -> anyhow::Result<Outcome> {
        let run = std::mem::replace(&mut self.abort, Arc::new(AtomicBool::new(false)));
        let aborted = run.load(Ordering::SeqCst);
        self.engine.stop_and_panic();
        let restore = restore(self).context("putting the edit buffer back (R1)");
        if let Err(e) = &restore {
            tracing::error!("{e:#}; the edit buffer may still hold the spike's sound");
        }
        let mut out = body?;
        out.result["restore"] = restore?;
        out.result["aborted"] = json!(aborted);
        Ok(out)
    }

    /// The signal drill's run: a body that waits for Ctrl-C, ended by [`Session::end`] with a
    /// stand-in restore.
    fn drill(&mut self) -> anyhow::Result<Outcome> {
        let wait = std::env::var(DRILL_WAIT_VAR).ok().and_then(|v| v.trim().parse().ok()).map_or(DRILL_WAIT, Duration::from_millis);
        tracing::info!("signal drill: running; SIGINT stops it, or the body ends after {wait:?}");
        let body = self.pause(wait).map(|()| Outcome {
            result: json!({}),
            recording: None,
            files: Vec::new(),
            summary: format!("signal drill: no SIGINT within {wait:?}"),
        });
        self.end(body, |s| s.drill_restore())
    }

    /// Stands in for [`Session::restore`] in the signal drill: [`DRILL_RESTORE_STEPS`] settle
    /// pauses, each logged as it starts, and a last line once all have run.
    fn drill_restore(&self) -> anyhow::Result<Value> {
        for step in 1..=DRILL_RESTORE_STEPS {
            tracing::info!("signal drill: restore step {step} of {DRILL_RESTORE_STEPS}");
            self.pause(LOAD_SETTLE)?;
        }
        tracing::info!("signal drill: restore done");
        Ok(json!({ "drill": true }))
    }

    /// Sleep, stopping early with an error on Ctrl-C. From [`Session::end`] on, the flag it reads
    /// is the restore's, which nothing sets.
    fn pause(&self, d: Duration) -> anyhow::Result<()> {
        self.sleep_until(Instant::now() + d)
    }

    fn sleep_until(&self, t: Instant) -> anyhow::Result<()> {
        loop {
            if self.abort.load(Ordering::SeqCst) {
                bail!("stopped by Ctrl-C");
            }
            let now = Instant::now();
            if now >= t {
                return Ok(());
            }
            std::thread::sleep((t - now).min(Duration::from_millis(5)));
        }
    }

    fn wait_ready(&mut self) -> anyhow::Result<String> {
        let deadline = Instant::now() + READY_TIMEOUT;
        loop {
            let st = self.engine.status();
            let port = match &st.connection {
                ConnectionStatus::Connected { port_name } | ConnectionStatus::SingleChannelWarning { port_name } => Some(port_name.clone()),
                ConnectionStatus::Disconnected => None,
            };
            if let Some(p) = &port
                && st.mode_detected
            {
                self.layout = st.layout;
                tracing::info!(port = %p, multi_channel = st.layout.multi_channel, "synth ready for the spike");
                return Ok(p.clone());
            }
            if Instant::now() > deadline {
                bail!(match port {
                    None => format!("no PS-3300 MIDI port within {READY_TIMEOUT:?}; ports seen: {:?}", st.available_ports),
                    Some(p) => format!("connected to {p}, but the MIDI mode probe did not finish; is --global-channel right?"),
                });
            }
            self.pause(Duration::from_millis(50))?;
        }
    }

    fn request_dump(&self) -> anyhow::Result<ReceivedEditBuffer> {
        let asked = Instant::now();
        self.engine.try_request_current_dump().map_err(|e| anyhow!("the edit-buffer request (11h) was not sent: {e}"))?;
        loop {
            if let Some(d) = self.engine.last_edit_buffer_dump()
                && d.received_at >= asked
            {
                return Ok(d);
            }
            if asked.elapsed() > DUMP_TIMEOUT {
                bail!("no edit-buffer dump (41h) within {DUMP_TIMEOUT:?} of the request (11h)");
            }
            self.pause(Duration::from_millis(10))?;
        }
    }

    fn sent(rx: Receiver<SentAt>) -> anyhow::Result<Instant> {
        rx.recv_timeout(Duration::from_secs(1)).map_err(|_| anyhow!("the MIDI worker did not answer"))?.map_err(|e| anyhow!(e))
    }

    fn send_dump(&self, msg: Vec<u8>) -> anyhow::Result<Instant> {
        Self::sent(self.engine.send_edit_buffer_dump(msg).map_err(|e| anyhow!(e))?)
    }

    fn send(&self, msgs: &[[u8; 3]]) -> anyhow::Result<Instant> {
        Self::sent(self.engine.send_channel_messages(msgs).map_err(|e| anyhow!(e))?)
    }

    /// The channel LEFT's notes go out on in the detected mode.
    fn note_channel(&self) -> u8 {
        sequencer::note_targets(&self.layout, Some(SPIKE_PANEL)).first().copied().unwrap_or(0)
    }

    fn note_on(&self, key: u8) -> anyhow::Result<Instant> {
        self.send(&[messages::note_on(self.note_channel(), key, 100)])
    }

    fn note_off(&self, key: u8) -> anyhow::Result<Instant> {
        self.send(&[messages::note_off(self.note_channel(), key)])
    }

    /// Load a spike sound into the edit buffer.
    fn load(&self, patch: &HardwarePatch) -> anyhow::Result<()> {
        self.send_dump(sysex::current_dump(self.layout.global_channel, patch))?;
        self.pause(LOAD_SETTLE)
    }

    /// Start recording and confirm samples are arriving before any note plays.
    fn recorder(&self) -> anyhow::Result<Recorder> {
        let rec = Recorder::start(self.opts.audio_input.as_deref(), self.opts.audio_channel).map_err(|e| anyhow!(e))?;
        let before = rec.samples_recorded();
        self.pause(Duration::from_millis(200))?;
        if rec.samples_recorded() <= before {
            bail!("the recorder on {} is not writing", rec.device);
        }
        tracing::info!(device = %rec.device, sample_rate = rec.sample_rate, "recorder writing");
        Ok(rec)
    }

    /// Put R1 back as it was read and read it again.
    fn restore(&self, r1: &ReceivedEditBuffer) -> anyhow::Result<Value> {
        self.send_dump(r1.raw.clone())?;
        self.pause(LOAD_SETTLE)?;
        let back = self.request_dump()?;
        let diffs = image_diffs(&sysex::edit_buffer_image(&r1.raw).map_err(|e| anyhow!(e))?, &sysex::edit_buffer_image(&back.raw).map_err(|e| anyhow!(e))?);
        if !diffs.is_empty() {
            tracing::warn!(bytes = diffs.len(), "the edit buffer read back after the restore differs from R1");
        }
        Ok(json!({ "sent_r1": true, "read_back_equals_r1": back.raw == r1.raw, "read_back_vs_r1": diff_json(&diffs) }))
    }

    fn program_roundtrip(&self, r1: &ReceivedEditBuffer) -> anyhow::Result<Outcome> {
        let image = |m: &[u8]| sysex::edit_buffer_image(m).map_err(|e| anyhow!(e));
        let i1 = image(&r1.raw)?;

        self.send_dump(r1.raw.clone())?;
        self.pause(LOAD_SETTLE)?;
        let ack_r1 = self.engine.status().last_sysex;
        let r2 = self.request_dump().context("R2")?;

        let encoded = sysex::current_dump(self.layout.global_channel, &r1.patch);
        let i_enc = image(&encoded)?;
        self.send_dump(encoded.clone())?;
        self.pause(LOAD_SETTLE)?;
        let ack_enc = self.engine.status().last_sysex;
        let r3 = self.request_dump().context("R3")?;

        let (i2, i3) = (image(&r2.raw)?, image(&r3.raw)?);
        let d12 = image_diffs(&i1, &i2);
        let d13 = image_diffs(&i1, &i3);
        let outside = d13.iter().filter(|d| !d.region.starts_with("mapped")).count();
        let summary = format!(
            "program-roundtrip: R1 vs R2 {} bytes differ; R1 vs R3 (decode then encode) {} bytes differ, {} outside mapped fields",
            d12.len(),
            d13.len(),
            outside
        );
        Ok(Outcome {
            result: json!({
                "r1_vs_r2": diff_json(&d12),
                "r1_vs_r3": diff_json(&d13),
                "r1_vs_sent_for_r3": diff_json(&image_diffs(&i1, &i_enc)),
                "sent_for_r3_vs_r3": diff_json(&image_diffs(&i_enc, &i3)),
                "raw_r2_equals_r1": r2.raw == r1.raw,
                "last_sysex_after_sending_r1": ack_r1,
                "last_sysex_after_sending_encoded": ack_enc,
                "r1_hex": hex(&r1.raw),
                "r2_hex": hex(&r2.raw),
                "r3_hex": hex(&r3.raw),
                "reading": "Offsets are in the unpacked 640-byte image: mixer 0-63, then RIGHT 64-255, CENTER 256-447, LEFT 448-639. \
                    r1_vs_sent_for_r3 is what the workstation's decode and encode drop before anything is sent; sent_for_r3_vs_r3 \
                    is what the synth changed in what it was sent.",
            }),
            recording: None,
            files: vec![("r1.syx".into(), r1.raw.clone()), ("r2.syx".into(), r2.raw.clone()), ("r3.syx".into(), r3.raw.clone())],
            summary,
        })
    }

    fn current_dump_stream(&self, r1: &ReceivedEditBuffer) -> anyhow::Result<Outcome> {
        const KEY: u8 = 69;
        const BASELINE: Duration = Duration::from_secs(1);
        const SEGMENT: Duration = Duration::from_millis(1500);
        const RATES: [u32; 4] = [1, 5, 10, 20];
        // A triangle under a low cutoff leaves little above 4 kHz, so a click stands out.
        let patch = spike_patch(&r1.patch, SgWaveform::Triangle, 0.35);
        let dump = sysex::current_dump(self.layout.global_channel, &patch);
        self.send_dump(dump.clone())?;
        self.pause(LOAD_SETTLE)?;
        let rec = self.recorder()?;
        let started = rec.started();
        self.pause(Duration::from_millis(300))?;
        let on = self.note_on(KEY)?;
        let mut segments: Vec<Segment> = Vec::new();
        let base_start = on + Duration::from_millis(300);
        self.sleep_until(on + BASELINE)?;
        segments.push(Segment { rate: 0, start: base_start, end: Instant::now(), sends: Vec::new() });
        for rate in RATES {
            let seg_start = Instant::now();
            let period = Duration::from_secs_f64(1.0 / f64::from(rate));
            let mut sends = Vec::new();
            for k in 0.. {
                let target = seg_start + period * k;
                if target >= seg_start + SEGMENT {
                    break;
                }
                self.sleep_until(target)?;
                sends.push((target, self.send_dump(dump.clone())?));
            }
            self.sleep_until(seg_start + SEGMENT)?;
            segments.push(Segment { rate, start: seg_start, end: seg_start + SEGMENT, sends });
        }
        self.note_off(KEY)?;
        self.pause(Duration::from_millis(500))?;
        let rec = rec.stop().map_err(|e| anyhow!(e))?;
        let (x, sr) = (&rec.samples, rec.sample_rate);

        let mut rows = Vec::new();
        let mut parts = Vec::new();
        for Segment { rate, start, end, sends } in &segments {
            let (from, to) = (secs(started, *start), secs(started, *end));
            let send_s: Vec<f32> = sends.iter().map(|(_, t)| secs(started, *t)).collect();
            let c = analysis::clicks(x, sr, from, to, &send_s);
            let d = analysis::dips(x, sr, from, to, &send_s);
            let lag_ms: Vec<f32> = sends.iter().map(|(want, got)| got.saturating_duration_since(*want).as_secs_f32() * 1000.0).collect();
            let achieved = match (sends.first(), sends.last()) {
                (Some(f), Some(l)) if sends.len() > 1 => Some((sends.len() - 1) as f32 / l.1.duration_since(f.1).as_secs_f32()),
                _ => None,
            };
            if *rate > 0 {
                parts.push(format!("{rate} Hz: {}/{} sends clicked, {} dips", c.clicks_near_sends, c.sends, d.dips_near_sends));
            }
            rows.push(json!({
                "rate_hz": rate,
                "from_s": from,
                "to_s": to,
                "sends": sends.len(),
                "achieved_rate_hz": achieved,
                "send_lag_ms": stats(&lag_ms),
                "send_times_s": send_s,
                "clicks": c,
                "level_dips": d,
            }));
        }
        let summary = format!("current-dump-stream: {}", parts.join("; "));
        Ok(Outcome {
            result: json!({
                "key": KEY,
                "panel": "LEFT (panel 1)",
                "sound": "triangle at 8', cutoff 0.35, sustain full, no modulation, CENTER and RIGHT muted",
                "segments": rows,
                "click_rule": format!(
                    "high-pass {} Hz (24 dB/oct), {} ms frames, a frame {} dB over the segment's median is a click; it counts against \
                     a send when it starts {} ms before to {} ms after it. Rate 0 is the baseline with no sends.",
                    analysis::CLICK_HP_HZ, analysis::CLICK_FRAME_S * 1000.0, analysis::CLICK_OVER_DB,
                    analysis::CLICK_WINDOW_S.0 * 1000.0, analysis::CLICK_WINDOW_S.1 * 1000.0
                ),
                "dip_rule": format!(
                    "{} ms level frames, a frame {} dB under the segment's median is a dip; it counts against a send when it starts \
                     within {} ms after it",
                    analysis::DIP_FRAME_S * 1000.0, analysis::DIP_UNDER_DB, analysis::DIP_WINDOW_S * 1000.0
                ),
            }),
            recording: Some(rec),
            files: Vec::new(),
            summary,
        })
    }

    fn nrpn_lsb(&self, r1: &ReceivedEditBuffer) -> anyhow::Result<Outcome> {
        const KEY: u8 = 69;
        const MSB: u8 = 64;
        const STEP: Duration = Duration::from_millis(350);
        let lsbs: Vec<u8> = (0..=120).step_by(8).chain(std::iter::once(127)).collect();
        let layout = self.layout;
        let g = layout.global_channel;
        let ch = cc::PANEL_CHANNELS[usize::from(SPIKE_PANEL)];
        // The MSB in the detected mode's own form: NRPN on the Global channel, or the panel CC.
        let msb = |v: u8| -> Vec<[u8; 3]> { layout.encode([0xB0 | ch, panel::SG_COARSE, v]) };
        let (lsb_ch, value_cc, form) = if layout.multi_channel {
            (ch, panel::SG_COARSE, format!("multi-channel: CC {} on channel {} then CC 38 on that channel", panel::SG_COARSE, ch + 1))
        } else {
            (
                g,
                cc::CC_DATA_ENTRY_MSB,
                format!(
                    "single-channel NRPN on Global channel {}: CC 99 = {} (LEFT), CC 98 = {}, CC 6 = MSB, then CC 38 = LSB",
                    g + 1,
                    ps3300_midi::layout::nrpn_unit(SPIKE_PANEL),
                    panel::SG_COARSE
                ),
            )
        };
        let lsb = |v: u8| messages::control_change(lsb_ch, cc::CC_DATA_ENTRY_LSB, v);

        self.load(&spike_patch(&r1.patch, SgWaveform::Sawtooth, 0.6))?;
        let rec = self.recorder()?;
        let started = rec.started();
        self.pause(Duration::from_millis(300))?;
        self.note_on(KEY)?;
        self.pause(Duration::from_millis(600))?;
        // (pass, value, sent)
        let mut steps: Vec<(&str, u8, Instant)> = Vec::new();
        let mut first = msb(MSB);
        first.push(lsb(0));
        steps.push(("msb_64", MSB, self.send(&first)?));
        self.pause(STEP)?;
        for &v in &lsbs {
            steps.push(("lsb_only", v, self.send(&[lsb(v)])?));
            self.pause(STEP)?;
        }
        steps.push(("msb_65", MSB + 1, self.send(&msb(MSB + 1))?));
        self.pause(STEP)?;
        let mut back = msb(MSB);
        back.push(lsb(0));
        steps.push(("msb_64_again", MSB, self.send(&back)?));
        self.pause(STEP)?;
        for &v in &lsbs {
            steps.push(("lsb_then_msb", v, self.send(&[lsb(v), messages::control_change(lsb_ch, value_cc, MSB)])?));
            self.pause(STEP)?;
        }
        self.note_off(KEY)?;
        self.send(&back)?;
        self.pause(Duration::from_millis(300))?;
        let rec = rec.stop().map_err(|e| anyhow!(e))?;
        let (x, sr) = (&rec.samples, rec.sample_rate);

        let expected = ft8_hz(KEY);
        let read = |t: Instant| {
            let from = secs(started, t) + 0.12;
            let to = from + 0.21;
            let pitch = analysis::span_pitch(x, sr, from, to, expected);
            let mid = (from + to) / 2.0;
            let c = analysis::centroid_hz(x, sr, from, to);
            let halves = analysis::centroid_hz(x, sr, from, mid).zip(analysis::centroid_hz(x, sr, mid, to)).map(|(a, b)| (a - b).abs() / 2.0);
            (pitch, c, halves)
        };
        let rows: Vec<LsbRow> = steps
            .iter()
            .map(|(pass, value, t)| {
                let (pitch, centroid, centroid_noise) = read(*t);
                LsbRow { pass, value: *value, pitch, centroid, centroid_noise }
            })
            .collect();
        let midi_of = |pass: &str| rows.iter().find(|r| r.pass == pass).and_then(|r| r.pitch.as_ref()).map(|p| p.midi);
        let msb_step_cents = midi_of("msb_65").zip(midi_of("msb_64")).map(|(a, b)| (a - b) * 100.0);
        let median_of = |mut v: Vec<f32>| {
            v.sort_by(f32::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(f32::NAN)
        };
        let pitch_noise = median_of(rows.iter().filter_map(|r| r.pitch.as_ref()).map(|p| p.half_diff_cents).filter(|c| c.is_finite()).collect());
        let centroid_noise = median_of(rows.iter().filter_map(|r| r.centroid_noise).collect());
        let mut passes = serde_json::Map::new();
        let mut verdicts = Vec::new();
        for pass in ["lsb_only", "lsb_then_msb"] {
            let pts: Vec<&LsbRow> = rows.iter().filter(|r| r.pass == pass).collect();
            let base = pts.first().and_then(|r| r.pitch.as_ref()).map(|p| p.midi);
            let pitched: Vec<(f32, f32)> =
                pts.iter().filter_map(|r| Some((f32::from(r.value), (r.pitch.as_ref()?.midi - base?) * 100.0))).collect();
            let bright: Vec<(f32, f32)> = pts.iter().filter_map(|r| Some((f32::from(r.value), r.centroid?))).collect();
            let (px, py): (Vec<f32>, Vec<f32>) = pitched.iter().copied().unzip();
            let (cx, cy): (Vec<f32>, Vec<f32>) = bright.iter().copied().unzip();
            let mean_c = cy.iter().sum::<f32>() / cy.len().max(1) as f32;
            let pv = analysis::step_verdict(&px, &py, pitch_noise, 0.5);
            let cv = analysis::step_verdict(&cx, &cy, centroid_noise, 0.01 * mean_c);
            verdicts.push(format!(
                "{pass}: pitch {} ({:.1} c span), centroid {}",
                if pv.as_ref().is_some_and(|v| v.changes) { "moves" } else { "still" },
                pv.as_ref().map_or(f32::NAN, |v| v.span),
                if cv.as_ref().is_some_and(|v| v.changes) { "moves" } else { "still" },
            ));
            passes.insert(
                pass.into(),
                json!({
                    "steps": pts.iter().map(|r| json!({
                        "lsb": r.value,
                        "pitch_cents_from_first": r.pitch.as_ref().zip(base).map(|(p, b)| (p.midi - b) * 100.0),
                        "pitch_half_diff_cents": r.pitch.as_ref().map(|p| p.half_diff_cents),
                        "centroid_hz": r.centroid,
                    })).collect::<Vec<_>>(),
                    "pitch": pv,
                    "centroid": cv,
                }),
            );
        }
        let summary = format!(
            "nrpn-lsb (COARSE, LEFT): one MSB step = {} cents; {}",
            msb_step_cents.map_or("unread".into(), |c| format!("{c:.1}")),
            verdicts.join("; ")
        );
        Ok(Outcome {
            result: json!({
                "parameter": "SG FREQUENCY COARSE (panel CC 35), LEFT panel, MSB held at 64 (centre)",
                "form": form,
                "key": KEY,
                "expected_hz": expected,
                "msb_step_cents": msb_step_cents,
                "expected_lsb_span_if_10_bit_cents": msb_step_cents.map(|c| c * 7.0 / 8.0),
                "pitch_noise_cents": pitch_noise,
                "centroid_noise_hz": centroid_noise,
                "passes": passes,
                "msb_rows": rows.iter().filter(|r| r.pass.starts_with("msb")).map(|r| json!({
                    "step": r.pass, "msb": r.value, "midi": r.pitch.as_ref().map(|p| p.midi), "centroid_hz": r.centroid,
                })).collect::<Vec<_>>(),
                "reading": "lsb_only sends CC 38 alone after one MSB; lsb_then_msb sends CC 38 then the unchanged MSB, for a synth that \
                    applies the pair only when the MSB arrives. A change needs a span over 3x the noise (at least 0.5 cents, or 1% \
                    of the centroid) and a correlation with the LSB above 0.7.",
            }),
            recording: Some(rec),
            files: Vec::new(),
            summary,
        })
    }

    fn latency(&self, r1: &ReceivedEditBuffer) -> anyhow::Result<Outcome> {
        const KEY: u8 = 81;
        const NOTES: u32 = 20;
        const HOLD: Duration = Duration::from_millis(60);
        const APART: Duration = Duration::from_millis(400);
        self.load(&spike_patch(&r1.patch, SgWaveform::Sawtooth, 0.8))?;
        let rec = self.recorder()?;
        let started = rec.started();
        self.pause(Duration::from_millis(500))?;
        let t0 = Instant::now() + Duration::from_millis(50);
        let mut sends = Vec::new();
        for i in 0..NOTES {
            self.sleep_until(t0 + APART * i)?;
            let on = self.note_on(KEY)?;
            sends.push(on);
            self.sleep_until(on + HOLD)?;
            self.note_off(KEY)?;
        }
        self.pause(Duration::from_millis(500))?;
        let rec = rec.stop().map_err(|e| anyhow!(e))?;
        let onsets: Vec<Option<Onset>> = sends.iter().map(|t| analysis::onset(&rec.samples, rec.sample_rate, secs(started, *t), 0.25)).collect();
        let ms: Vec<f32> = onsets.iter().flatten().map(|o| o.latency_ms).collect();
        let st = stats(&ms);
        let summary = match &st {
            Some(s) => format!(
                "latency: {}/{} onsets, mean {:.1} ms (min {:.1}, max {:.1}, spread {:.1})",
                s.n,
                NOTES,
                s.mean,
                s.min,
                s.max,
                s.spread
            ),
            None => format!("latency: no onsets found in {NOTES} notes; check the input gain and patching"),
        };
        Ok(Outcome {
            result: json!({
                "key": KEY,
                "panel": "LEFT (panel 1)",
                "sound": "sawtooth at 8', cutoff 0.8, attack 0, sustain full, CENTER and RIGHT muted",
                "notes": NOTES,
                "hold_ms": HOLD.as_millis() as u64,
                "apart_ms": APART.as_millis() as u64,
                "onset_rule": analysis::ONSET_RULE,
                "latency_ms": st,
                "per_note": sends.iter().zip(&onsets).map(|(t, o)| json!({ "send_s": secs(started, *t), "onset": o })).collect::<Vec<_>>(),
                "reading": "Send times are the moment the MIDI worker handed the note-on to the port, on the same clock as the \
                    recording (its first sample is placed at the first audio callback minus that buffer's length). The audio \
                    input's own delay (converter and driver buffer) is inside these numbers, so they read high by that much.",
            }),
            recording: Some(rec),
            files: Vec::new(),
            summary,
        })
    }
}

/// The default output folder, relative to the working directory.
pub fn default_out_dir() -> PathBuf {
    Path::new("spike-out").to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::hardware::CcTarget;

    #[test]
    fn a_listening_port_refuses_the_spike() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(app_is_listening(port));
        let why = refusal(port, true).expect("refused while something listens");
        assert!(why.contains(&format!("127.0.0.1:{port}")), "{why}");
        drop(listener);
        assert!(!app_is_listening(port), "nothing listens once the listener is gone");
        assert!(refusal(port, true).is_none());
        assert!(refusal(port, false).unwrap().contains("--no-midi"));
    }

    #[test]
    fn the_spike_sound_is_a_steady_left_panel_alone() {
        let mut base = HardwarePatch::default();
        base.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, 3);
        let hw = spike_patch(&base, SgWaveform::Triangle, 0.35);
        let sem = SemanticPatch::from_hardware(&hw);
        let left = &sem.panels[0];
        assert_eq!((left.sg_waveform, left.scale), (SgWaveform::Triangle, OctaveFootage::Ft8));
        assert!(!left.sg_mod_on && !left.cutoff_mod_on && !left.amp_mod_on && !left.reso_mg2_mod_on);
        assert_eq!((left.em_attack, left.em_sustain, left.em_release), (0.0, 1.0, 0.0));
        assert!((left.cutoff - 0.35).abs() < 0.01);
        assert!(sem.mixer.ch1_on && !sem.mixer.ch2_on && !sem.mixer.ch3_on);
        assert!(hw.get(CcTarget::Mixer, cc::mixer::CH1_VOLUME) <= 100, "under the speaker saver");
        assert_eq!(hw.get(CcTarget::Panel(1), panel::DLPF_CUTOFF), 3, "other panels keep the synth's settings");
        // It goes out as an edit-buffer dump that passes the engine's guard.
        assert!(sysex::edit_buffer_image(&sysex::current_dump(0, &hw)).is_ok());
    }

    /// A spike's edit-buffer read on a stopped worker says the request was not sent, and why, at
    /// once. Seen failing with the request through the fire-and-forget `request_current_dump`: it
    /// waited out DUMP_TIMEOUT and blamed the synth for not answering.
    #[test]
    fn a_spike_read_on_a_stopped_worker_says_the_request_was_not_sent() {
        let opts = SpikeOptions {
            name: SpikeName::Latency,
            out_dir: std::env::temp_dir(),
            port: 0,
            engine: EngineConfig { midi_enabled: false, ..Default::default() },
            audio_input: None,
            audio_channel: 0,
            max_minutes: None,
            only: Vec::new(),
        };
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        assert!(engine.shutdown(), "the worker ended");
        let session = Session { engine, abort: Arc::new(AtomicBool::new(false)), opts: &opts, layout: WireLayout::default() };
        let asked = Instant::now();
        let e = session.request_dump().expect_err("no dump from a stopped worker");
        let said = format!("{e:#}");
        assert!(said.contains("was not sent") && said.contains("the MIDI worker has stopped"), "{said}");
        assert!(asked.elapsed() < DUMP_TIMEOUT, "said at once, not after {:?}", asked.elapsed());
    }

    #[test]
    fn key_frequencies_at_eight_foot() {
        assert!((ft8_hz(69) - 220.0).abs() < 0.01);
        assert!((ft8_hz(81) - 440.0).abs() < 0.01);
    }
}
