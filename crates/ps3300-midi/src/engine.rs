//! The shared engine: state behind a lock plus the 100 Hz MIDI and
//! trajectory worker thread. The GUI, the MCP server and the worker all hold
//! the same `Arc<Engine>`. The worker ticks on a 10 ms grid of logical time and wakes between
//! ticks for the deadlines it holds (`Worker::run`); its port scan runs on a thread of its own
//! (`ScanThread`), which ends with the worker on every way listed below.
//!
//! # How the worker ends
//!
//! Every way the worker ends goes through its drop guard (`WorkerExit`), on a return and on an
//! unwind alike. The guard clears an armed audition's attack holds, stops the trajectory and the
//! MIDI playback, releases every held note, and sends All Notes Off and All Sound Off on the
//! panels' channels and the Global channel. With the engine still there it then puts a note
//! swoop's COARSE back at rest and flushes it, as a PANIC does. Then it closes the port and
//! records why the worker ended, which [`Engine::worker_status`] and `/health` report. The events
//! that end it:
//!
//! - [`Engine::shutdown`] on window close, Quit (including Cmd-Q), a window thread panic that
//!   unwinds the event loop, `--headless` stopping, or the stdio bridge handing
//!   the synth to the GUI (`StdioBridge::stop_local`). The call waits up to [`WORKER_STOP_WAIT`]
//!   for the worker to end, so neither a process exit nor the GUI taking the port comes before
//!   the release is out.
//! - The last `Arc<Engine>` dropped without a shutdown (a runtime torn down with the bridge in
//!   it): the worker finds the engine gone at its next wake. The drop waits as a shutdown does,
//!   except when it runs on the worker itself, which held the last handle for a tick.
//! - A panic in a tick. The worker stays dead and is not restarted, since what it held is unknown
//!   after a panic. Its status reads `panicked` with the message, its connection reads
//!   disconnected, and PANIC and every other command are refused from then on, with the reason
//!   ([`Engine::send_panic`]).
//! - A signal (SIGINT, SIGTERM, SIGHUP): the app's handler calls [`Engine::stop_all`], which sends
//!   every engine's PANIC and shuts each down, then exits.
//!
//! Every wait for the end (a shutdown, the drop, [`Engine::stop_all`]) waits on the end the guard
//! records after its release, not on the thread handle, so two stops at once (stdin closing while
//! a SIGTERM comes) both wait, and a stop that finds the engine mid-drop still waits for its
//! worker through the registry's copy of the worker's life.
//!
//! The worker survives a port unplugged, replugged or changed: it keeps ticking offline. Each new
//! connection gets All Notes Off before anything else (`Worker::on_connected`), since a note-off
//! sent while the cable was out never arrived.

use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ps3300_core::hardware::{HardwarePatch, ProgramSlot};
use ps3300_core::state::SynthEngineState;
use ps3300_core::cc::panel::SG_COARSE;
use ps3300_core::codec::{bipolar_to_cc, cc_to_bipolar};
use ps3300_core::hardware::CcTarget;
use ps3300_core::policy::{NoteEvent, RestoreOutcome, RunRestore};
use ps3300_core::profile::{SessionTuning, UnitIdentity};
use ps3300_core::run_mixer::{RunOver, is_volume};
use ps3300_core::run_tick::Held;
use ps3300_core::scala::TuningCorrection;
use ps3300_core::trajectory::{KeyframeGrid, NoteSequence, NoteSwoop, PotDump, ResolvedTrajectory, TrajectoryError, TrajectorySpec, fold_note};
use serde::Serialize;

use crate::backup::{BackupReceipt, ReceivedProgram};
use crate::control::{Claim, Claimant, Lease, LeaseStatus, Playing, Refusal, WindowAct, WindowTakeover, Work};
#[cfg(any(test, feature = "test-support"))]
use crate::fake_synth::FakeSynth;
use crate::fine_stream::{self, FinePlan, FineStream, Resolution, Step};
use crate::layout::{WireDecoder, WireLayout};
use crate::mode_probe::{ModeProbe, ProbeStep};
use crate::messages::{self, Incoming};
use crate::ports::{self, Connection, RawIncoming};
use crate::run_ticks::RunTicks;
use crate::runner::TrajectoryRunner;
use crate::scheduler::{ChannelActivity, OutputScheduler};
use crate::send_log::{self, Outcome, PlaybackKind, SendLog, SendLogWriter, Wake};
use crate::sequencer::{self, MAX_NOTE_MESSAGES_PER_TICK, NoteMsg, SequencePlayer};
use crate::sysex::{self, DumpStatus, ProgramImage};

mod pulse;
mod fine_return;
mod low_bits;
pub use low_bits::{LowBits, NoLowBits};
pub mod note_trace;
mod release_edit;
mod swoop;
use swoop::SwoopReview;
pub use release_edit::{ExactDial, DialEdit};

/// Worker tick period (100 Hz).
pub const TICK: Duration = Duration::from_millis(10);
/// MIDI playback and trajectory playback are mutually exclusive.
const PLAYBACK_OWNER: u32 = 1 << 8;
/// The sixteen logical policy channels occupy owner bits 9 through 24.
const POLICY_OWNERS: u32 = 0xffff << 9;
/// Port rescan period, connected or not: a scan while connected notices the port unplugged.
pub const SCAN_INTERVAL: Duration = Duration::from_secs(2);
/// A port scan under way this long is named in the log once ([`Worker::take_scans`]).
const SCAN_STUCK: Duration = Duration::from_secs(10);
/// Longest audition hold.
pub const MAX_HOLD_MS: u64 = 15_000;
/// Shortest audition hold.
pub const MIN_HOLD_MS: u64 = 100;
/// An armed audition's wait between the dump that arms its panels and the strike: the 300 ms the
/// archaeology probe left after a dump on every take that held (a shorter wait is not measured).
pub const ARM_LEAD_MS: u64 = 300;
/// How long after its clearing dump leaves an armed panel comes in: 80 ms, the same within 5 ms
/// over five cycles on the unit (2026-12-13, reference/measured-response.md). An entry is sent
/// this much early.
pub const ARM_ENTRY_LAG_MS: u64 = 80;
/// The earliest entry after the strike: the lag plus one 20 ms margin, so a clear never goes out
/// before its strike.
pub const ARM_MIN_ENTRY_MS: u64 = ARM_ENTRY_LAG_MS + 20;
/// How long [`Engine::shutdown`], [`Engine::stop_all`] and dropping the engine wait for the worker
/// to release the synth and end. It takes the command at its next tick ([`TICK`]), or, while a
/// program change waits for its spacing, the first tick after the change leaves; the wait bounds a
/// worker stuck in a send.
pub const WORKER_STOP_WAIT: Duration = Duration::from_millis(500);
/// The longest a shutdown spends sending the edits the synth does not have yet
/// ([`Worker::flush_for_stop`]): half of [`WORKER_STOP_WAIT`], so the release on the way out still
/// comes inside a stop's wait. A whole patch fits in single-channel mode, the slowest; the test
/// `a_shutdown_sends_every_edit_across_ticks_within_its_bound` counts it.
const STOP_FLUSH_WAIT: Duration = Duration::from_millis(250);
/// How long a caller of [`Engine::panic_confirmed`] usually waits for the worker's answer, and
/// how long [`PanicPending::poll`] waits. It answers at its next tick ([`TICK`]), or, while a
/// program change waits for its spacing, the first tick after the change leaves; no answer in this
/// time means it is stuck.
pub const PANIC_ACK_WAIT: Duration = Duration::from_secs(1);
/// A running worker that has begun no tick for this long reads as stalled, not alive.
pub const WORKER_STALL: Duration = Duration::from_secs(1);
/// Upper edges, ms, of the buckets [`Engine::tick_lateness`] counts wakes in: a wake late by less
/// than the first edge counts in the first bucket, and one late by the last edge or more in a last
/// bucket past them.
pub const LATENESS_EDGES_MS: [u64; 7] = [1, 2, 5, 10, 20, 50, 100];
/// The port name the status gives while the demo synth plays.
#[cfg(any(test, feature = "test-support"))]
pub const DEMO_PORT: &str = "Demo synth";
/// How long [`Engine::set_demo`] waits for the worker, which ticks every 10 ms.
#[cfg(any(test, feature = "test-support"))]
const DEMO_ANSWER: Duration = Duration::from_secs(2);

/// How many buckets [`LATENESS_EDGES_MS`] makes.
const LATENESS_BUCKETS: usize = LATENESS_EDGES_MS.len() + 1;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Open MIDI ports. With `false`, edits stay offline.
    pub midi_enabled: bool,
    /// Port name (or substring) to use instead of auto-detecting "PS-3300".
    pub port_override: Option<String>,
    /// The file whose OS lock [`Engine::start`] takes before MIDI opens, when `midi_enabled`
    /// ([`crate::authority`]). Every process that drives the synth uses
    /// [`crate::authority::default_path`], the default; a test that turns MIDI on passes a path of
    /// its own, so it never takes the real lock or finds the window holding it.
    pub midi_lock: PathBuf,
    /// Global channel and Multi-channel MIDI setting; must match the synth.
    pub layout: WireLayout,
    /// When the mode probe has read the synth's edit buffer at connect, make
    /// it the live patch instead of sending the live patch to the synth. Every
    /// mode of the app and the hardware spikes turn it on, so connecting leaves
    /// the synth's sound alone; the default (off) is for tests.
    pub adopt_edit_buffer: bool,
    /// Tests can supply a stand-in that answers MIDI and reports a connection.
    #[cfg(any(test, feature = "test-support"))]
    pub fake_synth: Option<FakeSynth>,
    /// The TEMPERAMENT pot law this process plans through, held for its life
    /// ([`Engine::pot_law`]). The default is the table file read at startup, if any
    /// (`pot_law::InUse::startup`); a test that needs the curve sets `InUse::CURVE`, a
    /// table-mode test a synthetic table.
    pub pot_law: ps3300_core::pot_law::InUse,
    /// Tests only: how the port scan's thread lists and opens ports, in place of CoreMIDI, so a
    /// test that asks for MIDI opens no real port. `None` is CoreMIDI.
    #[cfg(test)]
    pub(crate) ports: Option<PortAccess>,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            midi_enabled: true,
            port_override: None,
            midi_lock: crate::authority::default_path(),
            layout: WireLayout::default(),
            adopt_edit_buffer: false,
            #[cfg(any(test, feature = "test-support"))]
            fake_synth: None,
            pot_law: ps3300_core::pot_law::InUse::startup(),
            #[cfg(test)]
            ports: None,
        }
    }
}

/// How many status replies (2xh) the engine remembers.
const STATUS_HISTORY: usize = 32;

/// A normal stop has finished the job but the worker still owns the patch.
pub const POLICY_RETURN_PENDING: &str = "the previous policy is still ending. Wait for its 10-bit return and try again";

/// Why pots cannot be set while no edit buffer has been read, under a measured pot law table.
pub const NO_EDIT_BUFFER_FOR_POTS: &str = "no edit buffer has been read from the synth (it is read when the synth connects), so there \
    is no image to build the 41h dump the pots go in, and under a measured pot law table pots are never sent by CC. Nothing was \
    sent; reconnect the synth so its edit buffer is read, then try again.";

/// Under a table, a pot move that waits for an edit buffer asks the synth for one at most this
/// often.
const EDIT_BUFFER_ASK_EVERY: Duration = Duration::from_secs(1);

/// Under a table, a pot move with no 10-bit value asked for (an undo, a preset, a knob drag, a
/// CC-grid trajectory) follows the live patch in a dump at most this often.
const POT_FOLLOW_EVERY: Duration = Duration::from_millis(50);

/// Whether `(channel, cc)`, in multi-channel form, is a panel's TEMPERAMENT pot.
fn is_pot_cc(channel: u8, cc: u8) -> bool {
    matches!(HardwarePatch::route_incoming(channel, cc), Some(CcTarget::Panel(_))) && ps3300_core::cc::panel::TEMPERAMENT.contains(&cc)
}

/// Every panel's 12 TEMPERAMENT pots as `(channel, cc)` in multi-channel form, the scheduler's.
fn all_pot_ccs() -> impl Iterator<Item = (u8, u8)> {
    ps3300_core::cc::PANEL_CHANNELS.into_iter().flat_map(|ch| ps3300_core::cc::panel::TEMPERAMENT.into_iter().map(move |cc| (ch, cc)))
}

/// A program dump on its way to a slot, built by [`Engine::write_program`].
#[derive(Debug)]
pub struct ProgramWrite {
    pub slot: ProgramSlot,
    /// The `.syx` file holding the slot's contents before the write.
    pub backup: PathBuf,
    /// The slot's program before the write, from the backup.
    pub backup_image: ProgramImage,
    /// What was sent: the backup image with the live patch applied.
    pub image: ProgramImage,
    /// Fields whose value differs from the backup.
    pub changed: Vec<(CcTarget, u8)>,
    /// When the dump left the worker, or why it did not.
    pub sent: Receiver<SentAt>,
    pub(crate) dispatch: Arc<Dispatch>,
}

/// A queued write may be claimed exactly once, by dispatch or withdrawal.
#[derive(Debug)]
pub(crate) struct Dispatch {
    deadline: Instant,
    state: std::sync::atomic::AtomicU8,
}
impl Dispatch {
    fn claim(&self, now: Instant) -> bool {
        now < self.deadline && self.state.compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
    pub(crate) fn withdraw(&self) -> bool {
        self.state.compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire) != Err(1)
    }
}
impl Drop for ProgramWrite {
    fn drop(&mut self) { self.dispatch.withdraw(); }
}

/// Held while one slot write runs; dropping it lets the next one start.
#[derive(Debug)]
pub struct SlotWriteLock(Arc<AtomicBool>);

impl SlotWriteLock {
    pub(crate) fn belongs_to(&self, engine: &Engine) -> bool {
        Arc::ptr_eq(&self.0, &engine.slot_write_busy)
    }
}

impl Drop for SlotWriteLock {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// When a timed send left the worker, its last message for several, or why not all of it did.
pub type SentAt = Result<Instant, String>;

/// Notes that arrived from the synth's own keyboard. They are counted and
/// logged only: never echoed, never mixed with the notes the workstation plays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct KeyboardNotesSeen {
    /// Note-ons per MIDI channel; index 0 is channel 1.
    pub note_ons: [u64; 16],
    /// Note-offs per MIDI channel (a note-on at velocity 0 counts here).
    pub note_offs: [u64; 16],
    /// The most recent one.
    pub last: Option<KeyboardNote>,
    /// Keys held on the synth's keyboard now, lowest first. A channel holds a key from a note-on
    /// to a note-off (or a note-on at velocity 0). Only the last channel to release it removes
    /// the key. A PANIC, a port change, a disconnect and a reconnect empty it,
    /// so a note-off lost on the way never holds a key for
    /// good; a key still down then counts again from its next press, and the log names the keys
    /// forgotten and why.
    pub held: Vec<u8>,
    /// The keys forgotten that way that nothing has been heard of since. `None` once any key is
    /// pressed, or once each of them has been let go.
    pub forgotten: Option<KeysForgotten>,
    /// Local history shared with status readers. Use [`Self::hold_id`] to inspect a press.
    #[serde(skip)]
    pub holds: Arc<KeyboardHolds>,
}

/// The engine numbers each uninterrupted physical hold once, even across channels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyboardHolds {
    latest: u64,
    forgotten_through: u64,
    active: HashMap<u8, KeyboardHold>,
    /// When each key last went up.
    let_go: HashMap<u8, Instant>,
    after_rest: Option<AfterRest>,
}

/// A press that found every key up, and for how long, by when the messages came. `None` where this
/// engine knows of no lift before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AfterRest {
    /// The press ([`KeyboardNotesSeen::hold_id`]).
    pub hold: u64,
    /// How long no key had been down.
    pub rest: Option<Duration>,
    /// How long the key pressed had been up itself.
    pub own: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyboardHold {
    id: u64,
    channels: u16,
}

impl KeyboardNotesSeen {
    /// Identity of this key's current press within this engine, if observed. A full release
    /// and repeat between two status reads gets a newer ID, even if the held list is identical.
    /// A duplicate note-on or another channel joining the same hold keeps the original ID.
    pub fn hold_id(&self, key: u8) -> Option<u64> {
        self.holds.active.get(&key).map(|hold| hold.id)
    }

    /// A new hold of the same key after an observed release. A forced
    /// flush can also change the ID, but proves nothing about the finger.
    pub fn repressed(&self, key: u8, previous: u64) -> bool {
        previous > self.holds.forgotten_through && self.hold_id(key).is_some_and(|now| now > previous)
    }

    /// The last press that found every key up. A reader that looks every 10 ms cannot tell from the
    /// keys held whether they were all up in between, or for how long.
    pub fn after_rest(&self) -> Option<AfterRest> {
        self.holds.after_rest
    }

    fn key_down(&mut self, key: u8, channel: usize, at: Instant) {
        let holds = Arc::make_mut(&mut self.holds);
        if holds.active.is_empty() {
            let since = |up: Option<&Instant>| up.map(|&up| at.saturating_duration_since(up));
            holds.after_rest = Some(AfterRest { hold: holds.latest + 1, rest: since(holds.let_go.values().max()), own: since(holds.let_go.get(&key)) });
        }
        let hold = holds.active.entry(key).or_insert_with(|| {
            holds.latest += 1;
            self.held.insert(self.held.partition_point(|&k| k < key), key);
            KeyboardHold { id: holds.latest, channels: 0 }
        });
        hold.channels |= 1 << channel;
    }

    fn key_up(&mut self, key: u8, channel: usize, at: Instant) {
        let holds = Arc::make_mut(&mut self.holds);
        if let Some(hold) = holds.active.get_mut(&key) {
            hold.channels &= !(1 << channel);
            if hold.channels == 0 {
                holds.active.remove(&key);
                holds.let_go.insert(key, at);
                self.held.retain(|&k| k != key);
            }
        }
    }

    /// Forget owners with the route. Keep the sequence so a new press cannot look continuous.
    fn forget_held(&mut self) -> Vec<u8> {
        if self.holds.latest != self.holds.forgotten_through {
            let holds = Arc::make_mut(&mut self.holds);
            holds.forgotten_through = holds.latest;
            holds.active.clear();
            holds.let_go.clear();
        }
        std::mem::take(&mut self.held)
    }
}

/// Keys that were held on the synth's keyboard when what the app knew of them was thrown away. One
/// still down plays nothing until it is pressed again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeysForgotten {
    /// Lowest first.
    pub keys: Vec<u8>,
    /// What threw them away, such as a PANIC, a port change or a reconnect.
    pub why: String,
    /// Wall clock (ms since the Unix epoch) when it did.
    pub at_ms: u64,
}

/// [`KeysForgotten::why`] where the synth was there throughout.
const PANICKED: &str = "PANIC";
const PORT_CHANGED: &str = "the MIDI port changed";

impl KeysForgotten {
    /// The synth was there throughout, so a key may well be under a finger still. After one that went
    /// away and came back nobody has a hand on it.
    pub fn may_be_down(&self) -> bool {
        self.why == PANICKED || self.why == PORT_CHANGED
    }
}

/// One note message from the synth's keyboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyboardNote {
    /// MIDI channel, 1 to 16.
    pub channel: u8,
    pub note: u8,
    pub velocity: u8,
    /// true for a note-on, false for a note-off.
    pub on: bool,
    /// Wall clock (ms since the Unix epoch) when it arrived.
    pub received_ms: u64,
}

/// An edit-buffer dump (41h) the synth sent, as it arrived.
#[derive(Debug, Clone)]
pub struct ReceivedEditBuffer {
    /// The message, F0 to F7.
    pub raw: Vec<u8>,
    pub patch: HardwarePatch,
    /// Arrival time, for matching a reply to the request that asked for it.
    pub received_at: Instant,
    /// Arrival wall clock, ms since the Unix epoch.
    pub received_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConnectionStatus {
    Connected { port_name: String },
    /// No synth found. Edits stay offline.
    Disconnected,
    /// The synth looks like it is in the other Multi-channel MIDI mode than
    /// the workstation (NRPN arriving while set to multi-channel, or panel CCs
    /// only ever on channel 1). Global mode PROG 11 toggles it on the synth.
    SingleChannelWarning { port_name: String },
}

impl ConnectionStatus {
    pub fn is_connected(&self) -> bool {
        !matches!(self, ConnectionStatus::Disconnected)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrajectoryProgress {
    pub name: String,
    pub progress: f32,
    pub elapsed_ms: u64,
    pub duration_ms: u64,
    /// Wall clock (ms since the Unix epoch) when this run was started. The
    /// GUI compares it with the runs it started itself to tell who started it.
    pub started_ms: u64,
}

/// The policy a run_policy job is running, as the window's Stage Mode shows it. The runner
/// refreshes it four times a second and clears it when it stops.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PolicyStatus {
    pub name: String,
    /// A swapped policy can display a new name while its original guard stays armed.
    /// None when the launch name still identifies the guard.
    #[serde(skip)]
    pub guard_job: Option<String>,
    /// Wall clock (ms since the Unix epoch) when the run started.
    pub started_ms: u64,
    /// How long it is to run. `None` for a mode started in the window, which runs until it is
    /// stopped.
    pub duration_ms: Option<u64>,
    /// Median and 95th percentile, ms, from the arrival of a mic sample to the CC it led to
    /// leaving the worker, over the newest of them. `None` until a CC has been timed.
    pub pipeline_median_ms: Option<f64>,
    pub pipeline_p95_ms: Option<f64>,
    /// CCs those two are over, 20,000 at most.
    pub latency_samples: usize,
    /// The slowest voice rule's analysis lag and smoothing + median pipeline + the synth's
    /// measured note-on to sound, ms: an estimate of voice in to synth out, without the mic's
    /// input delay and with a CC's response unmeasured; not a measurement of the whole path.
    pub estimate_voice_to_synth_ms: Option<f64>,
    pub ccs_sent: u64,
    /// The person started it from the window's Stage switch, not an agent: agents' calls that
    /// play or change the patch are refused while it runs.
    pub from_window: bool,
    /// How much of the synth the mic hears, once both have sounded in the run.
    pub echo: Option<EchoStatus>,
    /// Under Sing's auto key, the key the run has found from the notes sung so far ("D minor");
    /// None before it has found one, and under any other key.
    pub sing_key_found: Option<String>,
    /// Under a Sing meter, the beat the note sounding started on, 1 the downbeat; None with no
    /// meter or for a note that started between beats.
    pub sing_beat: Option<u8>,
    /// How many dB the run reads the mic louder by, learned from the voice; None until it has
    /// heard enough of one, in this run or an earlier one on the same mic.
    pub voice_trim_db: Option<f32>,
    /// How far the voice the run hears stands over the gate it opens at, dB, with the synth taken
    /// out of the mic and the room known: the loudest of the last ticks ([`Engine::follow_voice`]).
    /// None while no mic is read, and while what is over the gate is taken for the synth in the mic.
    pub voice_over_gate_db: Option<f32>,
    /// Latest target from this Vocoder run, independent of the worker's FINE settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_spread: Option<ps3300_core::policy::LiveSpread>,
    /// Keys held with no voice stay silent under this policy: with a key down the mic alone
    /// writes every panel's mixer volume (`Policy::keys_wait_for_voice`). The Stage view's KEYS
    /// readout says so.
    pub keys_wait_for_voice: bool,
    /// In words, the panels the policy plays that are switched off on the mixer
    /// (`Policy::panels_off`); None with every one on.
    pub panels_off: Option<String>,
    /// Where the saved sentence of a policy that has one stands.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phrase: Option<ps3300_core::phrase::LivePhrase>,
}

/// The synth in the mic of a voice mode, as echo cancelling reads it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct EchoStatus {
    /// The synth's part of the mic against the rest of it, 300 to 5000 Hz, dB. Near 0 the mic
    /// hears as much synth as voice.
    pub against_voice_db: f32,
    /// How much of the synth's part is taken out now, percent.
    pub removing_pct: u8,
}

/// The beat servo a hold_beating_drone job runs, as the window's Stage Mode shows it. The job
/// refreshes it at each beat reading and clears it when it stops.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ServoStatus {
    /// The panel whose FINE the servo trims and the panel it beats against, 0 LEFT to 2 RIGHT.
    pub panel: u8,
    pub against: u8,
    /// The beat rate it holds to, Hz.
    pub target_hz: f64,
    /// The newest reading, Hz, and its confidence, 0 to 1. `None` before the first.
    pub beat_hz: Option<f64>,
    pub confidence: Option<f64>,
    /// True once the servo has found its side and holds the rate.
    pub locked: bool,
    /// Wall clock (ms since the Unix epoch) when the hold started.
    pub started_ms: u64,
    pub duration_ms: u64,
}

/// The most recent audition: notes held for a fixed time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditionStatus {
    /// Notes after folding into the keyboard range.
    pub notes: Vec<u8>,
    /// 0 LEFT, 1 CENTER, 2 RIGHT; `None` plays every panel.
    pub panel: Option<u8>,
    /// Wall clock (ms since the Unix epoch) at the call.
    pub started_ms: u64,
    /// Wall clock when the hold ends.
    pub until_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatus {
    pub connection: ConnectionStatus,
    /// Kept for status compatibility. Always false without test support.
    pub demo: bool,
    pub midi_enabled: bool,
    pub available_ports: Vec<String>,
    pub port_override: Option<String>,
    pub trajectory: Option<TrajectoryProgress>,
    /// MIDI file playback in progress, if any.
    pub midi_playback: Option<TrajectoryProgress>,
    /// Keys the MIDI file playback is holding, as (panel, note); panel `None`
    /// sounds on every panel. Meaningful only while `midi_playback` is set.
    pub playback_notes: Vec<(Option<u8>, u8)>,
    /// Notes the trajectory is holding.
    pub held_notes: Vec<u8>,
    /// The same keys as (panel, note); panel `None` sounds on every panel.
    pub held_keys: Vec<(Option<u8>, u8)>,
    /// The last audition (GUI key click, audition_chord or a measurement note).
    pub audition: Option<AuditionStatus>,
    /// Every message the port took but notes, and the notes sent as given. With no synth connected,
    /// the edits applied offline. Notes an audition, a trajectory or a MIDI file
    /// plays are not counted, nor are notes that were held for a connect.
    pub messages_sent: u64,
    pub messages_received: u64,
    pub device_identity: Option<String>,
    /// What the connected synth said about itself in its Device Inquiry
    /// reply, sent on every connect. `None` until a reply arrives.
    pub capabilities: Option<Capabilities>,
    pub layout: WireLayout,
    /// True once the mode probe has read the Multi-channel MIDI setting from
    /// the connected synth; false while `layout` is only the configured guess.
    pub mode_detected: bool,
    /// The live port can open for output alone. None without a real port.
    pub midi_input_open: Option<bool>,
    /// Why this connection's mode probe finished without confirming the layout.
    pub mode_probe_error: Option<&'static str>,
    /// Last SysEx event (dump received, ACK or NAK).
    pub last_sysex: Option<String>,
    /// Notes the synth's keyboard sent over USB, if it sends any.
    pub keyboard_notes_seen: KeyboardNotesSeen,
    /// The replay_session take recording now, if any. The window shows MEASURING for all of it,
    /// between the replayed calls as well as during them.
    pub replay: Option<ReplayStatus>,
}

impl EngineStatus {
    /// Whether the connection represents a hardware instrument.
    pub fn on_hardware(&self) -> bool {
        self.connection.is_connected() && !self.demo
    }

    /// The PS-3300's identity reply carries its Global channel in the device ID
    /// (MIDI implementation, Identity Reply). One-based for display only. Never
    /// switch routing on this evidence, which dates from the inquiry.
    pub fn reported_global_channel(&self) -> Option<u8> {
        let caps = self.capabilities.as_ref()?;
        let msg = &caps.raw_reply;
        if !self.on_hardware() || !caps.is_ps3300 || msg.len() != 15 || msg[14] != 0xf7 || msg[1..14].iter().any(|b| *b > 0x7f) {
            return None;
        }
        let id = sysex::parse_identity_reply(msg)?;
        (id.is_ps3300() && id.device_id < 16).then_some(id.device_id + 1)
    }

    /// Clear the previous port's evidence together, including on a same-scan replacement.
    fn forget_port(&mut self) -> Vec<u8> {
        self.device_identity = None;
        self.capabilities = None;
        self.mode_detected = false;
        self.midi_input_open = None;
        self.mode_probe_error = None;
        self.last_sysex = None;
        self.keyboard_notes_seen.forget_held()
    }
}

/// A replay_session take in progress, as the window's activity strip shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayStatus {
    /// The session being replayed.
    pub session: String,
    /// Wall clock (ms since the Unix epoch) when the take started recording.
    pub started_ms: u64,
    /// The recorded session's length, ms: how long the take is expected to run.
    pub duration_ms: u64,
}

/// Where a PANIC's All Notes Off went, once the worker released everything it held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanicSent {
    /// Out the open MIDI port, or to the test stand-in.
    ToSynth,
    /// No synth was connected: the worker released everything it held, with nowhere to send.
    NoSynth,
}

/// Why a PANIC cannot be reported as done: its All Notes Off did not go out, or no answer came.
/// The text (`Display`) says which, for a caller to show as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanicFailed {
    /// The worker had stopped, so nothing was released or sent. Holds the refusal, with why.
    Refused(String),
    /// The port closed while All Notes Off went out, so the synth may not have it.
    PortClosed,
    /// The worker did not answer within this wait: it may be stuck in a step.
    NoAnswer(Duration),
    /// The worker ended before it took the PANIC; its own exit releases what it held.
    EndedFirst,
}

impl std::fmt::Display for PanicFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PanicFailed::Refused(why) => write!(f, "{why}"),
            PanicFailed::PortClosed => write!(f, "the MIDI port closed while All Notes Off went out, so the synth may still sound"),
            PanicFailed::NoAnswer(wait) => write!(f, "the MIDI worker did not answer within {} ms, so it may be stuck and the synth may still sound", wait.as_millis()),
            PanicFailed::EndedFirst => write!(f, "the MIDI worker ended before it took the PANIC, so this PANIC sent nothing; the worker's own exit ran the release, and its status says how that went"),
        }
    }
}

/// Why a trajectory did not start.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum PlayError {
    #[error(transparent)]
    Trajectory(#[from] TrajectoryError),
    /// The reviewed playback no longer owns this start.
    #[error("{0}")]
    Interrupted(String),
    /// The worker has stopped, with why: nothing reaches the synth, so nothing played.
    #[error("{0}")]
    WorkerStopped(String),
}

/// What a release did, from whether bytes reached a synth before it and after it: a port that
/// was open before and closed after may have cut the All Notes Off short.
fn panic_outcome(linked_before: bool, linked_after: bool) -> Result<PanicSent, PanicFailed> {
    match (linked_before, linked_after) {
        (true, true) => Ok(PanicSent::ToSynth),
        (true, false) => Err(PanicFailed::PortClosed),
        (false, _) => Ok(PanicSent::NoSynth),
    }
}

/// The release's outcome in words, for the log and the worker's status.
fn outcome_says(outcome: &Result<PanicSent, PanicFailed>) -> String {
    match outcome {
        Ok(PanicSent::ToSynth) => "All Notes Off went to the synth".into(),
        Ok(PanicSent::NoSynth) => "no synth was connected to send All Notes Off to".into(),
        Err(e) => e.to_string(),
    }
}

/// A PANIC handed to the worker ([`Engine::send_panic`]); its answer comes at the worker's next
/// tick.
#[derive(Debug)]
pub struct PanicPending {
    rx: Receiver<Result<PanicSent, PanicFailed>>,
    sent: Instant,
    /// The worker's answer once [`PanicPending::poll`] has read it, so a later poll gives it
    /// again rather than the hang-up that follows it.
    answer: std::cell::OnceCell<Result<PanicSent, PanicFailed>>,
}

impl PanicPending {
    /// Wait up to `wait` for the worker's answer. No answer in that time is
    /// [`PanicFailed::NoAnswer`]; a worker that ended before it took the PANIC is
    /// [`PanicFailed::EndedFirst`].
    pub fn wait(self, wait: Duration) -> Result<PanicSent, PanicFailed> {
        if let Some(answer) = self.answer.get() {
            return answer.clone();
        }
        match self.rx.recv_timeout(wait) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(PanicFailed::NoAnswer(wait)),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(PanicFailed::EndedFirst),
        }
    }

    /// The answer without blocking, for a caller that cannot wait (the window, once a frame):
    /// `None` while it may still come, then the answer, or [`PanicFailed::NoAnswer`] while
    /// [`PANIC_ACK_WAIT`] has passed since the PANIC went to the worker with no answer yet. An
    /// answer, once read, is given again by every later poll.
    pub fn poll(&self) -> Option<Result<PanicSent, PanicFailed>> {
        if let Some(answer) = self.answer.get() {
            return Some(answer.clone());
        }
        let answer = match self.rx.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Disconnected) => Err(PanicFailed::EndedFirst),
            Err(mpsc::TryRecvError::Empty) if self.sent.elapsed() >= PANIC_ACK_WAIT => return Some(Err(PanicFailed::NoAnswer(PANIC_ACK_WAIT))),
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        Some(self.answer.get_or_init(|| answer).clone())
    }
}

/// The MIDI worker's life, as [`Engine::worker_status`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerState {
    /// Ticking: it began a tick within [`WORKER_STALL`].
    Running,
    /// Not ended, but it has begun no tick for [`WORKER_STALL`] or more: stuck in a step.
    Stalled,
    /// Ended by a shutdown, or by the engine being dropped.
    Stopped,
    /// Ended by a panic in a tick.
    Panicked,
    /// The thread could not be started.
    NotStarted,
}

/// Whether the MIDI worker runs, for status and `/health`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkerStatus {
    /// True while it runs and ticks. False means nothing sent from here reaches the synth.
    pub alive: bool,
    pub state: WorkerState,
    /// Since it last began a tick, ms. It ticks every 10 ms. `None` before its first tick.
    pub last_tick_ms_ago: Option<u64>,
    /// Why it is not alive: how it ended and what its release on the way out did, or how long it
    /// has been stuck. `None` while alive.
    pub reason: Option<String>,
}

/// The worker thread's heartbeat and end, written by the thread and read by the engine.
#[derive(Debug)]
struct WorkerLife {
    born: Instant,
    /// When the worker last began a tick, ms after `born` plus one; 0 before its first. It stands
    /// alone, so `Relaxed` is enough.
    last_tick: AtomicU64,
    /// The place of its next grid tick, ns after `born`; 0 before the first. Stands alone, as
    /// `last_tick` does.
    next_grid: AtomicU64,
    /// How it ended and why; `None` while it runs. Set by the drop guard after its release.
    end: Mutex<Option<(WorkerState, String)>>,
    /// Woken when `end` is set, for every caller waiting on it ([`WorkerLife::wait_end`]).
    ended_cv: Condvar,
    /// The worker's thread, set by the thread itself before its first tick, so a wait called on
    /// it (the engine dropped by the worker's own handle) returns instead of waiting on itself.
    thread: OnceLock<ThreadId>,
}

impl WorkerLife {
    fn new() -> Self {
        Self { born: Instant::now(), last_tick: AtomicU64::new(0), next_grid: AtomicU64::new(0), end: Mutex::new(None), ended_cv: Condvar::new(), thread: OnceLock::new() }
    }

    fn on_worker_thread(&self) -> bool {
        self.thread.get() == Some(&std::thread::current().id())
    }

    /// Wait until the worker's end is recorded, which is after its release, or until `deadline`.
    /// True when it has ended. Any number of callers may wait at once; each is woken by the
    /// record. Not to be called on the worker's own thread, which would wait on itself.
    fn wait_end(&self, deadline: Instant) -> bool {
        let mut end = self.end.lock().unwrap_or_else(|e| e.into_inner());
        while end.is_none() {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            end = match self.ended_cv.wait_timeout(end, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        true
    }

    fn since_born_ms(&self) -> u64 {
        self.born.elapsed().as_millis() as u64 + 1
    }

    fn beat(&self) {
        self.last_tick.store(self.since_born_ms(), Ordering::Relaxed);
    }

    /// Record how the worker ended; the first record stands. Wakes every caller waiting on it.
    fn ended(&self, state: WorkerState, why: String) {
        self.end.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert((state, why));
        self.ended_cv.notify_all();
    }

    fn end(&self) -> Option<(WorkerState, String)> {
        self.end.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn status(&self) -> WorkerStatus {
        let last = self.last_tick.load(Ordering::Relaxed);
        let ago = (last > 0).then(|| self.since_born_ms().saturating_sub(last));
        if let Some((state, why)) = self.end() {
            return WorkerStatus { alive: false, state, last_tick_ms_ago: ago, reason: Some(why) };
        }
        let quiet = ago.unwrap_or_else(|| self.since_born_ms());
        if quiet >= WORKER_STALL.as_millis() as u64 {
            let reason = format!("it has begun no tick for {quiet} ms; it ticks every {} ms", TICK.as_millis());
            return WorkerStatus { alive: false, state: WorkerState::Stalled, last_tick_ms_ago: ago, reason: Some(reason) };
        }
        WorkerStatus { alive: true, state: WorkerState::Running, last_tick_ms_ago: ago, reason: None }
    }
}

/// How late the worker's wakes came, written by the worker and read by the engine for status
/// ([`Engine::tick_lateness`]). Each count stands alone, so `Relaxed` is enough, and a reader may
/// see one bucket's count a wake ahead of another's.
#[derive(Debug, Default)]
struct WakeLateness {
    /// Grid ticks per bucket: how long after its place on the 10 ms grid each began.
    ticks: [AtomicU64; LATENESS_BUCKETS],
    /// Wakes between grid ticks per bucket: how long after the deadline it slept to (an armed
    /// audition's strike or clear, an audition's release, a trajectory's or a MIDI playback's
    /// event, the end of a request's or a program change's spacing) each began.
    deadlines: [AtomicU64; LATENESS_BUCKETS],
    /// Grid ticks that never ran because the wake before them came past their place.
    skipped: AtomicU64,
    // Never wait on a status reader in the MIDI worker. The cumulative
    // count lets a reader discard the old detail after a missed publication.
    // Newest first. Keep a fixed window so consecutive skips, including a
    // zero-length wait after a long wake, can be inspected between polls.
    last_skip: Mutex<[Option<(u64, Instant, GridSkip)>; 8]>,
    late_ticks: AtomicU64,
    last_late_wait: Mutex<Option<(u64, WaitTiming)>>,
    last_playback_skip: Mutex<Option<(u64, Instant, GridSkip)>>,
    last_audition_skip: Mutex<Option<(u64, Instant, GridSkip)>>,
    skipped_in_playback: AtomicU64,
    skipped_in_audition: AtomicU64,
    skipped_before_wait: AtomicU64,
    skipped_during_wait: AtomicU64,
    skipped_in_timer_call: AtomicU64,
    skipped_after_wait: AtomicU64,
    skipped_without_wait: AtomicU64,
    total_tick_us: AtomicU64,
    worst_tick_us: AtomicU64,
    worst_deadline_us: AtomicU64,
    /// The longest grid tick since [`Engine::longest_tick`] was last asked.
    #[cfg(any(test, feature = "test-support"))]
    longest_us: AtomicU64,
}

fn lateness_bucket(late: Duration) -> usize {
    LATENESS_EDGES_MS.iter().position(|&edge| late < Duration::from_millis(edge)).unwrap_or(LATENESS_EDGES_MS.len())
}

impl WakeLateness {
    // Only called on a skip. Count crossed grid boundaries, not the rounded
    // length of each interval. A short interval can cross a boundary.
    fn record_wait(&self, grid: Instant, skipped: u32, timing: Option<(Instant, Instant, Instant)>,
                   call: Option<(Instant, Instant)>) -> u32 {
        let Some((began, _, returned)) = timing else {
            self.skipped_without_wait.fetch_add(u64::from(skipped), Ordering::Relaxed);
            return 0;
        };
        let places = |at| grid_place(grid, at).1.min(skipped);
        let before = places(began);
        let through = places(returned).max(before);
        self.skipped_during_wait.fetch_add(u64::from(through - before), Ordering::Relaxed);
        self.skipped_after_wait.fetch_add(u64::from(skipped - through), Ordering::Relaxed);
        if let Some((entry, exit)) = call
            && began <= entry && entry <= exit && exit <= returned
        {
            let inside = places(exit) - places(entry);
            self.skipped_in_timer_call.fetch_add(u64::from(inside), Ordering::Relaxed);
        }
        before
    }

    fn tick(&self, now: Instant, late: Duration, skipped: u32, playing: bool, before_wait: u32, wait: Option<WaitTiming>) {
        if late >= TRACE_LATE {
            let count = self.late_ticks.fetch_add(1, Ordering::Relaxed) + 1;
            if let Ok(mut slot) = self.last_late_wait.try_lock() {
                *slot = wait.map(|timing| (count, timing));
            }
        }
        if skipped != 0 {
            if playing {
                let count = self.skipped_in_playback.fetch_add(u64::from(skipped), Ordering::Relaxed) + u64::from(skipped);
                if let Ok(mut slot) = self.last_playback_skip.try_lock() {
                    *slot = Some((count, now, GridSkip {
                        age_ms: 0,
                        late_ms: late.as_secs_f64() * 1000.,
                        places: skipped,
                        before_wait: before_wait.min(skipped),
                        in_playback: true,
                        wait,
                    }));
                }
            }
            self.skipped_before_wait.fetch_add(u64::from(before_wait.min(skipped)), Ordering::Relaxed);
        }
        self.ticks[lateness_bucket(late)].fetch_add(1, Ordering::Relaxed);
        if skipped != 0 {
            let total = self.skipped.fetch_add(u64::from(skipped), Ordering::Relaxed) + u64::from(skipped);
            if let Ok(mut slot) = self.last_skip.try_lock() {
                slot.rotate_right(1);
                slot[0] = Some((total, now, GridSkip {
                    age_ms: 0,
                    late_ms: late.as_secs_f64() * 1000.,
                    places: skipped,
                    before_wait: before_wait.min(skipped),
                    in_playback: playing,
                    wait,
                }));
            }
        }
        self.total_tick_us.fetch_add(late.as_micros() as u64, Ordering::Relaxed);
        self.worst_tick_us.fetch_max(late.as_micros() as u64, Ordering::Relaxed);
    }

    fn deadline(&self, late: Duration) {
        self.deadlines[lateness_bucket(late)].fetch_add(1, Ordering::Relaxed);
        self.worst_deadline_us.fetch_max(late.as_micros() as u64, Ordering::Relaxed);
    }

    fn recent_skips(&self, through: u64) -> Vec<RecentGridSkip> {
        // Release the worker's publication slot before allocating or formatting a reply.
        let history = match self.last_skip.try_lock() {
            Ok(slot) => *slot,
            Err(_) => return Vec::new(),
        };
        let now = Instant::now();
        history.into_iter().rev().flatten().filter(|&(total, _, _)| total <= through).map(|(total, at, mut event)| {
            event.age_ms = now.saturating_duration_since(at).as_millis() as u64;
            RecentGridSkip { through: total, event }
        }).collect()
    }

    fn status(&self) -> TickLateness {
        let read = |b: &[AtomicU64; LATENESS_BUCKETS]| b.iter().map(|c| c.load(Ordering::Relaxed)).collect();
        let ms = |us: &AtomicU64| us.load(Ordering::Relaxed) as f64 / 1000.0;
        let sample = self.last_skip.try_lock().ok().and_then(|slot| slot[0]);
        let ticks_skipped = self.skipped.load(Ordering::Relaxed);
        let last_skip = sample.filter(|(total, _, _)| *total == ticks_skipped).map(|(_, at, mut detail)| {
            detail.age_ms = at.elapsed().as_millis() as u64;
            detail
        });
        let playing = self.last_playback_skip.try_lock().ok().and_then(|slot| *slot);
        let skipped_in_playback = self.skipped_in_playback.load(Ordering::Relaxed);
        let last_playback_skip = playing.filter(|(total, _, _)| *total == skipped_in_playback).map(|(_, at, mut detail)| {
            detail.age_ms = at.elapsed().as_millis() as u64;
            detail
        });
        let audition = self.last_audition_skip.try_lock().ok().and_then(|slot| *slot);
        let skipped_in_audition = self.skipped_in_audition.load(Ordering::Relaxed);
        let last_audition_skip = audition.filter(|(total, _, _)| *total == skipped_in_audition).map(|(_, at, mut detail)| {
            detail.age_ms = at.elapsed().as_millis() as u64;
            detail
        });
        TickLateness {
            bucket_edges_ms: LATENESS_EDGES_MS.to_vec(),
            last_late_wait: self.last_late_wait.try_lock().ok().and_then(|slot| *slot)
                .filter(|(count, _)| *count == self.late_ticks.load(Ordering::Relaxed))
                .map(|(_, wait)| wait),
            ticks: read(&self.ticks),
            deadlines: read(&self.deadlines),
            ticks_skipped,
            last_skip,
            last_playback_skip,
            last_audition_skip,
            skipped_in_playback,
            skipped_in_audition,
            skipped_before_wait: self.skipped_before_wait.load(Ordering::Relaxed),
            skipped_during_wait: self.skipped_during_wait.load(Ordering::Relaxed),
            skipped_in_timer_call: self.skipped_in_timer_call.load(Ordering::Relaxed),
            skipped_after_wait: self.skipped_after_wait.load(Ordering::Relaxed),
            skipped_without_wait: self.skipped_without_wait.load(Ordering::Relaxed),
            total_tick_us: self.total_tick_us.load(Ordering::Relaxed),
            worst_tick_ms: ms(&self.worst_tick_us),
            worst_deadline_ms: ms(&self.worst_deadline_us),
        }
    }
}

const TRACE_LATE: Duration = Duration::from_millis(1);

/// One completed wait on the Mac's raw uptime clock. Same clock across
/// processes on one boot. Never used to schedule reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct HostWait {
    pub entered_us: u64,
    pub due_us: u64,
    pub returned_us: u64,
    pub uncertainty_us: u64,
    /// Whole microseconds from the clock read used to compute the relative
    /// interval to the pre-kevent stamp. The kernel's arm time is unknown.
    pub arm_delay_us: u64,
    /// A stale preparation discarded at entry. The submitted interval was
    /// recomputed there, so its arm_delay_us is zero.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refreshed_after_us: Option<std::num::NonZeroU64>,
}

/// One late wake can pass multiple grid positions. This records worker
/// scheduling, independently of when audio reached the interface.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize)]
pub struct TimerTrace {
    pub kernel_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_wait: Option<HostWait>,
    pub events: u32,
    pub timeouts: u32,
    pub interrupts: u32,
    pub fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct WaitTiming {
    pub timer: Option<TimerTrace>,
    pub requested_ms: f64,
    pub elapsed_ms: f64,
    pub after_return_ms: f64,
    pub audition: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GridSkip {
    pub wait: Option<WaitTiming>,
    /// Time since the worker woke, at the instant status was read.
    pub age_ms: u64,
    pub late_ms: f64,
    pub places: u32,
    pub before_wait: u32,
    /// A live policy, trajectory or MIDI file was active at wake.
    pub in_playback: bool,
}

/// One retained wake. Its grid places run from `through - places + 1` through `through`,
/// inclusive, in this worker's cumulative skip count.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct RecentGridSkip {
    pub through: u64,
    #[serde(flatten)]
    pub event: GridSkip,
}

/// How late the MIDI worker's wakes came since it started, for status: the evidence that sends go
/// on time. The worker ticks on a 10 ms grid of logical time and wakes between ticks for the
/// deadlines it holds; each wake is counted by how long after its due instant it began, in
/// buckets whose upper edges `bucket_edges_ms` gives (the last bucket has none). How late a wake
/// on time is on the unit is not measured yet. A tick that runs long (a blocked send) makes the
/// next one late, and one late by a whole tick or more skips the grid places it passed
/// (`ticks_skipped`), so the ticks after it land on the grid again. The spacing of requests and
/// program changes is a deadline of its own and makes no tick late.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TickLateness {
    /// Last observed wait on a grid tick at least 1 ms late, including
    /// ticks that still ran. Best effort only, never a count of losses.
    pub last_late_wait: Option<WaitTiming>,
    /// Upper edge of each bucket but the last, ms.
    pub bucket_edges_ms: Vec<u64>,
    /// Grid ticks per bucket, by how long after its place on the grid each began.
    pub ticks: Vec<u64>,
    /// Inter-tick deadlines (including wakes crossing a tick) per bucket, by how long after its deadline each began.
    pub deadlines: Vec<u64>,
    /// Grid places no tick ran at, because the wake before came past them.
    pub ticks_skipped: u64,
    /// Absent before the first skip or when publication raced a status read.
    pub last_skip: Option<GridSkip>,
    /// Playback evidence survives subsequent idle skips. Absent on contention.
    pub last_playback_skip: Option<GridSkip>,
    /// Latest skipped wake while an audition was armed or a release pending.
    pub last_audition_skip: Option<GridSkip>,
    /// Of those, grid places skipped with a trajectory, MIDI file or live policy active.
    /// A skipped grid place need not imply a lost note or control.
    pub skipped_in_playback: u64,
    /// Grid places missed while an audition was armed or a note release was due.
    pub skipped_in_audition: u64,
    /// Of the total, places already skipped when the worker reached its last wait.
    /// Overlaps skipped_in_playback. Descheduling can occur on either side of the wait.
    pub skipped_before_wait: u64,
    /// Grid places crossed between the start and return of the worker's wait.
    pub skipped_during_wait: u64,
    /// Subset of skipped_during_wait spanned by a single successful macOS
    /// timer call. Includes time waiting to be scheduled after a timer fires.
    pub skipped_in_timer_call: u64,
    /// Grid places crossed after the wait returned but before the wake.
    pub skipped_after_wait: u64,
    /// Missed places with no preceding wait to measure.
    pub skipped_without_wait: u64,
    /// Sum of actual grid wake delays in whole microseconds, excluding unexecuted places.
    pub total_tick_us: u64,
    /// The latest tick, ms after its place.
    pub worst_tick_ms: f64,
    /// The latest wake for a deadline, ms after it.
    pub worst_deadline_ms: f64,
}

/// An engine this process started, for [`Engine::stop_all`]. The worker's life is held apart from
/// the engine, so a stop that finds the engine mid-drop can still wait for its worker's release.
#[derive(Clone)]
struct Registered {
    engine: Weak<Engine>,
    life: Arc<WorkerLife>,
}

/// Every engine this process started whose worker had not ended when the list was last pruned
/// (at each start).
static ENGINES: Mutex<Vec<Registered>> = Mutex::new(Vec::new());

/// [`Engine::stop_all`] over `registered`: PANIC and shut down each engine still reachable whose
/// worker runs, then wait for every running worker's end until one shared deadline. A worker whose
/// engine is mid-drop gets no command (its worker finds the engine gone at its next wake) but is
/// waited for all the same.
fn stop_registered(registered: &[Registered], wait: Duration) -> (usize, usize) {
    let deadline = Instant::now() + wait;
    let running: Vec<&Registered> = registered.iter().filter(|r| r.life.end().is_none()).collect();
    // Held until the waits are over, so an engine whose last other handle goes meanwhile is not
    // dropped (and waited for again) here before the others have had their wait.
    let reached: Vec<Arc<Engine>> = running.iter().filter_map(|r| r.engine.upgrade()).collect();
    for engine in &reached {
        engine.stop_and_panic();
        let _ = engine.tx.send(Command::Shutdown);
    }
    let ended = running.iter().filter(|r| !r.life.on_worker_thread() && r.life.wait_end(deadline)).count();
    drop(reached);
    (running.len(), ended)
}

/// The text of a panic's payload: the message of `panic!` with a string or a format.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic with no message".to_string())
}

/// The connected synth as its Device Inquiry reply describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Capabilities {
    /// Readable identity, e.g. "Korg PS-3300, firmware [0, 1, 1, 0]".
    pub identity: String,
    /// True when manufacturer, family and member are the PS-3300's.
    pub is_ps3300: bool,
    /// Manufacturer ID bytes (one byte, or three starting 00).
    pub manufacturer: Vec<u8>,
    pub family: u16,
    pub member: u16,
    /// The four software revision bytes, as sent.
    pub version: [u8; 4],
    /// The whole reply, F0 to F7.
    pub raw_reply: Vec<u8>,
    /// "multi_channel" or "single_channel_nrpn" once the mode probe has read
    /// it from the synth; `None` while only the configured guess is known.
    pub midi_mode: Option<String>,
    /// Wall clock (ms since the Unix epoch) when the reply arrived.
    pub read_ms: u64,
}

impl Capabilities {
    pub fn unit(&self) -> UnitIdentity {
        UnitIdentity::new(&self.identity, &self.manufacturer, self.family, self.member, self.version)
    }
}

fn mode_name(layout: &WireLayout) -> String {
    if layout.multi_channel { "multi_channel" } else { "single_channel_nrpn" }.to_string()
}

/// Summary of a trajectory that has been started.
#[derive(Debug, Clone, Serialize)]
pub struct TrajectoryInfo {
    pub name: String,
    pub duration_ms: u64,
    pub keyframe_times: Vec<f32>,
    /// The MIDI file playback this start stopped, if one was running.
    pub stopped_midi_playback: Option<String>,
    /// How the continuous values travel: "fine" (the moving 10-bit fields as 41h dumps, the
    /// rest by CC) or "cc".
    pub resolution: &'static str,
    /// The fine stream's fields, rate and planned dumps, when it streams.
    pub fine: Option<FinePlan>,
    /// Why a fine request plays by CC instead, when it does.
    pub fine_fallback: Option<String>,
}

/// Summary of a note sequence that has been started.
#[derive(Debug, Clone, Serialize)]
pub struct SequenceInfo {
    pub name: String,
    /// From the first note (after the lead-in) to the last release or control change.
    pub duration_ms: u64,
    pub lead_in_ms: u64,
    pub notes: usize,
    pub controls: usize,
    /// The trajectory this start stopped, if one was running.
    pub stopped_trajectory: Option<String>,
}

enum Command {
    Guarded(crate::operation::Operation, u64, Box<Command>),
    /// A trajectory, the playback epoch it was started in, and its fine stream if it has one. One
    /// stopped or replaced before this arrived does not start (`Engine::playback_epoch`).
    Play(Box<TrajectoryRunner>, u64, Option<Box<FineStream>>),
    /// A MIDI playback and the generation it was started in (`Engine::playback_generation`). One
    /// stopped or replaced before this arrived does not start (`Engine::playback_from`).
    Sequence(Box<SequencePlayer>, u64),
    /// Stop the trajectory if it was started before this playback epoch, the stop's own. One started
    /// after the stop can have its command taken first, and it plays on.
    StopTrajectory(u64),
    /// Stop the MIDI playback if its generation is below this one, the first the stop does not end
    /// (`Engine::playback_from`), and release its notes alone. A file started after the stop can
    /// have its command taken first, and it plays on.
    StopSequence(u64),
    /// Release everything and send All Notes Off; the worker answers where it went.
    Panic(Option<Sender<Result<PanicSent, PanicFailed>>>),
    Pulse(pulse::Pair),
    Audition { notes: Vec<u8>, velocity: u8, hold: Duration, panel: Option<u8>, swoop: Option<SwoopReview> },
    /// An all-panel audition with some panels armed: their attack hold set by dump, the notes
    /// struck `ARM_LEAD_MS` later, and each armed panel's hold cleared so it comes in `entries`
    /// after the strike. `image` is the engine's edit buffer, used when the worker has sent none.
    ArmedAudition { notes: Vec<u8>, velocity: u8, hold: Duration, entries: [Option<Duration>; 3], image: Box<ProgramImage> },
    /// Hold each (note, panel) for `hold` from now; one already held is not struck again.
    Sustain { notes: Vec<(u8, Option<u8>)>, velocity: u8, hold: Duration },
    /// Release these held (note, panel) pairs now.
    Release(Vec<(u8, Option<u8>)>),
    /// The beat servo's FINE trim through 41h dumps.
    Trim(TrimCommand),
    SelectPort(Option<String>),
    /// Retry the worker's current selection in queue order, including Auto.
    ReconnectPort,
    /// Put the demo's synth in the PS-3300's place, or take it away; the worker answers.
    #[cfg(any(test, feature = "test-support"))]
    Demo(Option<FakeSynth>, Sender<Result<(), String>>),
    /// Send on this Global channel (zero-based) from now on; what holds notes stops first.
    SetGlobalChannel(u8),
    PolicyNotes(Vec<[u8; 3]>, Option<note_trace::Batch>),
    /// An invalidated policy handoff can still owe a release for an
    /// earlier tick. Keep original indices for the per-message receipts.
    PolicyReleases(Vec<[u8; 3]>, Option<note_trace::Batch>),
    Raw(Vec<Vec<u8>>),
    Program(ProgramSlot),
    /// [`Command::Program`] for one the person picked in the window ([`Engine::pick_program`]).
    Pick(ProgramSlot),
    /// Ask for the edit buffer, on this channel or else the Global channel.
    DumpRequest(Option<u8>),
    VerifyImage(u64, Sender<Result<ProgramImage, String>>),
    VerifyProbeImage(u64, Sender<Result<ProgramImage, String>>),
    ProgramDumpRequest(ProgramSlot),
    SlotRead(u64, ProgramSlot, Sender<SentAt>),
    ExactEdit(Box<DialEdit>, Sender<SentAt>),
    /// The low bits of a sound that was gone back to ([`Engine::return_low_bits`]).
    LowBits(Box<ProgramImage>, Sender<LowBits>),
    SlotCommit(u64, u64, Vec<u8>, Arc<Dispatch>, Sender<SentAt>),
    /// An edit-buffer dump (41h) of this image.
    CurrentDump(Box<ProgramImage>),
    /// Checked messages sent as they are; the worker answers with the moment
    /// they left.
    Timed { msgs: Vec<Vec<u8>>, sent: Sender<SentAt> },
    Shutdown,
    /// Tests only: a fault inside the tick, as a bug in any of its steps would make.
    #[cfg(any(test, feature = "test-support"))]
    Fault(TestFault),
}

fn policy_release(m: &[u8; 3]) -> bool {
    m[0] & 0xf0 == 0x80 || (m[0] & 0xf0 == 0x90 && m[2] == 0)
}

impl Command {
    fn traced_notes(&mut self) -> Option<&mut note_trace::Batch> {
        let inner = match self {
            Self::Guarded(_, _, cmd) => cmd.as_mut(),
            other => other,
        };
        match inner {
            Self::PolicyNotes(_, batch) | Self::PolicyReleases(_, batch) => batch.as_mut(),
            _ => None,
        }
    }
}

/// What [`Command::Fault`] does in the tick.
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy)]
enum TestFault {
    #[cfg(test)]
    Panic,
    /// The tick's commands step takes this long by the worker's clock, as a step that runs long.
    Block(Duration),
    /// The release on the way out takes this long before it sends anything, so a test can stop
    /// or drop the engine while it runs.
    #[cfg(test)]
    SlowRelease(Duration),
}

/// A FINE trim stream: one panel's FINE at 10 bits in 41h dumps, while no trajectory runs.
enum TrimCommand {
    Start(Box<FineStream>),
    Set { panel: u8, cents: f32 },
    End,
}

/// Who changed the synth's program ([`Worker::read_after_program_change`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangedBy {
    /// The person, on the synth.
    Synth,
    /// The person, in the window.
    Window,
    /// A caller that is not the person, as an assistant's call is.
    Caller,
}

/// A program change waiting for its edit buffer ([`Engine::program_change_pending`]).
#[derive(Debug)]
struct ProgramWait {
    /// The slot changed to.
    slot: ProgramSlot,
    /// The worker's program epoch for the change (`Worker::program_epoch`), once the change has
    /// gone out or come in; `None` while a change a caller asked for is still on its way to the
    /// worker.
    epoch: Option<u64>,
    /// True while the worker still asks for the edit buffer: with no synth linked, or once it has
    /// stopped asking, no reply is due and nothing is kept back for one.
    reply_due: bool,
    /// False for a change asked for with no synth linked, or that still waited for its spacing as the
    /// link went: it went to no port, so the next synth linked holds whatever it held, and the
    /// connect drops the change ([`Worker::on_connected`]).
    left: bool,
    /// The edit buffer as read that the call took away, given back when the change went to no port.
    replaced: Option<ReceivedEditBuffer>,
}

/// What the worker and the engine knew of the synth's program as a change of it was asked for
/// ([`Worker::before_change`]).
struct BeforeChange {
    runs: RunWrites,
    /// [`Worker::last_dump`].
    copy: Option<ProgramImage>,
    /// The edit buffer as read, `Engine::edit_buffer_dump`.
    read: Option<ReceivedEditBuffer>,
}

/// A field a policy run wrote, or its stop put back, since the last program change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RunWrite {
    target: CcTarget,
    cc: u8,
    /// What the live patch held after the write. Another value there since is someone else's edit;
    /// `None` once someone else asked for the pot at 10 bits, or loaded a sound, either of which can
    /// read the same.
    value: Option<u8>,
    /// The player's own value there as it was noted ([`SynthEngineState::setting`]).
    under: u8,
    /// The run that wrote it; `None` for a stop's put-back.
    by: Option<RestoreTicket>,
    /// False where that run never set it and the speaker saver lowered it under a write.
    set: bool,
}

/// What runs and their stops wrote since the last program change, one entry a field, noted in the
/// same write as the values. Two readers tell them from someone's edit by it:
///
/// - While a program change waits for its edit buffer, a run's value and a stop's both belong to the
///   program before. The flush keeps them back ([`Engine::kept_for_reply`]), the reply shows what the
///   new program stores there, and a run still going carries on over it ([`run_goes_on`]).
/// - At a connect the synth may hold what a run had there as the cable went out, which is nobody's
///   sound: the live patch's value stands ([`adopt_at_connect`]).
#[derive(Debug, Default, Clone)]
struct RunWrites(
    Vec<RunWrite>,
    /// The sounds loaded when it was last read ([`RunWrites::follow_load`]).
    u64,
);

impl RunWrites {
    /// `loaded` counts the sounds loaded so far (`SynthEngineState::sounds_loaded`). After one more,
    /// no field holds what a run left there: where it reads the same, the sound has it so.
    fn follow_load(&mut self, loaded: u64) {
        if std::mem::replace(&mut self.1, loaded) != loaded {
            self.0.iter_mut().for_each(|w| w.value = None);
        }
    }

    /// Note a write of the run `by`, or a stop's put-back, over the live patch `was`, as `st` has it
    /// now, with the player's own value under each. The write set the fields `named`, and any other
    /// that differs is one the speaker saver lowered under it.
    fn note(&mut self, by: Option<RestoreTicket>, named: &[(CcTarget, u8)], was: &HardwarePatch, st: &SynthEngineState) {
        // A field named twice is noted once.
        let moved = st.live_patch.diff(was).map(|(t, cc, _)| (t, cc));
        let fields: std::collections::HashSet<(CcTarget, u8)> = named.iter().copied().chain(moved).collect();
        for (target, cc) in fields {
            let (value, under) = (Some(st.live_patch.get(target, cc)), st.setting(target, cc));
            let set = named.contains(&(target, cc));
            match self.0.iter_mut().find(|w| (w.target, w.cc) == (target, cc)) {
                Some(w) => {
                    w.set = set || (w.set && w.by == by);
                    (w.value, w.by, w.under) = (value, by, under);
                }
                None => self.0.push(RunWrite { target, cc, value, under, by, set }),
            }
        }
    }

    /// A knob on the synth went to `value` on what the run going carries: it stands as the run's.
    fn turned(&mut self, target: CcTarget, cc: u8, value: u8) {
        if let Some(w) = self.0.iter_mut().find(|w| (w.target, w.cc) == (target, cc) && w.by.is_some()) {
            w.value = Some(value);
        }
    }

    /// The fields still where a run or its stop left them in `live`.
    fn runs_in<'a>(&'a self, live: &'a HardwarePatch) -> impl Iterator<Item = &'a RunWrite> {
        self.0.iter().filter(|w| w.stands_in(live))
    }

    /// Someone else asked for the pots of `panels` at 10 bits.
    fn pots_taken(&mut self, panels: impl Iterator<Item = usize>) {
        for p in panels {
            self.0.iter_mut().filter(|w| w.target == CcTarget::Panel(p as u8) && w.is_pot()).for_each(|w| w.value = None);
        }
    }

    /// A program change that these came after never left, and `before` were noted before it: both
    /// count, with the sound's own values from under the earlier.
    fn also(&mut self, before: RunWrites) {
        for old in before.0 {
            match self.0.iter_mut().find(|w| (w.target, w.cc) == (old.target, old.cc)) {
                Some(w) => w.under = old.under,
                None => self.0.push(old),
            }
        }
    }
}

impl RunWrite {
    fn stands_in(&self, live: &HardwarePatch) -> bool {
        self.value == Some(live.get(self.target, self.cc))
    }

    fn is_pot(&self) -> bool {
        self.target != CcTarget::Mixer && ps3300_core::cc::panel::TEMPERAMENT.contains(&self.cc)
    }
}

/// How many edit-buffer requests the worker sends for one program change before it stops asking
/// and says so: the first, and two more each [`crate::mode_probe::REPLY_TIMEOUT`] after the one
/// before went unanswered.
const PROGRAM_CHANGE_ASKS: u8 = 3;

/// How long after an edit-buffer request left its reply is still thought possible
/// ([`Worker::late_asks`]). Chosen, not measured: twenty times the wait for a reply, where the
/// unit's one measured reply came in 2.5 ms. A reply lost for good costs each program change in
/// this time one more request and its reply: the change's own is dropped as the lost one's, and the
/// request it leaves over takes the lost one's age ([`Ask::since`]), so the cost ends this long
/// after the loss, however many changes follow.
const LATE_REPLY_WAIT: Duration = Duration::from_secs(30);

/// An edit-buffer request (11h) that left ([`Worker::dump_asks`]).
#[derive(Debug, Clone, Copy)]
struct Ask {
    /// Global channel carried by 11h, including an explicitly addressed read.
    channel: u8,
    /// The program epoch it was sent in (`Worker::program_epoch`).
    epoch: u64,
    left: Instant,
    /// When the request whose reply may be lost left: this one, or the older one a reply was
    /// counted against that may have been this one's ([`Worker::next_ask`]).
    since: Instant,
    /// [`Worker::edits_sent`] at the earliest request this reply could answer.
    edits: u64,
    /// Which of the mode probe's requests it is ([`Worker::probe_asked`]); `None` for anyone else's.
    probe: Option<u64>,
    /// Route and Global channel for a passive cord check. Keep this on the request even after
    /// its caller has stopped waiting, so a late reply cannot become a PULL.
    passive: Option<(u64, u8)>,
}

/// What a test runs inside a flush ([`Worker::in_flush`]).
#[cfg(test)]
type InFlush = Box<dyn FnMut(&Engine) + Send>;

/// The last CC of a field, as the synth's edit buffer took it ([`Worker::ccs_followed`]).
#[derive(Debug, Clone, Copy)]
struct Followed {
    /// Its place in [`Worker::edits_sent`].
    edit: u64,
    target: CcTarget,
    cc: u8,
    value: u8,
    /// The synth sent it for a knob turned there, not this worker.
    knob: bool,
}

/// Why a slot write or an armed audition waits after a program change, and what ends the wait.
pub(crate) fn program_change_refusal(slot: ProgramSlot) -> String {
    format!(
        "the synth changed to program {} and its edit buffer has not been read since, so the live patch may still be the \
         previous program's sound. The workstation asks the synth for it; the wait ends when the reply comes, or when \
         PULL reads the edit buffer. If no reply comes, check that the synth receives and sends SysEx on the Global channel.",
        slot.label()
    )
}

type Repaint = Box<dyn Fn() + Send + Sync>;

/// A worker control and an editor write must both settle an interrupted A/B before
/// any reader or Undo can see the change. No extra lock or patch copy on a tick.
struct StateWrite<'a> {
    state: RwLockWriteGuard<'a, SynthEngineState>,
    route: &'a AtomicU64,
}

impl std::ops::Deref for StateWrite<'_> {
    type Target = SynthEngineState;
    fn deref(&self) -> &Self::Target { &self.state }
}

impl std::ops::DerefMut for StateWrite<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.state }
}

impl Drop for StateWrite<'_> {
    fn drop(&mut self) {
        if self.state.showing_stored() {
            self.state.settle_stored_compare(self.route.load(Ordering::Acquire));
        }
    }
}

/// The flags, epochs and generations are `SeqCst` on purpose. Most are read without a lock, and
/// several are read in pairs (`panic_count` with `playback_epoch`, `playback_from` with
/// `playback_generation`), so one order that every thread sees is the least a reader has to reason
/// about. The worker's reads are a few loads a tick at 100 Hz, so a weaker ordering would save
/// nothing worth a proof per pair. `revision` is a lone count nothing is paired with, and relaxed.
pub struct Engine {
    route: AtomicU64,
    recent_writes: Mutex<VecDeque<crate::slot_write::WriteRecord>>,
    rejected_starts: AtomicU64,
    state: RwLock<SynthEngineState>,
    status: RwLock<EngineStatus>,
    tx: Sender<Command>,
    revision: AtomicU64,
    repaint: RwLock<Option<Repaint>>,
    /// Bumped whenever a trajectory is started or stopped. A trajectory only
    /// writes the live patch while the epoch it started in is current, so a
    /// patch applied right after a stop is not overwritten by one last tick, and one whose command
    /// reaches the worker after the epoch has moved on does not start ([`Command::Play`]). Moved
    /// under the status lock with the status it goes with, so of two starts at once, or a start and
    /// a stop, the later epoch is the one whose status stands.
    playback_epoch: AtomicU64,
    /// Invalidates an acoustic check even if a hand, whole buffer, program
    /// or lease returns to its previous value. Ordinary outgoing CCs do
    /// not move this count. The job also checks its route and its own edits.
    probe_epoch: AtomicU64,
    /// Bumped by every panic. A measurement checks it between notes and stops.
    panic_count: AtomicU64,
    /// Invalidates pending window pairs, including ones still in setup.
    pulse_epoch: AtomicU64,
    /// The last program dump (4Dh) received for each slot, keyed by
    /// `ProgramSlot::absolute`.
    program_dumps: Mutex<HashMap<u8, ReceivedProgram>>,
    /// The last edit-buffer dump (41h) received, raw.
    edit_buffer_dump: Mutex<Option<ReceivedEditBuffer>>,
    /// Each panel's FINE at 10 bits in the last 41h dump the worker sent, with every CC sent
    /// since applied (`Worker::last_dump`); `None` with no such dump. Published every tick.
    fine_on_synth: Mutex<[Option<u16>; 3]>,
    /// Status replies (2xh) with their arrival time, oldest first.
    statuses: Mutex<VecDeque<(Instant, DumpStatus)>>,
    /// True while a slot write is between its backup and its read-back.
    slot_write_busy: Arc<AtomicBool>,
    /// Which MCP session may make sound or change the patch (see [`crate::control`]).
    control: Mutex<Lease>,
    /// Per-panel corrections shared by the window and MCP sessions on the current route.
    /// Route retirement clears them while holding this lock through the generation change.
    session_tuning: Mutex<[Option<SessionTuning>; 3]>,
    /// Per MIDI channel and CC, the last control change the worker's flush sent and the moment it
    /// left, so a caller can time its own writes to the wire.
    cc_sent: Mutex<CcSentLog>,
    /// When the worker read the live patch for the last flush that left no CC waiting
    /// ([`Engine::all_sent_since`]).
    all_sent: Mutex<Option<Instant>>,
    /// The running policy, if any, for the window.
    policy: Mutex<Option<PolicyStatus>>,
    /// The running beat servo, if any, for the window.
    servo: Mutex<Option<ServoStatus>>,
    /// The panels the latest MIDI playback plays on or changes (`NoteSequence::panels_touched`,
    /// with the panels its caller's patch changes), set under the status lock as it starts.
    playback_panels: Mutex<[bool; 3]>,
    /// The generation of the latest MIDI playback started, moved under the status lock as it
    /// starts. The worker's playback writes `midi_playback` only while its own generation is this
    /// one, so the last tick of a playback that a new one replaced cannot clear or rename the new
    /// one's status (`Worker::sequence_tick`).
    playback_generation: AtomicU64,
    /// The first generation no stop has ended, moved under the status lock by whatever clears
    /// `midi_playback` from outside the worker (`Engine::end_shown_playback`). A start shows its
    /// status before it sends its command, so a stop can come between the two and its own command
    /// arrive first; the worker does not start a playback of a generation before this one.
    playback_from: AtomicU64,
    /// Whether the latest MIDI playback writes any knob as it plays, set with its generation.
    playback_moves_knobs: AtomicBool,
    /// Per panel, an attack hold in the worker's copy of the edit buffer (`Worker::last_dump`)
    /// that no armed audition of this worker set: one in an edit buffer read after the connect,
    /// whose hold the connect's scrub never saw. Published every tick with the copy;
    /// [`Engine::audition_armed`] refuses while one is set.
    stray_holds: Mutex<[bool; 3]>,
    /// A program change, sent or received, whose edit buffer has not been read since. The live
    /// patch may be the previous program's sound until then, so a slot write and an armed
    /// audition are refused ([`Engine::program_change_pending`]). [`Engine::program_change`] sets
    /// it before its command goes, with no epoch; from there the worker owns it: it gives the
    /// change its epoch when the change goes out or comes in, and clears it when the reply to a
    /// request sent after the change arrives (`Worker::edit_buffer_reply`). The worker does both
    /// under the state's write lock, so a run's write under that lock falls on one side of them.
    /// Locked after the state, never before it.
    program_wait: Mutex<Option<ProgramWait>>,
    /// What policy runs and their stops wrote ([`RunWrites`]). Changed under the state's write lock
    /// and locked after it, as `program_wait` is, and after that one where both are held.
    run_writes: Mutex<RunWrites>,
    /// The pot law in use, from the config; never changed after the start.
    pot_law: ps3300_core::pot_law::InUse,
    /// Pots a caller asked for at 10 bits under a table ([`Engine::write_pots`]), set under the
    /// state's write lock with the edit they go with and taken by the worker under the same lock,
    /// so the worker never sees the edit without them.
    pot_writes: Mutex<PotWrites>,
    /// Each panel's 12 pots at 10 bits in the last 41h dump the worker sent, with every CC sent
    /// since applied (`Worker::last_dump`); `None` with no such dump. Published every tick.
    pots_on_synth: Mutex<[Option<[u16; 12]>; 3]>,
    /// The worker's whole copy of the synth's edit buffer (`Worker::last_dump`), for the readers
    /// that need a field other than FINE and the pots; `None` with no such copy. Published every
    /// tick with the two above.
    image_on_synth: Mutex<Option<ProgramImage>>,
    /// The last CC of each control, for the readers of what the synth holds while there is no such
    /// copy (`Worker::ccs_held`). Published with it.
    ccs_on_synth: Mutex<CcsHeld>,
    /// What the running policy puts back when it stops ([`Engine::arm_restore`]). Locked before
    /// the state, never after it.
    run_restore: Mutex<RestoreSlot>,
    /// Mirror of an armed policy for worker timing only. Never authorizes a write.
    policy_timing_active: AtomicBool,
    /// Generation for new tickets and for retiring a pending FINE return.
    /// An applied outcome stays readable by the original ticket in run_restore.
    restore_tickets: AtomicU64,
    /// Read-only progress of the worker's guarded return, independent of job completion.
    fine_progress: Arc<fine_return::Progress>,
    /// The worker thread, kept so a shutdown and the drop can wait for it to end.
    worker: Mutex<Option<JoinHandle<()>>>,
    /// The worker's heartbeat and how it ended, shared with its thread.
    life: Arc<WorkerLife>,
    /// How late the worker's wakes came, written by its thread ([`Engine::tick_lateness`]).
    lateness: Arc<WakeLateness>,
    /// What the worker handed to the port and when, written by its thread ([`Engine::send_log`]).
    send_log: Arc<SendLog>,
    /// The policy run's record for the live Stage figures ([`Engine::run_ticks`]).
    run_ticks: Arc<RunTicks>,
    /// Set once a command found the worker gone and the log said so.
    worker_loss_logged: AtomicBool,
    /// The claim on the MIDI lock when the config asked for MIDI ([`crate::authority`]): held, or
    /// refused and tried again by the worker before each scan. Its end goes with the worker thread.
    midi_claim: Option<Arc<crate::authority::Claim>>,
}

/// A policy run's restore: none armed, armed while the run writes, or applied by a stop the
/// engine saw first (a PANIC, a trajectory or a MIDI file starting) and waiting for the runner
/// to read what it did.
/// Each armed restore carries the ticket its run holds, so a run that has ended cannot read or
/// end the restore of the run after it.
/// An applied one keeps why, and for a trajectory or a MIDI file what started, by name
/// ([`Engine::restored_by`]).
#[derive(Debug, Default)]
enum RestoreSlot {
    #[default]
    Idle,
    Armed(RestoreTicket, Box<RunRestore>),
    Applied(RestoreTicket, RestoreOutcome, &'static str, Option<String>),
}

enum TrajectoryAdmission {
    Reviewed { panics: u64, route: u64 },
    Restored(u64),
}

/// A policy run's claim on the engine's restore, from [`Engine::arm_restore`]: writes, notes and
/// the finish go through it, and act only while the restore armed is this run's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestoreTicket(u64);

impl RestoreTicket {
    /// Check from the audio callback without waiting on the restore slot.
    /// Playback and PANIC retire the ticket before taking over the patch.
    pub fn is_current(self, engine: &Engine) -> bool {
        engine.restore_tickets.load(Ordering::SeqCst) == self.0
            && engine.policy_timing_active.load(Ordering::Acquire)
    }
}

/// The engine as a policy run writes to it, for an edit that is more than a tick's CCs
/// ([`Engine::for_run`]).
pub struct RunEdits<'a> {
    engine: &'a Engine,
    ticket: RestoreTicket,
}

impl RunEdits<'_> {
    /// Set `pots` (panel, its 12 pots at 10 bits) as the run's, and `ccs` beside them, each named
    /// also where it reads the same: a calibration's FINE can move at 10 bits and not at 7. Under a
    /// table the pots go by 41h dump, as [`Engine::write_pots`] sends them, and the second value is
    /// who hears when it has left; under the curve, or with no edit buffer read, they go by their
    /// readings and it says why. The first is the speaker saver's notices. `None`, with nothing
    /// written, once a stop has put the run's fields back.
    ///
    /// A list and no closure: a closure would edit the state through the player's own door.
    pub fn write_pots(&self, pots: &[(usize, [u16; 12])], ccs: &[(CcTarget, u8, u8)]) -> Option<(Vec<String>, PotsSent)> {
        let mut slot = self.engine.restore_slot();
        match &mut *slot {
            RestoreSlot::Armed(t, restore) if *t == self.ticket && crate::operation::Operation::check(self.engine).is_ok() => {
                let ((warnings, _), sent) = self.engine.write_run(self.ticket, restore, ccs, pots);
                Some((warnings, sent))
            }
            _ => None,
        }
    }
}

/// Who hears when a run's pots leave in a dump, or why none go by dump.
pub type PotsSent = Result<Receiver<SentAt>, String>;

/// What one write of a run's gave: the speaker saver's notices and the channels left off
/// ([`SynthEngineState::set_run_ccs`]), and its pots on their way.
type RunWrote = ((Vec<String>, Vec<usize>), PotsSent);

/// What stands as a run is about to write over it ([`Engine::under_run`]).
struct UnderRun {
    patch: HardwarePatch,
    /// [`Engine::pots_to_come`] and [`PotWrites::last`] then.
    pots: [Option<[u16; 12]>; 3],
    last: [Option<[u16; 12]>; 3],
}

/// Why the engine put a policy's fields back.
const RESTORED_ON_PANIC: &str = "a PANIC (cancel_job, stop_trajectory_and_panic, the window's PANIC or the window taking control)";
const RESTORED_ON_TRAJECTORY: &str = "a trajectory starting, before it read the patch it starts from";
const RESTORED_ON_PLAYBACK: &str = "a MIDI file playback starting, before its patch went in";

/// Pots asked for at 10 bits, per panel and pot, and who waits for them to leave.
#[derive(Default)]
struct PotWrites {
    pots: [[Option<AskedPot>; 12]; 3],
    waiters: Vec<PotWaiter>,
    /// Those the worker took into a dump and has not published yet ([`Engine::pots_on_synth`]).
    leaving: [[Option<u16>; 12]; 3],
    /// Each panel's pots as the last to ask for them at 10 bits, or the last run to set one, left
    /// them, kept after they have left. Forgotten at a program change.
    last: [Option<[u16; 12]>; 3],
    /// Why nothing is asked for any more: the worker has ended, or takes no more
    /// ([`Engine::end_pot_writes`]).
    closed: Option<String>,
}

/// A pot waiting for its dump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AskedPot {
    /// A policy's own detune and normal stop are part of its run, unlike
    /// another caller's dump, even at an identical CC reading.
    by: Option<RestoreTicket>,
    x: u16,
    /// What the live patch read for it as it was asked for. Another reading since is a later edit
    /// of the pot (a knob, an undo), which takes its place. One that reads the same does not show.
    read: u8,
}

/// Who waits for pots to leave, and what they asked for, per panel.
struct PotWaiter {
    pots: [Option<[u16; 12]>; 3],
    tx: Sender<SentAt>,
}

/// The pots a dump takes, and who waits for it to leave ([`Engine::take_pot_writes`]).
struct TakenPots {
    /// Only present when one policy owns every request in this dump.
    by: Option<RestoreTicket>,
    pots: [[Option<u16>; 12]; 3],
    waiters: Vec<Sender<SentAt>>,
}

impl PotWrites {
    fn is_empty(&self) -> bool {
        self.pots.iter().all(|p| p.iter().all(Option::is_none))
    }

    /// Ask for `pots`, `live` being the live patch with their edit in it.
    fn ask(&mut self, pots: &[(usize, [u16; 12])], live: &HardwarePatch, by: Option<RestoreTicket>) {
        for &(panel, p) in pots {
            let panel = panel.min(2);
            let p = p.map(|x| x.min(1023));
            self.pots[panel] = std::array::from_fn(|k| Some(AskedPot { by, x: p[k], read: pot_reading(live, panel, k) }));
            self.last[panel] = Some(p);
        }
    }

    /// [`PotWrites::ask`] for someone who waits for `pots` to leave.
    fn ask_and_wait(&mut self, pots: &[(usize, [u16; 12])], live: &HardwarePatch, by: Option<RestoreTicket>) -> Receiver<SentAt> {
        let (tx, rx) = mpsc::channel();
        self.ask(pots, live, by);
        self.waiters.push(PotWaiter { pots: std::array::from_fn(|p| pots.iter().rfind(|q| q.0.min(2) == p).map(|q| q.1.map(|x| x.min(1023)))), tx });
        rx
    }

    /// Take back the waiting pots `keeps` (panel, pot) does not name, and tell who asked for one.
    fn keep_waiting(&mut self, keeps: impl Fn(usize, usize) -> bool) {
        let mut dropped = [false; 3];
        for (p, pots) in self.pots.iter_mut().enumerate() {
            for (_, pot) in pots.iter_mut().enumerate().filter(|(k, _)| !keeps(p, *k)) {
                dropped[p] |= pot.take().is_some();
            }
        }
        self.tell_lost(dropped, &[], "the synth connected again first, and what it holds stands");
    }

    /// Take back what waits for `panels`, and tell each waiter that asked for any of it why it
    /// never left. One that asked for the pots in `again`, which the caller asks for in their
    /// place, waits on for those. Returns the panels that had pots waiting.
    fn drop_waiting(&mut self, panels: impl IntoIterator<Item = usize>, again: &[(usize, [u16; 12])], why: &str) -> [bool; 3] {
        let mut dropped = [false; 3];
        for p in panels {
            dropped[p.min(2)] |= std::mem::take(&mut self.pots[p.min(2)]).iter().any(Option::is_some);
        }
        self.tell_lost(dropped, again, why);
        dropped
    }

    /// Tell whoever waits for pots of the panels `dropped`, other than those `again`, that they never
    /// left.
    fn tell_lost(&mut self, dropped: [bool; 3], again: &[(usize, [u16; 12])], why: &str) {
        self.waiters.retain(|w| {
            let lost: [bool; 3] = std::array::from_fn(|p| dropped[p] && w.pots[p].is_some_and(|x| !again.contains(&(p, x))));
            if lost.contains(&true) {
                let _ = w.tx.send(Err(format!("the pots of {} were not sent: {why}", panels_named(lost))));
            }
            !lost.contains(&true)
        });
    }
}

/// What `live` reads for panel `panel`'s (0 LEFT to 2 RIGHT) TEMPERAMENT pot `k`.
fn pot_reading(live: &HardwarePatch, panel: usize, k: usize) -> u8 {
    live.get(CcTarget::Panel(panel as u8), ps3300_core::cc::panel::TEMPERAMENT[k])
}

type CcSentLog = Box<[[Option<(u8, Instant)>; 128]; 16]>;

/// The last CC of each control, sent to the synth or sent by it, the newer of the two: what the
/// synth holds of its edit buffer while the worker has no copy of the whole. A copy lost (a program
/// change, a connect, SysEx the worker cannot read) takes every one of them, since the synth may
/// hold anything from then on: a control is then not known until a CC of its own.
#[derive(Clone, Default)]
struct CcsHeld {
    /// LEFT, CENTER, RIGHT and the mixer.
    last: [Vec<Option<u8>>; 4],
    /// A copy was lost, so the live patch does not say what the synth holds where no CC has.
    lost: bool,
    /// Changed since it was last published.
    changed: bool,
}

impl CcsHeld {
    fn row(target: CcTarget) -> usize {
        match target {
            CcTarget::Panel(p) => usize::from(p.min(2)),
            CcTarget::Mixer => 3,
        }
    }

    fn get(&self, target: CcTarget, cc: u8) -> Option<u8> {
        self.last[Self::row(target)].get(usize::from(cc)).copied().flatten()
    }

    fn set(&mut self, target: CcTarget, cc: u8, value: u8) {
        let row = &mut self.last[Self::row(target)];
        row.resize(128, None);
        row[usize::from(cc & 0x7F)] = Some(value);
        self.changed = true;
    }

    fn lose(&mut self) {
        *self = Self { lost: true, changed: true, ..Self::default() };
    }
}

/// What a run's record reads of the synth ([`Engine::held_on_synth`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum OnSynth {
    Holds(Held),
    /// Nothing says what the synth holds: it changed program or was just connected, and its edit
    /// buffer has not come.
    Unknown,
    /// The worker is publishing: read it at the next tick.
    Busy,
}

/// The lease and the window's last takeover, for status reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlStatus {
    pub lease: Option<LeaseStatus>,
    pub idle_limit_s: u64,
    pub last_window_takeover: Option<WindowTakeover>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

impl Engine {
    /// Build the engine and start its worker thread. With MIDI enabled it first takes the MIDI lock
    /// on `config.midi_lock` ([`crate::authority`]), so one process drives the synth. When another
    /// process holds it, or it cannot be taken, the engine stays offline,
    /// [`Engine::midi_refusal`] says why, and the worker tries the lock again before each port scan
    /// until it has it. The lock is let go as the worker thread ends, after the worker's release on
    /// the way out.
    pub fn start(config: EngineConfig) -> Arc<Engine> {
        let claim = config.midi_enabled.then(|| Arc::new(crate::authority::Claim::take(&config.midi_lock, Instant::now())));
        if let Some(why) = claim.as_deref().and_then(crate::authority::Claim::refusal) {
            tracing::warn!(
                "MIDI not opened: {why}. This engine stays offline and tries again every {} ms. One process drives the synth at a time",
                crate::authority::RETRY_EVERY.as_millis()
            );
        }
        let (tx, rx) = mpsc::channel();
        let connection = ConnectionStatus::Disconnected;
        #[cfg(any(test, feature = "test-support"))]
        let connection = match config.fake_synth {
            Some(_) => ConnectionStatus::Connected { port_name: "fake synth (tests)".into() },
            None => connection,
        };
        // Made here, whole, so the worker's thread allocates nothing for it.
        let (send_log_writer, send_log) = send_log::send_log(send_log::MESSAGES, send_log::WAKES);
        let engine = Arc::new(Engine {
            state: RwLock::new(SynthEngineState::default()),
            status: RwLock::new(EngineStatus {
                connection,
                demo: false,
                midi_enabled: config.midi_enabled && claim.as_deref().is_none_or(crate::authority::Claim::is_held),
                available_ports: Vec::new(),
                port_override: config.port_override.clone(),
                trajectory: None,
                midi_playback: None,
                playback_notes: Vec::new(),
                held_notes: Vec::new(),
                held_keys: Vec::new(),
                audition: None,
                messages_sent: 0,
                messages_received: 0,
                device_identity: None,
                capabilities: None,
                layout: config.layout,
                mode_detected: false,
                midi_input_open: None,
                mode_probe_error: None,
                last_sysex: None,
                keyboard_notes_seen: KeyboardNotesSeen::default(),
                replay: None,
            }),
            tx,
            route: AtomicU64::new(next_route()),
            recent_writes: Mutex::default(),
            rejected_starts: AtomicU64::new(0),
            revision: AtomicU64::new(1),
            repaint: RwLock::new(None),
            playback_epoch: AtomicU64::new(0),
            probe_epoch: AtomicU64::new(0),
            panic_count: AtomicU64::new(0),
            pulse_epoch: AtomicU64::new(0),
            program_dumps: Mutex::new(HashMap::new()),
            edit_buffer_dump: Mutex::new(None),
            fine_on_synth: Mutex::new([None; 3]),
            statuses: Mutex::new(VecDeque::new()),
            slot_write_busy: Arc::new(AtomicBool::new(false)),
            control: Mutex::new(Lease::default()),
            session_tuning: Mutex::new([None; 3]),
            cc_sent: Mutex::new(Box::new([[None; 128]; 16])),
            all_sent: Mutex::new(None),
            policy: Mutex::new(None),
            servo: Mutex::new(None),
            playback_panels: Mutex::new([false; 3]),
            playback_generation: AtomicU64::new(0),
            playback_from: AtomicU64::new(0),
            playback_moves_knobs: AtomicBool::new(false),
            stray_holds: Mutex::new([false; 3]),
            program_wait: Mutex::new(None),
            run_writes: Mutex::new(RunWrites::default()),
            pot_law: config.pot_law,
            pot_writes: Mutex::new(PotWrites::default()),
            pots_on_synth: Mutex::new([None; 3]),
            image_on_synth: Mutex::new(None),
            ccs_on_synth: Mutex::new(CcsHeld::default()),
            run_restore: Mutex::new(RestoreSlot::Idle),
            policy_timing_active: AtomicBool::new(false),
            restore_tickets: AtomicU64::new(0),
            fine_progress: Arc::default(),
            worker: Mutex::new(None),
            life: Arc::new(WorkerLife::new()),
            lateness: Arc::new(WakeLateness::default()),
            send_log,
            run_ticks: RunTicks::new(),
            worker_loss_logged: AtomicBool::new(false),
            midi_claim: claim.clone(),
        });
        let weak = Arc::downgrade(&engine);
        let (life, lateness) = (engine.life.clone(), engine.lateness.clone());
        let ends_claim = claim.map(crate::authority::EndOnDrop);
        let spawned = std::thread::Builder::new().name("ps3300-midi-worker".into()).spawn(move || {
            // Held for the thread's life: dropped once the worker's drop guard has released the
            // synth and closed the port, on a return and an unwind alike. A thread that cannot
            // start drops this closure, and ends the claim with it.
            let _ends_claim = ends_claim;
            let mut worker = Worker::new(weak, rx, config);
            worker.lateness = lateness;
            worker.send_log = send_log_writer;
            WorkerExit::run(worker, life)
        });
        match spawned {
            Ok(handle) => *engine.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle),
            Err(e) => {
                tracing::error!("could not start MIDI worker: {e}");
                engine.life.ended(WorkerState::NotStarted, format!("its thread could not be started: {e}"));
            }
        }
        let mut live = ENGINES.lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|r| r.life.end().is_none());
        live.push(Registered { engine: Arc::downgrade(&engine), life: engine.life.clone() });
        drop(live);
        engine
    }

    /// Why this engine stays offline though its config asked for MIDI: another
    /// process holds the MIDI lock, or the lock could not be taken. It names the holder as of the
    /// last try, and clears once the worker takes the lock. `None` when MIDI was not asked for,
    /// while the lock is held, and after the worker has ended.
    pub fn midi_refusal(&self) -> Option<crate::authority::Refused> {
        self.midi_claim.as_deref().and_then(crate::authority::Claim::refusal)
    }

    /// The worker's check before a port scan: whether this engine may open MIDI, trying the lock
    /// again while it is refused ([`crate::authority::Claim::hold`]). Taking it turns MIDI on in the
    /// status and wakes the window, whose title then drops the refusal; a refusal that now names
    /// another holder wakes it too.
    fn may_open_midi(&self, now: Instant) -> bool {
        use crate::authority::Hold;
        match self.midi_claim.as_deref().map(|c| c.hold(now)) {
            None | Some(Hold::Held) => true,
            Some(Hold::Taken) => {
                self.update_status(|s| s.midi_enabled = true);
                self.touch();
                true
            }
            Some(Hold::Refused { changed }) => {
                if changed {
                    self.touch();
                }
                false
            }
        }
    }

    /// Hand `cmd` to the worker. Refused, with why, once the worker has ended or while it ends:
    /// nothing in it reaches the synth. The first refusal goes to the log as a warning and later
    /// ones at debug, so a dead worker shows without flooding the log.
    fn command(&self, cmd: Command) -> Result<(), String> {
        let sounds = match &cmd {
            Command::Play(..) | Command::Sequence(..) | Command::Audition { .. }
            | Command::Sustain { .. } | Command::ArmedAudition { .. } => true,
            Command::PolicyNotes(msgs, _) => msgs.iter().any(|m| m[0] & 0xf0 == 0x90 && m[2] != 0),
            Command::Timed { msgs, .. } => msgs.iter().any(|m| matches!(m.as_slice(), [s, _, v] if s & 0xf0 == 0x90 && *v > 0)),
            _ => false,
        };
        let mut cmd = if sounds && let Some(op) = crate::operation::Operation::current() {
            let panics = self.panic_count();
            if !op.valid(self) {
                self.rejected_starts.fetch_add(1, Ordering::Relaxed);
                // note_notes already advanced the restore list. A rejected
                // transition A-off, B-on would otherwise leave A sounding.
                match cmd {
                    Command::PolicyNotes(msgs, batch) if msgs.iter().any(policy_release) => {
                        Command::PolicyReleases(msgs, batch)
                    }
                    _ => return Err("Stopped by PANIC or cancellation".into()),
                }
            } else {
                Command::Guarded(op, panics, Box::new(cmd))
            }
        } else { cmd };
        if matches!(&cmd, Command::SelectPort(_) | Command::ReconnectPort | Command::SetGlobalChannel(_) | Command::Program(_) | Command::Pick(_)) {
            self.invalidate_pulse();
        }
        #[cfg(any(test, feature = "test-support"))]
        if matches!(&cmd, Command::Demo(_, _)) {
            self.invalidate_pulse();
        }
        let why = match self.life.end() {
            Some((_, why)) => why,
            None => {
                if let Some(batch) = cmd.traced_notes() {
                    batch.enqueue = Some(Instant::now());
                }
                match self.tx.send(cmd) {
                    Ok(()) => return Ok(()),
                    Err(_) => "it is ending".to_string(),
                }
            }
        };
        Err(self.refused(why))
    }

    /// Hand the worker a playback, counted in the send log first, so a caller told that it started
    /// can tell it from the one before ([`SendLog::playback_waits`]).
    fn playback_command(&self, cmd: Command) -> Result<(), String> {
        self.send_log.playback_asked();
        self.command(cmd).inspect_err(|_| self.send_log.playback_withdrawn())
    }

    /// The refusal `command` gives once the worker has ended, for a call to give before it changes
    /// anything. Gap: the worker can end after this says Ok and before the call's command; the
    /// command's own refusal covers that, and the call undoes what it showed.
    fn worker_takes_commands(&self) -> Result<(), String> {
        match self.life.end() {
            Some((_, why)) => Err(self.refused(why)),
            None => Ok(()),
        }
    }

    fn refused(&self, why: String) -> String {
        let msg = format!("the MIDI worker has stopped ({why}); nothing more reaches the synth from this process until it restarts");
        if self.worker_loss_logged.swap(true, Ordering::Relaxed) {
            tracing::debug!("command refused: {msg}");
        } else {
            tracing::warn!("command refused: {msg}");
        }
        msg
    }

    /// Whether the MIDI worker runs: alive while it ticks, stalled when it has begun no tick for
    /// [`WORKER_STALL`], and stopped, panicked or not started once it has ended, with why (see the
    /// module doc). `/health` reports it.
    pub fn worker_status(&self) -> WorkerStatus {
        self.life.status()
    }

    /// A place on the worker's 10 ms grid, the latest it has set for its next tick; every other
    /// place is a whole number of ticks away. A loop that writes CCs every tick keeps a fixed
    /// short lead on it, so what it writes does not wait most of a tick to leave. `None` before
    /// the worker's first tick.
    pub fn grid_tick(&self) -> Option<Instant> {
        let ns = self.life.next_grid.load(Ordering::Relaxed);
        (ns > 0).then(|| self.life.born + Duration::from_nanos(ns))
    }

    /// A separate deadline clock for one policy. Never share the worker's
    /// one-shot queue: arming either timer would replace the other request.
    pub fn policy_timer(&self) -> PolicyTimer {
        let status = self.status();
        PolicyTimer(RealClock::new(status.midi_enabled && status.on_hardware()))
    }

    /// How late the worker's grid ticks and its wakes for deadlines came since it started
    /// ([`TickLateness`]), for status.
    pub fn tick_lateness(&self) -> TickLateness {
        self.lateness.status()
    }

    /// How long the worker's longest grid tick took since this was last asked. A tick that runs long sends
    /// late, and the wake after it counts as late only where it took 20 ms or more.
    #[cfg(any(test, feature = "test-support"))]
    pub fn longest_tick(&self) -> Duration {
        Duration::from_micros(self.lateness.longest_us.swap(0, Ordering::Relaxed))
    }

    /// At most eight skipped wakes, oldest first, up to a status snapshot's `ticks_skipped`.
    /// Best effort. A busy slot or an older event can leave gaps in the cumulative counts.
    pub fn recent_tick_skips(&self, through: u64) -> Vec<RecentGridSkip> {
        self.lateness.recent_skips(through)
    }

    /// What the worker handed to the output port and when, and which timed moves merged before
    /// they got there ([`crate::send_log`]). Reading it never holds the worker up.
    pub fn send_log(&self) -> &SendLog {
        &self.send_log
    }

    /// Wait up to `wait` for the worker to release the synth and end, then reap its thread. True
    /// when it has ended. The wait is on the end the drop guard records after its release, so
    /// every caller waits, not only the one that finds the thread handle: stdin closing and a
    /// SIGTERM at once both wait for the same release. A call on the worker's own thread does not
    /// wait. A worker still running at the deadline is left running, and the log says so.
    fn join_worker(&self, wait: Duration) -> bool {
        if self.life.on_worker_thread() {
            return false;
        }
        let deadline = Instant::now() + wait;
        if !self.life.wait_end(deadline) {
            tracing::warn!("the MIDI worker did not end within {} ms of its stop; notes it holds may still sound", wait.as_millis());
            return false;
        }
        // The release is out. What is left is the thread's return; reap it if it comes in time,
        // else leave it to end on its own. The handle is taken in a statement of its own, so the
        // lock is let go before the wait: held in the `if let`, it would last the whole body, and a
        // second stop would wait on it past its own deadline.
        let handle = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            while !handle.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
        true
    }

    /// Stop every engine in this process, for a signal: each sends its PANIC and shuts down, and
    /// each worker releases everything it holds on its way out. Waits up to `wait` in all. The
    /// signal handler needs this because the stdio bridge starts its headless engine inside
    /// itself, out of the handler's reach. Returns how many workers were running and how many of
    /// them released the synth and ended within the wait. A worker whose engine is being dropped
    /// on another thread counts and is waited for, though its engine can no longer be reached.
    pub fn stop_all(wait: Duration) -> (usize, usize) {
        let registered = ENGINES.lock().unwrap_or_else(|e| e.into_inner()).clone();
        stop_registered(&registered, wait)
    }

    fn state_read(&self) -> RwLockReadGuard<'_, SynthEngineState> {
        self.state.read().unwrap_or_else(|e| e.into_inner())
    }

    fn state_write(&self) -> StateWrite<'_> {
        let mut state = self.state.write().unwrap_or_else(|e| e.into_inner());
        // A route may have retired during a read. Settle before an edit can restore the draft.
        if state.showing_stored() {
            state.settle_stored_compare(self.route_generation());
        }
        StateWrite { state, route: &self.route }
    }

    pub fn read<R>(&self, f: impl FnOnce(&SynthEngineState) -> R) -> R {
        f(&self.state_read())
    }

    /// Mutate state; bumps the revision and wakes the GUI.
    pub fn write<R>(&self, f: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        let r = f(&mut self.state_write());
        self.touch();
        r
    }

    fn touch(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        if let Some(cb) = self.repaint.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cb();
        }
    }

    /// Have the window run a frame: something outside the state waits for it.
    pub fn wake(&self) {
        if let Some(cb) = self.repaint.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cb();
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    /// Called whenever state changes (the GUI passes `ctx.request_repaint`).
    pub fn set_repaint_callback(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.repaint.write().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
    }

    pub fn status(&self) -> EngineStatus {
        self.status.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Read the destination without cloning playback, note and port lists for each GUI frame.
    pub fn connection_status(&self) -> ConnectionStatus {
        self.status.read().unwrap_or_else(|e| e.into_inner()).connection.clone()
    }

    /// Process-unique routing lifetime, including same-name reconnects.
    pub fn route_generation(&self) -> u64 {
        self.route.load(Ordering::Acquire)
    }

    pub fn rejected_starts(&self) -> u64 {
        self.rejected_starts.load(Ordering::Relaxed)
    }

    pub fn recent_writes(&self) -> Vec<crate::slot_write::WriteRecord> {
        self.recent_writes.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().cloned().collect()
    }

    pub(crate) fn record_write(&self, record: crate::slot_write::WriteRecord) {
        let mut history = self.recent_writes.lock().unwrap_or_else(|e| e.into_inner());
        if history.len() == 32 { history.pop_front(); }
        history.push_back(record);
    }

    pub(crate) fn retire_route(&self) {
        let mut programs = self.program_dumps.lock().unwrap_or_else(|e| e.into_inner());
        let mut statuses = self.statuses.lock().unwrap_or_else(|e| e.into_inner());
        let mut tuning = self.session_tuning.lock().unwrap_or_else(|e| e.into_inner());
        programs.clear();
        statuses.clear();
        *tuning = [None; 3];
        self.route.store(next_route(), Ordering::Release);
        // A failed port send can retire the route from inside a flush holding the
        // state lock. The current or next writer handles a busy lock.
        if let Ok(mut state) = self.state.try_write() {
            state.settle_stored_compare(self.route_generation());
        }
    }

    fn update_status(&self, f: impl FnOnce(&mut EngineStatus)) {
        f(&mut self.status.write().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn live_patch(&self) -> HardwarePatch {
        self.read(|s| s.live_patch.clone())
    }

    /// Record that an MCP tool ran (drives the pulsing activity dot).
    pub fn mark_mcp_activity(&self, tool: &str) {
        self.write(|s| {
            s.assistant_banner.last_tool = tool.to_string();
            s.assistant_banner.last_tool_timestamp_ms = now_ms();
        });
    }

    fn lease(&self) -> std::sync::MutexGuard<'_, Lease> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether `who` may make sound or change the patch now; takes nothing.
    pub fn check_control(&self, who: &Claimant, explicit: bool) -> Result<(), Refusal> {
        self.lease().check(who, explicit, Instant::now())
    }

    /// Take or keep the lease for `who` (see [`Lease::claim`]).
    pub fn claim_control(&self, who: &Claimant, explicit: bool, busy: Duration) -> Result<Claim, Refusal> {
        let mut lease = self.lease();
        let claim = lease.claim(who, explicit, busy, Instant::now())?;
        if matches!(claim, Claim::Taken) {
            self.invalidate_probe();
        }
        Ok(claim)
    }

    /// Implicit claim for a launch that can still be refused. Only a new
    /// lease gives the caller a token to return if the launch fails.
    pub fn claim_for_launch(&self, who: &Claimant, busy: Duration) -> Result<Option<u64>, Refusal> {
        let mut lease = self.lease();
        let token = lease.claim_for_launch(who, busy, Instant::now())?;
        if token.is_some() {
            self.invalidate_probe();
        }
        Ok(token)
    }

    /// Return only the unrenewed implicit lease taken by this launch.
    pub fn undo_launch_claim(&self, id: u64, token: u64) -> bool {
        let mut lease = self.lease();
        let released = lease.undo_launch_claim(id, token, Instant::now());
        if released {
            self.invalidate_probe();
        }
        released
    }

    /// Give the lease up if session `id` holds it. True when it did.
    pub fn release_control(&self, id: u64) -> bool {
        let mut lease = self.lease();
        let released = lease.release(id, Instant::now());
        if released {
            self.invalidate_probe();
        }
        released
    }

    fn invalidate_probe(&self) {
        self.probe_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// Read without taking the lease, including while checking an edit
    /// under the state lock. Sample after admission and before the first read.
    pub fn probe_epoch(&self) -> u64 {
        self.probe_epoch.load(Ordering::SeqCst)
    }

    /// `who` begins a job, a take or a call that may sound; it is over when the [`Work`] drops.
    pub fn begin_work(&self, who: &Claimant) -> Work {
        self.lease().begin_work(who)
    }

    /// Whether an agent's job, take or playback goes on. `None` while the lease is in use: the
    /// worker asks, and a start holds the lease while the worker takes its command.
    fn agent_at_work(&self) -> Option<bool> {
        let playing = self.playing_now();
        self.control.try_lock().ok().map(|lease| lease.agent_at_work(playing))
    }

    /// Run `start`, which starts a trajectory or a MIDI file for the agent `who`, and remember
    /// whose it is. Refused, with nothing run, when the window took control since the call was let
    /// in: the lease is locked throughout, so a window action comes before the start or after it.
    pub fn start_playback_for<R>(&self, who: &Claimant, start: impl FnOnce() -> R) -> Result<R, Refusal> {
        let mut lease = self.lease();
        lease.check(who, false, Instant::now())?;
        let before = self.playing_now();
        let started = start();
        if let Some(now) = self.playing_now().filter(|p| Some(*p) != before) {
            lease.plays(who, now);
        }
        Ok(started)
    }

    /// [`Engine::start_playback_for`] for keys struck for `hold`.
    pub fn strike_for<R>(&self, who: &Claimant, hold: Duration, strike: impl FnOnce() -> Result<R, String>) -> Result<Result<R, String>, Refusal> {
        let mut lease = self.lease();
        let now = Instant::now();
        lease.check(who, false, now)?;
        let struck = strike();
        if struck.is_ok() {
            // The count is read after the strike. A PANIC moves it before its command goes to the
            // worker, so keys struck after that command, which it leaves sounding, always carry the
            // new count. Keys struck in the gap between the two, which it silences, may carry it
            // too: until their planned end a touch then stops keys that are already up.
            lease.strikes(who, now + hold, self.panic_count(), now);
        }
        Ok(struck)
    }

    /// The trajectory or MIDI file playing.
    fn playing_now(&self) -> Option<Playing> {
        let st = self.status.read().unwrap_or_else(|e| e.into_inner());
        if st.midi_playback.is_some() {
            let moves_knobs = self.playback_moves_knobs.load(Ordering::SeqCst);
            return Some(Playing::MidiFile { generation: self.playback_generation.load(Ordering::SeqCst), moves_knobs });
        }
        st.trajectory.is_some().then(|| Playing::Trajectory(self.playback_epoch.load(Ordering::SeqCst)))
    }

    /// The window took the synth for something of its own, or stops everything (`what` names the
    /// control). Ends any agent's lease and stops, through the panic, whatever agents have under
    /// way, held lease or not: a trajectory or MIDI file, struck keys, and any take or job, which
    /// checks the panic count before its next note. What the window itself started plays on when
    /// no agent has anything under way. Returns the name of the session it ended, if any.
    pub fn window_took_control(&self, what: &str) -> Option<String> {
        self.window_acts(what, false).from
    }

    /// The person moved something in the window (`what`): as [`Engine::window_took_control`], but
    /// an agent's MIDI file that writes no knob plays on when it is all the agents have under way.
    /// Then no panic is sent, so the person's own keys keep sounding.
    pub fn window_touched(&self, what: &str) -> WindowAct {
        self.window_acts(what, true)
    }

    fn window_acts(&self, what: &str, notes_go_on: bool) -> WindowAct {
        self.invalidate_pulse();
        let act = {
            let mut lease = self.lease();
            let act = lease.window_acts(what, self.playing_now(), self.panic_count(), notes_go_on, Instant::now());
            if act.from.is_some() {
                self.invalidate_probe();
            }
            act
        };
        if let Some(stopped) = act.stopped {
            tracing::info!("{stopped} of {} stopped: the workstation window was used ({what})", act.from.as_deref().unwrap_or("an agent"));
            self.stop_and_panic();
        } else if let Some(from) = &act.from {
            let on = if act.plays_on { "; its MIDI file writes no knob and plays on" } else { "" };
            tracing::info!("the workstation window took control from {from} ({what}){on}");
        }
        act
    }

    /// The MIDI playback the status showed is over, even when its command has not reached the worker
    /// yet. Call it under the status lock, where a start takes its generation. Returns the first
    /// generation this does not end.
    fn end_shown_playback(&self) -> u64 {
        let from = self.playback_generation.load(Ordering::SeqCst) + 1;
        self.playback_from.store(from, Ordering::SeqCst);
        from
    }

    /// Stop what plays and moves controls, a trajectory or a MIDI file with controls in it, so that
    /// a sound put in next is not written over by its next tick. A file of notes alone plays on.
    /// Returns its name.
    pub fn stop_what_moves(&self) -> Option<String> {
        match self.playing_now()? {
            Playing::MidiFile { moves_knobs: false, .. } => None,
            Playing::MidiFile { .. } => self.stop_midi_file(),
            Playing::Trajectory(_) => self.stop_trajectory(),
        }
    }

    /// Stop the MIDI file playing, if one is, and release its notes alone: no All Sound Off is
    /// sent, so keys held in the window keep sounding. Returns its name. A file shown as playing
    /// whose command has not reached the worker yet does not start ([`Command::Sequence`]).
    pub fn stop_midi_file(&self) -> Option<String> {
        let (mut stopped, mut from) = (None, 0);
        self.update_status(|st| {
            stopped = st.midi_playback.take().map(|p| p.name);
            st.playback_notes.clear();
            from = self.end_shown_playback();
            if stopped.is_some() {
                // Moved for the watchers of this playback, which stand down. A file shown as
                // playing means no trajectory started since it, so this ends none.
                self.playback_epoch.fetch_add(1, Ordering::SeqCst);
            }
        });
        let name = stopped?;
        // Gap: another file can start here, before the command. The worker leaves that one playing.
        let _ = self.command(Command::StopSequence(from));
        tracing::info!("MIDI file {name} stopped and its notes released");
        Some(name)
    }

    /// Seed corrections for the current route. Measurements spanning a wait must instead
    /// pass the route from before the first measurement to [`Self::record_session_tuning_on`].
    pub fn record_session_tuning(&self, fresh: [Option<TuningCorrection>; 3], at: Instant, minutes_since_power_on: Option<f32>) {
        let route = self.route_generation();
        let unit = self.status.read().unwrap_or_else(|e| e.into_inner()).capabilities.as_ref().map(Capabilities::unit);
        self.record_session_tuning_on(route, unit.as_ref(), fresh, at, minutes_since_power_on);
    }

    /// Keep the panels this run measured, preserving other panels on the same route.
    /// Return false without changing any panel if the route or Device Inquiry identity changed.
    pub fn record_session_tuning_on(
        &self,
        route: u64,
        unit: Option<&UnitIdentity>,
        fresh: [Option<TuningCorrection>; 3],
        at: Instant,
        minutes_since_power_on: Option<f32>,
    ) -> bool {
        // Same lock order as an inquiry reply. A new identity cannot clear the old
        // corrections between our identity check and publication.
        let status = self.status.read().unwrap_or_else(|e| e.into_inner());
        if status.capabilities.as_ref().map(Capabilities::unit).as_ref() != unit {
            return false;
        }
        let mut kept = self.session_tuning.lock().unwrap_or_else(|e| e.into_inner());
        let current = self.route_generation();
        if current != route {
            drop(kept);
            tracing::warn!(route, current, "discarded tuning measured on a retired MIDI route");
            return false;
        }
        for (slot, new) in kept.iter_mut().zip(fresh) {
            if let Some(correction) = new {
                *slot = Some(SessionTuning { correction, at, minutes_since_power_on });
            }
        }
        true
    }

    /// Each panel's latest correction on this route, measurement time and reported warm-up.
    pub fn session_tuning(&self) -> [Option<SessionTuning>; 3] {
        *self.session_tuning.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn control_status(&self) -> ControlStatus {
        let now = Instant::now();
        let mut lease = self.lease();
        ControlStatus { lease: lease.status(now), idle_limit_s: lease.idle_limit().as_secs(), last_window_takeover: lease.last_takeover(now) }
    }

    /// Start a trajectory from the current live patch. One undo entry covers
    /// the whole gesture. Each tick writes only controls named by the keyframes.
    /// A start replaces any trajectory or MIDI file playback already running; their
    /// notes are released first. Note events aimed at one panel are refused in
    /// single-channel MIDI mode. Every value travels as a 7-bit CC. Refused, with nothing
    /// changed, once the MIDI worker has stopped ([`PlayError::WorkerStopped`]).
    pub fn play_trajectory(&self, spec: &TrajectorySpec) -> Result<TrajectoryInfo, PlayError> {
        self.play_trajectory_at(spec, Resolution::Cc)
    }

    /// Play a reviewed Sound Lab motion by CC under the caller's level guard.
    /// Keep the original PANIC count and route through admission and worker dispatch.
    pub fn play_lab_trajectory(&self, spec: &TrajectorySpec, panics: u64, route: u64) -> Result<TrajectoryInfo, String> {
        use crate::operation::Operation;
        let op = Operation::current().unwrap_or_else(|| Operation::new(panics));
        Operation::enter(Some(op), || {
            let resolved = self.check_trajectory(spec).map_err(|e| e.to_string())?;
            self.queue_trajectory(resolved, None, None, None, None, TrajectoryAdmission::Reviewed { panics, route })
                .map_err(|e| e.to_string())
        }).inspect_err(|why| tracing::warn!("Sound Lab trajectory refused: {why}"))
    }

    fn check_trajectory(&self, spec: &TrajectorySpec) -> Result<ResolvedTrajectory, PlayError> {
        let resolved = self.read(|s| spec.resolve(&s.semantic()))?;
        self.worker_takes_commands().map_err(PlayError::WorkerStopped)?;
        // The worker checks for a mode change again when the command lands.
        if resolved.has_panel_notes() && !self.status().layout.multi_channel {
            return Err(TrajectoryError::PanelNeedsMultiChannel.into());
        }
        Ok(resolved)
    }

    /// [`Engine::play_trajectory`] at a chosen resolution. With [`Resolution::Fine`] the 10-bit
    /// fields the trajectory moves go as 41h dumps ([`crate::fine_stream`]), each keyframe held at
    /// its own 10-bit value ([`KeyframeGrid::TenBit`]), not the 7-bit step nearest it; when no edit
    /// buffer has been read or none of those fields moves or is held away from the 10-bit value the
    /// synth holds ([`Engine::fine_stream_for`]), it plays by CC, every keyframe on the
    /// 7-bit grid, and the result says why.
    ///
    /// A running policy's fields go back before the trajectory reads the patch it starts from
    /// ([`Engine::arm_restore`]). A later restore could change a field the trajectory controls.
    /// A trajectory the spec rejects stops nothing, and nor does one a stopped worker refuses,
    /// nor one refused for a note aimed at a panel in
    /// single-channel mode: each refusal is decided before the fields go back. The notes come
    /// from the spec alone, so the patch the first reading resolves on does not change that
    /// answer. A worker that ends during the call refuses its command, and the status stops
    /// showing the trajectory. A start is logged by name, with the policy it stops
    /// (`playback_started`).
    pub fn play_trajectory_at(&self, spec: &TrajectorySpec, resolution: Resolution) -> Result<TrajectoryInfo, PlayError> {
        self.check_trajectory(spec)?;
        let stops = self.policy_status().map(|p| p.name);
        let restored = self.apply_restore(RESTORED_ON_TRAJECTORY, Some(format!("trajectory {}", spec.name)));
        let resolved = self.read(|s| spec.resolve(&s.semantic()))?;
        let (resolved, stream, fine, fine_fallback) = match resolution {
            Resolution::Cc => (resolved, None, None, None),
            Resolution::Fine { rate_hz } => {
                let fine_grid = self.read(|s| spec.resolve_on(&s.semantic(), KeyframeGrid::TenBit))?;
                match self.fine_stream_for(spec, &fine_grid, rate_hz) {
                    Ok(s) => {
                        let plan = FinePlan::of(&s, &fine_grid);
                        (fine_grid, Some(Box::new(s)), Some(plan), None)
                    }
                    Err(why) => (resolved, None, None, Some(why)),
                }
            }
        };
        self.queue_trajectory(resolved, stream, fine, fine_fallback, stops, TrajectoryAdmission::Restored(restored))
    }

    fn queue_trajectory(
        &self,
        resolved: ResolvedTrajectory,
        stream: Option<Box<FineStream>>,
        fine: Option<FinePlan>,
        fine_fallback: Option<String>,
        stops: Option<String>,
        admission: TrajectoryAdmission,
    ) -> Result<TrajectoryInfo, PlayError> {
        let started_ms = now_ms();
        let (epoch, stopped_midi_playback) = {
            // A policy may have armed since review, even before it published its status.
            // Hold its slot until arm_restore can see the new playback in status.
            let slot = match admission {
                TrajectoryAdmission::Reviewed { .. } => self.restore_slot(),
                TrajectoryAdmission::Restored(id) => self.restored_slot(id).map_err(PlayError::Interrupted)?,
            };
            let mut st = self.status.write().unwrap_or_else(|e| e.into_inner());
            if let TrajectoryAdmission::Reviewed { panics, route } = admission {
                // PANIC advances both counts under this lock. A request from before
                // that advance must never claim the next playback epoch.
                if self.panic_count() != panics || self.route_generation() != route {
                    return Err(PlayError::Interrupted("PANIC or a connection change interrupted review. Review the motion again.".into()));
                }
                if !matches!(*slot, RestoreSlot::Idle) || self.policy_status().is_some()
                    || st.trajectory.is_some() || st.midi_playback.is_some()
                {
                    return Err(PlayError::Interrupted("Finish other activity before playing a Sound Lab motion.".into()));
                }
                let op = crate::operation::Operation::current().ok_or_else(|| PlayError::Interrupted("Sound Lab operation ended.".into()))?;
                op.bind_route(route);
                crate::operation::Operation::check(self).map_err(PlayError::Interrupted)?;
                // Retire any queued FINE return as an ordinary playback start does.
                self.restore_tickets.fetch_add(1, Ordering::SeqCst);
            }
            let epoch = self.playback_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            let stopped = st.midi_playback.take().map(|p| p.name);
            self.end_shown_playback();
            st.trajectory = Some(TrajectoryProgress {
                name: resolved.name.clone(),
                progress: 0.0,
                elapsed_ms: 0,
                duration_ms: resolved.duration_ms,
                started_ms,
            });
            (epoch, stopped)
        };
        // After the epoch, so a trajectory this one replaces writes nothing into the new gesture.
        self.write(|s| -> Result<(), String> {
            // A motion may have been stopped while waiting for the state lock.
            // Check before recording undo, which also clears the player's redo stack.
            crate::operation::Operation::check(self)?;
            if self.playback_epoch() != epoch {
                return Err("Playback changed. Review the motion again.".into());
            }
            s.begin_gesture(format!("Trajectory: {}", resolved.name));
            Ok(())
        }).inspect_err(|_| self.withdraw_trajectory(epoch)).map_err(PlayError::Interrupted)?;
        // Gap: another start or a stop can come here, before the command. The worker drops the
        // command then (`Command::Play`).
        let info = TrajectoryInfo {
            name: resolved.name.clone(),
            duration_ms: resolved.duration_ms,
            keyframe_times: resolved.keyframe_times(),
            stopped_midi_playback,
            resolution: if stream.is_some() { "fine" } else { "cc" },
            fine,
            fine_fallback,
        };
        if let Err(e) = self.playback_command(Command::Play(Box::new(TrajectoryRunner::new(resolved, Instant::now())), epoch, stream)) {
            self.withdraw_trajectory(epoch);
            return Err(PlayError::WorkerStopped(e));
        }
        playback_started("trajectory", &info.name, info.duration_ms, stops.as_deref());
        Ok(info)
    }

    fn withdraw_trajectory(&self, epoch: u64) {
        self.update_status(|st| {
            if self.playback_epoch() == epoch {
                st.trajectory = None;
                st.held_notes.clear();
                st.held_keys.clear();
            }
        });
    }

    /// The fine stream `traj` (`spec` resolved at 10 bits) would play with at `rate_hz`, built on
    /// the edit buffer the synth last sent, or why it would play by CC. A field `spec` sets is
    /// streamed when its keyframes glide or hold it away from the 10-bit value the synth holds,
    /// read from the worker's one copy ([`Engine::image_on_synth`]).
    pub fn fine_stream_for(&self, spec: &TrajectorySpec, traj: &ResolvedTrajectory, rate_hz: f32) -> Result<FineStream, String> {
        let held = self.image_on_synth();
        fine_stream::choose(traj, &fine_stream::set_by(spec), self.edit_buffer_image(), held.as_ref(), rate_hz)
    }

    /// Stop a running trajectory and release its notes on the channels they
    /// went out on. The patch stays where the trajectory got to. Returns the
    /// trajectory's name, or `None` when none was running. A stopped worker's refusal goes to
    /// the log only (`Engine::command`): a worker that has ended plays nothing, so the stop holds.
    pub fn stop_trajectory(&self) -> Option<String> {
        let (mut stopped, mut epoch) = (None, 0);
        self.update_status(|st| {
            epoch = self.playback_epoch.fetch_add(1, Ordering::SeqCst) + 1;
            stopped = st.trajectory.take().map(|t| t.name);
            st.held_notes.clear();
            st.held_keys.clear();
        });
        // Gap: another trajectory can start here, before the command. The worker leaves it playing.
        let _ = self.command(Command::StopTrajectory(epoch));
        stopped
    }

    /// Play a note sequence on the worker, replacing any sequence already
    /// playing and stopping any trajectory (it would rewrite the sound under
    /// the sequence every tick). Notes start after `lead_in_ms`, so a patch
    /// applied just before has time to reach the synth. Timed controls change
    /// the live patch without undo entries. Refused, with why, once the MIDI worker has stopped.
    pub fn play_sequence(&self, seq: NoteSequence, lead_in_ms: u64) -> Result<SequenceInfo, String> {
        self.play_sequence_patched(seq, lead_in_ms, [false; 3])
    }

    /// `play_sequence` for a playback whose caller changes the sound of the `patched` panels
    /// itself as it starts (play_midi_file's patch): `playback_panels` counts them with the
    /// panels the sequence touches, so a job that yields to a playback on its panels sees them.
    /// A running policy's fields go back first, before the caller's patch goes in
    /// ([`Engine::arm_restore`]). A stopped worker refuses it before anything changes; one that
    /// ends during the call refuses its command, and the status stops showing the playback. A
    /// start is logged by name, with the policy it stops (`playback_started`).
    pub fn play_sequence_patched(&self, seq: NoteSequence, lead_in_ms: u64, patched: [bool; 3]) -> Result<SequenceInfo, String> {
        self.worker_takes_commands()?;
        let stops = self.policy_status().map(|p| p.name);
        let restored = self.apply_restore(RESTORED_ON_PLAYBACK, Some(format!("MIDI file {}", seq.name)));
        self.queue_sequence(seq, lead_in_ms, patched, stops, restored)
    }

    fn queue_sequence(&self, seq: NoteSequence, lead_in_ms: u64, patched: [bool; 3], stops: Option<String>, restored: u64) -> Result<SequenceInfo, String> {
        let seq = seq.sanitized();
        let mut info = SequenceInfo {
            name: seq.name.clone(),
            duration_ms: seq.duration_ms(),
            lead_in_ms,
            notes: seq.notes.len(),
            controls: seq.controls.len(),
            stopped_trajectory: None,
        };
        let mut touched = seq.panels_touched();
        for (t, p) in touched.iter_mut().zip(patched) {
            *t |= p;
        }
        let generation = {
            let _slot = self.restored_slot(restored)?;
            info.stopped_trajectory = self.stop_trajectory();
            self.show_playback(&info, touched)
        };
        // Gap: a stop can come here, before the command. The worker drops the command then
        // (`Engine::playback_from`).
        let start = Instant::now() + Duration::from_millis(lead_in_ms);
        if let Err(e) = self.playback_command(Command::Sequence(Box::new(SequencePlayer::new(seq, start)), generation)) {
            // Take back only this call's status: the generation moves under the status lock, so
            // a playback started since is left alone.
            self.update_status(|st| {
                if self.playback_generation.load(Ordering::SeqCst) == generation {
                    st.midi_playback = None;
                }
            });
            return Err(e);
        }
        playback_started("MIDI file", &info.name, info.duration_ms, stops.as_deref());
        Ok(info)
    }

    /// Show the playback `info` as running, on the panels `touched`, and return its generation.
    fn show_playback(&self, info: &SequenceInfo, touched: [bool; 3]) -> u64 {
        let mut generation = 0;
        self.update_status(|st| {
            *self.playback_panels.lock().unwrap_or_else(|e| e.into_inner()) = touched;
            self.playback_moves_knobs.store(info.controls > 0, Ordering::SeqCst);
            generation = self.playback_generation.fetch_add(1, Ordering::SeqCst) + 1;
            // A trajectory started since this call stopped the one before is replaced too.
            self.playback_epoch.fetch_add(1, Ordering::SeqCst);
            st.trajectory = None;
            st.held_notes.clear();
            st.held_keys.clear();
            st.midi_playback = Some(TrajectoryProgress {
                name: info.name.clone(),
                progress: 0.0,
                elapsed_ms: 0,
                duration_ms: info.duration_ms,
                started_ms: now_ms(),
            });
            st.playback_notes.clear();
        });
        generation
    }

    /// The generation of the latest MIDI playback started: it moves with each start, under the
    /// status lock with `midi_playback`. A playback's status is written only by the playback of
    /// this generation.
    pub fn playback_generation(&self) -> u64 {
        self.playback_generation.load(Ordering::SeqCst)
    }

    /// While a MIDI playback runs, the panels it plays a note on or changes a control of, LEFT
    /// to RIGHT; `None` when none runs. Read under the status lock, so a playback that replaces
    /// another is never paired with the panels of the one before.
    pub fn playback_panels(&self) -> Option<[bool; 3]> {
        let st = self.status.read().unwrap_or_else(|e| e.into_inner());
        st.midi_playback.as_ref().map(|_| *self.playback_panels.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// How many panics have happened. A job that plays notes over time reads
    /// this at its start and stops as soon as it changes.
    pub fn panic_count(&self) -> u64 {
        self.panic_count.load(Ordering::SeqCst)
    }

    /// Moves on every trajectory start, every `stop_trajectory` (a MIDI playback's start calls
    /// it) and every panic. A job that sets knobs under its own takes reads this at its start: a
    /// change since means a trajectory or a MIDI file played under it, even one that has ended.
    pub fn playback_epoch(&self) -> u64 {
        self.playback_epoch.load(Ordering::SeqCst)
    }

    /// Abort any trajectory and MIDI playback, release every note, send All
    /// Notes Off and All Sound Off on channels 1 to 3 and the Global channel.
    /// A running policy's fields go back first ([`Engine::arm_restore`]).
    /// Does not wait for the worker and says nothing of the outcome: a caller that tells anyone
    /// the synth stopped uses [`Engine::panic_confirmed`] or [`Engine::send_panic`] instead. A
    /// worker that has stopped refuses it, and the log says so.
    pub fn stop_and_panic(&self) {
        let _ = self.panic_with(None);
    }

    /// PANIC, as [`Engine::stop_and_panic`], with the worker's answer to come: where the All
    /// Notes Off went once the worker has released everything, within a tick
    /// ([`PanicPending::wait`], [`PanicPending::poll`]). Err, with why, when the worker has
    /// stopped: nothing was released or sent, and the caller must not report the synth stopped.
    /// The engine's own part happens either way: a running policy's fields go back, the panic
    /// count moves so a running take or job stops, and the status stops showing a trajectory,
    /// playback or audition.
    pub fn send_panic(&self) -> Result<PanicPending, PanicFailed> {
        let (tx, rx) = mpsc::channel();
        let sent = Instant::now();
        self.panic_with(Some(tx)).map_err(PanicFailed::Refused)?;
        Ok(PanicPending { rx, sent, answer: std::cell::OnceCell::new() })
    }

    /// PANIC and wait up to `wait` for the worker's answer ([`PANIC_ACK_WAIT`] is the usual
    /// wait). Ok only when the worker released everything and its All Notes Off went to the synth,
    /// or there was no synth to send to; every other end is an Err whose text says what happened
    /// and is meant to be shown as it is. Blocks the calling thread for up to `wait`.
    pub fn panic_confirmed(&self, wait: Duration) -> Result<PanicSent, PanicFailed> {
        let outcome = self.send_panic().and_then(|p| p.wait(wait));
        if let Err(e) = &outcome {
            tracing::warn!("PANIC not confirmed: {e}");
        }
        outcome
    }

    fn panic_with(&self, ack: Option<Sender<Result<PanicSent, PanicFailed>>>) -> Result<(), String> {
        self.invalidate_pulse();
        self.apply_restore(RESTORED_ON_PANIC, None);
        // Cleared here as well as on the worker, so a start right after the
        // panic does not report stopping what the panic already stopped.
        self.update_status(|st| {
            self.playback_epoch.fetch_add(1, Ordering::SeqCst);
            self.panic_count.fetch_add(1, Ordering::SeqCst);
            self.end_shown_playback();
            st.trajectory = None;
            st.midi_playback = None;
            st.audition = None;
        });
        self.command(Command::Panic(ack))
    }

    /// Play notes for `hold_ms`. Returns the requested notes folded into
    /// the keyboard range, including when the audition was refused.
    pub fn audition(&self, notes: &[u8], velocity: u8, hold_ms: u64) -> Vec<u8> {
        self.audition_on(notes, velocity, hold_ms, None)
    }

    /// Play `notes` on every panel with some panels armed: `entries_ms[p]`, when set, is when
    /// panel p (0 LEFT, 1 CENTER, 2 RIGHT) comes in after the strike; until then its keys are
    /// struck but silent. The strike is `ARM_LEAD_MS` from now; `hold_ms` counts from the
    /// strike. Needs an edit buffer read from the synth (the dumps carry it) and a synth on a
    /// stored program (after power-on the edit buffer follows the panel and drops a dump).
    /// Returns the notes after folding, or why it was refused.
    pub fn audition_armed(&self, notes: &[u8], velocity: u8, hold_ms: u64, entries_ms: [Option<u64>; 3]) -> Result<Vec<u8>, String> {
        let hold = hold_ms.clamp(MIN_HOLD_MS, MAX_HOLD_MS);
        if entries_ms.iter().all(Option::is_none) {
            return Err("no panel is armed: give at least one entry".into());
        }
        if let Some(e) = entries_ms.iter().flatten().find(|&&e| e < ARM_MIN_ENTRY_MS || e >= hold) {
            return Err(format!("entry {e} ms is outside {ARM_MIN_ENTRY_MS} ms to the hold ({hold} ms)"));
        }
        if let Some(slot) = self.program_change_pending() {
            let why = format!("armed audition refused, nothing was sent: {}", program_change_refusal(slot));
            tracing::warn!("{why}");
            return Err(why);
        }
        let Some(image) = self.edit_buffer_image() else {
            return Err("no edit buffer has been read from the synth yet; the arming dumps need one".into());
        };
        let image = image.with_patch(&self.live_patch());
        // Read from the worker's one copy, not the edit buffer as read: a hold the
        // connect cleared by dump is gone from the copy, while the dump as read keeps it for good.
        // With no copy the worker arms on `image`, which carries no hold (`edit_buffer_image`), so
        // its arming dump clears any hold on the panels it does not arm. The worker checks again
        // when the command lands (a read can arrive in between).
        let stray = *self.stray_holds.lock().unwrap_or_else(|e| e.into_inner());
        if stray.contains(&true) {
            tracing::warn!(panels = %panels_named(stray), "armed audition refused: a stray attack hold in the edit buffer");
            return Err(stray_hold_refusal(stray));
        }
        let mut folded: Vec<u8> = Vec::new();
        for n in notes.iter().map(|&n| fold_note(n)) {
            if !folded.contains(&n) {
                folded.push(n);
            }
        }
        self.worker_takes_commands()?;
        let started_ms = now_ms();
        self.update_status(|st| {
            st.audition = Some(AuditionStatus { notes: folded.clone(), panel: None, started_ms, until_ms: started_ms + ARM_LEAD_MS + hold })
        });
        let sent = self.command(Command::ArmedAudition {
            notes: folded.clone(),
            velocity: velocity.clamp(1, 127),
            hold: Duration::from_millis(hold),
            entries: entries_ms.map(|e| e.map(Duration::from_millis)),
            image: Box::new(image),
        });
        self.audition_refused(sent, started_ms)?;
        Ok(folded)
    }

    /// A refused audition's status taken back, so it does not show keys held that never went
    /// down; the refusal passed on.
    fn audition_refused(&self, sent: Result<(), String>, started_ms: u64) -> Result<(), String> {
        if sent.is_err() {
            self.update_status(|st| {
                if st.audition.as_ref().is_some_and(|a| a.started_ms == started_ms) {
                    st.audition = None;
                }
            });
        }
        sent
    }

    /// Like `audition`, but `panel` (0 LEFT, 1 CENTER, 2 RIGHT) plays only
    /// that panel. Only possible in multi-channel MIDI mode, where each panel
    /// has its own channel; in single-channel mode every panel sounds.
    ///
    /// Returns the folded notes even if refused. Refusals go to the log.
    /// A caller that reports whether the audition was accepted uses
    /// [`Engine::try_audition_on`], as the measurement takes in ps3300-mcp's measure.rs do.
    pub fn audition_on(&self, notes: &[u8], velocity: u8, hold_ms: u64, panel: Option<u8>) -> Vec<u8> {
        self.strike(notes, velocity, hold_ms, panel).0
    }

    /// Like [`Engine::audition_on`]. Refuse a stopped worker or a swoop that
    /// cannot return COARSE exactly. Success means queued. The worker checks
    /// the glide again before moving any control or striking a key.
    pub fn try_audition_on(&self, notes: &[u8], velocity: u8, hold_ms: u64, panel: Option<u8>) -> Result<Vec<u8>, String> {
        let (folded, sent) = self.strike(notes, velocity, hold_ms, panel);
        sent.map(|()| folded)
    }

    fn strike(&self, notes: &[u8], velocity: u8, hold_ms: u64, panel: Option<u8>) -> (Vec<u8>, Result<(), String>) {
        let mut folded: Vec<u8> = Vec::new();
        for n in notes.iter().map(|&n| fold_note(n)) {
            if !folded.contains(&n) {
                folded.push(n);
            }
        }
        if let Err(e) = self.worker_takes_commands() {
            return (folded, Err(e));
        }
        let swoop = match self.review_swoop() {
            Ok(review) => review,
            Err(why) => {
                tracing::warn!("Audition refused: {why}");
                return (folded, Err(why));
            }
        };
        let hold = Duration::from_millis(hold_ms.clamp(MIN_HOLD_MS, MAX_HOLD_MS));
        let panel = panel.map(|p| p.min(2));
        let started_ms = now_ms();
        self.update_status(|st| {
            st.audition = Some(AuditionStatus { notes: folded.clone(), panel, started_ms, until_ms: started_ms + hold.as_millis() as u64 })
        });
        let sent = self.command(Command::Audition { notes: folded.clone(), velocity: velocity.clamp(1, 127), hold, panel, swoop });
        let sent = self.audition_refused(sent, started_ms);
        (folded, sent)
    }

    /// Hold each (note, panel) for `hold_ms` from now (at most `MAX_HOLD_MS`), without striking
    /// a note again that an audition already holds: only its release moves. A drone renews this
    /// every few seconds, so its notes stop by themselves within the hold if it stops renewing.
    /// No note swoop is started. Returns the pairs after folding, or why the worker refused them.
    pub fn sustain(&self, notes: &[(u8, Option<u8>)], velocity: u8, hold_ms: u64) -> Result<Vec<(u8, Option<u8>)>, String> {
        let mut folded: Vec<(u8, Option<u8>)> = Vec::new();
        for (n, p) in notes.iter().map(|&(n, p)| (fold_note(n), p.map(|p| p.min(2)))) {
            if !folded.contains(&(n, p)) {
                folded.push((n, p));
            }
        }
        self.worker_takes_commands()?;
        let hold = Duration::from_millis(hold_ms.clamp(MIN_HOLD_MS, MAX_HOLD_MS));
        let keys: Vec<u8> = folded.iter().map(|(n, _)| *n).collect();
        let panel = folded.first().and_then(|(_, p)| *p).filter(|p| folded.iter().all(|(_, q)| *q == Some(*p)));
        let now = now_ms();
        let mut started = now;
        self.update_status(|st| {
            started = st.audition.as_ref().filter(|a| a.notes == keys && a.panel == panel && a.until_ms >= now).map_or(now, |a| a.started_ms);
            st.audition = Some(AuditionStatus { notes: keys.clone(), panel, started_ms: started, until_ms: now + hold.as_millis() as u64 });
        });
        let sent = self.command(Command::Sustain { notes: folded.clone(), velocity: velocity.clamp(1, 127), hold });
        self.audition_refused(sent, started)?;
        Ok(folded)
    }

    /// Release held (note, panel) pairs now, as [`Engine::sustain`] returned them. A stopped
    /// worker's refusal goes to the log only (`Engine::command`): its exit released every note.
    pub fn release(&self, notes: &[(u8, Option<u8>)]) {
        self.update_status(|st| st.audition = None);
        let _ = self.command(Command::Release(notes.to_vec()));
    }

    /// Trim FINE on `panel` (0 LEFT to 2 RIGHT) at 10 bits from here on: a stream of 41h dumps
    /// on the edit buffer the synth last sent with the live patch applied, at most `rate_hz` a
    /// second (1 to 20), with the rules of [`crate::fine_stream`]. A trajectory started later
    /// takes the stream over and ends it. Err, and nothing starts, when no edit buffer has been
    /// read: trim by CC then. Returns the rate it runs at.
    pub fn start_fine_trim(&self, panel: u8, rate_hz: f32) -> Result<f32, String> {
        let base = self.edit_buffer_image().ok_or("no edit buffer has been read from the synth yet")?.with_patch(&self.live_patch());
        let field = fine_stream::FineField { panel: panel.min(2), knob: fine_stream::FineKnob::Fine };
        let stream = FineStream::new(base, vec![field], rate_hz);
        let rate = stream.rate_hz();
        self.command(Command::Trim(TrimCommand::Start(Box::new(stream))))?;
        Ok(rate)
    }

    /// Each panel's FINE as the synth holds it, cents: the 10-bit value in the worker's one copy of
    /// the synth's edit buffer (`Worker::last_dump`: the last 41h dump it sent or read, with every
    /// CC sent since applied at the synth's map). A trim or a fine playback leaves it between CC
    /// steps; a CC puts it on its step, where it reads exactly that CC's cents. The live patch is
    /// read only while the worker holds no such copy (no edit buffer read yet).
    pub fn sounding_fine_cents(&self) -> [f32; 3] {
        let ten = *self.fine_on_synth.lock().unwrap_or_else(|e| e.into_inner());
        let sem = self.read(|s| s.semantic());
        std::array::from_fn(|p| match ten[p] {
            Some(x) => ps3300_core::codec::ten_bit_to_bipolar(x, 100.0),
            None => sem.panels[p].fine_cents,
        })
    }

    /// Publish the worker's copy of the edit buffer (`Worker::last_dump`), and as stray holds the
    /// attack holds in it that its armed audition (`own`) did not set. With `keep_pots` the pots
    /// published before stay.
    /// `ccs` goes first, so a reader that finds the copy gone does not read CCs from before that.
    fn publish_fine_on_synth(&self, image: Option<&ProgramImage>, own: [bool; 3], ccs: &mut CcsHeld, keep_pots: bool) {
        if std::mem::take(&mut ccs.changed) {
            self.ccs_on_synth.lock().unwrap_or_else(|e| e.into_inner()).clone_from(ccs);
        }
        let stray = std::array::from_fn(|p| image.is_some_and(|i| i.attack_hold(p as u8)) && !own[p]);
        *self.stray_holds.lock().unwrap_or_else(|e| e.into_inner()) = stray;
        let fine = std::array::from_fn(|p| image.and_then(|i| i.ten_bit(CcTarget::Panel(p as u8), ps3300_core::cc::panel::SG_FINE)));
        *self.fine_on_synth.lock().unwrap_or_else(|e| e.into_inner()) = fine;
        let pots = std::array::from_fn(|p| {
            let image = image?;
            let x: Vec<u16> = ps3300_core::cc::panel::TEMPERAMENT.iter().filter_map(|&cc| image.ten_bit(CcTarget::Panel(p as u8), cc)).collect();
            x.try_into().ok()
        });
        if !keep_pots {
            // Together, so a stop reads the pots in one place or the other (`pots_to_come`).
            let mut writes = self.pot_writes.lock().unwrap_or_else(|e| e.into_inner());
            *self.pots_on_synth.lock().unwrap_or_else(|e| e.into_inner()) = pots;
            writes.leaving = Default::default();
        }
        let mut on_synth = self.image_on_synth.lock().unwrap_or_else(|e| e.into_inner());
        if on_synth.as_ref() != image {
            *on_synth = image.cloned();
        }
    }

    /// The synth's edit buffer as the worker holds it (`Worker::last_dump`): the last 41h
    /// dump it sent or read, with every CC sent since applied. `None` while it holds no copy.
    pub fn image_on_synth(&self) -> Option<ProgramImage> {
        self.image_on_synth.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Nonblocking view for the Match display. The editor may already contain
    /// a change the worker will coalesce away before sending it.
    /// On a CC-only connection require every resonator to have been seen.
    /// Retain initial mixer and cutoff settings only while the route is intact.
    pub fn try_match_patch(&self, initial: &HardwarePatch) -> Option<HardwarePatch> {
        use ps3300_core::cc::{mixer, panel};
        let image = self.image_on_synth.try_lock().ok()?;
        if let Some(image) = image.as_ref() {
            return Some(image.patch());
        }
        let ccs = self.ccs_on_synth.try_lock().ok()?;
        let mut held = initial.clone();
        for p in 0..3 {
            let target = CcTarget::Panel(p as u8);
            for cc in [panel::RESO_1, panel::RESO_2, panel::RESO_3] {
                held.set(target, cc, ccs.get(target, cc)?);
            }
            for (t, cc) in [(target, panel::DLPF_CUTOFF), (CcTarget::Mixer, mixer::CH_ON[p]), (CcTarget::Mixer, mixer::CH_VOLUME[p])] {
                if let Some(value) = ccs.get(t, cc) {
                    held.set(t, cc, value);
                } else if ccs.lost {
                    return None;
                }
            }
        }
        Some(held)
    }

    /// Panel `panel`'s 12 TEMPERAMENT pots (0 LEFT to 2 RIGHT) at 10 bits as the synth holds them:
    /// the last 41h dump the worker sent, with every CC since applied (`Worker::last_dump`, seeded
    /// from the edit buffer the synth sends). `None` while the worker holds no such image.
    pub fn pots_on_synth(&self, panel: usize) -> Option<[u16; 12]> {
        self.pots_on_synth.lock().unwrap_or_else(|e| e.into_inner())[panel.min(2)]
    }

    /// Each panel's pots as the synth will hold them once what is asked for now has left, `live`
    /// being the live patch under the state's lock, which the caller holds: a pot asked for at 10
    /// bits ([`Engine::write_pots`]) and waiting, at that value, unless it was edited since
    /// ([`AskedPot::read`]); else the pot in a dump not published yet, or in the published copy,
    /// or, where the live patch reads another CC, that CC's value, which the next dump sends.
    /// `None` with no copy and not all 12 asked for. A stop plans from this: the published copy
    /// alone is a tick or more behind (a slot write holds every dump), so a run's pots on their way
    /// read as never set and someone else's as not asked for.
    fn pots_to_come(&self, live: &HardwarePatch) -> [Option<[u16; 12]>; 3] {
        let writes = self.pot_writes.lock().unwrap_or_else(|e| e.into_inner());
        let copy = *self.pots_on_synth.lock().unwrap_or_else(|e| e.into_inner());
        std::array::from_fn(|p| {
            let pots: Vec<u16> = (0..12)
                .filter_map(|k| {
                    let reads = pot_reading(live, p, k);
                    if let Some(a) = writes.pots[p][k].filter(|a| a.read == reads) {
                        return Some(a.x);
                    }
                    let held = writes.leaving[p][k].or(copy[p].map(|c| c[k]))?;
                    Some(if sysex::tenbit_to_cc(held) == reads { held } else { sysex::cc_to_10bit(reads) })
                })
                .collect();
            pots.try_into().ok()
        })
    }

    /// The 10-bit pots `restore` puts back, with `live` under the state's lock: on a panel whose
    /// last pots asked for are the run's, each pot still where the run left it goes back, and one
    /// edited since stays, so such a panel can be both put back and kept. A panel someone else asked
    /// for since is kept whole. The writes carry all 12 pots of a panel, those kept as they stand
    /// ([`Engine::pots_to_come`]).
    ///
    /// A pot is where the run left it while it reads the same at 7 bits: every edit since the last
    /// ask has a 7-bit value. The connect probe only nudges a pot a CC can restore exactly. A hand that
    /// turned a pot away and back to the run's own reading reads as not having touched it.
    ///
    /// Pots the run set with no copy of the synth's held, and no write of its since, are noted here,
    /// so that they go back at 10 bits too.
    fn plan_pots_back(&self, restore: &mut RunRestore, live: &HardwarePatch) -> ps3300_core::policy::PotRestore {
        let to_come = self.pots_to_come(live);
        let mut last = self.pot_writes().last;
        for p in 0..3 {
            let Some(now) = to_come[p].filter(|_| self.pot_law.table()) else { continue };
            let (under, left) = (restore.pots_under(p as u8, now), restore.pots_left(p as u8));
            let taken = left.is_some() && last[p].is_some() && last[p] != left;
            if under != now && !taken {
                restore.note_pots(p as u8, under, now);
                last[p] = Some(now);
            }
        }
        let set: [Option<[u16; 12]>; 3] = std::array::from_fn(|p| last[p].or(to_come[p]));
        let (runs, _, mut kept) = restore.plan_pots(&set);
        let (mut writes, mut put_back) = (Vec::new(), Vec::new());
        for (p, before) in runs {
            let (pots, moved) = match (to_come[p], set[p]) {
                (Some(now), Some(left)) => {
                    let runs = |k: usize| sysex::tenbit_to_cc(now[k]) == sysex::tenbit_to_cc(left[k]);
                    if (0..12).any(|k| !runs(k) && now[k] != before[k]) {
                        kept.push(p as u8 + 1);
                    }
                    let pots = std::array::from_fn(|k| if runs(k) { before[k] } else { now[k] });
                    (pots, pots != now)
                }
                // No copy to tell by: they go back, but for one the live patch shows was edited since.
                _ => {
                    let left = restore.pots_left(p as u8).unwrap_or(before);
                    let edited = |k: usize| {
                        let reads = pot_reading(live, p, k);
                        reads != sysex::tenbit_to_cc(left[k]) && restore.left_at(CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k]) != Some(reads)
                    };
                    if (0..12).any(edited) {
                        kept.push(p as u8 + 1);
                    }
                    (std::array::from_fn(|k| if edited(k) { sysex::cc_to_10bit(pot_reading(live, p, k)) } else { before[k] }), true)
                }
            };
            if moved {
                writes.push((p, pots));
                put_back.push(p as u8 + 1);
            }
        }
        kept.sort_unstable();
        (writes, put_back, kept)
    }

    /// Each panel's pots as the synth holds them, cents sent: the 10-bit values of
    /// [`Engine::pots_on_synth`], the same one copy [`Engine::sounding_fine_cents`] reads FINE
    /// from. A pot set at 10 bits by a dump (a table plan, a tuned playback) sits up to 0.8 cents
    /// from its CC step; a pot a CC set reads exactly that CC's cents. The live patch is read only
    /// while the worker holds no copy.
    pub fn sounding_pot_cents(&self) -> [[f32; 12]; 3] {
        let ten = *self.pots_on_synth.lock().unwrap_or_else(|e| e.into_inner());
        let sem = self.read(|s| s.semantic());
        std::array::from_fn(|p| match ten[p] {
            Some(t) => t.map(|x| ps3300_core::codec::ten_bit_to_bipolar(x, 100.0)),
            None => sem.panels[p].temperament_cents,
        })
    }

    /// Set TEMPERAMENT pots at 10 bits by 41h dump under a measured pot law table, with `edit`
    /// (the undo step and every other field, the pots' cents included) in the same write. `pots`
    /// are (panel, its 12 pots at 10 bits); the worker sends them in its next dump, merged with
    /// the live patch, never by CC. The receiver gets the moment the dump left, or why it did not;
    /// while a slot write runs the pots wait for it. A pot edited while it waits goes as edited. A
    /// program change drops the pots that wait: they were asked for on the program before it.
    /// Refused, with nothing changed, under the curve (pots go by CC there), when no edit buffer has
    /// been read from the synth, which every dump is built on, and once the MIDI worker has stopped.
    pub fn write_pots<R>(&self, pots: &[(usize, [u16; 12])], edit: impl FnOnce(&mut SynthEngineState) -> R) -> Result<(R, Receiver<SentAt>), String> {
        self.try_write_pots(pots, |s| Ok(edit(s)))
    }

    /// Check the measurement's origin under the state lock before editing.
    /// A refusal queues no pot request. Check before mutating the patch.
    pub fn try_write_pots<R>(&self, pots: &[(usize, [u16; 12])], edit: impl FnOnce(&mut SynthEngineState) -> Result<R, String>) -> Result<(R, Receiver<SentAt>), String> {
        if pots.is_empty() {
            return Err("no pots to set".into());
        }
        let out = {
            let mut s = self.state_write();
            // Under the lock the worker drops waiting pots in at a program change, so none is asked
            // for between the check and the drop and then written over the new program.
            self.pots_can_go_by_dump()?;
            let r = edit(&mut s)?;
            // They are the player's from here, also where they read as the run has them.
            if s.run_going() {
                let all = pots.iter().flat_map(|&(p, x)| (0..12).map(move |k| (p.min(2), k, sysex::tenbit_to_cc(x[k]))));
                let same: Vec<(CcTarget, u8, u8)> = all
                    .filter(|&(p, k, v)| pot_reading(&s.live_patch, p, k) == v)
                    .map(|(p, k, v)| (CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k], v))
                    .collect();
                s.set_ccs_live(&same);
            }
            self.run_writes().pots_taken(pots.iter().map(|p| p.0));
            (r, self.pot_writes().ask_and_wait(pots, &s.live_patch, None))
        };
        self.touch();
        Ok(out)
    }

    fn pot_writes(&self) -> std::sync::MutexGuard<'_, PotWrites> {
        self.pot_writes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The worker sends no more pots, and `why`: whoever waits is told now, and whoever asks from
    /// here on is refused. Under the state's lock, so an ask comes before and is told, or after and
    /// is refused.
    fn end_pot_writes(&self, why: &str) {
        let _state = self.state_write();
        let mut writes = self.pot_writes();
        writes.closed.get_or_insert_with(|| why.to_string());
        writes.drop_waiting(0..3, &[], why);
        // One whose pots were all taken, or edited since, waits for no pot.
        for w in std::mem::take(&mut writes.waiters) {
            let _ = w.tx.send(Err(format!("the pots were not sent: {why}")));
        }
    }

    /// Why pots cannot go at 10 bits by 41h dump now, if they cannot. Asked under the state's lock.
    fn pots_can_go_by_dump(&self) -> Result<(), String> {
        if !self.pot_law.table() {
            return Err("pots go by 41h dump only under a measured pot law table; under the curve they go by CC".into());
        }
        if let Some(why) = &self.pot_writes().closed {
            return Err(format!("no pots go to the synth any more: {why}"));
        }
        if !self.has_edit_buffer() {
            return Err(NO_EDIT_BUFFER_FOR_POTS.into());
        }
        Ok(())
    }

    /// The pots [`Engine::write_pots`] asked for and their waiters; taken by the worker while it
    /// holds the state's lock, with `live` the live patch in it. One edited since it was asked for
    /// is left out: the dump takes it from the live patch. They stay in `PotWrites::leaving` until
    /// the copy that has them is published.
    fn take_pot_writes(&self, live: &HardwarePatch) -> TakenPots {
        let mut w = self.pot_writes.lock().unwrap_or_else(|e| e.into_inner());
        let asked = std::mem::take(&mut w.pots);
        let pots = std::array::from_fn(|p| std::array::from_fn(|k| asked[p][k].filter(|a| a.read == pot_reading(live, p, k)).map(|a| a.x)));
        for (leaving, x) in w.leaving.iter_mut().flatten().zip(pots.iter().flatten()) {
            *leaving = x.or(*leaving);
        }
        let mut requests = asked.iter().flatten().flatten();
        let by = requests.next().and_then(|a| a.by).filter(|&t| requests.all(|a| a.by == Some(t)));
        TakenPots { by, pots, waiters: std::mem::take(&mut w.waiters).into_iter().map(|w| w.tx).collect() }
    }

    fn pot_writes_pending(&self) -> bool {
        let w = self.pot_writes.lock().unwrap_or_else(|e| e.into_inner());
        !w.is_empty() || !w.waiters.is_empty()
    }

    /// The fields of `live` the synth has not been sent, which the reply to a PULL knows nothing of:
    /// every pot waiting for a dump, an edit since the last flush and a CC still queued behind the
    /// budget. `synth` is the worker's copy from before the reply and `queue` what it last sent.
    /// A field is unsent when the next flush would send it and the copy does not hold it yet: a
    /// value a dump carried is in the copy alone, and a message sent as given moves the copy and
    /// not the live patch. Under a table the pots leave by dump, whenever the live patch reads
    /// another value than the copy, so the copy alone tells for them.
    fn unsent_edits(&self, live: &HardwarePatch, synth: Option<&ProgramImage>, queue: &OutputScheduler) -> Vec<(CcTarget, u8, u8)> {
        let writes = self.pot_writes.lock().unwrap_or_else(|e| e.into_inner());
        live.implemented_ccs()
            .filter_map(|(ch, cc, v)| Some((ch, HardwarePatch::route_incoming(ch, cc)?, cc, v)))
            .filter(|&(ch, target, cc, v)| {
                let in_copy = synth.is_some_and(|i| i.holds(target, cc, v));
                let pot = match target {
                    CcTarget::Panel(p) => ps3300_core::cc::panel::TEMPERAMENT.iter().position(|&c| c == cc).map(|k| (usize::from(p), k)),
                    CcTarget::Mixer => None,
                };
                match pot {
                    Some((p, k)) if self.pot_law.table() => writes.pots[p][k].is_some() || (synth.is_some() && !in_copy),
                    _ => queue.would_send(ch, cc, v) && !in_copy,
                }
            })
            .map(|(_, target, cc, v)| (target, cc, v))
            .collect()
    }

    /// Set FINE on `panel` (0 LEFT to 2 RIGHT) to `cents` without an undo entry: a trim stream,
    /// if one runs, takes the 10-bit value, which [`Engine::sounding_fine_cents`] reads once its
    /// dump is out, and the live patch the CC step that value reads as. That step is the cents'
    /// own CC but where the value rounds onto the 10-bit value halfway between two CCs (3.9 cents
    /// to 536, between 532 and 540, read as CC 67 though 3.9 cents is CC 66); a patch holding the
    /// cents' CC there would make the next dump, built with the live patch applied, put FINE
    /// back on that CC's 10-bit value. Refused, with why, once the MIDI worker has stopped: the
    /// live patch is left as it was, since the synth will not get the value.
    pub fn trim_fine(&self, panel: u8, cents: f32) -> Result<(), String> {
        self.worker_takes_commands()?;
        let p = panel.min(2);
        let step = sysex::tenbit_to_cc(ps3300_core::codec::bipolar_to_ten_bit(cents, 100.0));
        self.write(|s| s.set_cc_live(CcTarget::Panel(p), ps3300_core::cc::panel::SG_FINE, step));
        self.command(Command::Trim(TrimCommand::Set { panel: p, cents }))
    }

    /// End the trim stream after its last value is out; FINE goes back to the CC path. A stopped
    /// worker's refusal goes to the log only (`Engine::command`): its stream ended with it.
    pub fn end_fine_trim(&self) {
        let _ = self.command(Command::Trim(TrimCommand::End));
    }

    /// Put `synth` ([`FakeSynth::demo`]) in the PS-3300's place, or with `None` take it away and
    /// look for the real one again. While it is there the status says `demo`, no port is looked
    /// for or opened, and no handover record is read or left. Err, with why and nothing changed,
    /// while a real synth is on the port, and once the worker has stopped or does not answer.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_demo(&self, synth: Option<FakeSynth>) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.command(Command::Demo(synth, tx))?;
        rx.recv_timeout(DEMO_ANSWER).map_err(|_| "the MIDI worker did not answer; try again".to_string())?
    }

    /// Have the worker's next tick take `d`, as on a Mac that is busy. What is asked of it meanwhile
    /// leaves at the end of that tick, and the tick after it begins about `d` less 10 ms late.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_worker(&self, d: Duration) -> Result<(), String> {
        self.command(Command::Fault(TestFault::Block(d)))
    }

    /// Use a specific port (substring match) or `None` to auto-detect. The port in use hears All
    /// Notes Off and All Sound Off before the worker lets it go, so no note it holds is left
    /// without a note-off. Err, with why, once the MIDI worker has stopped: the port is not
    /// changed, and the status keeps the choice it showed before.
    pub fn select_port(&self, name: Option<String>) -> Result<(), String> {
        self.worker_takes_commands()?;
        let mut before = None;
        self.update_status(|st| before = std::mem::replace(&mut st.port_override, name.clone()));
        self.command(Command::SelectPort(name)).inspect_err(|_| self.update_status(|st| st.port_override = before))
    }

    /// Reopen the current MIDI selection and repeat detection. Reading a port name here
    /// could undo a selection queued between the read and the reconnect.
    pub fn reconnect_port(&self) -> Result<(), String> {
        self.worker_takes_commands()?;
        self.command(Command::ReconnectPort)
    }

    /// Talk to the synth on Global channel `channel` (zero-based, 0 = MIDI channel 1) from now on:
    /// the mixer's CCs, program changes, SysEx and, with Multi-channel MIDI off, every panel edit
    /// and note. Everything holding notes is stopped first, on the channel it was sent on (a MIDI
    /// playback, a trajectory, auditions and held keys), as a MIDI mode change stops them. The
    /// status shows the new layout once the worker has switched. Err, with why, once the MIDI
    /// worker has stopped: nothing changed.
    pub fn set_global_channel(&self, channel: u8) -> Result<(), String> {
        self.worker_takes_commands()?;
        self.command(Command::SetGlobalChannel(channel & 0x0F))
    }

    /// Select `slot` on the synth (bank select and program change). The synth loads that program,
    /// so the edit buffer this process holds no longer describes it: the worker drops its copy and
    /// asks for the edit buffer, whose reply becomes the live patch as one undo step, and until it
    /// arrives a slot write and an armed audition are refused ([`Engine::program_change_pending`]).
    /// Err, with why, when the worker has stopped: nothing was sent and nothing here changed, and
    /// the caller must not say the program changed. One the person picked goes by
    /// [`Self::pick_program`].
    pub fn program_change(&self, slot: ProgramSlot) -> Result<(), String> {
        self.change_program(slot, Command::Program(slot))
    }

    /// [`Self::program_change`] for a program the person picked in the window. The sound it brings is
    /// theirs, as that of one picked on the synth is: once it is read the history keeps no mark of
    /// another to go back to, and an Undo of it brings the mark from before it back.
    pub fn pick_program(&self, slot: ProgramSlot) -> Result<(), String> {
        self.change_program(slot, Command::Pick(slot))
    }

    fn change_program(&self, slot: ProgramSlot, change: Command) -> Result<(), String> {
        // Before the command, so no reader between here and the worker builds on the old program:
        // a slot write is refused and the edit buffer as read is gone from this call on.
        let mut wait = self.program_wait();
        let before = wait.take();
        let read = self.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner()).take();
        // Of two changes the worker has not come to yet, the first took it.
        let replaced = read.clone().or_else(|| before.as_ref().filter(|w| w.epoch.is_none()).and_then(|w| w.replaced.clone()));
        *wait = Some(ProgramWait { slot, epoch: None, reply_due: false, left: false, replaced });
        self.invalidate_probe();
        drop(wait);
        if let Err(why) = self.command(change) {
            // A stopped worker touches neither field, so putting them back undoes this call alone.
            *self.program_wait() = before;
            *self.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner()) = read;
            return Err(why);
        }
        self.write(|s| {
            s.program_changed();
            s.live_patch.metadata.program_slot = Some(slot);
        });
        Ok(())
    }

    /// The slot of a program change, sent or received, whose edit buffer has not been read since:
    /// until it is, the live patch may still be the previous program's sound. `None` once the
    /// reply to an edit-buffer request sent after the change has arrived (`Worker::edit_buffer_reply`).
    pub fn program_change_pending(&self) -> Option<ProgramSlot> {
        self.program_wait().as_ref().map(|w| w.slot)
    }

    fn program_wait(&self) -> std::sync::MutexGuard<'_, Option<ProgramWait>> {
        self.program_wait.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn run_writes(&self) -> std::sync::MutexGuard<'_, RunWrites> {
        self.run_writes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The (channel, CC) fields of `live` the flush keeps back: written by a policy run, or put back
    /// by its stop, since a program change whose edit buffer is still due. Sent, they would land on
    /// the new program and a stop would have no way to tell what it stores there. An edit someone
    /// else made since the change goes out as ever.
    fn kept_for_reply(&self, live: &HardwarePatch) -> Vec<(u8, u8)> {
        if !self.program_wait().as_ref().is_some_and(|w| w.epoch.is_some() && w.reply_due) {
            return Vec::new();
        }
        self.run_writes().runs_in(live).map(|w| (w.target.channel(), w.cc)).collect()
    }

    /// Send a Device Inquiry. A stopped worker's refusal goes only to the log (`Engine::command`);
    /// a caller that reports the inquiry uses [`Engine::try_device_inquiry`]. Tests call this.
    pub fn device_inquiry(&self) {
        let _ = self.try_device_inquiry();
    }

    /// Send a Device Inquiry; Err, with why, once the MIDI worker has stopped: nothing was sent.
    pub fn try_device_inquiry(&self) -> Result<(), String> {
        self.command(Command::Raw(vec![sysex::DEVICE_INQUIRY.to_vec()]))
    }

    /// Ask the synth for its edit buffer; the reply replaces the live patch. A stopped worker's
    /// refusal goes only to the log (`Engine::command`); a caller that reports the request (the
    /// window's PULL, the spikes) uses [`Engine::try_request_current_dump`]. Tests call this.
    pub fn request_current_dump(&self) {
        let _ = self.try_request_current_dump();
    }

    /// Ask the synth for its edit buffer; Err, with why, once the MIDI worker has stopped:
    /// nothing was asked, and no reply will replace the live patch.
    pub fn try_request_current_dump(&self) -> Result<(), String> {
        self.command(Command::DumpRequest(None))
    }

    /// Ask for the edit buffer on `channel` (zero-based) in place of the Global channel, for a
    /// synth that no longer answers there. The reply is recorded as any edit buffer is. Err, with
    /// why, once the MIDI worker has stopped: nothing was asked.
    pub fn request_current_dump_on(&self, channel: u8) -> Result<(), String> {
        self.command(Command::DumpRequest(Some(channel & 0x0F)))
    }

    /// Write the live patch into the synth's edit buffer as one SysEx dump.
    /// The dump is the last edit buffer the synth sent with the live patch
    /// applied, so its names and unmapped bytes stay; with none received yet
    /// it starts from a blank image. Err, with why, once the MIDI worker has stopped: nothing
    /// was sent, and the synth's edit buffer is as it was.
    pub fn send_current_dump(&self) -> Result<(), String> {
        self.command(Command::CurrentDump(Box::new(self.edit_buffer_image_for_send())))
    }

    fn edit_buffer_image_for_send(&self) -> ProgramImage {
        let patch = self.live_patch();
        self.edit_buffer_image().map_or_else(|| ProgramImage::from_patch(&patch), |b| b.with_patch(&patch))
    }

    /// The image inside the last edit-buffer dump the synth sent, if one has arrived, with every
    /// attack hold (bit 7 of EM ATTACK's high byte) cleared. Every dump built on it carries no
    /// hold, since only an armed audition sets one, on its own panels: a hold read here was either
    /// cleared at the connect (`Worker::scrub_holds`), while the dump as read keeps it for good, or
    /// is one that keeps a panel silent, which a dump with the bit clear ends.
    fn edit_buffer_image(&self) -> Option<ProgramImage> {
        let (_, image) = self.last_edit_buffer_dump().and_then(|d| sysex::dump_image(&d.raw))?;
        Some((0..3).fold(image, |i, p| i.with_attack_hold(p, false)))
    }

    /// The TEMPERAMENT pot law this process plans through: the one copy every plan, refusal and
    /// report reads (`EngineConfig::pot_law`).
    pub fn pot_law(&self) -> ps3300_core::pot_law::InUse {
        self.pot_law
    }

    /// True once an edit buffer read from the synth can carry 41h dumps: a fine stream, or a tuned
    /// MIDI playback's pots at 10 bits (`TimedControl::pot_dump`).
    pub fn has_edit_buffer(&self) -> bool {
        self.edit_buffer_image().is_some()
    }

    /// Ask the synth for one stored program (SysEx 1Dh). The reply (4Dh) is
    /// kept per slot; read it with [`Engine::received_programs_since`]. A stopped worker's
    /// refusal goes only to the log (`Engine::command`); a caller that reports the request uses
    /// [`Engine::try_request_program_dump`], as the slot write (slot_write.rs) does.
    pub fn request_program_dump(&self, slot: ProgramSlot) {
        let _ = self.try_request_program_dump(slot);
    }

    /// [`Engine::request_program_dump`], refused with why once the MIDI worker has stopped.
    pub fn try_request_program_dump(&self, slot: ProgramSlot) -> Result<(), String> {
        self.command(Command::ProgramDumpRequest(slot))
    }

    /// The last program dump received for `slot`, if any.
    pub fn received_program(&self, slot: ProgramSlot) -> Option<ReceivedProgram> {
        self.program_dumps.lock().unwrap_or_else(|e| e.into_inner()).get(&slot.absolute()).cloned()
    }

    /// Every slot's last dump that arrived at or after `since`, oldest first.
    pub fn received_programs_since(&self, since: Instant) -> Vec<ReceivedProgram> {
        let mut v: Vec<ReceivedProgram> =
            self.program_dumps.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|r| r.received_at >= since).cloned().collect();
        v.sort_by_key(|r| r.received_at);
        v
    }

    pub fn slot_read(&self, route: u64, slot: ProgramSlot) -> Result<Receiver<SentAt>, String> {
        let (tx, rx) = mpsc::channel();
        self.command(Command::SlotRead(route, slot, tx))?;
        Ok(rx)
    }

    fn record_program_dump(&self, mut dump: ReceivedProgram) {
        dump.route = self.route_generation();
        self.program_dumps.lock().unwrap_or_else(|e| e.into_inner()).insert(dump.slot.absolute(), dump);
    }

    /// Store `patch` in the synth's internal memory at the receipt's slot.
    /// A receipt exists only once that slot's previous contents are saved
    /// (see [`crate::backup::WriteGate`]), and this uses it up: the next
    /// write to the slot needs a new backup. No other public method writes a
    /// stored program slot. The one that sends SysEx bytes as given,
    /// [`Engine::send_edit_buffer_dump`], passes only an edit-buffer dump.
    ///
    /// `patch` is the live patch as it was when the write was confirmed
    /// ([`crate::SlotWrite::start`] takes it then), not when the backup
    /// arrives up to 2 s later. What goes out is the backup's own image with
    /// it applied ([`ProgramImage::with_patch`]), never a blank one. Check
    /// the result with [`crate::SlotWrite`], which waits for the status and
    /// reads back.
    pub fn write_program(&self, receipt: BackupReceipt, patch: &HardwarePatch) -> ProgramWrite {
        let mut image = receipt.image().clone();
        let changed = image.apply(patch);
        self.write_prepared_program(receipt, image, changed, self.panic_count())
    }

    pub(crate) fn write_prepared_program(&self, receipt: BackupReceipt, image: ProgramImage, changed: Vec<(CcTarget, u8)>, panic: u64) -> ProgramWrite {
        let backup_image = receipt.image().clone();
        let msg = sysex::program_dump(self.status().layout.global_channel, receipt.slot(), &image);
        let dispatch = Arc::new(Dispatch {
            deadline: Instant::now() + crate::slot_write::SEND_TIMEOUT,
            state: Default::default(),
        });
        let (tx, sent) = mpsc::channel();
        if let Err(why) = self.command(Command::SlotCommit(receipt.route, panic, msg, dispatch.clone(), tx.clone())) {
            let _ = tx.send(Err(why));
        }
        ProgramWrite { dispatch, slot: receipt.slot(), backup: receipt.path().to_path_buf(), backup_image, image, changed, sent }
    }

    /// The first status reply (2xh) that arrived at or after `since`, with its arrival time.
    pub fn status_reply_since(&self, since: Instant) -> Option<(Instant, DumpStatus)> {
        self.statuses.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(at, _)| *at >= since).copied()
    }

    fn record_status(&self, at: Instant, status: DumpStatus) {
        let mut q = self.statuses.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= STATUS_HISTORY {
            q.pop_front();
        }
        q.push_back((at, status));
    }

    /// Claim the one slot write allowed at a time, or `None` while another
    /// runs. Two writes at once could each take the other's status reply.
    pub fn try_lock_slot_write(&self) -> Option<SlotWriteLock> {
        self.slot_write_busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).ok()?;
        Some(SlotWriteLock(self.slot_write_busy.clone()))
    }

    /// The last edit-buffer dump (41h) the synth sent, byte for byte.
    pub fn last_edit_buffer_dump(&self) -> Option<ReceivedEditBuffer> {
        self.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn record_edit_buffer_dump(&self, dump: ReceivedEditBuffer) {
        *self.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner()) = Some(dump);
    }

    /// Send an edit-buffer dump (41h) exactly as given, for tests of what the
    /// synth keeps. Anything that is not a whole PS-3300 41h message is
    /// refused here, a program dump (4Dh) above all, so this can only change
    /// the edit buffer. The receiver gets the moment the bytes left, or why
    /// they did not. The live patch is not changed.
    pub fn send_edit_buffer_dump(&self, msg: Vec<u8>) -> Result<Receiver<SentAt>, String> {
        sysex::edit_buffer_image(&msg)?;
        self.send_timed(vec![msg])
    }

    /// Send note-ons, note-offs and control changes as given, in order, on
    /// the next worker tick. The workstation does not track these notes: the
    /// caller releases them (a panic still does). The receiver gets the
    /// moment they left, or why they did not.
    pub fn send_channel_messages(&self, msgs: &[[u8; 3]]) -> Result<Receiver<SentAt>, String> {
        if let Some(m) = msgs.iter().find(|m| !matches!(m[0] & 0xF0, 0x80 | 0x90 | 0xB0) || m[1] > 0x7F || m[2] > 0x7F) {
            return Err(format!("{m:02X?} is not a note-on, note-off or control change"));
        }
        if self.pot_law.table()
            && let Some(m) = msgs.iter().find(|m| m[0] & 0xF0 == 0xB0 && is_pot_cc(m[0] & 0x0F, m[1]))
        {
            return Err(format!(
                "{m:02X?} sets a TEMPERAMENT pot by CC, and the pot law in use is a measured table, read at the 10-bit values \
                 41h dumps set: pots go by dump only (Engine::write_pots). Nothing was sent."
            ));
        }
        self.send_timed(msgs.iter().map(|m| m.to_vec()).collect())
    }

    /// Send channel messages for the archaeology probe, as given and in order, on the next tick:
    /// note-off and note-on, poly aftertouch, control change, channel aftertouch and pitch bend.
    /// Each must pass [`probe_message_refusal`]: a program change (C0h) is refused because it
    /// replaces the edit buffer under test, and every system message (F0h up) because SysEx has
    /// its own guarded path. Like [`Engine::send_channel_messages`] the notes are not tracked (a
    /// panic still releases them) and a TEMPERAMENT pot CC is refused under a measured table.
    pub fn send_probe_messages(&self, msgs: &[Vec<u8>]) -> Result<Receiver<SentAt>, String> {
        if let Some(why) = msgs.iter().find_map(|m| probe_message_refusal(m)) {
            return Err(why);
        }
        if self.pot_law.table()
            && let Some(m) = msgs.iter().find(|m| m[0] & 0xF0 == 0xB0 && is_pot_cc(m[0] & 0x0F, m[1]))
        {
            return Err(format!("{m:02X?} sets a TEMPERAMENT pot by CC under a measured pot law table; pots go by dump only. Nothing was sent."));
        }
        self.send_timed(msgs.to_vec())
    }

    fn send_timed(&self, msgs: Vec<Vec<u8>>) -> Result<Receiver<SentAt>, String> {
        let (sent, rx) = mpsc::channel();
        self.command(Command::Timed { msgs, sent })?;
        Ok(rx)
    }

    /// Stop the worker: on its way out it releases everything it holds on the synth (see the
    /// module doc). Waits up to [`WORKER_STOP_WAIT`] for it to end, so a process that exits or a
    /// GUI that takes the port next comes after the release. True when the worker has ended. A
    /// call while another stop waits waits for the same end; one after the worker ended returns
    /// at once. The call that stops a running worker logs once it has ended, after the worker's
    /// own line, so the log shows the release came first.
    pub fn shutdown(&self) -> bool {
        self.invalidate_pulse();
        let running = self.life.end().is_none();
        let _ = self.tx.send(Command::Shutdown);
        let asked = Instant::now();
        let ended = self.join_worker(WORKER_STOP_WAIT);
        if running && ended {
            tracing::info!("engine shut down: its MIDI worker ended {} ms after the stop", asked.elapsed().as_millis());
        }
        ended
    }

    /// The last value the worker's flush sent for `cc` of `target`, and the moment it left (after
    /// the bytes were handed to the port or the test stand-in). `None` before the first.
    pub fn cc_last_sent(&self, target: CcTarget, cc: u8) -> Option<(u8, Instant)> {
        self.cc_sent.lock().unwrap_or_else(|e| e.into_inner())[usize::from(target.channel() & 0x0F)][usize::from(cc & 0x7F)]
    }

    /// Whether every CC the live patch asked for at `asked` has left, by the worker's own count: a flush
    /// that read the patch after `asked` left none waiting. [`Engine::cc_last_sent`] tells of one CC what
    /// was sent, and nothing of one that waits for the first time.
    pub fn all_sent_since(&self, asked: Instant) -> bool {
        self.all_sent.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|read| read >= asked)
    }

    /// The running policy's record, tick by tick, for the live Stage figures: open it with
    /// [`RunTicks::watch`] while a figure shows, and read it each frame ([`crate::run_ticks`]).
    pub fn run_ticks(&self) -> Arc<RunTicks> {
        self.run_ticks.clone()
    }

    /// Run `f` with the worker's copy of the edit buffer under its lock, as while it publishes.
    #[cfg(test)]
    pub(crate) fn with_image_locked<T>(&self, f: impl FnOnce() -> T) -> T {
        let _held = self.image_on_synth.lock().unwrap_or_else(|e| e.into_inner());
        f()
    }

    /// The knobs a run's record reads, as the synth holds them: from the worker's copy of the edit
    /// buffer, or with no such copy the last CC sent to the synth or by it ([`CcsHeld`]). A control
    /// with neither has the value in `live`, unless a copy was lost: then the synth may hold anything
    /// there, and the answer is [`OnSynth::Unknown`]. It waits for nothing.
    pub(crate) fn held_on_synth(&self, live: &HardwarePatch) -> OnSynth {
        let Ok(image) = self.image_on_synth.try_lock() else { return OnSynth::Busy };
        if let Some(image) = image.as_ref() {
            let fine = std::array::from_fn(|p| {
                let x = image.ten_bit(CcTarget::Panel(p as u8), ps3300_core::cc::panel::SG_FINE)?;
                Some(ps3300_core::codec::ten_bit_to_bipolar(x, 100.0))
            });
            return OnSynth::Holds(Held::read(|t, cc| image.cc(t, cc).unwrap_or_else(|| live.get(t, cc)), fine));
        }
        let Ok(ccs) = self.ccs_on_synth.try_lock() else { return OnSynth::Busy };
        let known = std::cell::Cell::new(true);
        let read = |t, cc| {
            ccs.get(t, cc).unwrap_or_else(|| {
                known.set(known.get() && !ccs.lost);
                live.get(t, cc)
            })
        };
        let held = Held::read(read, [None; 3]);
        if known.get() { OnSynth::Holds(held) } else { OnSynth::Unknown }
    }

    /// Compare a policy's return with the run that armed it. A new
    /// ticket, PANIC or playback retires the old generation.
    pub fn policy_generation(&self) -> u64 {
        self.restore_tickets.load(Ordering::SeqCst)
    }

    /// Whether the worker holds a policy's 10-bit return, and how many
    /// such returns it skipped. Port acceptance is not physical readback.
    pub fn policy_return(&self) -> (bool, u64) {
        self.fine_progress.read()
    }

    /// The policy running now, if any.
    pub fn policy_status(&self) -> Option<PolicyStatus> {
        self.policy.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set or clear the running policy (the runner calls this) and wake the window.
    pub fn set_policy_status(&self, status: Option<PolicyStatus>) {
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = status;
        if let Some(cb) = self.repaint.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cb();
        }
    }

    /// Update the two live readings together between full reports. With none running it does nothing.
    pub fn follow_voice(&self, over_db: Option<f32>, spread: Option<ps3300_core::policy::LiveSpread>) {
        if let Some(p) = self.policy.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.voice_over_gate_db = over_db;
            p.voice_spread = spread;
        }
    }

    /// Update where a run's sentence stands between full reports. With no run it does nothing.
    pub fn follow_phrase(&self, phrase: ps3300_core::phrase::LivePhrase) {
        if let Some(p) = self.policy.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            p.phrase = Some(phrase);
        }
    }

    fn restore_slot(&self) -> std::sync::MutexGuard<'_, RestoreSlot> {
        self.run_restore.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Arm a policy run's restore on the live patch as it is now, replacing any left armed. From
    /// here until [`Engine::finish_restore`], the run writes through [`Engine::write_restorable`]
    /// and [`Engine::for_run`], and the first stop to arrive puts the fields back: the runner's
    /// own, or a PANIC, a trajectory or a MIDI playback starting, which the engine handles itself
    /// so the person's PANIC or the new playback finds the patch as it was before the run.
    ///
    /// The channel volumes are not in that restore: from here the state keeps where they are set
    /// beside the levels the run holds, and the stop gives the settings back
    /// ([`ps3300_core::run_mixer`]).
    ///
    /// Returns the run's ticket. If playback won admission, the ticket is already stopped
    /// and cannot write. Otherwise a restore another run left armed is put back first, so
    /// its fields and notes are not stranded.
    pub fn arm_restore(&self) -> RestoreTicket {
        self.arm_restore_locked(&mut self.restore_slot())
    }

    /// Admit a new policy job without superseding an earlier setup or
    /// stop. The old job can leave the job table before the worker's last
    /// flush. Serialize the check with finish_restore and ticket changes.
    pub fn try_arm_policy_restore(&self) -> Result<RestoreTicket, String> {
        let mut slot = self.restore_slot();
        crate::operation::Operation::check(self)?;
        match &*slot {
            RestoreSlot::Armed(..) => return Err(match self.policy_status() {
                Some(p) => format!("policy {} is running. Wait for it to end", p.name),
                None => "another policy is starting. Wait for it to end".into(),
            }),
            RestoreSlot::Applied(_, _, why, _) => return Err(format!("the previous policy is still ending after {why}")),
            RestoreSlot::Idle => {}
        }
        if self.policy_return().0 {
            return Err(POLICY_RETURN_PENDING.into());
        }
        Ok(self.arm_restore_locked(&mut slot))
    }

    fn arm_restore_locked(&self, slot: &mut RestoreSlot) -> RestoreTicket {
        let ticket = RestoreTicket(self.restore_tickets.fetch_add(1, Ordering::SeqCst) + 1);
        // Playback can start after policy preflight. Check under the same slot as
        // Sound Lab admission, before changing the mixer or allowing a setup edit.
        let playing = {
            let st = self.status.read().unwrap_or_else(|e| e.into_inner());
            st.trajectory.as_ref().map(|t| (RESTORED_ON_TRAJECTORY, format!("trajectory {}", t.name)))
                .or_else(|| st.midi_playback.as_ref().map(|m| (RESTORED_ON_PLAYBACK, format!("MIDI file {}", m.name))))
        };
        if let Some((why, by)) = playing {
            tracing::warn!("policy setup refused because {by} is playing");
            // The playback may finish before the runner checks its ticket. Remember
            // the stop without displacing another run's uncollected restore.
            if matches!(*slot, RestoreSlot::Idle) {
                *slot = RestoreSlot::Applied(ticket, RestoreOutcome::default(), why, Some(by));
            }
            return ticket;
        }
        if let RestoreSlot::Armed(_, old) = &mut *slot {
            self.put_back(old, None, None);
        }
        // A job that has just ended may have left controls taken, which the worker opens again at its
        // next tick (`kept_from_jobs`). This run is not that job, and no knob was turned under it.
        let nobody_at_work = self.agent_at_work() == Some(false);
        let restore = self.write(|s| {
            // Invalidate even if the run finishes before the worker sees the pair.
            self.invalidate_pulse();
            if nobody_at_work {
                s.hands.job_over();
            }
            s.begin_run();
            RunRestore::new(s.live_patch.clone(), s.sounds_loaded)
        });
        *slot = RestoreSlot::Armed(ticket, Box::new(restore));
        self.policy_timing_active.store(true, Ordering::Release);
        ticket
    }

    /// Write a policy tick's CCs without an undo entry, and note each field at the value it holds
    /// after the speaker saver; then send its note events on the panels' channels and note them
    /// held or released. A channel volume is what the run asks for, and leaves at or under where
    /// the person set it; a panel they switched off stays off
    /// ([`SynthEngineState::set_run_ccs`]). `None`, with nothing written or sent,
    /// once the restore has been applied or is no longer this run's: the run has stopped and its
    /// fields are back.
    pub fn write_restorable(&self, ticket: RestoreTicket, ccs: &[(CcTarget, u8, u8)], notes: &[NoteEvent]) -> Option<Vec<String>> {
        self.write_restorable_observed(ticket, ccs, notes, None)
    }

    /// Same admission and command as `write_restorable`. Reserve one receipt
    /// per logical note, even for a refused batch. A successful write does
    /// not establish that the worker dispatched or the port took any note.
    pub fn write_restorable_observed(
        &self,
        ticket: RestoreTicket,
        ccs: &[(CcTarget, u8, u8)],
        notes: &[NoteEvent],
        trace: Option<&mut note_trace::PolicyNoteTrace>,
    ) -> Option<Vec<String>> {
        let batch = trace.and_then(|t| t.reserve(notes.len()));
        let mut slot = self.restore_slot();
        let RestoreSlot::Armed(t, restore) = &mut *slot else { return None };
        if *t != ticket || crate::operation::Operation::check(self).is_err() {
            return None;
        }
        let (warnings, off) = self.write_run(ticket, restore, ccs, &[]).0;
        for p in off {
            tracing::warn!("a policy left {} off: the person switched that channel off on the mixer", ps3300_core::cc::PANEL_NAMES[p]);
        }
        if !notes.is_empty() {
            // The worker maps logical notes and drains physical owners before remapping.
            let msgs = restore.note_notes(notes, std::convert::identity);
            // Only pair decisions and receipts while the logical messages
            // correspond one to one. A future remap could add a release.
            let batch = batch.filter(|_| msgs.len() == notes.len());
            if let Err(e) = self.command(Command::PolicyNotes(msgs, batch)) {
                tracing::warn!("a policy's notes were not sent: {e}");
            }
        }
        Some(warnings)
    }

    /// The engine for an edit the run of `ticket` makes, its pots at 10 bits included.
    pub fn for_run(&self, ticket: RestoreTicket) -> RunEdits<'_> {
        RunEdits { engine: self, ticket }
    }

    /// One write of the run of `ticket`, whose `restore` the caller holds with its slot. What was
    /// there before it, the write, and what is noted of it (in the restore, and in `run_writes` for
    /// the flush, a program change's reply and a connect) are one step under the state's lock, so a
    /// stop, a program change or an edit comes before all of it or after all of it.
    ///
    /// It writes by the run's one door ([`SynthEngineState::set_run_ccs`]): `pots`, those it asks for
    /// at 10 bits, by their readings, then `ccs` over them. Returns what that says, and who hears
    /// when the pots leave, or why they cannot go by dump, in which case the readings go as any
    /// other CC of the run's does.
    fn write_run(
        &self,
        ticket: RestoreTicket,
        restore: &mut RunRestore,
        ccs: &[(CcTarget, u8, u8)],
        pots: &[(usize, [u16; 12])],
    ) -> RunWrote {
        let readings = pots.iter().flat_map(|&(p, x)| {
            (0..12).map(move |k| (CcTarget::Panel(p.min(2) as u8), ps3300_core::cc::panel::TEMPERAMENT[k], sysex::tenbit_to_cc(x[k])))
        });
        let ccs: Vec<(CcTarget, u8, u8)> = readings.chain(ccs.iter().copied()).collect();
        let out = {
            let mut s = self.state_write();
            restore.follow(&s.live_patch, s.sounds_loaded);
            self.run_writes().follow_load(s.sounds_loaded);
            let under = self.under_run(&s.live_patch);
            // What the person keeps or took from the run is not a write of its.
            let named: Vec<(CcTarget, u8)> = ccs.iter().map(|c| (c.0, c.1)).filter(|&(t, cc)| !s.hands.keeps(t, cc)).collect();
            let wrote = s.set_run_ccs(&ccs);
            let can = if pots.is_empty() { Err("no pots to set".into()) } else { self.pots_can_go_by_dump() };
            let sent = can.map(|()| self.pot_writes().ask_and_wait(pots, &s.live_patch, Some(ticket)));
            self.note_run(ticket, restore, &named, &under, &s);
            (wrote, sent)
        };
        self.touch();
        out
    }

    /// The run of `ticket` carries a knob turned on the synth on one of `controls` from here on
    /// ([`SynthEngineState::ride`]). Each new one counts as the run's from now, at the value it has: its
    /// patch may have had nothing to change there.
    pub fn ride(&self, ticket: RestoreTicket, controls: Vec<(CcTarget, u8)>) {
        let mut slot = self.restore_slot();
        let RestoreSlot::Armed(t, restore) = &mut *slot else { return };
        if *t != ticket {
            return;
        }
        let mut s = self.state_write();
        restore.follow(&s.live_patch, s.sounds_loaded);
        self.run_writes().follow_load(s.sounds_loaded);
        let new: Vec<(CcTarget, u8)> = {
            let runs = self.run_writes();
            let the_runs = |f: &(CcTarget, u8)| runs.runs_in(&s.live_patch).any(|w| (w.target, w.cc) == *f && w.by == Some(ticket));
            controls.iter().copied().filter(|f| !the_runs(f)).collect()
        };
        let under = self.under_run(&s.live_patch);
        self.note_run(ticket, restore, &new, &under, &s);
        s.ride(controls);
    }

    /// What a run is about to write over, `live` under the state's lock.
    fn under_run(&self, live: &HardwarePatch) -> UnderRun {
        UnderRun { patch: live.clone(), pots: self.pots_to_come(live), last: self.pot_writes().last }
    }

    /// Note a write of the run of `ticket` over `under`, `st` as it left it. Under a table a panel
    /// with a pot in the write goes back at 10 bits, one set by its reading too: the reading's own
    /// 10-bit value is the middle of its step, and not the one the sound had there.
    fn note_run(&self, ticket: RestoreTicket, restore: &mut RunRestore, named: &[(CcTarget, u8)], under: &UnderRun, st: &SynthEngineState) {
        let live = &st.live_patch;
        let fields: Vec<(CcTarget, u8)> = named.iter().copied().chain(live.diff(&under.patch).map(|(t, cc, _)| (t, cc))).collect();
        // Read before the write is noted, which takes the run's hold on a pot for the sound's.
        let pots_under: [Option<[u16; 12]>; 3] = std::array::from_fn(|p| {
            let before = under.pots[p].filter(|_| self.pot_law.table() && fields.iter().any(|&f| pot_of(f).is_some_and(|q| q.0 == p)))?;
            if let Some(last) = under.last[p] {
                restore.follow_pots(p as u8, last);
            }
            Some(restore.pots_under(p as u8, before))
        });
        restore.note_write(&under.patch, live, named);
        self.run_writes().note(Some(ticket), named, &under.patch, st);
        if !self.pot_law.table() {
            return;
        }
        let left = self.pots_to_come(live);
        for p in 0..3 {
            if let (Some(before), Some(left)) = (pots_under[p], left[p]) {
                restore.note_pots(p as u8, before, left);
                self.pot_writes().last[p] = Some(left);
            }
        }
    }

    /// Put an armed restore's fields back now, under the slot's lock, so a policy tick cannot
    /// land after it. `why` names the stop for the runner's report, and `by` what started, for a
    /// trajectory or a MIDI file.
    fn apply_restore(&self, why: &'static str, by: Option<String>) -> u64 {
        let mut slot = self.restore_slot();
        // A normal stop may already have queued a FINE return. Retire it
        // before the CCs go back, even before PANIC or playback shows in status.
        let generation = self.restore_tickets.fetch_add(1, Ordering::SeqCst) + 1;
        if let RestoreSlot::Armed(ticket, restore) = &mut *slot {
            let ticket = *ticket;
            let outcome = self.put_back(restore, None, None);
            *slot = RestoreSlot::Applied(ticket, outcome, why, by);
            self.policy_timing_active.store(false, Ordering::Release);
        }
        generation
    }

    /// Resolution and file preparation can take time. Allow PANIC and policy
    /// setup throughout, then refuse a stale start before it touches another
    /// performance. Checking only for an armed slot misses a run that ended
    /// while preparing, possibly with a FINE return still queued.
    fn restored_slot(&self, generation: u64) -> Result<std::sync::MutexGuard<'_, RestoreSlot>, String> {
        let slot = self.restore_slot();
        if self.restore_tickets.load(Ordering::SeqCst) != generation {
            return Err("The performance changed during preparation. Review playback again.".into());
        }
        crate::operation::Operation::check(self)?;
        Ok(slot)
    }

    /// What started and put this run's fields back, by name ("trajectory Cluster to Chord", "MIDI
    /// file song"): `None` while the restore is armed, after a PANIC applied it, and for a ticket
    /// that is not this restore's. A run reads why it must stop here, not in the status: the
    /// status names a playback only after the fields are back (a tick of the run can fall
    /// between the two), and no longer names one that has ended, which a file with no notes does
    /// within a tick of the worker. A trajectory the engine refuses is never named: its refusals
    /// are decided before the fields go back ([`Engine::play_trajectory_at`]). One whose command
    /// a worker that ended during the call refused is named, since the fields were back by then.
    pub fn restored_by(&self, ticket: RestoreTicket) -> Option<String> {
        match &*self.restore_slot() {
            RestoreSlot::Applied(t, _, _, by) if *t == ticket => by.clone(),
            _ => None,
        }
    }

    /// Release the run's notes, then put its fields back, and the pots it set at 10 bits by 41h
    /// dump in the same write, as [`Engine::write_pots`] asks for them; where no dump can go, at
    /// their 7-bit readings, with the run's own still waiting for one taken back. Which pots go
    /// back is read under the state's lock from what is asked for by then
    /// ([`Engine::plan_pots_back`]): pots of the run's that have not left are taken back, their
    /// waiter is told, and pots someone else set since the run did are kept.
    ///
    /// The pots' readings go into the live patch here, not when their dump leaves: a trajectory
    /// started by the same stop resolves on that patch at once, and a sound loaded before the dump
    /// shows as an edit of them only against what the live patch read as they were asked for
    /// ([`AskedPot::read`]).
    ///
    /// While a program change waits for its edit buffer the fields are the previous program's. They
    /// go back in the live patch and are not sent ([`RunWrites`]); the reply replaces them.
    fn put_back(&self, restore: &mut RunRestore, trace: Option<&mut note_trace::PolicyNoteTrace>, by: Option<RestoreTicket>) -> RestoreOutcome {
        let offs = restore.notes_off();
        // notes_off and RestoreOutcome::notes_released walk the same held
        // list. Observe this very command, including shared destinations.
        let batch = trace.and_then(|t| t.reserve(offs.len()));
        if !offs.is_empty()
            && let Err(e) = self.command(Command::PolicyNotes(offs, batch))
        {
            tracing::warn!("a policy's note-offs were not sent: {e}");
        }
        self.write(|s| {
            let was = s.live_patch.clone();
            let (pots, pots_put_back, pots_kept) = self.pots_as_own(restore, s);
            // Every other control goes back here: the player's own sound is the live patch again.
            let over = s.end_run().unwrap_or_default();
            let mut outcome = put_back_of(&over, std::array::from_fn(|p| restore.pots_left(p as u8).is_some()));
            outcome.notes_released = restore.notes_held();
            (outcome.pots_put_back, outcome.pots_kept) = (pots_put_back, pots_kept);
            {
                let program_pending = self.program_change_pending().is_some();
                let mut runs = self.run_writes();
                runs.follow_load(s.sounds_loaded);
                // No run goes on with what it wrote.
                runs.0.iter_mut().for_each(|r| r.by = None);
                let pot_fields = pots.iter().flat_map(|&(p, _)| ps3300_core::cc::panel::TEMPERAMENT.map(|cc| (CcTarget::Panel(p as u8), cc)));
                let named: Vec<(CcTarget, u8)> = over.back.iter().map(|b| (b.0, b.1)).chain(pot_fields).collect();
                runs.note(None, &named, &was, s);
                // While waiting for a program, edits since the change belong to the new sound.
                // Otherwise a knob turned before this run is part of its baseline. Keep the
                // worker's 10-bit return unless someone set that volume during the run.
                let taken = |cc| {
                    if program_pending { over.since_program.contains(&cc) } else { over.kept.iter().any(|k| (k.0, k.1) == (CcTarget::Mixer, cc)) }
                };
                runs.0.retain(|w| !is_volume(w.target, w.cc) || !taken(w.cc));
                // What somebody set in the run is theirs, also at the value the run had there.
                let theirs = |w: &RunWrite| over.kept.iter().any(|k| (k.0, k.1) == (w.target, w.cc));
                runs.0.iter_mut().filter(|w| theirs(w)).for_each(|w| w.value = None);
            }
            if pots.is_empty() {
                return outcome;
            }
            // Read under the state's lock, as in `write_pots`. A program change asked for and not
            // come to yet took the edit buffer: it drops these pots, or finds no synth linked and
            // gives the edit buffer back, and then they count.
            let by_dump = if self.program_wait().as_ref().is_some_and(|w| w.epoch.is_none() && w.replaced.is_some()) && self.pot_law.table() {
                self.pot_writes().closed.as_ref().map_or(Ok(()), |why| Err(why.clone()))
            } else {
                self.pots_can_go_by_dump()
            };
            let mut waiting = self.pot_writes();
            // Pots that waited when the run asked over them are the ones to go back to: who asked
            // for them waits on.
            let again: &[(usize, [u16; 12])] = if by_dump.is_ok() { &pots } else { &[] };
            waiting.drop_waiting(pots.iter().map(|p| p.0), again, "the policy run that set them was stopped first");
            match by_dump {
                Ok(()) => waiting.ask(&pots, &s.live_patch, by),
                Err(e) => tracing::warn!("a policy's pots go back at their 7-bit readings: {e}"),
            }
            outcome
        })
    }

    /// End a policy run's restore: put the fields back and release the notes if no stop has yet,
    /// and say what was done and, when the engine did it, on which stop. `None` when nothing was
    /// armed for this ticket; a restore of another run is left alone.
    pub fn finish_restore(&self, ticket: RestoreTicket) -> Option<(RestoreOutcome, Option<&'static str>)> {
        self.finish_restore_observed(ticket, None)
    }

    /// As finish_restore, with optional receipts in notes_released order.
    /// Use a fresh trace. A restore already applied by PANIC or playback
    /// has no receipts here. This never retries a release or waits on MIDI.
    pub fn finish_restore_observed(
        &self,
        ticket: RestoreTicket,
        trace: Option<&mut note_trace::PolicyNoteTrace>,
    ) -> Option<(RestoreOutcome, Option<&'static str>)> {
        let mut slot = self.restore_slot();
        match &*slot {
            RestoreSlot::Armed(t, _) | RestoreSlot::Applied(t, _, _, _) if *t == ticket => {}
            _ => return None,
        }
        let outcome = match std::mem::take(&mut *slot) {
            RestoreSlot::Idle => None,
            RestoreSlot::Armed(_, mut restore) => Some((self.put_back(&mut restore, trace, Some(ticket)), None)),
            RestoreSlot::Applied(_, outcome, why, _) => Some((outcome, Some(why))),
        };
        self.policy_timing_active.store(false, Ordering::Release);
        outcome
    }

    /// The player's own sound ([`SynthEngineState::own_patch`]): what stands once the policy running now
    /// stops, with each volume as they set it, also where the speaker saver plays less of it
    /// ([`SynthEngineState::stopped_patch`]). Changes nothing.
    pub fn patch_under_run(&self) -> HardwarePatch {
        self.read(|s| s.own_patch())
    }

    /// The 12 TEMPERAMENT pots at 10 bits of each panel (0 is LEFT) whose pots the policy running now
    /// has moved, as they would go back if it stopped here. None with no run. Changes nothing.
    pub fn pots_under_run(&self) -> Vec<(usize, [u16; 12])> {
        let slot = self.restore_slot();
        let RestoreSlot::Armed(_, restore) = &*slot else { return Vec::new() };
        let mut restore = restore.clone();
        self.read(|s| self.pots_as_own(&mut restore, s).0)
    }

    /// The pots `restore` puts back at 10 bits ([`Engine::plan_pots_back`]), each as the player has it
    /// in `st`: where the low bits noted are of another reading, the reading counts.
    fn pots_as_own(&self, restore: &mut RunRestore, st: &SynthEngineState) -> ps3300_core::policy::PotRestore {
        restore.follow_load(&st.live_patch, st.sounds_loaded);
        let (mut pots, put_back, kept) = self.plan_pots_back(restore, &st.live_patch);
        for (p, panel) in &mut pots {
            for (x, cc) in panel.iter_mut().zip(ps3300_core::cc::panel::TEMPERAMENT) {
                let own = st.setting(CcTarget::Panel(*p as u8), cc);
                if sysex::tenbit_to_cc(*x) != own {
                    *x = sysex::cc_to_10bit(own);
                }
            }
        }
        (pots, put_back, kept)
    }

    /// The player's own sound, and in a run the limiter with it. A stop between this snapshot
    /// and WRITE must not skip the check for a patch taken under a run.
    pub(crate) fn patch_and_run_saver(&self) -> (HardwarePatch, Option<ps3300_core::SafetyLimiter>) {
        self.read(|s| (s.own_patch(), s.run_going().then_some(s.limiter)))
    }

    /// The beat servo running now, if any.
    pub fn servo_status(&self) -> Option<ServoStatus> {
        self.servo.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Set or clear the running beat servo (the drone job calls this) and wake the window.
    pub fn set_servo_status(&self, status: Option<ServoStatus>) {
        *self.servo.lock().unwrap_or_else(|e| e.into_inner()) = status;
        if let Some(cb) = self.repaint.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cb();
        }
    }

    /// Set or clear the replay take in `EngineStatus::replay` (replay_session calls this) and
    /// wake the window.
    pub fn set_replay_status(&self, status: Option<ReplayStatus>) {
        self.update_status(|s| s.replay = status);
        if let Some(cb) = self.repaint.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            cb();
        }
    }
}

impl Drop for Engine {
    /// The last handle is gone: the worker finds the engine gone at its next wake and releases
    /// everything on its way out. Wait for that as a shutdown does, so a process that exits right
    /// after the drop does not cut the release short. On the worker's own thread, where the last
    /// handle drops when the worker held it for a tick, it does not wait.
    fn drop(&mut self) {
        self.join_worker(WORKER_STOP_WAIT);
    }
}

/// Owns the worker on its thread. Every way the worker ends drops it (see the module doc), and
/// the drop releases what the worker holds on the synth, closes the port, and records why.
struct WorkerExit {
    worker: Worker,
    life: Arc<WorkerLife>,
    /// How the run ended, set once it returns or unwinds; `None` if the drop comes first.
    why: Option<(WorkerState, String)>,
}

impl WorkerExit {
    /// The worker thread's body: tick until a shutdown, the engine dropped or a panic, then drop
    /// the guard.
    fn run(worker: Worker, life: Arc<WorkerLife>) {
        let _ = life.thread.set(std::thread::current().id());
        let mut guard = WorkerExit { worker, life: life.clone(), why: None };
        let ran = std::panic::catch_unwind(AssertUnwindSafe(|| guard.worker.run(&life)));
        guard.why = Some(match ran {
            Ok(ended) => ended,
            Err(payload) => (WorkerState::Panicked, format!("a panic in a tick: {}", panic_text(payload.as_ref()))),
        });
    }
}

impl Drop for WorkerExit {
    fn drop(&mut self) {
        let (state, why) = self.why.take().unwrap_or_else(|| (WorkerState::Panicked, "it unwound before its run recorded why".into()));
        let engine = self.worker.engine.upgrade();
        // Close route-bound approvals before the possibly slow final release.
        // The worker still owns its port and sends the same cleanup messages.
        if let Some(engine) = engine.as_deref() {
            engine.retire_route();
        }
        let released = std::panic::catch_unwind(AssertUnwindSafe(|| self.worker.release_on_exit()));
        if let Some(engine) = engine.as_deref()
            && let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| self.worker.end_swoop_on_exit(engine)))
        {
            tracing::warn!("MIDI worker exit: putting a note swoop's COARSE back at rest panicked ({})", panic_text(payload.as_ref()));
        }
        self.worker.conn = None;
        let did = match &released {
            Ok(outcome) => format!("released everything it held; {}", outcome_says(outcome)),
            Err(payload) => format!("its release on the way out panicked too ({}), so notes may still sound", panic_text(payload.as_ref())),
        };
        if let Some(engine) = engine {
            let mut forgotten = Vec::new();
            engine.update_status(|s| {
                s.connection = ConnectionStatus::Disconnected;
                forgotten = s.forget_port();
                s.trajectory = None;
                s.midi_playback = None;
                s.playback_notes.clear();
                s.held_notes.clear();
                s.held_keys.clear();
                s.audition = None;
            });
            keys_forgotten(&engine, &forgotten, "the MIDI worker stopped");
            engine.touch();
        }
        let reason = format!("{why}; on the way out it {did}");
        match state {
            WorkerState::Panicked => tracing::error!("MIDI worker ended: {reason}"),
            _ if released.is_err() => tracing::error!("MIDI worker ended: {reason}"),
            _ => tracing::info!("MIDI worker ended: {reason}"),
        }
        let gone = "the MIDI worker has stopped";
        for ack in std::mem::take(&mut self.worker.pot_acks) {
            let _ = ack.send(Err(format!("the pots were not sent: {gone}")));
        }
        if let Some(engine) = self.worker.engine.upgrade() {
            engine.end_pot_writes(gone);
        }
        self.life.ended(state, reason);
    }
}

/// An armed audition under way: the panels still held, the strike still to come, and when
/// each held panel's clearing dump goes out.
struct Armed {
    held: [bool; 3],
    strike: Option<(Instant, Vec<u8>, u8, Duration)>,
    /// Each held panel's clear, as its offset from the strike, and the panel.
    clears: Vec<(Duration, u8)>,
    /// When the strike's notes left, once they have: the clears are due that much after it, so
    /// a strike that leaves late takes its entries with it (`Worker::armed_tick`).
    struck: Option<Instant>,
}

impl Armed {
    /// When each clear still to go is due; none before the strike has left.
    fn clears_due(&self) -> impl Iterator<Item = (Instant, u8)> + '_ {
        self.struck.into_iter().flat_map(|at| self.clears.iter().map(move |&(after, p)| (at + after, p)))
    }
}

/// The least time from one edit-buffer request (11h) to the next for the synth to answer both, in
/// order. Measured on the unit 2026-12-13 (CoreMIDI direct, no app): two requests 2 ms or more
/// apart got two replies in order, the first after 2.5 ms; two sent in the same instant got one.
const REQUEST_SPACING: Duration = Duration::from_millis(2);
/// The least time between a program change and an 11h on either side of it. Measured on the unit
/// 2026-12-13: a request, a program change and a request 10 ms or more apart got two replies in
/// order, the old program then the new; sent in the same instant they got one reply, carrying the
/// new program, which the epoch then refused as the old one's ([`Worker::edit_buffer_reply`]).
const PROGRAM_CHANGE_SPACING: Duration = Duration::from_millis(10);

/// A message in the worker's outbox ([`Worker::outbox`]): its bytes, and the program epoch it was
/// sent in, which an 11h carries into [`Worker::dump_asks`] when it leaves. The epoch is the one
/// it was sent in, not the one it leaves in: a request sent before a program change of this
/// worker's leaves ahead of it, so its reply is the previous program's.
struct Waiting {
    bytes: Vec<u8>,
    epoch: u64,
    /// [`Ask::probe`] of an 11h.
    probe: Option<u64>,
    /// An ambiguous reply may be followed by the original PULL's own reply.
    /// Preserve edits since that PULL even if its replacement waits for spacing.
    retry_edits: Option<u64>,
}

/// The worker's clock for its tick loop ([`Worker::run`]) and for spacing requests and program
/// changes ([`Worker::send_waiting`]): the real one, or a test's, which moves only when told.
trait Clock: Send {
    fn now(&self) -> Instant;
    /// Return at `t` or later.
    fn sleep_until(&self, t: Instant);
    fn last_timer(&self) -> Option<TimerTrace> { None }
    fn single_timer_call(&self) -> Option<(Instant, Instant)> { None }
}

#[cfg(target_os = "macos")]
mod mac_timer;

struct RealClock {
    #[cfg(target_os = "macos")]
    timer: Option<mac_timer::Timer>,
}

/// A policy's wait uses the live worker's timer implementation, including
/// the portable fallback. It does not take the worker's locks or send MIDI.
pub struct PolicyTimer(RealClock);

impl PolicyTimer {
    pub fn wait_for_read(&self, due: Instant) -> Option<TimerTrace> {
        self.0.sleep_until(due);
        self.0.last_timer()
    }
}

impl RealClock {
    fn new(_live: bool) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            timer: if _live { mac_timer::Timer::new() } else { None },
        }
    }
}

impl Clock for RealClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    #[cfg(target_os = "macos")]
    fn last_timer(&self) -> Option<TimerTrace> {
        self.timer.as_ref().map(|timer| timer.trace.get())
    }

    #[cfg(target_os = "macos")]
    fn single_timer_call(&self) -> Option<(Instant, Instant)> {
        self.timer.as_ref().and_then(|timer| timer.single_call.get())
    }

    fn sleep_until(&self, t: Instant) {
        #[cfg(target_os = "macos")]
        if let Some(timer) = &self.timer {
            timer.wait(t);
        }
        let wait = t.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
}

/// The grid tick a wake at `now` runs, when the grid's next place `grid` has come: the latest
/// place on the grid at or before `now`, and how many places it passed with no tick. On time,
/// that is `grid` itself and none.
fn grid_place(grid: Instant, now: Instant) -> (Instant, u32) {
    let behind = now.saturating_duration_since(grid);
    let skipped = u32::try_from(behind.as_nanos() / TICK.as_nanos()).unwrap_or(u32::MAX);
    (grid + TICK * skipped, skipped)
}

/// A program change on any channel.
fn is_program_change(m: &[u8]) -> bool {
    matches!(m, [status, _] if status & 0xF0 == 0xC0)
}

/// Opens the output port matching the name wanted (or a PS-3300), delivering what arrives on it
/// to the sender.
type PortOpener = Arc<dyn Fn(Option<&str>, Sender<RawIncoming>) -> Option<Opened> + Send + Sync>;

/// How the scan's thread lists the output ports and opens one: CoreMIDI's in the app, a test's
/// own in a test that asks for MIDI.
#[derive(Clone)]
pub(crate) struct PortAccess {
    list: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    open: PortOpener,
}

impl std::fmt::Debug for PortAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PortAccess")
    }
}

impl PortAccess {
    fn coremidi() -> Self {
        Self { list: Arc::new(ports::list_output_ports), open: Arc::new(|wanted, incoming| Connection::open(wanted, incoming).map(Opened::Port)) }
    }

    #[cfg(not(test))]
    fn for_config(_config: &EngineConfig) -> Self {
        Self::coremidi()
    }

    #[cfg(test)]
    fn for_config(config: &EngineConfig) -> Self {
        config.ports.clone().unwrap_or_else(Self::coremidi)
    }
}

/// A port the scan's thread opened.
pub(crate) enum Opened {
    Port(Connection),
    /// Tests only: an open that succeeded with no port behind it.
    #[cfg(test)]
    Pretend,
}

/// A scan the worker asks its scan's thread for.
struct ScanAsk {
    /// Which scan, so a result the worker no longer waits for is known.
    id: u64,
    /// The port in use, if any: the thread opens one when there is none or the list lacks it.
    current: Option<String>,
    /// The port named in the config, else a PS-3300 ([`crate::ports::pick_port`]).
    wanted: Option<String>,
    /// Where the opened port delivers what arrives on it: the worker's incoming queue.
    incoming: Sender<RawIncoming>,
}

/// What a scan found, as the scan's thread hands it back.
struct ScanDone {
    id: u64,
    /// When the scan began, and when its list and open returned, on the scan's thread.
    began: Instant,
    finished: Instant,
    ports: Vec<String>,
    opened: Option<Opened>,
    /// A panic in the list or the open, caught on the thread, with its message.
    failed: Option<String>,
}

/// What stood as a connect began ([`Worker::connect_baseline`]).
#[derive(Debug, Clone)]
struct Baseline {
    /// The live patch, with each volume where it is set.
    patch: HardwarePatch,
    /// The player's own sound.
    own: HardwarePatch,
    /// The sounds loaded by then (`SynthEngineState::sounds_loaded`): one loaded since is an edit of
    /// every field, those that read the same among them.
    loaded: u64,
}

impl Baseline {
    fn of(st: &SynthEngineState) -> Self {
        Self { patch: st.shown_patch(), own: st.own_patch(), loaded: st.sounds_loaded }
    }
}

/// A scan asked for and not yet taken.
struct PendingScan {
    // A candidate owns its own callback queue even before the worker accepts it.
    input: (Sender<RawIncoming>, Receiver<RawIncoming>),
    id: u64,
    /// The live patch noted before the MIDI lock was taken for this scan, with no port open.
    baseline: Option<Baseline>,
    /// The tick's logical time at the ask.
    asked: Instant,
    /// Whether the log has said it has not returned for [`SCAN_STUCK`].
    warned: bool,
}

/// The port scan's own thread. CoreMIDI's list and open block: the open took 1.4 and
/// 2.8 s on 2 of 10 app starts on the unit ([`Worker::open_port`]), and the scan runs every
/// [`SCAN_INTERVAL`] while connected too. On the worker's thread each scan held up every send for
/// as long. The worker hands a scan over a channel ([`ScanAsk`]) at a grid tick and takes the
/// result from another ([`ScanDone`]) at a later one; no lock is shared. One thread serves every
/// scan of a worker. CoreMIDI calls a client's notifications on the run loop current when the
/// process first created a client (MIDIClientCreate in the SDK's `MIDIServices.h`), which is a
/// thread of `ports`' own that outlives this one and lists the ports for it (`ports::looker`), so
/// ports are still seen to come and go after a worker has ended. A panic in the list or the open is caught on the thread
/// and handed back as a failed scan, so the thread lives on.
///
/// The thread outlives the call that asks. What ends it, or what it must survive:
/// - A shutdown, a panic in a tick, the engine dropped: each ends the worker, whose drop guard
///   drops the worker and with it the ask channel's one sender. The thread ends at its next wait
///   for an ask; a scan under way finishes first (CoreMIDI's open cannot be cut short), finds the
///   result channel closed and closes the port it opened, with nothing sent on it. The MIDI lock
///   goes as the worker's thread ends, so such an open can finish after the lock has gone. Tested
///   mid-scan for each of the three.
/// - A panic in the list or the open: survived, on the same thread; the worker logs the failed
///   scan and the next scan runs (tested).
/// - The port unplugged, replugged or changed: survived. A result asked for before a port change
///   is dropped unused ([`Worker::take_scans`]).
/// - The bridge switch, the window taking control, a playback starting, an edit to a field: not
///   events for it; it touches no state the worker holds and sends nothing.
struct ScanThread {
    asks: Sender<ScanAsk>,
    done: Receiver<ScanDone>,
}

impl ScanThread {
    fn spawn(ports: PortAccess) -> std::io::Result<Self> {
        let (asks, ask_rx) = mpsc::channel::<ScanAsk>();
        let (done_tx, done) = mpsc::channel();
        std::thread::Builder::new().name("ps3300-midi-scan".into()).spawn(move || {
            while let Ok(ask) = ask_rx.recv() {
                if let Err(mpsc::SendError(left)) = done_tx.send(scan_once(&ports, ask)) {
                    if left.opened.is_some() {
                        tracing::info!("the MIDI worker ended while its port scan opened a port; the port closes with nothing sent on it");
                    }
                    return;
                }
            }
        })?;
        Ok(Self { asks, done })
    }
}

/// One scan on the scan's thread: list the output ports and, when no port is in use or the list
/// lacks it, open one.
fn scan_once(ports: &PortAccess, ask: ScanAsk) -> ScanDone {
    let began = Instant::now();
    let ScanAsk { id, current, wanted, incoming } = ask;
    let ran = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let listed = (ports.list)();
        let open = current.as_ref().is_none_or(|c| !listed.contains(c));
        let opened = if open { (ports.open)(wanted.as_deref(), incoming) } else { None };
        (listed, opened)
    }));
    let finished = Instant::now();
    match ran {
        Ok((listed, opened)) => ScanDone { id, began, finished, ports: listed, opened, failed: None },
        Err(payload) => ScanDone { id, began, finished, ports: Vec::new(), opened: None, failed: Some(format!("a panic: {}", panic_text(payload.as_ref()))) },
    }
}

fn next_route() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
type PulseBoundary = Box<dyn FnMut(bool, &[u8]) + Send>;

struct Worker {
    engine: Weak<Engine>,
    rx: Receiver<Command>,
    /// Times the tick loop and spaces 11h requests and program changes ([`Worker::send_waiting`]).
    clock: Box<dyn Clock>,
    /// When the last 11h and the last program change this worker sent left.
    last_request: Option<Instant>,
    last_program_change: Option<Instant>,
    /// Messages waiting for their spacing, in the order they were sent ([`Worker::send_spaced`]):
    /// 11h requests and program changes not yet due, and everything sent after a program change
    /// that waits. What it holds outlives the call that sent it, and its wait ends one of four
    /// ways:
    /// - the wake its due time sets sends it ([`Worker::next_deadline`]);
    /// - the link going leaves nothing to space from, so the next wake sends it all, to no port
    ///   ([`Worker::outbox_due`]);
    /// - the worker ending sends it all at once, ahead of the release, from the drop guard, so a
    ///   shutdown, a panic in a tick and the engine dropped all send it ([`Worker::release_on_exit`]);
    /// - a new connect drops it, as it was meant for the last connection ([`Worker::on_connected`]).
    outbox: VecDeque<Waiting>,
    /// One private slot. Never spill its starts into an unowned byte queue.
    pulse: Option<pulse::Pair>,
    #[cfg(test)]
    pulse_boundary: Option<PulseBoundary>,
    config: EngineConfig,
    incoming_tx: Sender<RawIncoming>,
    incoming_rx: Receiver<RawIncoming>,
    conn: Option<Connection>,
    scheduler: OutputScheduler,
    activity: ChannelActivity,
    runner: Option<TrajectoryRunner>,
    /// Playback epoch the running trajectory was started in.
    runner_epoch: u64,
    /// The running trajectory's 41h dumps, while it streams its 10-bit fields. It outlives the
    /// runner by up to one period, to send the trajectory's last values.
    fine: Option<FineStream>,
    /// MIDI file playback in flight.
    sequence: Option<SequencePlayer>,
    /// The generation the playback in flight was started in (`Engine::playback_generation`).
    sequence_generation: u64,
    /// The playback's pot moves due at 10 bits, for the flush to send as 41h dumps. A move due
    /// between ticks after its span's dump has left waits here for the next grid tick's dump.
    pot_dumps: Vec<PotDump>,
    /// True once a 41h edit-buffer dump has left in the current 10 ms span, from the grid tick
    /// that begins it ([`Worker::tick`]) to the next. A wake between ticks sends no second one
    /// ([`Worker::flush`]).
    dump_in_span: bool,
    /// True while a pot move waits for the next grid tick's dump: its pots are held from the CC
    /// path and the queued notes wait behind it ([`Worker::send_step`]), so none sounds at the
    /// pitch the move replaces.
    retune_waits: bool,
    /// Under a table: who waits for the pots of [`Engine::write_pots`] taken into this tick's
    /// dump, answered once it leaves.
    pot_acks: Vec<Sender<SentAt>>,
    /// Under a table: when a pot move waiting for an edit buffer last asked the synth for one.
    edit_buffer_asked: Option<Instant>,
    /// One more for every program change this worker sends or receives. Each edit-buffer request
    /// carries the epoch it went out in ([`Worker::dump_asks`]).
    program_epoch: u64,
    /// Where the person made the change of that epoch, on the synth or in the window: how often the
    /// history had been tagged by then (`UndoStack::tagged`). The sound it brings is their own, so
    /// the tag goes off as that is read. One set since stays: what an assistant changes in between
    /// stands on the new sound too.
    program_by_hand: Option<u64>,
    /// The edit-buffer requests (11h) this worker sent whose reply (41h) has not come, oldest
    /// first. Every 11h on the wire is counted here
    /// (`Worker::send_raw`), whoever asked: a PULL, the pot path, the probe, a program change. The
    /// synth is taken to answer in order, so a 41h answers the oldest; a request unanswered for
    /// [`crate::mode_probe::REPLY_TIMEOUT`] moves to `late_asks`. A request from an older epoch
    /// reached the synth before the program change did, so its reply is the previous program's sound.
    dump_asks: VecDeque<Ask>,
    verification: Option<release_edit::Verification>,
    /// The requests nobody waits for any longer whose reply may still come, late, oldest first and
    /// all older than those in `dump_asks`: each until a reply is counted against it, or until
    /// [`LATE_REPLY_WAIT`] after the loss it stands for ([`Ask::since`]). A reply is read as theirs
    /// before it is read as that of a request that still waits ([`Worker::edit_buffer_reply`]).
    late_asks: VecDeque<Ask>,
    /// How many replies in a row were dropped and asked for again at once
    /// ([`Worker::read_again_on`]), since an edit buffer was taken, a caller asked for one, the
    /// program changed or a port opened.
    rereads: u8,
    /// How many messages that change the synth's edit buffer have left, or have come from it: a CC of
    /// a panel or mixer field or a 41h dump sent, whoever sent it, and a knob turned on the synth.
    edits_sent: u64,
    /// The last 41h dump that left: its place in `edits_sent`, and the attack holds it set on the
    /// synth. A reply to a request that left before it shows the holds from before it.
    holds_sent: (u64, [bool; 3]),
    /// The last CC for each field, sent or heard as a knob turned on the synth, with its place in
    /// `edits_sent`: laid over a reply to a request that left before it
    /// ([`Worker::with_edits_since`]). Kept beside `last_dump`, which is `None` between a program
    /// change and its reply while CCs go on leaving. A knob's CC can come ahead of a reply the synth
    /// had made before the knob moved, so a knob counts as a CC sent does.
    ccs_followed: Vec<Followed>,
    /// `edits_sent` when `last_dump` last was the synth's edit buffer bit for bit, read or sent. A
    /// knob turned since stands within a step of the copy.
    copy_exact_at: u64,
    /// The edit-buffer requests sent for the program change waiting now (`Engine::program_wait`),
    /// and whether the log has said the worker stopped asking.
    program_asks: (u8, bool),
    /// From a connect until its first edit buffer is read and any attack hold in it cleared
    /// (`Worker::scrub_holds`), or the mode probe gives up: the note messages asked for meanwhile,
    /// in order, held off the wire. `None` while notes go straight out.
    notes_held: Option<Vec<Vec<u8>>>,
    /// The note messages a connect held, once the hold has ended, still to go: they share the
    /// [`MAX_NOTE_MESSAGES_PER_TICK`] budget of each 10 ms span with the sequencer's notes and go
    /// first, in order, and a note message asked for meanwhile goes behind them
    /// ([`Worker::send_raw`]). Emptied where `notes_held` is dropped.
    notes_released: VecDeque<Vec<u8>>,
    /// How many of them left in this grid tick before its `send_tick`, which begins the span's
    /// count with them.
    notes_released_this_tick: usize,
    /// How many CC messages the mode probe put its pot back with in this grid tick, before its
    /// `send_tick`: the span's CC budget begins less them.
    put_back_this_tick: usize,
    /// Who waits for a timed send ([`Command::Timed`]) whose notes a connect holds: answered with
    /// the moment the last released note leaves, or with why they never will, once the held notes
    /// are dropped ([`Worker::drop_connect_notes`]).
    timed_held: Vec<Sender<SentAt>>,
    /// Count ordinary sends only. Pulse has its own acknowledgement and can retire inside another batch.
    /// How many messages the port has taken, and when the last one was
    /// handed to it ([`Worker::wire`]), so what a send reports is what left.
    taken: (u64, Option<Instant>),
    /// Of those, the ones `EngineStatus::messages_sent` counts and does not show yet
    /// ([`Worker::show_sent`]).
    uncounted: u64,
    /// Note messages the current span has sent from the note queues (`notes_released` and
    /// `note_queue`), against [`MAX_NOTE_MESSAGES_PER_TICK`]: begun by each grid tick's
    /// [`Worker::send_tick`], added to by a wake between ticks ([`Worker::send_step`]).
    notes_spent: usize,
    /// Under a table: when the last dump that followed the live patch's pots left.
    pots_followed: Option<Instant>,
    /// The image of the last 41h dump this worker sent, a pot move's or a fine stream's: the next
    /// pot dump, and a fine stream that starts, are built on it, so neither puts the other's 10-bit
    /// values back. `None` after a new connection, a program change or SysEx it cannot read; a 41h
    /// sent as given replaces it ([`edit_buffer_effect`]). Every CC that leaves the worker after
    /// the dump, from the flush or sent as given, sets its field here at the CC's full-scale value
    /// ([`Worker::follow_cc`]), as the synth does, so the next dump does not put back low bits the
    /// CC replaced.
    last_dump: Option<ProgramImage>,
    /// Off-grid controls seen before a run's first CC, valid only on this route and sound.
    fine_return: Option<fine_return::Saved>,
    /// The last CC of each control, kept beside `last_dump` for the time there is none.
    ccs_held: CcsHeld,
    /// Reads the CCs this worker sends as the synth reads them in the current MIDI mode (a mixer
    /// CC on the Global channel, a panel CC on its channel or as an NRPN run), for
    /// [`Worker::follow_cc`].
    sent_decoder: WireDecoder,
    /// Playback messages waiting for wire budget, in order. Normally only the sequencer queues.
    note_queue: VecDeque<NoteMsg>,
    /// During a connect a trajectory can own this queue instead, until its last note leaves.
    trajectory_queued: bool,
    /// Pending note-offs: when, note, and the panel it was sent to (`None` = all).
    audition_offs: Vec<(Instant, u8, Option<u8>)>,
    sustain_offs: Vec<(Instant, u8, Option<u8>)>,
    // Each physical key can be held by all-panel and panel-specific auditions,
    // independent sustained notes and the current trajectory or sequence.
    owners: [[u32; 128]; 16],
    /// An armed audition under way.
    armed: Option<Armed>,
    /// Note swoop in flight, restarted by an ordinary audition.
    swoop: Option<ActiveSwoop>,
    pending_swoop: Option<swoop::PendingSwoop>,
    /// Note-ons held back one flush so the swoop's first COARSE lands before them.
    deferred_notes: Vec<(u8, u8, Option<u8>)>,
    /// The next grid tick's logical time ([`Worker::wake`]); `None` before the first wake.
    grid: Option<Instant>,
    wait_started: Option<(Instant, Instant, Instant)>,
    /// How late each wake came, shared with the engine for status.
    lateness: Arc<WakeLateness>,
    /// Every message handed to the port and every wake that merged one, for [`Engine::send_log`]:
    /// written at [`Worker::wire`] and at the end of each wake ([`Worker::log_wake`]).
    send_log: SendLogWriter,
    /// The timed controls this wake has taken so far, and when the first and the last of them were
    /// due.
    served: (Wake, Option<(Instant, Instant)>),
    /// When the last port scan was asked for, by the tick's logical time.
    last_scan: Option<Instant>,
    /// How the scan's thread lists and opens ports.
    ports: PortAccess,
    /// The port scan's thread, started at the first scan ([`ScanThread`]).
    scanner: Option<ScanThread>,
    /// The scan asked for and not yet taken, with the live patch noted before it was asked for.
    scanning: Option<PendingScan>,
    /// The last scan's number; each ask takes the next.
    scan_id: u64,
    bank_lsb: u8,
    decoder: WireDecoder,
    /// Running while the MIDI mode is being detected after a connect.
    probe: Option<ModeProbe>,
    /// A late 41h for a probe or ordinary read must not become a PULL
    /// after changing the Global channel, including A → B → A.
    retired_reads: VecDeque<(u8, Instant)>,
    probe_cancelled: bool,
    /// The number of the probe's latest request ([`Ask::probe`]). Only the reply to it moves the
    /// probe on: another's, a PULL's or a program change's, may be from before the pot was nudged.
    probe_asked: u64,
    /// [`Worker::edits_sent`] as that request was sent, behind the nudge.
    probe_edits: u64,
    /// The synth's edit buffer as this worker last knew it while a cable was in: taken as the link
    /// went, or at the connect when it had not gone, for the connect to tell a field the synth still
    /// has as it was from one moved there since ([`adopt_at_connect`]).
    went: Option<ProgramImage>,
    /// The copy as it stood at the connect, with what was sent to no port in it: the pots of the
    /// live patch at 10 bits.
    believed: Option<ProgramImage>,
    /// What came before the last connect and was not read then, but for the edit buffers and knobs.
    came_before: VecDeque<RawIncoming>,
    /// The program epoch of a change that waited for its edit buffer as the last connect began: the
    /// connect reads the program, and its end is the end of the wait.
    change_at_connect: Option<u64>,
    /// The pots that waited for a dump then ([`Worker::drop_pots_from_before`]).
    pots_at_connect: [[Option<AskedPot>; 12]; 3],
    /// What a program change asked for here put aside, until the change leaves: a connect that comes
    /// first drops the change, and it counts again.
    before_change: Option<BeforeChange>,
    /// The last program change sent went to no port: the link went while it waited for its spacing.
    change_lost: bool,
    /// What runs had written as the link went: what the synth holds elsewhere is a sound.
    runs_as_it_went: RunWrites,
    /// The edit buffers the connect's mode probe has read, for what a give-up says was read
    /// ([`Worker::probe_step`]).
    probe_reads: u32,
    /// The live patch as the scan that opened the last port began, before it listed the ports
    /// ([`Worker::scan_with`]), until the connect's adoption reads which fields were edited since
    /// ([`adopt_at_connect`]).
    connect_baseline: Option<Baseline>,
    /// Set when the mode probe gave up with its edit-buffer request unanswered, until the next
    /// edit buffer arrives or the next connect: that reply, if it comes, answers a request the
    /// worker stopped waiting for, so it is not taken over the edits made since
    /// ([`Worker::edit_buffer_reply`]).
    probe_reply_overdue: bool,
    /// The record the process that drove the synth before this one left ([`Worker::leave_handover`]),
    /// read and removed at the connect ([`Worker::on_connected`]) and used, or dropped, when that
    /// connect's mode probe ends ([`Worker::probe_step`]), so it serves that one connect only.
    handover: Option<HardwarePatch>,
    /// Every message `send_raw` was given, so tests can check channels.
    #[cfg(test)]
    sent: Vec<Vec<u8>>,
    /// When each message in `sent` left, by the worker's clock.
    #[cfg(test)]
    sent_at: Vec<Instant>,
    /// Set by [`TestFault::SlowRelease`]: how long the release on the way out waits first.
    #[cfg(test)]
    slow_release: Option<Duration>,
    /// Stands in for an open port that takes this many more messages and then fails every send.
    #[cfg(test)]
    port_takes: Option<usize>,
    /// Unlike a refused message on a test port, this closes the route.
    #[cfg(test)]
    close_on_send: bool,
    /// Run inside a flush, once its copy of the live patch is taken and before its CCs leave, for a
    /// test to edit the patch there.
    #[cfg(test)]
    in_flush: Option<InFlush>,
    /// The logical time every grid tick ran at, in order.
    #[cfg(test)]
    ticks_seen: Vec<Instant>,
    /// Why each handover record a give-up dropped went unused, as the log says it.
    #[cfg(test)]
    handovers_dropped: Vec<String>,
}

impl Worker {
    fn new(engine: Weak<Engine>, rx: Receiver<Command>, config: EngineConfig) -> Self {
        let budget = crate::scheduler::tick_budget(&config.layout);
        let (incoming_tx, incoming_rx) = mpsc::channel();
        let live = config.midi_enabled;
        #[cfg(any(test, feature = "test-support"))]
        let live = live && config.fake_synth.is_none();
        Self {
            engine,
            rx,
            clock: Box::new(RealClock::new(live)),
            last_request: None,
            last_program_change: None,
            outbox: VecDeque::new(),
            pulse: None,
            #[cfg(test)]
            pulse_boundary: None,
            incoming_tx,
            incoming_rx,
            conn: None,
            scheduler: OutputScheduler::new(budget),
            activity: ChannelActivity::default(),
            runner: None,
            runner_epoch: 0,
            fine: None,
            sequence: None,
            sequence_generation: 0,
            pot_dumps: Vec::new(),
            dump_in_span: false,
            retune_waits: false,
            pot_acks: Vec::new(),
            edit_buffer_asked: None,
            program_epoch: 0,
            program_by_hand: None,
            dump_asks: VecDeque::new(),
            verification: None,
            late_asks: VecDeque::new(),
            rereads: 0,
            edits_sent: 0,
            holds_sent: (0, [false; 3]),
            ccs_followed: Vec::new(),
            copy_exact_at: 0,
            program_asks: (0, false),
            notes_held: None,
            notes_released: VecDeque::new(),
            notes_released_this_tick: 0,
            put_back_this_tick: 0,
            timed_held: Vec::new(),
            taken: (0, None),
            uncounted: 0,
            notes_spent: 0,
            pots_followed: None,
            last_dump: None,
            fine_return: None,
            ccs_held: CcsHeld::default(),
            sent_decoder: WireDecoder::default(),
            note_queue: VecDeque::new(),
            trajectory_queued: false,
            audition_offs: Vec::new(),
            sustain_offs: Vec::new(),
            owners: [[0; 128]; 16],
            swoop: None,
            pending_swoop: None,
            deferred_notes: Vec::new(),
            armed: None,
            grid: None,
            wait_started: None,
            lateness: Arc::new(WakeLateness::default()),
            // A small one until `Engine::start` puts in the one the engine reads.
            send_log: send_log::send_log(1, 1).0,
            served: Default::default(),
            last_scan: None,
            ports: PortAccess::for_config(&config),
            scanner: None,
            scanning: None,
            scan_id: 0,
            bank_lsb: 0,
            decoder: WireDecoder::default(),
            probe: None,
            retired_reads: VecDeque::new(),
            probe_cancelled: false,
            probe_asked: 0,
            probe_edits: 0,
            went: None,
            believed: None,
            came_before: VecDeque::new(),
            change_at_connect: None,
            pots_at_connect: Default::default(),
            before_change: None,
            change_lost: false,
            runs_as_it_went: RunWrites::default(),
            probe_reads: 0,
            connect_baseline: None,
            probe_reply_overdue: false,
            handover: None,
            config,
            #[cfg(test)]
            sent: Vec::new(),
            #[cfg(test)]
            sent_at: Vec::new(),
            #[cfg(test)]
            slow_release: None,
            #[cfg(test)]
            port_takes: None,
            #[cfg(test)]
            close_on_send: false,
            #[cfg(test)]
            in_flush: None,
            #[cfg(test)]
            ticks_seen: Vec::new(),
            #[cfg(test)]
            handovers_dropped: Vec::new(),
        }
    }

    /// Wake for each grid tick and each deadline between them until a shutdown or until the
    /// engine is gone, and say which. The release on the way out is the drop guard's
    /// (`WorkerExit`), on this return or an unwind.
    ///
    /// Time in the loop, and what reads it:
    ///
    /// - The grid. Ticks fall on a 10 ms grid ([`TICK`]) from the first wake, and each tick's
    ///   stages read the tick's place on the grid as `now`, its logical time, not the clock. A
    ///   tick that comes late (a step that ran long) runs at the latest grid place it has reached
    ///   and skips the places it passed, so the ticks after it land on the grid again instead of a
    ///   tick's length after the late one. How late each tick came is counted
    ///   ([`Engine::tick_lateness`]).
    /// - Deadlines between ticks. The wait ends at the next grid tick or at the earliest deadline
    ///   the worker holds, whichever is first ([`Worker::next_wake`]): an armed audition's strike
    ///   and clears, an audition's release, the trajectory's next note event or its end
    ///   ([`TrajectoryRunner::next_due`]), the MIDI playback's next step
    ///   ([`SequencePlayer::next_due`]), and the end of an 11h request's or a program change's
    ///   spacing ([`Worker::send_waiting`]). A wake for a deadline runs those steps alone, at the
    ///   clock's time, and counts how late it came ([`Worker::between`]), so a trajectory's or a
    ///   playback's event leaves at its own time, not at the first grid tick at or after it. A
    ///   strike's clears are due after the moment the strike's notes left, so a late strike takes
    ///   its entries with it.
    /// - The spacing of 11h requests and program changes is a deadline, not a sleep inside the
    ///   tick: a message that may not leave yet waits in [`Worker::outbox`], and a wake sends it
    ///   when its spacing ends. While a program change waits, what is sent after it waits behind
    ///   it, commands stay in their channel, what came in stays unread, and the budgeted sends wait
    ///   for the wake that sends the change ([`Worker::change_waits`]), which spends what its span
    ///   has left. The grid ticks keep their places throughout, so no grid place is skipped for a
    ///   spacing, and the grid tick after that wake sends a whole span's budget.
    /// - Commands are taken at grid ticks only, and stamped with the clock as they are taken
    ///   (their releases and strikes are due after the moment their notes left). The wait never
    ///   passes the next grid tick, so a command waits one [`TICK`] at most, or, while a program
    ///   change waits, until the first grid tick after it leaves: the change waits
    ///   [`PROGRAM_CHANGE_SPACING`] after the last 11h, and each 11h ahead of it
    ///   [`REQUEST_SPACING`] after the one before, well inside [`PANIC_ACK_WAIT`] and
    ///   [`WORKER_STOP_WAIT`]. A deadline however far keeps the heartbeat [`WORKER_STALL`] reads.
    ///   A command does not end the wait: taken between ticks, an audition's notes would lead the
    ///   CCs edited before it by up to a tick, not by the microseconds of one tick's steps.
    /// - Budgets per span. The scheduler's [`crate::scheduler::MAX_PER_TICK`] CCs and the
    ///   [`MAX_NOTE_MESSAGES_PER_TICK`] note messages (the sequencer's, a connect's released notes)
    ///   bound what one 10 ms span of logical time sends, from one grid tick to the next: each
    ///   grid tick's [`Worker::send_tick`] begins a span, and a wake between ticks spends what the
    ///   span has left ([`Worker::send_step`]). Two grid ticks after a late one can come closer
    ///   than 10 ms on the clock, never closer on the grid.
    /// - The port scan runs on its own thread ([`ScanThread`]); a tick asks for it and takes its
    ///   result, and never waits on CoreMIDI.
    fn run(&mut self, life: &WorkerLife) -> (WorkerState, String) {
        #[cfg(any(test, feature = "test-support"))]
        if !self.config.midi_enabled
            && self.config.fake_synth.as_ref().is_some_and(FakeSynth::probe_at_start)
            && let Some(engine) = self.engine.upgrade()
        {
            self.connect_baseline = Some(engine.read(Baseline::of));
            self.on_connected(&engine, self.clock.now());
        }
        loop {
            if let Some(end) = self.wake(life) {
                return end;
            }
            self.wait();
        }
    }

    /// Sleep until the next wake ([`Worker::next_wake`]).
    fn wait(&mut self) {
        let due = self.next_wake();
        let began = self.clock.now();
        self.clock.sleep_until(due);
        self.wait_started = Some((began, due, self.clock.now()));
    }

    /// When the worker wakes next: the next grid tick, or an earlier deadline it holds.
    fn next_wake(&self) -> Instant {
        let grid = self.grid.unwrap_or_else(|| self.clock.now());
        self.next_deadline().map_or(grid, |d| d.min(grid))
    }

    /// The earliest deadline the worker holds between ticks: an armed audition's strike or a clear
    /// still to go, an audition's release, the trajectory's next event or its end, the MIDI
    /// playback's next step, or the end of the spacing the first waiting message waits for. One
    /// that has passed is due at once, and the wake it brings plays it.
    fn next_deadline(&self) -> Option<Instant> {
        let armed = self.armed.as_ref().into_iter().flat_map(|a| a.strike.as_ref().map(|s| s.0).into_iter().chain(a.clears_due().map(|c| c.0)));
        let players = self.runner.as_ref().and_then(TrajectoryRunner::next_due).into_iter().chain(self.sequence.as_ref().and_then(SequencePlayer::next_due));
        armed.chain(self.audition_offs.iter().chain(&self.sustain_offs).map(|o| o.0)).chain(players).chain(self.outbox_due()).min()
    }

    /// One wake: a grid tick when the grid's next place has come, else the deadlines that are due.
    /// Returns how the worker ended, when it did.
    fn wake(&mut self, life: &WorkerLife) -> Option<(WorkerState, String)> {
        let now = self.clock.now();
        let grid = *self.grid.get_or_insert(now);
        // A late wake can satisfy both an inter-tick deadline and the next
        // grid tick. Count the delay even when the tick handles the release.
        if let Some(due) = self.next_deadline().filter(|&d| d < grid && d <= now) {
            self.lateness.deadline(now - due);
        }
        if now < grid {
            let Some(engine) = self.engine.upgrade() else {
                return Some((WorkerState::Stopped, "the engine was dropped".into()));
            };
            self.between(&engine, now);
            self.show_sent(&engine);
            self.log_wake(now, false);
            return None;
        }
        life.beat();
        let Some(engine) = self.engine.upgrade() else {
            return Some((WorkerState::Stopped, "the engine was dropped".into()));
        };
        let (at, skipped) = grid_place(grid, now);
        let timing = self.wait_started.take().filter(|_| now - grid >= TRACE_LATE);
        let before_wait = if skipped == 0 { 0 } else {
            self.lateness.record_wait(grid, skipped, timing, self.clock.single_timer_call())
        };
        let audition = self.armed.is_some() || !self.audition_offs.is_empty() || !self.sustain_offs.is_empty();
        let wait = timing.map(|(began, due, returned)| WaitTiming {
            timer: self.clock.last_timer(),
            requested_ms: due.saturating_duration_since(began).as_secs_f64() * 1000.,
            elapsed_ms: returned.saturating_duration_since(began).as_secs_f64() * 1000.,
            after_return_ms: now.saturating_duration_since(returned).as_secs_f64() * 1000.,
            audition,
        });
        let playing = self.runner.is_some() || self.trajectory_queued || self.sequence_pending()
            || engine.policy_timing_active.load(Ordering::Acquire);
        if skipped != 0 && audition {
            let count = self.lateness.skipped_in_audition.fetch_add(u64::from(skipped), Ordering::Relaxed) + u64::from(skipped);
            if let Ok(mut slot) = self.lateness.last_audition_skip.try_lock() {
                *slot = Some((count, now, GridSkip {
                    age_ms: 0, late_ms: (now-grid).as_secs_f64()*1000., places: skipped,
                    before_wait: before_wait.min(skipped), in_playback: playing, wait,
                }));
            }
        }
        self.lateness.tick(now, now - grid, skipped, playing, before_wait, wait);
        self.grid = Some(at + TICK);
        life.next_grid.store((at + TICK).saturating_duration_since(life.born).as_nanos() as u64, Ordering::Relaxed);
        let goes_on = self.tick(&engine, at);
        #[cfg(any(test, feature = "test-support"))]
        self.lateness.longest_us.fetch_max((self.clock.now() - now).as_micros() as u64, Ordering::Relaxed);
        self.show_sent(&engine);
        self.log_wake(now, true);
        if !goes_on {
            return Some((WorkerState::Stopped, "shut down".into()));
        }
        None
    }

    /// The end of the wake that began at `now`: log the timed controls it took and the CC values
    /// that did not leave, if there were any.
    fn log_wake(&mut self, now: Instant, grid: bool) {
        let (served, due) = std::mem::take(&mut self.served);
        let unsent = self.scheduler.take_unsent();
        let wake = Wake {
            grid,
            replaced: unsent.steps_replaced,
            cancelled: unsent.steps_cancelled,
            staged_replaced: unsent.replaced,
            staged_cancelled: unsent.cancelled,
            staged_dropped: unsent.dropped,
            staged_untimed: unsent.untimed,
            ..served
        };
        if !wake.is_empty() {
            self.send_log.wake(now, due, wake);
        }
    }

    /// A wake between grid ticks, at the clock's time `now`: the messages whose spacing has ended,
    /// an armed audition's strike and clears, the auditions' releases, and the trajectory's and the
    /// MIDI playback's events that are due, each at its own time. When an event was due, or a
    /// program change that held the budgeted sends back has left, the send step runs on what the
    /// span's budgets have left ([`Worker::send_step`]), in a grid tick's order: a trajectory's
    /// notes as its tick gives them and its sound's CCs after them, a playback step's control
    /// changes ahead of its notes. Commands, what came in, the probe and the scan wait for the
    /// grid tick. A pot move due after a 41h dump has left in this span sends no second one: it
    /// waits for the next grid tick's dump, and the notes behind it wait with it
    /// ([`Worker::flush`]).
    fn between(&mut self, engine: &Engine, now: Instant) {
        self.reap_pulse(engine);
        let held = self.change_waits();
        self.send_waiting(now);
        self.armed_tick(engine, now);
        self.auditions(now);
        let event = self.runner.as_ref().and_then(TrajectoryRunner::next_due).is_some_and(|d| d <= now);
        if event {
            self.trajectory(engine, now);
        }
        let step = self.sequence.as_ref().and_then(SequencePlayer::next_due).is_some_and(|d| d <= now);
        if step {
            self.sequence_tick(engine, now);
        }
        if event || step || (held && !self.change_waits()) {
            self.send_step(engine, now, false);
        }
    }

    /// One grid tick at logical time `now`. Returns false on a shutdown.
    fn tick(&mut self, engine: &Engine, now: Instant) -> bool {
        #[cfg(test)]
        self.ticks_seen.push(now);
        // The tick begins a 10 ms span, and no 41h dump has left in it yet.
        self.dump_in_span = false;
        self.reap_pulse(engine);
        self.send_waiting(self.clock.now());
        if !self.commands(engine, self.clock.now()) {
            return false;
        }
        self.scan_tick(engine, now);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(fake) = &self.config.fake_synth {
            for (released, msg) in fake.take_keyboard() {
                let _ = self.incoming_tx.send((released.unwrap_or(now), msg));
            }
        }
        // What came in waits while a program change of this worker's waits to leave, as it waited
        // when the worker slept for the spacing: read now, a program change picked on the synth
        // before ours reached it would be taken as the later of the two.
        if !self.change_waits() {
            self.incoming(engine);
        }
        self.probe_tick(engine, now);
        self.ask_again_for_program(engine, now);
        self.trajectory(engine, now);
        // The deadline steps read the clock, as between ticks: a strike's clears are due after
        // the moment its notes leave.
        let sent = self.clock.now();
        self.armed_tick(engine, sent);
        self.auditions(sent);
        // Before the flush, so a control change due this tick reaches the
        // synth ahead of the notes it shapes.
        self.sequence_tick(engine, now);
        self.swoop_tick(engine, now);
        self.kept_from_jobs(engine);
        self.send_tick(engine, now);
        self.pulse_step(engine);
        true
    }

    /// Log each control a running job tried to move and left, once, with why. When no job goes on
    /// any more, open again what the person took from it by a knob on the synth. Every way a job
    /// ends comes here: its length, a stop, a PANIC, the window's touch, another one in its place,
    /// or a failure, since it asks what goes on and not what ended.
    fn kept_from_jobs(&mut self, engine: &Engine) {
        if !engine.read(|s| s.hands.from_a_job()) {
            return;
        }
        let over = self.runner.is_none() && !self.trajectory_queued && !self.sequence_pending() && engine.agent_at_work() == Some(false);
        let mut st = engine.state_write();
        let news = st.hands.take_news();
        if !news.is_empty() {
            tracing::warn!("a running job did not move {}", ps3300_core::keep::said(&news, st.hands.pins()));
        }
        if over && !st.run_going() {
            st.hands.job_over();
        }
    }

    /// Every message to the synth goes through here. A note message waits while a connect's edit
    /// buffer is read ([`Worker::notes_held`]), so no key is struck before an attack hold left in
    /// the synth is cleared. An edit-buffer request or a program change waits for its spacing
    /// ([`Worker::send_spaced`]), and an edit-buffer request is counted for its reply when it
    /// leaves ([`Worker::dump_asks`]).
    fn send_raw(&mut self, bytes: &[u8]) {
        if is_note_message(bytes) && self.linked() {
            if let Some(held) = self.notes_held.as_mut() {
                held.push(bytes.to_vec());
                return;
            }
            if !self.notes_released.is_empty() {
                self.notes_released.push_back(bytes.to_vec());
                return;
            }
        }
        self.send_spaced(bytes);
    }

    /// True when `bytes` is a message that keeps a spacing: an edit-buffer request (11h) or a
    /// program change, with a synth linked. With none linked nothing answers, so nothing waits and
    /// nothing is noted: offline program changes and requests go at once, and a
    /// connect's first request is spaced from that connection's own messages only.
    fn spaced(&self, bytes: &[u8]) -> bool {
        self.linked() && (sysex::is_current_dump_request(bytes) || is_program_change(bytes))
    }

    /// When `bytes`, a spaced message, may leave: an 11h [`REQUEST_SPACING`] after the last 11h
    /// and [`PROGRAM_CHANGE_SPACING`] after the last program change, a program change
    /// [`PROGRAM_CHANGE_SPACING`] after the last 11h. Sent closer, the synth answers two requests
    /// with one reply, and a request, a program change and the change's own request with one reply
    /// that the epoch refuses as the old program's, so the change's wait lasted until the worker
    /// asked again. By the worker's clock, not by ticks: the tick's length is not assumed. `None`
    /// when nothing it follows has gone yet.
    fn spacing_due(&self, bytes: &[u8]) -> Option<Instant> {
        let after = |t: Option<Instant>, gap: Duration| t.map(|t| t + gap);
        if sysex::is_current_dump_request(bytes) {
            after(self.last_request, REQUEST_SPACING).max(after(self.last_program_change, PROGRAM_CHANGE_SPACING))
        } else {
            after(self.last_request, PROGRAM_CHANGE_SPACING)
        }
    }

    /// Send `bytes` now, or put it in the outbox ([`Worker::outbox`]) to leave from the wake its
    /// spacing ends at. The tick never sleeps for a spacing, so it keeps its place on the grid.
    ///
    /// What keeps its order behind what:
    /// - Spaced messages leave in the order they were sent, each spaced from the one before.
    /// - Everything sent while a program change waits waits behind it, so a CC or a note asked
    ///   after the change reaches the new program; commands, what came in and the budgeted sends
    ///   wait too ([`Worker::change_waits`]), so a timed send still leaves when it says.
    /// - A message that is not spaced goes past a waiting 11h: the request's reply then holds it,
    ///   and the order of two requests or of a request and a program change is all the spacing
    ///   protects.
    fn send_spaced(&mut self, bytes: &[u8]) {
        self.send_spaced_for(bytes, None, None);
    }

    /// [`Worker::send_spaced`], with the mode probe's request number or a renewal's edit count.
    fn send_spaced_for(&mut self, bytes: &[u8], probe: Option<u64>, retry_edits: Option<u64>) {
        self.outbox.push_back(Waiting { bytes: bytes.to_vec(), epoch: self.program_epoch, probe, retry_edits });
        let now = self.clock.now();
        self.send_waiting(now);
        if self.spaced(bytes)
            && let Some(due) = self.outbox_due()
        {
            tracing::debug!(wait_us = due.saturating_duration_since(now).as_micros() as u64, waiting = self.outbox.len(), "a request or program change waits for its spacing");
        }
    }

    /// Send what the outbox holds that may leave at `now`, in order: a spaced message once its
    /// spacing has ended and every spaced message before it has left; any other once no program
    /// change before it waits. The rest stays, in order.
    fn send_waiting(&mut self, now: Instant) {
        if self.outbox.is_empty() {
            return;
        }
        let (mut spaced_waits, mut change_waits) = (false, false);
        let mut kept = VecDeque::new();
        for w in std::mem::take(&mut self.outbox) {
            let spaced = self.spaced(&w.bytes);
            let go = if spaced { !spaced_waits && self.spacing_due(&w.bytes).is_none_or(|d| d <= now) } else { !change_waits };
            if go {
                self.put_out(&w);
            } else {
                if spaced {
                    spaced_waits = true;
                    change_waits |= is_program_change(&w.bytes);
                }
                kept.push_back(w);
            }
        }
        self.outbox = kept;
    }

    /// Put a message from the outbox on the wire: note when a spaced one left, and count an 11h
    /// for its reply in the epoch it was sent in.
    fn put_out(&mut self, w: &Waiting) {
        if self.spaced(&w.bytes) {
            let left = Some(self.clock.now());
            if is_program_change(&w.bytes) {
                self.last_program_change = left;
            } else {
                self.last_request = left;
            }
        }
        if sysex::is_current_dump_request(&w.bytes) {
            let left = self.clock.now();
            self.dump_asks.push_back(Ask {
                channel: w.bytes[2] & 15, epoch: w.epoch, left, since: left,
                edits: w.retry_edits.unwrap_or(self.edits_sent), probe: w.probe, passive: None,
            });
        }
        self.wire(&w.bytes);
    }

    /// When the first message the outbox holds may leave, as a deadline for the wake. Every send
    /// sends what may leave at once, so the first is a spaced message, or one with no spacing left
    /// to keep (the link gone since it waited), which may leave now.
    fn outbox_due(&self) -> Option<Instant> {
        let first = self.outbox.front()?;
        Some(if self.spaced(&first.bytes) { self.spacing_due(&first.bytes).unwrap_or_else(|| self.clock.now()) } else { self.clock.now() })
    }

    /// True while a program change this worker sent waits in the outbox for its spacing: what is
    /// sent meanwhile waits behind it, and commands, what came in and the budgeted sends wait for
    /// the wake that sends it ([`Worker::send_spaced`]).
    fn change_waits(&self) -> bool {
        self.outbox.iter().any(|w| is_program_change(&w.bytes))
    }

    /// The drop guard's way out: put everything the outbox holds on the wire now, in order, spacing
    /// or not. No reply is read after the worker ends, so a merged reply costs nothing, and the
    /// release that follows must not wait behind a program change for a wake that never comes.
    fn send_all_waiting(&mut self) {
        for w in std::mem::take(&mut self.outbox) {
            self.put_out(&w);
        }
    }

    /// Send what the outbox holds as the wakes at its deadlines would: sleep the worker's clock to
    /// the first message's due, send what may leave, again until it is empty. For tests that call
    /// the worker's steps by hand rather than through its wakes.
    #[cfg(test)]
    fn settle(&mut self) {
        while let Some(due) = self.outbox_due() {
            self.clock.sleep_until(due);
            self.send_waiting(self.clock.now());
        }
    }

    /// Put `bytes` on the wire (the port, or the test stand-in) as they are, and log the hand-off
    /// ([`crate::send_log`]). Every message that leaves the worker leaves here, so the log misses
    /// none and holds none that still waits.
    fn wire(&mut self, bytes: &[u8]) {
        // Yield the key before an unrelated sender reuses it. Its new strike
        // must never inherit a later note-off from this window pair.
        if self.pulse.as_ref().is_some_and(|p| p.overlaps(bytes)) {
            self.finish_pulse(false);
        }
        self.wire_checked(bytes, pulse::Source::Ordinary);
    }

    fn wire_checked(&mut self, bytes: &[u8], source: pulse::Source<'_>) -> Option<Outcome> {
        if is_edit_buffer_dump(bytes) {
            self.dump_in_span = true;
            self.edits_sent += 1;
            if let Some((_, image)) = sysex::dump_image(bytes) {
                self.holds_sent = (self.edits_sent, std::array::from_fn(|p| image.attack_hold(p as u8)));
            }
        }
        #[cfg(test)]
        if let (pulse::Source::Strike(..), Some(hook)) = (&source, &mut self.pulse_boundary) {
            hook(false, bytes);
        }
        let at = self.clock.now();
        if let pulse::Source::Strike(engine, pair) = source
            && !pair.live(engine, at)
        {
            return None;
        }
        #[cfg(test)]
        {
            self.sent.push(bytes.to_vec());
            self.sent_at.push(at);
        }
        let outcome = self.hand_off(bytes);
        let took = self.clock.now().saturating_duration_since(at);
        // Before the copy follows a message the port refused.
        self.note_link_gone();
        if is_program_change(bytes) {
            self.note_program_change_out();
        }
        self.follow_cc(bytes);
        if matches!(source, pulse::Source::Ordinary) && matches!(outcome, Outcome::Accepted | Outcome::Demo) {
            self.taken = (self.taken.0 + 1, Some(at));
            self.uncounted += u64::from(!is_note_message(bytes));
        }
        self.send_log.message(at, took, bytes, outcome);
        Some(outcome)
    }

    /// With no synth linked, keep the copy as it was when the link went ([`Worker::went`]): it goes
    /// on following what is sent, now to no port.
    ///
    /// Where this stops being true: a message the port took after the cable was out and before a
    /// send failed or a scan missed the port is in the copy and not on the synth.
    fn note_link_gone(&mut self) {
        if !self.linked() && self.went.is_none() {
            self.went = self.last_dump.clone();
            if let Some(engine) = self.engine.upgrade() {
                self.note_runs_as_it_went(&engine);
            }
        }
    }

    /// Which fields of [`Worker::went`] are a run's: those a run or its stop wrote, but for one whose
    /// put-back had reached the synth, which holds the sound's own there.
    fn note_runs_as_it_went(&mut self, engine: &Engine) {
        self.runs_as_it_went = engine.run_writes().clone();
        let Some(went) = self.went.as_ref() else { return };
        let patch = went.patch();
        let writes = engine.pot_writes();
        self.runs_as_it_went.0.retain(|w| {
            let to_come = pot_of((w.target, w.cc)).and_then(|(p, k)| writes.pots[p][k].map(|a| a.x).or(writes.leaving[p][k]));
            w.by.is_some() || !w.stands_in(&patch) || to_come.is_some_and(|x| went.ten_bit(w.target, w.cc) != Some(x))
        });
    }

    /// A program change is on its way out: a connect that finds it reached no port drops it
    /// ([`Worker::on_connected`]).
    fn note_program_change_out(&mut self) {
        self.change_lost = !self.linked();
        if !self.change_lost && !self.change_waits() {
            self.before_change = None;
        }
    }

    /// Add what left since the last call to `EngineStatus::messages_sent`: at the end of every
    /// wake, at every flush, and before a timed send is answered, so its caller finds it counted.
    fn show_sent(&mut self, engine: &Engine) {
        let n = std::mem::take(&mut self.uncounted);
        if n > 0 {
            engine.update_status(|s| s.messages_sent += n);
        }
    }

    /// What to tell the caller of `n` messages handed over since [`Worker::taken`] counted
    /// `before`, `connected` being whether a synth was linked then: when the last of them left,
    /// before the hand-off, so a reply to it never comes earlier; or that not all of them did.
    fn sent_at(&self, connected: bool, n: u64, before: u64) -> SentAt {
        let taken = self.taken.0 - before;
        if !connected {
            Err("no synth connected".into())
        } else if taken < n {
            Err(format!("the MIDI port closed while sending: {taken} of {n} messages left"))
        } else {
            Ok(self.taken.1.filter(|_| n > 0).unwrap_or_else(|| self.clock.now()))
        }
    }

    /// Retire all buffered traffic and physical key ownership with its original route.
    fn retire_input(&mut self, engine: &Engine, why: &str) {
        self.discard_fine_return("route retired");
        self.probe = None;
        self.owners = [[0; 128]; 16];
        (self.incoming_tx, self.incoming_rx) = mpsc::channel();
        self.came_before.clear();
        engine.retire_route();
        let mut forgotten = Vec::new();
        engine.update_status(|s| {
            s.connection = ConnectionStatus::Disconnected;
            forgotten = s.forget_port();
        });
        // Publish the lost route before returning errors to its waiters.
        self.verification = None;
        self.drop_connect_notes(false);
        keys_forgotten(engine, &forgotten, why);
    }

    fn send_failed(&mut self) -> Outcome {
        self.conn = None;
        if let Some(engine) = self.engine.upgrade() {
            self.retire_input(&engine, "the MIDI port closed during a send");
            engine.invalidate_pulse();
        }
        Outcome::Refused
    }

    fn hand_off(&mut self, bytes: &[u8]) -> Outcome {
        #[cfg(test)]
        if std::mem::take(&mut self.close_on_send) {
            return self.send_failed();
        }
        #[cfg(test)]
        if let Some(left) = &mut self.port_takes {
            if *left == 0 {
                return Outcome::Refused;
            }
            *left -= 1;
        }
        let mut outcome = Outcome::NoPort;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(fake) = &self.config.fake_synth {
            for reply in fake.answer(bytes) {
                let _ = self.incoming_tx.send((Instant::now(), reply));
            }
            #[cfg(test)]
            if let Some(hook) = &mut self.pulse_boundary {
                hook(true, bytes);
            }
            outcome = if fake.is_demo() { Outcome::Demo } else { Outcome::Accepted };
        }
        if let Some(c) = self.conn.as_mut() {
            if c.send(bytes) {
                outcome = Outcome::Accepted;
            } else {
                outcome = self.send_failed();
            }
        }
        outcome
    }

    /// A control change on its way to the synth sets one field of its edit buffer to the CC's
    /// full-scale value, low bits included, as `put_field` writes it ([`ProgramImage::set_cc`]).
    /// The last dump and a running fine stream's base take the same value, so a dump built on
    /// either later does not put back the 10-bit value the CC replaced. Every path that sends a CC
    /// comes through here: the flush's scheduler drain and messages sent as given
    /// (`on_grid_ccs`). The message is read as the synth reads it in the current mode
    /// (`WireDecoder`): channel alone is ambiguous, since channel 1 carries LEFT and the mixer in
    /// the canonical layout, so the CC number decides ([`HardwarePatch::route_incoming`]).
    fn follow_cc(&mut self, bytes: &[u8]) {
        let &[status, num, value] = bytes else { return };
        if status & 0xF0 != 0xB0 {
            return;
        }
        let layout = self.config.layout;
        let Some((ch, cc, v)) = self.sent_decoder.decode(&layout, status & 0x0F, num, value) else { return };
        let Some(target) = HardwarePatch::route_incoming(ch, cc) else { return };
        self.field_set(target, cc, v, false);
        if let CcTarget::Panel(p) = target
            && cc == SG_COARSE
            && let Some(a) = &mut self.swoop
            && a.wrote[usize::from(p)] == Some(v)
            && let Some(wire) = &mut a.wire
        {
            wire[usize::from(p)] = v;
        }
    }

    /// The synth's edit buffer has `cc` of `target` at the CC's full-scale value from here on: a CC
    /// left, or a knob turned on the synth sent one (`knob`). The copy, a running fine stream's base
    /// and the CCs laid over a reply made before it ([`Worker::ccs_followed`]) all take it.
    fn field_set(&mut self, target: CcTarget, cc: u8, v: u8, knob: bool) {
        // A turn a phrase carries is written over by its next frame or its stop, which leave the copy
        // and the synth alike.
        if knob && sysex::ten_bit_field(target, cc).is_some()
            && !self.engine.upgrade().is_some_and(|e| e.read(|s| s.ridden().contains(&(target, cc))))
            && let Some(saved) = &mut self.fine_return
        {
            saved.hand_turn();
        }
        self.edits_sent += 1;
        self.ccs_followed.retain(|f| (f.target, f.cc) != (target, cc));
        self.ccs_followed.push(Followed { edit: self.edits_sent, target, cc, value: v, knob });
        self.ccs_held.set(target, cc, v);
        if let Some(image) = self.last_dump.as_mut() {
            image.set_cc(target, cc, v);
        }
        if let Some(f) = self.fine.as_mut() {
            f.follow_cc(target, cc, v);
        }
    }

    /// Nothing kept here says what the synth's edit buffer holds any more.
    fn copy_lost(&mut self) {
        if let Some(engine) = self.engine.upgrade() {
            engine.invalidate_probe();
        }
        self.discard_fine_return("edit buffer unknown");
        self.last_dump = None;
        self.ccs_held.lose();
    }

    /// Send a message a caller gave as is, and keep `last_dump` to what it does to the synth's
    /// edit buffer ([`edit_buffer_effect`], and [`Worker::follow_cc`] for a CC).
    fn send_as_given(&mut self, m: &[u8]) {
        // Raw CCs include deliberate on-grid resends even at the same
        // reading, and can also address FINE through a sequence of NRPNs.
        if matches!(m.first().map(|s| s & 0xf0), Some(0x90 | 0xb0)) {
            self.discard_fine_return("another caller sent notes or controls");
        }
        match edit_buffer_effect(m) {
            EditBufferEffect::Keeps => {}
            EditBufferEffect::Becomes(image) => self.dumped(*image),
            EditBufferEffect::Unknown => self.copy_lost(),
        }
        let before = self.taken.0;
        self.send_raw(m);
        if is_note_message(m) {
            self.uncounted += self.taken.0 - before;
        }
    }

    /// `image` goes to the synth's edit buffer in a 41h: it becomes the last dump, and the timed
    /// moves it reads the same as are carried ([`OutputScheduler::dump_leaves`]). A fine stream that
    /// runs is rebased onto it, whoever sent it: built on the image it started from, the stream's
    /// next dump would take back what this one set (an armed audition's attack holds, inside the
    /// [`ARM_LEAD_MS`] before its strike).
    fn dumped(&mut self, image: ProgramImage) {
        self.discard_fine_return("another dump took ownership");
        self.remember_dump(image);
    }

    fn remember_dump(&mut self, image: ProgramImage) {
        if let Some(engine) = self.engine.upgrade() {
            engine.invalidate_probe();
        }
        self.scheduler.dump_leaves(|ch, cc, value| HardwarePatch::route_incoming(ch, cc).is_some_and(|t| image.holds(t, cc, value)));
        if let Some(f) = self.fine.as_mut() {
            f.rebase(image.clone());
        }
        self.last_dump = Some(image);
        self.copy_exact_at = self.edits_sent;
    }

    /// `base` with the live patch merged in and a running fine stream's fields at their 10-bit
    /// values: what a dump of the whole patch sends.
    fn merged(&self, base: &ProgramImage, live: &HardwarePatch) -> ProgramImage {
        let mut image = base.with_patch(live);
        if let Some(f) = self.fine.as_ref() {
            f.set_owned(&mut image);
        }
        image
    }

    /// `image`, the synth's reply to a request that left after `asked` edits
    /// ([`Worker::edits_sent`]), as the synth holds it now: the reply shows it from before every
    /// edit since. With CCs alone since, each is laid over it as [`Worker::field_set`] set it in
    /// the copy, except a knob's where the reply reads the same: made after the knob moved, it has
    /// the knob's low bits, which the CC does not tell. A 41h since replaced the whole edit buffer,
    /// so the copy, which it became and which every CC and knob since has followed, is what the
    /// synth holds. With no copy left (a message since whose effect is not known) the reply stands,
    /// with the dump's attack holds and the CCs.
    ///
    /// Where this stops being true: a synth that does not keep a dump (after power-on, until a
    /// stored program is selected) reads as if it had until the next PULL with no dump behind it.
    fn with_edits_since(&self, image: ProgramImage, asked: u64) -> ProgramImage {
        let dump_since = asked < self.holds_sent.0;
        if let Some(copy) = self.last_dump.as_ref().filter(|_| dump_since) {
            return copy.clone();
        }
        let mut image = if dump_since { with_holds(image, self.holds_sent.1) } else { image };
        for f in self.ccs_followed.iter().filter(|f| f.edit > asked) {
            if !(f.knob && image.holds(f.target, f.cc, f.value)) {
                image.set_cc(f.target, f.cc, f.value);
            }
        }
        image
    }

    /// The synth sent its edit buffer: it becomes the copy, and a running fine stream is rebased
    /// onto it. It is as the synth holds it now, attack holds included (the caller lays the edits
    /// sent since its request over it, [`Worker::with_edits_since`]), so a hold left there is a
    /// stray. In the stream's image each is as this worker's armed audition has it: the stream
    /// sends its image again and again, and must not carry a stray hold on.
    fn edit_buffer_read(&mut self, image: ProgramImage) {
        if let Some(engine) = self.engine.upgrade() {
            engine.invalidate_probe();
        }
        self.discard_fine_return("new edit buffer read");
        let own = self.armed.as_ref().map_or([false; 3], |a| a.held);
        if let Some(f) = self.fine.as_mut() {
            f.rebase(with_holds(image.clone(), own));
        }
        self.last_dump = Some(image);
        self.copy_exact_at = self.edits_sent;
    }

    /// Change the synth's program to `slot`, asked for by `by`, and read what it brings.
    fn change_program(&mut self, engine: &Engine, slot: ProgramSlot, now: Instant, by: ChangedBy) {
        self.cancel_pulse(engine);
        for m in self.config.layout.program_select(slot.bank, slot.program) {
            self.send_raw(&m);
        }
        self.read_after_program_change(engine, slot, now, by);
    }

    /// The synth changed to `slot` (a program change this worker sent, or one the synth sent): it
    /// loaded a stored program, so no copy of its edit buffer here describes it. A new program
    /// epoch starts. The copy goes (`last_dump`, the engine's edit buffer as read, a fine stream
    /// built on it, an armed audition's holds, which the load replaced), the change waits
    /// (`Engine::program_wait`), and the synth is asked for its edit buffer. The reply is read as
    /// any edit buffer is ([`Worker::incoming`]): it becomes the copy and the live patch, as one
    /// undo step, and ends the wait that refuses a slot write and an armed audition meanwhile.
    ///
    /// Pots still waiting for a dump, whoever asked, were meant for the program before: they are
    /// dropped and their waiters told, where the first dump on the new program would have set them
    /// over its own. That goes with the edit buffer as read, under the state's lock, so
    /// [`Engine::write_pots`] either comes before and is dropped here, or is refused until the reply.
    ///
    /// The same holds for an edit no CC has carried yet: the live patch as it stands counts as
    /// sent, so the flush sends only what is edited from here on, and a policy run's writes not
    /// before the reply is read ([`Engine::kept_for_reply`]).
    ///
    /// A change not made on the synth, with no synth linked, replaced nothing: the copy, the edit
    /// buffer as read, what runs wrote and the pots waiting all still count, and the change waits
    /// only to be dropped at the connect ([`Worker::drop_change_that_never_left`]).
    fn read_after_program_change(&mut self, engine: &Engine, slot: ProgramSlot, now: Instant, by: ChangedBy) {
        engine.invalidate_probe();
        self.program_epoch += 1;
        self.program_by_hand = None;
        if by != ChangedBy::Synth && !self.linked() {
            let _state = engine.state_write();
            let mut wait = engine.program_wait();
            let replaced = wait.take().and_then(|w| w.replaced);
            if replaced.is_some() {
                *engine.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner()) = replaced;
            }
            *wait = Some(ProgramWait { slot, epoch: Some(self.program_epoch), reply_due: false, left: false, replaced: None });
            tracing::warn!(program = %slot.label(), "no synth is linked, so the program change goes nowhere; the next connect drops it");
            return;
        }
        let copy = self.last_dump.take();
        self.copy_lost();
        self.end_fine(now);
        self.armed = None;
        let dropped = {
            let mut state = engine.state_write();
            state.program_changed();
            self.program_by_hand = (by != ChangedBy::Caller).then(|| state.history.tagged());
            let wait = ProgramWait { slot, epoch: Some(self.program_epoch), reply_due: self.linked(), left: true, replaced: None };
            let read = engine.program_wait().replace(wait).and_then(|w| w.replaced);
            let runs = std::mem::take(&mut *engine.run_writes());
            match self.outbox.iter().filter(|w| is_program_change(&w.bytes)).count() {
                0 => self.before_change = None,
                1 => self.before_change = Some(BeforeChange { runs, copy, read }),
                // The first of them still waits too: what was there before it counts.
                _ => {
                    if let Some(before) = self.before_change.as_mut() {
                        let first = std::mem::replace(&mut before.runs, runs);
                        before.runs.also(first);
                    }
                }
            }
            engine.publish_fine_on_synth(None, [false; 3], &mut self.ccs_held, false);
            for (ch, cc, v) in state.live_patch.implemented_ccs() {
                self.scheduler.take_as_sent(ch, cc, v);
            }
            engine.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner()).take();
            let mut writes = engine.pot_writes();
            writes.last = [None; 3];
            writes.drop_waiting(0..3, &[], &format!("the synth changed to program {} first", slot.label()))
        };
        if dropped.contains(&true) {
            tracing::warn!(program = %slot.label(), "the pots of {} waited for a dump as the program changed and are not sent", panels_named(dropped));
        }
        self.program_asks = (1, false);
        self.rereads = 0;
        tracing::info!(program = %slot.label(), "program change: the edit buffer is read again");
        if self.probe.is_some() {
            // The load put the nudged pot at the new program's value.
            self.start_probe(now);
        } else {
            let msg = sysex::current_dump_request(self.config.layout.global_channel);
            self.send_raw(&msg);
        }
    }

    /// Pair an edit buffer (41h) on `channel` with the request it answers
    /// ([`Worker::dump_asks`], [`Worker::late_asks`]), and say whether to take it. `Ok` with the
    /// slot of the program change it ends, if one waited; `Err`, with why, for one not to take: it
    /// answers, or may answer, a request that reached the synth before the latest program change, so
    /// it may be the previous program's sound; or it comes late and an edit has left since the
    /// request, so it may lack the edit; or a program change waits and either has not gone
    /// out yet or nothing pairs this dump with a request sent after it.
    ///
    /// A late reply taken over an edit would put the old value in the live patch and the copy and
    /// mark it as sent, so the synth would keep the edit while the engine shows it undone. A reply
    /// inside the wait for it is taken, with the edits sent since its request laid over it
    /// ([`Worker::with_edits_since`]): while a trajectory plays an edit leaves behind every
    /// request, and dropped, none would ever be read.
    ///
    /// A 41h does not say which request it answers. The synth is taken to answer in order (two
    /// requests spaced as the worker spaces them got two replies in order on the unit), and a reply
    /// to come late or never. So it is read as the answer to the oldest request that could still get
    /// one, late or not. Read wrongly that way, a new program's sound is dropped and asked for again
    /// at once ([`Worker::read_again_on`]), which costs one more reply; read the other way, the
    /// old program's sound would stand as the new one's, and the next WRITE would store it in the
    /// new slot. Each reply is counted against one request, so as many are dropped as late replies
    /// could come, and one dropped as a late request's is not held against the asks a change gets.
    ///
    /// The gaps left: a reply later than [`LATE_REPLY_WAIT`]; and, once one reply has come late, a
    /// second late one that comes that long after the first one's request left, since the two are
    /// read as one loss ([`Ask::since`]).
    ///
    /// A connect's mode probe gives up when its request goes unanswered for that wait, and notes go
    /// out and edits go on from there. Its reply can still come: the first edit buffer after the
    /// give-up that comes while no request waits (the give-up counts the requests then unanswered
    /// as late, [`Worker::probe_tick`]) is that reply, the synth's sound from before the edits
    /// since, and is not taken (`probe_reply_overdue`). Replies come in order, so once any edit buffer has come
    /// after the give-up, the probe's reply is not still to come. When it comes while a PULL sent
    /// after the give-up waits, it is a late reply like any other: dropped if an edit has left
    /// since the probe asked, and the PULL's own reply, after, is taken.
    ///
    /// With the slot comes the count of edits sent when the request left ([`Ask::edits`]), or the
    /// count now for a dump no request asked for, which shows the synth as it is; and which of the
    /// mode probe's requests it answers ([`Ask::probe`]).
    fn edit_buffer_reply(&mut self, engine: &Engine, channel: u8) -> Result<(Option<ProgramSlot>, u64, Option<u64>), String> {
        let none_waits = !self.dump_asks.iter().any(|a| a.channel == channel);
        let late = self.late_asks.iter().any(|a| a.channel == channel);
        let asked = self.next_ask_on(channel);
        if channel != self.config.layout.global_channel {
            if asked.is_none() {
                return Err("the explicitly addressed read has expired".into());
            }
            if self.probe.is_some() || engine.program_change_pending().is_some() {
                return Err("a diagnostic read cannot complete a Global channel probe or program change".into());
            }
        }
        if channel == self.config.layout.global_channel && std::mem::take(&mut self.probe_reply_overdue) && none_waits {
            return Err(format!(
                "it answers the connect's mode probe, which gave up after {} ms with no reply, and edits made since would be lost under it",
                crate::mode_probe::REPLY_TIMEOUT.as_millis()
            ));
        }
        let old_program = asked.is_some_and(|a| a.epoch < self.program_epoch);
        if old_program && !late {
            return Err("it answers a request that reached the synth before the latest program change".into());
        }
        if old_program || (late && asked.is_some_and(|a| a.edits < self.edits_sent)) {
            // The synth answers, so a change's read goes on: the request this reply may have been
            // for is asked again, past the count of those a silent synth gets.
            self.program_asks = (self.program_asks.0.saturating_sub(1), false);
            self.read_again_on(channel, None);
            let than = if old_program { "the latest program change" } else { "an edit sent since" };
            return Err(format!("it may be the late answer to a request that reached the synth before {than}"));
        }
        let edits = asked.map_or(self.edits_sent, |a| a.edits);
        let probe = asked.and_then(|a| a.probe);
        let wait = engine.program_wait();
        // One from before the connect ends with it, and until then its reply is the connect's.
        let of_connect = |w: &&ProgramWait| asked.is_some() && w.epoch.is_some() && w.epoch == self.change_at_connect;
        let Some(w) = wait.as_ref().filter(|w| !of_connect(w)) else { return Ok((None, edits, probe)) };
        match (w.epoch, asked) {
            (None, _) => Err(format!("a program change to {} is on its way to the synth", w.slot.label())),
            (Some(_), None) => Err(format!(
                "program change to {} waits for the reply to a request sent after it, and no request is waiting for an answer",
                w.slot.label()
            )),
            (Some(_), Some(_)) => Ok((Some(w.slot), edits, probe)),
        }
    }

    /// A passive check can start only when no other read is outstanding.
    fn next_ask(&mut self) -> Option<Ask> {
        let first = self.late_asks.front().or_else(|| self.dump_asks.front())?;
        self.next_ask_on(first.channel)
    }

    /// Take the oldest request on this channel only. A scan expects most channels to be silent. When
    /// that one was late, or stands for one that was, the reply may have been a later request's and
    /// the older one's lost. Then one of the requests still open gets no reply, and which it is
    /// shows only at the end, so each takes the age of the loss before it ([`Ask::since`]). With an
    /// age of its own, the request a lost reply leaves over would count as a new loss, and pass it
    /// on to the next program change for as long as changes come.
    fn next_ask_on(&mut self, channel: u8) -> Option<Ask> {
        let late = self.late_asks.iter().position(|a| a.channel == channel);
        let ask = if let Some(index) = late {
            self.late_asks.remove(index)?
        } else {
            let index = self.dump_asks.iter().position(|a| a.channel == channel)?;
            self.dump_asks.remove(index)?
        };
        if late.is_some() || ask.since < ask.left {
            let mut since = ask.since;
            for a in self.late_asks.iter_mut().chain(&mut self.dump_asks).filter(|a| a.channel == channel) {
                std::mem::swap(&mut a.since, &mut since);
            }
        }
        Some(ask)
    }

    /// Ask for the edit buffer again at once, for a reply that was dropped as it may be out of
    /// date. At most [`PROGRAM_CHANGE_ASKS`] times in a row, so a synth whose every reply comes
    /// late is not asked without end; then the log says so. A program change goes on asking on its
    /// own count ([`Worker::ask_again_for_program`]).
    fn read_again_on(&mut self, channel: u8, retry_edits: Option<u64>) {
        if self.rereads >= PROGRAM_CHANGE_ASKS {
            tracing::warn!(dropped = self.rereads, "the synth's edit buffer was dropped as out of date each time it was asked for; not asked for again, PULL reads it");
            return;
        }
        self.rereads += 1;
        let msg = sysex::current_dump_request(channel);
        self.send_spaced_for(&msg, None, retry_edits);
    }

    // The wire carries a channel but no request ID. Within a channel we
    // assume FIFO just as for program changes. When a prior reply might
    // have been lost, discard the ambiguous image and renew a waiting
    // ordinary read. Never retry or accept an ambiguous passive check.
    fn unrelated_read(&mut self, channel: u8, at: Instant) -> bool {
        // A passive check's first answer must not become an unsolicited PULL just
        // because this very arrival expires the last tag. Passive checks start alone.
        let expired_check = self.late_asks.front().or_else(|| self.dump_asks.front()).is_some_and(|a| {
            a.passive.is_some() && a.channel == channel && at.saturating_duration_since(a.left) >= LATE_REPLY_WAIT
        });
        self.expire_asks(at);
        self.retired_reads.retain(|&(_, sent)| at.saturating_duration_since(sent) < LATE_REPLY_WAIT);
        if expired_check {
            return true;
        }
        let next = self.late_asks.iter().chain(&self.dump_asks).find(|a| a.channel == channel).copied();
        if let Some(index) = self.retired_reads.iter().position(|&(ch, _)| ch == channel) {
            self.retired_reads.remove(index);
            if let Some(ask) = next.filter(|a| at >= a.left) {
                if channel == self.config.layout.global_channel && let Some(check) = self.verification.take() {
                    let _ = check.reply.send(Err("Ambiguous reply after a Global channel change. Check the sound again.".into()));
                } else if ask.passive.is_none() && ask.probe.is_none() && ask.epoch == self.program_epoch {
                    self.next_ask_on(channel);
                    // If the retired request really did answer, the next
                    // image can still be this ask's, from before a later edit.
                    let mut edits = ask.edits;
                    for a in self.late_asks.iter_mut().chain(&mut self.dump_asks).filter(|a| a.channel == channel) {
                        std::mem::swap(&mut a.edits, &mut edits);
                    }
                    self.read_again_on(channel, Some(edits));
                }
            }
            return true;
        }
        if let Some(ask) = next {
            return channel != self.config.layout.global_channel && at < ask.left;
        }
        if let Some(first) = self.late_asks.front().or_else(|| self.dump_asks.front()) {
            // Refuse a wrong-channel check but leave the passive tag in place.
            if first.passive.is_some() && let Some(check) = self.verification.take() {
                let _ = check.reply.send(Err("The edit buffer reply came from another MIDI channel.".into()));
            }
            return true;
        }
        // A renewed request can be queued behind the spacing deadline.
        // An image already here cannot be its answer.
        channel != self.config.layout.global_channel || self.outbox.iter().any(|w| sysex::is_current_dump_request(&w.bytes))
    }

    /// Stop waiting for the edit-buffer requests unanswered for
    /// [`crate::mode_probe::REPLY_TIMEOUT`] at `now`: their replies may still come, late
    /// ([`Worker::late_asks`]). The late ones that stand for a loss older than [`LATE_REPLY_WAIT`]
    /// are taken as lost.
    fn expire_asks(&mut self, now: Instant) {
        let age = |t: Instant| now.saturating_duration_since(t);
        while self.dump_asks.front().is_some_and(|a| age(a.left) >= crate::mode_probe::REPLY_TIMEOUT) {
            self.verification = None;
            self.late_asks.extend(self.dump_asks.pop_front());
        }
        self.late_asks.retain(|a| age(a.since) < LATE_REPLY_WAIT);
    }

    /// While a program change of this worker's epoch waits for its edit buffer and no request sent
    /// since the change still waits for an answer: ask again, up to [`PROGRAM_CHANGE_ASKS`]
    /// requests, then say once in the log that it stopped asking and what ends the wait. Not while
    /// no synth is linked: the next connect's mode probe asks, and its reply ends the wait. Either
    /// way no reply is due any more, so what a run writes goes out again
    /// ([`ProgramWait::reply_due`]).
    fn ask_again_for_program(&mut self, engine: &Engine, now: Instant) {
        let slot = match engine.program_wait().as_mut() {
            Some(w) if w.epoch == Some(self.program_epoch) => {
                w.reply_due &= self.linked();
                w.slot
            }
            _ => return,
        };
        if !self.linked() {
            return;
        }
        self.expire_asks(now);
        let epoch = self.program_epoch;
        let waiting = self.outbox.iter().any(|w| w.epoch == epoch && sysex::is_current_dump_request(&w.bytes));
        if waiting || self.dump_asks.iter().any(|a| a.epoch == epoch) {
            return;
        }
        let (sent, told) = self.program_asks;
        if sent >= PROGRAM_CHANGE_ASKS {
            if !told {
                self.program_asks.1 = true;
                tracing::warn!(requests = sent, "the synth sent no edit buffer after the program change: {}", program_change_refusal(slot));
            }
            if let Some(w) = engine.program_wait().as_mut() {
                w.reply_due = false;
            }
            return;
        }
        self.program_asks.0 += 1;
        tracing::info!(program = %slot.label(), "no edit buffer came back after the program change; asking again");
        let msg = sysex::current_dump_request(self.config.layout.global_channel);
        self.send_raw(&msg);
    }

    /// Let notes out after a connect ([`Worker::notes_held`]), in the order they were asked for and
    /// at most [`MAX_NOTE_MESSAGES_PER_TICK`] a span, as the sequencer's notes go: one span's budget
    /// now, the rest from the next ticks' `send_tick` ([`Worker::notes_released`]). A hold lasts
    /// from the connect to the first reply, or at most the probe's
    /// [`crate::mode_probe::REPLY_TIMEOUT`], so a MIDI playback running through a reconnect can
    /// leave more than one tick's worth. `why` goes to the log when any were held.
    fn release_held_notes(&mut self, why: &str) {
        let Some(held) = self.notes_held.take() else { return };
        if !held.is_empty() {
            tracing::info!(
                messages = held.len(),
                per_tick = MAX_NOTE_MESSAGES_PER_TICK,
                "note messages held at the connect go out now, a tick's note budget at a time: {why}"
            );
        }
        self.notes_released.extend(held);
        let budget = MAX_NOTE_MESSAGES_PER_TICK.saturating_sub(self.notes_released_this_tick);
        self.notes_released_this_tick += self.send_released_notes(budget);
    }

    /// Put up to `budget` of the connect's released notes on the wire, oldest first; returns how
    /// many went. None while a program change waits for its spacing: they go after it, from the
    /// send step of the wake that sends it.
    fn send_released_notes(&mut self, budget: usize) -> usize {
        if self.change_waits() {
            return 0;
        }
        let n = budget.min(self.notes_released.len());
        let out: Vec<Vec<u8>> = self.notes_released.drain(..n).collect();
        let (connected, before) = (self.linked(), self.taken.0);
        for m in out {
            self.wire(&m);
        }
        if self.notes_released.is_empty() && self.notes_held.is_none() && !self.timed_held.is_empty() {
            let sent = self.sent_at(connected, n as u64, before);
            self.answer_timed_held(sent);
        }
        n
    }

    fn answer_timed_held(&mut self, sent: SentAt) {
        for ack in self.timed_held.drain(..) {
            let _ = ack.send(sent.clone());
        }
    }

    /// Drop every note a connect held, released or not: the port they were for is gone, a new
    /// connect holds its own, or All Notes Off covers what their releases would have ended.
    fn drop_connect_notes(&mut self, still_holding: bool) {
        // Playback can continue on a new port, but notes already due for this one cannot follow it.
        if !self.note_queue.is_empty() {
            self.note_queue.clear();
            if let Some(engine) = self.engine.upgrade() {
                self.finish_note_queue(&engine);
            }
        }
        self.notes_held = still_holding.then(Vec::new);
        self.notes_released.clear();
        self.answer_timed_held(Err("its notes waited for the connect's edit buffer and were dropped: the connection changed or a PANIC came".into()));
    }

    /// The edit buffer read at a connect must not be adopted with an attack hold this worker's
    /// armed audition did not set: a process killed during an armed audition (no drop guard runs
    /// on SIGKILL) leaves bit 7 of EM ATTACK's high byte set, and the synth keeps that panel silent
    /// for every key until a dump clears it; a resent patch cannot (`ProgramImage::apply` keeps
    /// the bits above the 10). Each such hold is cleared in the image, the image goes to the synth
    /// as one 41h dump at once, and the log names the panels. Returns the image the synth holds.
    ///
    /// It runs on the mode probe's first reply, after the connect's All Notes Off. Every note
    /// message asked for since the connect (an audition, a trajectory or a MIDI playback playing on
    /// through a reconnect) waits for it off the wire ([`Worker::notes_held`]) and goes after the
    /// clearing dump. Whether an EM ATTACK CC clears the bit is unchecked on the synth, so a CC is
    /// not relied on. A hold read after the connect (a PULL) is left as read and refuses an armed
    /// audition until a dump with the bit clear goes out ([`Engine::audition_armed`]).
    fn scrub_holds(&mut self, image: ProgramImage, when: &str) -> ProgramImage {
        let own = self.armed.as_ref().map_or([false; 3], |a| a.held);
        let found: [bool; 3] = std::array::from_fn(|p| image.attack_hold(p as u8) && !own[p]);
        if !found.contains(&true) {
            return image;
        }
        let cleared = (0..3u8).filter(|&p| found[usize::from(p)]).fold(image, |i, p| i.with_attack_hold(p, false));
        tracing::warn!(
            panels = %panels_named(found),
            "{when}: the synth's edit buffer held the attack of these panels (bit 7 of EM ATTACK's high byte), which no armed \
             audition of this process set (a process killed mid-audition leaves one), so their keys would stay silent; a 41h \
             dump with the holds cleared is being requested"
        );
        self.send_raw(&sysex::current_dump_image(self.config.layout.global_channel, &cleared));
        cleared
    }

    /// The demo's synth is in the PS-3300's place.
    #[cfg(any(test, feature = "test-support"))]
    fn in_demo(&self) -> bool {
        self.config.fake_synth.as_ref().is_some_and(FakeSynth::is_demo)
    }

    /// [`Engine::set_demo`] on the worker: connect to the demo's synth as to a port that opened,
    /// or let go of it as a port change lets go of a port. The demo starts from the live patch, so
    /// its edit buffer, adopted at this connect, changes nothing; the real synth's, at the next
    /// connect, is adopted as at any connect.
    #[cfg(any(test, feature = "test-support"))]
    fn demo(&mut self, engine: &Engine, synth: Option<FakeSynth>, now: Instant) -> Result<(), String> {
        if synth.is_some() && self.conn.is_some() {
            let why = "a PS-3300 is connected: play that one, or unplug it first".to_string();
            tracing::warn!("demo synth refused: {why}");
            return Err(why);
        }
        if synth.is_none() && !self.in_demo() {
            return Ok(());
        }
        self.cancel_pulse(engine);
        self.end_armed(Some(engine));
        self.end_auditions();
        self.finish_glide_before_switch(engine);
        self.drop_connect_notes(false);
        for m in self.config.layout.panic_messages() {
            self.send_raw(&m);
        }
        // A scan under way could open a port beside the demo: its result is dropped when it comes.
        self.scanning = None;
        self.last_scan = None;
        self.probe = None;
        let on = synth.is_some();
        self.retire_input(engine, if on { "the demo synth took the PS-3300's place" } else { "the demo synth stopped" });
        self.config.fake_synth = synth;
        engine.update_status(|s| {
            s.demo = on;
            s.connection = if on { ConnectionStatus::Connected { port_name: DEMO_PORT.into() } } else { ConnectionStatus::Disconnected };
            s.mode_detected = false;
            s.midi_input_open = None;
            s.mode_probe_error = None;
            s.audition = None;
            s.device_identity = None;
            s.capabilities = None;
        });
        if on {
            self.connect_baseline = Some(engine.read(Baseline::of));
            self.on_connected(engine, now);
            tracing::info!("demo synth in the PS-3300's place: nothing reaches a real synth until it stops");
        } else {
            self.copy_lost();
            tracing::info!("demo synth stopped; looking for the PS-3300 again");
        }
        engine.touch();
        Ok(())
    }

    /// True when sent bytes reach a synth.
    fn linked(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.config.fake_synth.is_some() {
            return true;
        }
        self.conn.is_some()
    }

    /// Only a hardware connection can verify an edit or read and write program slots.
    fn hardware_linked(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.in_demo() {
            return false;
        }
        self.linked()
    }

    /// Port scans and handover records belong to the hardware route.
    fn hardware_enabled(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if self.in_demo() {
            return false;
        }
        self.config.midi_enabled
    }

    /// Channels a note goes to: one panel's channel in multi-channel mode, else all.
    fn note_targets(&self, panel: Option<u8>) -> Vec<u8> {
        sequencer::note_targets(&self.config.layout, panel)
    }

    fn owned_note(&mut self, owner: u32, bytes: &[u8]) {
        let ch = usize::from(bytes[0] & 15);
        let key = usize::from(bytes[1] & 127);
        let mask = &mut self.owners[ch][key];
        let other = *mask & !owner;
        if bytes[0] & 0xf0 == 0x90 && bytes[2] != 0 {
            *mask |= owner;
        } else if owner == PLAYBACK_OWNER && *mask & PLAYBACK_OWNER == 0 {
            // The logical player can outlive a route. Never send a release for
            // an earlier route's key or for a queued attack lost at reconnect.
            return;
        } else {
            *mask = other;
        }
        if other == 0 { self.send_raw(bytes); }
    }

    fn sustained(&mut self, n: u8, panel: Option<u8>, velocity: Option<u8>) {
        for ch in self.note_targets(panel) {
            let bytes = velocity.map_or_else(|| messages::note_off(ch, n), |v| messages::note_on(ch, n, v));
            self.owned_note(16 << panel.unwrap_or(3), &bytes);
        }
    }

    fn note_on_to(&mut self, note: u8, velocity: u8, panel: Option<u8>) {
        for ch in self.note_targets(panel) {
            self.owned_note(1 << panel.unwrap_or(3), &messages::note_on(ch, note, velocity));
        }
    }

    fn note_off_to(&mut self, note: u8, panel: Option<u8>) {
        for ch in self.note_targets(panel) {
            self.owned_note(1 << panel.unwrap_or(3), &messages::note_off(ch, note));
        }
    }

    /// Route note messages through the current layout and send them.
    fn send_notes(&mut self, msgs: impl IntoIterator<Item = NoteMsg>) {
        let layout = self.config.layout;
        for m in msgs {
            for w in sequencer::encode_note(&layout, m) {
                self.owned_note(PLAYBACK_OWNER, &w);
            }
        }
    }

    /// Stop the trajectory and release the notes it holds. Returns whether one
    /// was running. Call it before the layout changes, so the releases go to
    /// the channels the notes went out on. Its fine stream ends here too, with
    /// no last dump: the CC path catches the synth up with the live patch.
    fn stop_trajectory(&mut self) -> bool {
        self.end_fine(Instant::now());
        if std::mem::take(&mut self.trajectory_queued) {
            self.runner = None;
            self.note_queue.clear();
            self.release_owned_notes(PLAYBACK_OWNER);
            return true;
        }
        let Some(mut r) = self.runner.take() else { return false };
        let offs = r.abort();
        self.send_notes(offs);
        true
    }

    /// End what the engine no longer shows as playing: a trajectory of an older epoch, a MIDI
    /// playback a stop or a newer one ended. A start that is dropped would have ended them as it
    /// began, and its status took theirs away. The status is not touched: it is that of whatever
    /// came since.
    fn end_superseded(&mut self, engine: &Engine) {
        if (self.runner.is_some() || self.trajectory_queued) && self.runner_epoch != engine.playback_epoch.load(Ordering::SeqCst) {
            self.stop_trajectory();
        }
        let from = engine.playback_from.load(Ordering::SeqCst).max(engine.playback_generation.load(Ordering::SeqCst));
        if self.sequence_pending() && self.sequence_generation < from {
            self.stop_sequence();
        }
        engine.touch();
    }

    /// End the fine stream, if one runs, and give its fields back to the CC path: each one is
    /// recorded at the 7-bit value of the last dump, so a CC goes out only where the live patch
    /// has moved past it.
    fn end_fine(&mut self, now: Instant) {
        let Some(s) = self.fine.take() else { return };
        self.scheduler.release_held();
        for (ch, cc, v) in s.last_dump_ccs() {
            self.scheduler.mark_sent(ch, cc, v, now);
        }
        tracing::info!(dumps = s.dumps(), yielded_ticks = s.yielded_ticks(), "fine stream ended");
    }

    /// A fine stream that starts is built on the last dump this worker sent, when there is one, so
    /// its dumps keep the 10-bit values that dump set (a tuned playback's pots).
    fn build_fine_on_last_dump(&mut self) {
        if let (Some(f), Some(image)) = (self.fine.as_mut(), self.last_dump.as_ref()) {
            f.rebase(image.clone());
        }
    }

    /// The beat servo's FINE trim. A running trajectory owns the fine stream, so a trim is
    /// dropped while one plays; a trajectory started during a trim replaces its stream.
    fn trim(&mut self, engine: &Engine, t: TrimCommand, now: Instant) {
        if self.runner.is_some() {
            tracing::warn!("a trajectory is playing: FINE trim command dropped");
            return;
        }
        match t {
            TrimCommand::Start(stream) => {
                self.end_fine(now);
                self.fine = Some(*stream);
                self.build_fine_on_last_dump();
            }
            TrimCommand::Set { panel, cents } => {
                if let Some(f) = self.fine.as_mut() {
                    let mut sound = engine.read(|s| s.semantic());
                    sound.panels[usize::from(panel.min(2))].fine_cents = cents;
                    f.offer(&sound);
                }
            }
            TrimCommand::End => {
                if let Some(f) = self.fine.as_mut() {
                    f.finish();
                }
            }
        }
    }

    /// Release every pending audition now and drop note-ons still waiting
    /// for the swoop. Call it before the layout changes.
    fn end_auditions(&mut self) {
        self.pending_swoop = None;
        self.deferred_notes.clear();
        for (_, n, p) in std::mem::take(&mut self.sustain_offs) {
            self.sustained(n, p, None);
        }
        for (_, n, p) in std::mem::take(&mut self.audition_offs) {
            self.note_off_to(n, p);
        }
    }

    /// The final logical step can leave several spans of note messages waiting for wire budget.
    fn sequence_pending(&self) -> bool {
        self.sequence.is_some() || (!self.trajectory_queued && !self.note_queue.is_empty())
    }

    /// The queue drained or its route closed. Clear the status of a finished player only if
    /// it is still the one shown. A replacement may have published its status already.
    fn finish_note_queue(&mut self, engine: &Engine) {
        if std::mem::take(&mut self.trajectory_queued) {
            if self.runner.is_some() {
                return;
            }
            engine.update_status(|s| {
                if self.runner_epoch == engine.playback_epoch() {
                    s.trajectory = None;
                    s.held_notes.clear();
                    s.held_keys.clear();
                }
            });
        } else if self.sequence.is_none() {
            self.playback_status_over(engine);
        } else {
            return;
        }
        engine.touch();
    }

    /// Release each owned wire key once. Other owners keep their holds.
    fn release_owned_notes(&mut self, owners: u32) {
        for ch in 0..16 {
            for key in 0..128 {
                if self.owners[ch][key] & owners != 0 {
                    self.owned_note(owners, &messages::note_off(ch as u8, key as u8));
                }
            }
        }
    }

    /// Drop unsent attacks and release just the keys playback actually started. A late tick can
    /// have queued both ends of a note. Its off must not silence a key playback never took.
    fn stop_sequence(&mut self) {
        if self.sequence_pending() {
            self.sequence = None;
            self.note_queue.clear();
            self.release_owned_notes(PLAYBACK_OWNER);
        }
        self.drop_pot_moves();
    }

    /// Drop the playback's pot moves still waiting for a dump, and the CC holds that kept them
    /// ahead of the 7-bit path, so a stopped or replaced playback sends no 41h dump over what was
    /// set since. The fine stream's holds are set again; a table's are set at every flush.
    fn drop_pot_moves(&mut self) {
        self.pot_dumps.clear();
        if std::mem::take(&mut self.retune_waits) {
            self.scheduler.release_held();
            if let Some(f) = self.fine.as_ref() {
                self.scheduler.hold(f.held_ccs());
            }
        }
    }

    /// End everything the worker holds on the synth: an armed audition's attack holds (cleared
    /// by dump, so no panel stays silent for the next notes), the trajectory, the MIDI playback
    /// and every audition, then All Notes Off and All Sound Off on the panels' channels and the
    /// Global channel. A PANIC and every exit run it. With no engine (it was dropped) the clearing
    /// dump is the last dump as sent, without the live patch merged in.
    fn release_everything(&mut self, engine: Option<&Engine>) {
        self.end_armed(engine);
        self.stop_trajectory();
        self.stop_sequence();
        self.end_auditions();
        // Notes held for a connect's read never go out after this, nor those still waiting for
        // their tick: All Notes Off covers what their releases would have ended.
        self.drop_connect_notes(self.notes_held.is_some());
        self.owners = [[0; 128]; 16];
        for m in self.config.layout.panic_messages() {
            self.send_raw(&m);
        }
    }

    /// The drop guard's release (`WorkerExit`), on every way the worker ends; says where the All
    /// Notes Off went.
    fn release_on_exit(&mut self) -> Result<PanicSent, PanicFailed> {
        #[cfg(test)]
        if let Some(d) = self.slow_release {
            std::thread::sleep(d);
        }
        let engine = self.engine.upgrade();
        self.finish_pulse(false);
        let linked = self.linked();
        self.send_all_waiting();
        self.release_everything(engine.as_deref());
        self.finish_probe_before_close();
        if let Some(engine) = engine.as_deref() {
            self.show_sent(engine);
        }
        panic_outcome(linked, self.linked())
    }

    /// The drop guard's last step while the engine is there: a note swoop in flight goes to rest
    /// now, as a PANIC puts it ([`Worker::end_swoop`]), and one flush sends its COARSE, since no
    /// tick follows to send it. Without this the live patch and the synth were left mid-glide.
    fn end_swoop_on_exit(&mut self, engine: &Engine) {
        if self.swoop.is_none() {
            return;
        }
        self.end_swoop(engine);
        // A span of its own, as the next grid tick's would have been.
        self.scheduler.begin_span();
        self.flush(engine, Instant::now(), true);
    }

    /// Returns false on shutdown. A program change waiting for its spacing stops the taking: the
    /// commands after it stay in their channel until a grid tick finds it gone, so what they send
    /// reaches the new program and a timed send leaves at the time it reports.
    fn commands(&mut self, engine: &Engine, now: Instant) -> bool {
        while !self.change_waits() {
            let Ok(mut cmd) = self.rx.try_recv() else { break };
            // wake() advanced the grid to the next place before tick().
            // Use the host clock for the actual dequeue, never the tick's
            // nominal time or a shared timestamp for the whole command loop.
            let timing = cmd.traced_notes().and_then(|batch| batch.enqueue).map(|enqueue| note_trace::BatchTiming {
                enqueue, drain: Instant::now(), grid: self.grid.map(|next| next - TICK),
            });
            let mut owner = None;
            let cmd = match cmd {
                Command::Guarded(op, panics, cmd) => {
                    // A guarded policy batch contains an attack. The connect
                    // queues store raw bytes and cannot recheck its operation
                    // at dispatch. Fail before taking ownership or parking
                    // an attack that might sound after the player stops it.
                    if matches!(*cmd, Command::PolicyNotes(..))
                        && (self.notes_held.is_some() || !self.notes_released.is_empty())
                        && self.linked()
                        && panics == engine.panic_count() && op.valid(engine)
                    {
                        op.stop_with_reason("MIDI is still connecting. Wait for the connection to settle and start again.");
                    }
                    if panics != engine.panic_count() || !op.valid(engine) {
                        engine.rejected_starts.fetch_add(1, Ordering::Relaxed);
                        match *cmd {
                            Command::PolicyNotes(msgs, batch) => Command::PolicyReleases(msgs, batch),
                            Command::Play(_, epoch, _) => {
                                engine.send_log.playback_withdrawn();
                                engine.withdraw_trajectory(epoch);
                                self.end_superseded(engine);
                                tracing::warn!("Trajectory cancelled before dispatch");
                                continue;
                            }
                            Command::Sequence(..) => { engine.send_log.playback_withdrawn(); continue; }
                            Command::Timed { sent, .. } => { let _ = sent.send(Err("Cancelled before dispatch".into())); continue; }
                            _ => continue,
                        }
                    } else {
                        owner = Some(op);
                        *cmd
                    }
                }
                other => other,
            };
            let releases_only = matches!(cmd, Command::PolicyReleases(..));
            match cmd {
                Command::Guarded(..) => unreachable!("only the engine attaches an operation"),
                Command::Play(r, epoch, fine) => {
                    // A start takes its epoch before its command goes, so another start, a stop or
                    // a PANIC can come between the two and its command arrive first. Played, this
                    // one's notes would sound with no sound moving and no status to stop them by.
                    if epoch != engine.playback_epoch.load(Ordering::SeqCst) {
                        engine.send_log.playback_withdrawn();
                        tracing::info!("trajectory {} was stopped or replaced before it began, so it does not play", r.name());
                        self.end_superseded(engine);
                        continue;
                    }
                    self.stop_trajectory();
                    // A playback that already ended can still have a move waiting for its dump.
                    self.drop_pot_moves();
                    self.fine = fine.map(|f| *f);
                    if let Some(f) = self.fine.as_mut() {
                        // The dumps keep the runner's clock, the one its values are sampled on.
                        f.start_at(r.started());
                    }
                    self.build_fine_on_last_dump();
                    if self.sequence_pending() {
                        self.stop_sequence();
                        self.playback_status_over(engine);
                        tracing::info!("trajectory started; MIDI file playback stopped");
                    }
                    let mut r = *r;
                    if r.has_panel_notes() && !self.config.layout.multi_channel {
                        // play_trajectory refuses this; the mode can still change before the command lands.
                        r.clear_panels();
                        tracing::warn!("single-channel MIDI mode: trajectory notes aimed at one panel play on all panels");
                    }
                    self.send_log.playback(PlaybackKind::Trajectory, r.name(), r.started(), Duration::from_millis(r.duration_ms()));
                    self.runner = Some(r);
                    self.runner_epoch = epoch;
                }
                Command::Sequence(s, generation) => {
                    if generation < engine.playback_from.load(Ordering::SeqCst) || generation < engine.playback_generation.load(Ordering::SeqCst) {
                        engine.send_log.playback_withdrawn();
                        tracing::info!("MIDI file {} was stopped or replaced before its first note, so it does not play", s.name());
                        self.end_superseded(engine);
                        continue;
                    }
                    self.stop_sequence();
                    if self.stop_trajectory() {
                        engine.update_status(|s| {
                            s.trajectory = None;
                            s.held_notes.clear();
                            s.held_keys.clear();
                        });
                        tracing::info!("MIDI file playback started; trajectory stopped");
                    }
                    self.send_log.playback(PlaybackKind::MidiFile, s.name(), s.started(), Duration::from_millis(s.duration_ms()));
                    self.sequence = Some(*s);
                    self.sequence_generation = generation;
                }
                // The status went with the stop, under the lock that moved the epoch or the
                // generation, and what the worker still plays of an older one writes none, so
                // neither stop touches it: by now it may be that of one started since.
                Command::StopTrajectory(epoch) => {
                    if self.runner_epoch < epoch {
                        self.stop_trajectory();
                        engine.touch();
                    } else {
                        tracing::info!("a trajectory stop was for one before the trajectory playing, which plays on");
                    }
                }
                Command::StopSequence(from) => {
                    if self.sequence_generation < from {
                        self.stop_sequence();
                        engine.touch();
                    } else {
                        tracing::info!("a MIDI file stop was for one before the file playing, which plays on");
                    }
                }
                Command::Pulse(pair) => self.accept_pulse(engine, pair),
                Command::Panic(ack) => {
                    self.cancel_pulse(engine);
                    let linked = self.linked();
                    // A file started after `panic_with` ended the one shown can have come first. The
                    // release ends it too, and its status with it.
                    let playing = self.sequence_pending();
                    let stopped_trajectory = (self.runner.is_some() || self.trajectory_queued).then_some(self.runner_epoch);
                    self.release_everything(Some(engine));
                    if playing {
                        self.playback_status_over(engine);
                    }
                    self.end_swoop(engine);
                    let mut forgotten = Vec::new();
                    engine.update_status(|s| {
                        // panic_with already cleared the old status. Only remove a
                        // newer one if this release actually stopped its runner.
                        // A queued successor needs its original guard start time.
                        if stopped_trajectory == Some(engine.playback_epoch()) {
                            s.trajectory = None;
                        }
                        // `panic_with` ended the file playing then. One started since is next in
                        // the queue and keeps its status.
                        if engine.playback_generation.load(Ordering::SeqCst) < engine.playback_from.load(Ordering::SeqCst) {
                            s.midi_playback = None;
                            s.playback_notes.clear();
                        }
                        s.held_notes.clear();
                        s.held_keys.clear();
                        // A lost note-off would otherwise hold a key for good; a key still down
                        // counts again from its next press.
                        forgotten = s.keyboard_notes_seen.forget_held();
                    });
                    keys_forgotten(engine, &forgotten, PANICKED);
                    engine.touch();
                    let outcome = panic_outcome(linked, self.linked());
                    match &outcome {
                        Ok(_) => tracing::info!("panic: all notes off, trajectory stopped; {}", outcome_says(&outcome)),
                        Err(_) => tracing::warn!("panic: trajectory stopped, notes released; {}", outcome_says(&outcome)),
                    }
                    if let Some(ack) = ack {
                        let _ = ack.send(outcome);
                    }
                }
                Command::Audition { notes, velocity, hold, panel, swoop } => {
                    if let Some(review) = swoop && let Err(why) = self.queue_swoop(engine, review, owner) {
                        tracing::warn!("Audition dropped before dispatch: {why}");
                        engine.rejected_starts.fetch_add(1, Ordering::Relaxed);
                        Self::clear_dropped_audition(engine, &notes);
                        continue;
                    }
                    for n in notes {
                        self.strike_audition(n, velocity, panel, now + hold, swoop.is_some());
                    }
                }
                Command::ArmedAudition { notes, velocity, hold, entries, image } => {
                    // A program change after the engine built `image` makes it the previous
                    // program's: an arming dump on it would load that program back.
                    if let Some(slot) = engine.program_change_pending() {
                        tracing::warn!(
                            program = %slot.label(),
                            "armed audition dropped: the synth changed program and its edit buffer has not been read since"
                        );
                        Self::clear_dropped_audition(engine, &notes);
                        continue;
                    }
                    // A new armed audition first puts back what an earlier one still holds.
                    self.end_armed(Some(engine));
                    let base = match self.last_dump.as_ref() {
                        Some(b) => self.merged(b, &engine.live_patch()),
                        None => self.merged(&image, &engine.live_patch()),
                    };
                    // The engine checked the published copy; an edit buffer read since can carry a
                    // hold, and with this worker's own holds just cleared any hold left is stray.
                    let stray: [bool; 3] = std::array::from_fn(|p| base.attack_hold(p as u8));
                    if stray.contains(&true) {
                        tracing::warn!(panels = %panels_named(stray), "armed audition dropped: {}", stray_hold_refusal(stray));
                        Self::clear_dropped_audition(engine, &notes);
                        continue;
                    }
                    let mut armed = base.clone();
                    for p in 0..3u8 {
                        if entries[usize::from(p)].is_some() {
                            armed = armed.with_attack_hold(p, true);
                        }
                    }
                    self.send_raw(&sysex::current_dump_image(self.config.layout.global_channel, &armed));
                    self.dumped(armed);
                    let strike = now + Duration::from_millis(ARM_LEAD_MS);
                    let lag = Duration::from_millis(ARM_ENTRY_LAG_MS);
                    let clears = (0..3u8).filter_map(|p| entries[usize::from(p)].map(|e| (e.saturating_sub(lag).min(hold), p))).collect();
                    self.armed = Some(Armed { held: entries.map(|e| e.is_some()), strike: Some((strike, notes, velocity, hold)), clears, struck: None });
                }
                Command::Sustain { notes, velocity, hold } => {
                    for (n, panel) in notes {
                        match self.sustain_offs.iter_mut().find(|(_, h, p)| *h == n && *p == panel) {
                            Some(held) => held.0 = now + hold,
                            None => {
                                self.sustained(n, panel, Some(velocity));
                                self.sustain_offs.push((now + hold, n, panel));
                            }
                        }
                    }
                }
                Command::Release(notes) => {
                    for (n, panel) in notes {
                        if let Some(i) = self.sustain_offs.iter().position(|(_, h, p)| *h == n && *p == panel) {
                            self.sustain_offs.remove(i);
                            self.sustained(n, panel, None);
                        }
                    }
                }
                Command::Trim(t) => self.trim(engine, t, now),
                #[cfg(any(test, feature = "test-support"))]
                Command::Demo(synth, answer) => {
                    let _ = answer.send(self.demo(engine, synth, now));
                }
                #[cfg(any(test, feature = "test-support"))]
                Command::SelectPort(name) if self.in_demo() => {
                    tracing::info!(port = ?name, "MIDI port chosen while the demo synth plays; it is looked for once the demo stops");
                    self.config.port_override = name;
                }
                #[cfg(any(test, feature = "test-support"))]
                Command::ReconnectPort if self.in_demo() => {}
                choice @ (Command::SelectPort(_) | Command::ReconnectPort) => {
                    // The port being let go hears the release first: a note held there would get
                    // no note-off once the port is closed, and the next port's connect silences
                    // only the next port. An armed audition's holds are cleared there by dump. A
                    // trajectory or playback goes on, on the next port.
                    self.cancel_pulse(engine);
                    self.end_armed(Some(engine));
                    self.end_auditions();
                    self.finish_glide_before_switch(engine);
                    // Notes held for this port's connect never reach it, and the next port's
                    // connect holds its own.
                    self.drop_connect_notes(false);
                    for m in self.config.layout.panic_messages() {
                        self.send_raw(&m);
                    }
                    self.finish_probe_before_close();
                    if let Command::SelectPort(name) = choice {
                        self.config.port_override = name;
                    }
                    tracing::info!(port = ?self.config.port_override, "MIDI port change: auditions released and All Notes Off sent to the port in use before closing it");
                    self.conn = None;
                    self.retire_input(engine, PORT_CHANGED);
                    self.last_scan = None;
                    // A scan asked for before the change looks for the old port: its result is
                    // dropped when it comes, with any port it opened (`Worker::take_scans`).
                    self.scanning = None;
                    engine.update_status(|s| {
                        s.connection = ConnectionStatus::Disconnected;
                        s.audition = None;
                    });
                }
                Command::SetGlobalChannel(channel) => self.set_global_channel(engine, channel),
                Command::Program(slot) => self.change_program(engine, slot, now, ChangedBy::Caller),
                Command::Pick(slot) => self.change_program(engine, slot, now, ChangedBy::Window),
                Command::VerifyImage(route, reply) => self.verify_image(engine, route, reply, false),
                Command::VerifyProbeImage(route, reply) => self.verify_image(engine, route, reply, true),
                Command::DumpRequest(channel) => {
                    self.rereads = 0;
                    let msg = sysex::current_dump_request(channel.unwrap_or(self.config.layout.global_channel));
                    self.send_raw(&msg);
                }
                Command::ExactEdit(edit, reply) => {
                    let result = self.exact_edit(engine, *edit);
                    if let Err(reason) = &result {
                        tracing::warn!("Exact release refused: {reason}");
                    }
                    let _ = reply.send(result);
                }
                Command::LowBits(sound, reply) => {
                    let _ = reply.send(self.low_bits(engine, &sound));
                }
                Command::SlotRead(route, slot, reply) => {
                    let result = if route != engine.route_generation() || !self.hardware_linked() {
                        Err("Program read refused: connection changed or unavailable".into())
                    } else {
                        let before = self.taken.0;
                        self.wire(&sysex::program_dump_request(self.config.layout.global_channel, slot));
                        self.sent_at(true, 1, before)
                    };
                    let _ = reply.send(result);
                }
                Command::SlotCommit(route, panic, bytes, dispatch, reply) => {
                    let result = if route != engine.route_generation() || !self.hardware_linked() {
                        Err("Program write refused: connection changed or unavailable".into())
                    } else if panic != engine.panic_count() {
                        Err("PANIC cancelled the program write before it was sent".into())
                    } else if !dispatch.claim(Instant::now()) {
                        Err("the program write waited too long or was called back before it was sent".into())
                    } else {
                        let before = self.taken.0;
                        self.wire(&bytes);
                        self.show_sent(engine);
                        self.sent_at(true, 1, before)
                    };
                    let _ = reply.send(result);
                }
                Command::ProgramDumpRequest(slot) => {
                    let msg = sysex::program_dump_request(self.config.layout.global_channel, slot);
                    self.send_raw(&msg);
                }
                Command::CurrentDump(image) => {
                    // The engine built it on the edit buffer as read; the synth's edit buffer as
                    // this worker last knew it (CCs since applied) is the better base.
                    let image = self.merged(self.last_dump.as_ref().unwrap_or(&image), &engine.live_patch());
                    let msg = sysex::current_dump_image(self.config.layout.global_channel, &image);
                    self.send_raw(&msg);
                    self.dumped(image);
                }
                Command::PolicyNotes(msgs, batch) | Command::PolicyReleases(msgs, batch) => {
                    for (i, m) in msgs.iter().enumerate() {
                        if releases_only && !policy_release(m) { continue; }
                        let before = self.taken.0;
                        // Logical panels can share a physical key in single-channel mode.
                        let owner = 512u32 << (m[0] & 15);
                        let wire = self.config.layout.panel_note(*m);
                        let channel = wire[0] & 15;
                        let mask = self.owners[channel as usize][(wire[1] & 127) as usize];
                        let claimed = (m[0] & 0xf0 == 0x90 && m[2] != 0) || mask & owner != 0;
                        let observation = batch.as_ref().and_then(|b| b.slot(i)).map(|slot| {
                            let held = self.linked() && (self.notes_held.is_some() || !self.notes_released.is_empty());
                            (slot, self.send_log.next_message(), held)
                        });
                        if claimed {
                            self.owned_note(owner, &wire);
                        }
                        self.uncounted += self.taken.0 - before;
                        if let Some((slot, number, held)) = observation {
                            use note_trace::{NoteDispatch, NoteReceipt};
                            let dispatch = if !claimed {
                                NoteDispatch::Unowned
                            } else if mask & !owner != 0 {
                                NoteDispatch::Shared
                            } else if held {
                                NoteDispatch::Deferred
                            } else {
                                self.send_log.single_message_since(number, &wire).map_or(NoteDispatch::Unknown, NoteDispatch::Port)
                            };
                            // Each slot belongs to exactly one command and has a single writer.
                            let _ = slot.set((NoteReceipt { channel, dispatch }, timing));
                        }
                    }
                }
                Command::Raw(msgs) => {
                    for m in msgs {
                        self.send_as_given(&m);
                    }
                }
                Command::Timed { msgs, sent } => {
                    let waiting = |w: &Worker| w.notes_held.as_ref().map_or(0, Vec::len) + w.notes_released.len();
                    let (connected, before, waited) = (self.linked(), self.taken.0, waiting(self));
                    let n = msgs.len() as u64;
                    for m in msgs {
                        self.send_as_given(&m);
                    }
                    let held = (waiting(self) - waited) as u64;
                    let left = self.taken.0 - before;
                    self.show_sent(engine);
                    if held > 0 && left + held == n {
                        self.timed_held.push(sent);
                    } else {
                        let _ = sent.send(self.sent_at(connected, n, before));
                    }
                }
                Command::Shutdown => {
                    // The last edit goes out before the release: no tick follows to send it, and a
                    // process that takes the synth next (the GUI at a handover) reads the synth's
                    // edit buffer, which must hold the sound this one left.
                    self.flush_for_stop(engine, now);
                    // However the flush ended: in a connect, or with no synth, it sends nothing.
                    engine.end_pot_writes("the engine shut down first");
                    self.leave_handover(engine);
                    return false;
                }
                #[cfg(test)]
                Command::Fault(TestFault::Panic) => panic!("a test asked the worker to panic in its tick"),
                // By the worker's clock, so a test's clock shows a step that runs long.
                #[cfg(any(test, feature = "test-support"))]
                Command::Fault(TestFault::Block(d)) => self.clock.sleep_until(self.clock.now() + d),
                #[cfg(test)]
                Command::Fault(TestFault::SlowRelease(d)) => self.slow_release = Some(d),
            }
        }
        true
    }

    /// The port scan's part of a grid tick at logical time `now`: take a scan's result once it has
    /// come, and ask for the next scan once [`SCAN_INTERVAL`] has passed with none under way. The
    /// scan runs on its own thread ([`ScanThread`]), so no tick waits on CoreMIDI's list or open.
    fn scan_tick(&mut self, engine: &Engine, now: Instant) {
        self.scan_tick_with(engine, now, Engine::may_open_midi);
    }

    /// [`Worker::scan_tick`] with the MIDI lock's take (`may_open`) given, so a test can act
    /// between the take and the ask.
    ///
    /// With no port open, the live patch is noted before the lock is taken and goes with the ask,
    /// to become the connect's baseline when the result opens a port (`connect_baseline`). From
    /// the take on, `/health` names no refusal and the stdio bridge forwards its calls to this
    /// process, so an edit that comes after the take (while the scan's thread lists the ports, the
    /// port opens, the result waits for a tick and the mode probe reads the synth) is after the
    /// baseline, and the adoption keeps it over the synth's value.
    fn scan_tick_with(&mut self, engine: &Engine, now: Instant, may_open: impl FnOnce(&Engine, Instant) -> bool) {
        self.take_scans(engine, now);
        if !self.hardware_enabled() || self.scanning.is_some() || self.last_scan.is_some_and(|t| now.saturating_duration_since(t) < SCAN_INTERVAL) {
            return;
        }
        let baseline = self.conn.is_none().then(|| engine.read(Baseline::of));
        if !may_open(engine, now) {
            return;
        }
        self.last_scan = Some(now);
        self.ask_scan(baseline, now);
    }

    /// Hand the next scan to the scan's thread, starting it first if there is none. The ask names
    /// the port in use, if any: the thread opens a port when there is none, or when the list no
    /// longer has it. A thread that cannot start, or has ended, leaves this scan undone and says
    /// so; the next scan starts a new one.
    fn ask_scan(&mut self, baseline: Option<Baseline>, now: Instant) {
        self.scan_id += 1;
        let input = mpsc::channel();
        let ask = ScanAsk {
            id: self.scan_id,
            current: self.conn.as_ref().map(|c| c.port_name.clone()),
            wanted: self.config.port_override.clone(),
            incoming: input.0.clone(),
        };
        let scanner = match self.scanner.take() {
            Some(s) => s,
            None => match ScanThread::spawn(self.ports.clone()) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!("the MIDI port scan's thread could not start ({e}); no port is looked for until the next scan, in {} s", SCAN_INTERVAL.as_secs());
                    return;
                }
            },
        };
        if scanner.asks.send(ask).is_err() {
            tracing::warn!("the MIDI port scan's thread has ended; a new one starts at the next scan, in {} s", SCAN_INTERVAL.as_secs());
            return;
        }
        self.scanner = Some(scanner);
        self.scanning = Some(PendingScan { input, id: self.scan_id, baseline, asked: now, warned: false });
    }

    /// Take the scan's result once it has come ([`Worker::scanned`]). A result for a scan no
    /// longer waited for (one asked before a port change) is dropped, and the port it opened, if
    /// any, closes with nothing sent on it. A scan under way for [`SCAN_STUCK`] is named in the
    /// log once: no scan follows it until it returns.
    fn take_scans(&mut self, engine: &Engine, now: Instant) {
        loop {
            let Some(scanner) = self.scanner.as_ref() else { return };
            let done = match scanner.done.try_recv() {
                Ok(done) => done,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    tracing::warn!("the MIDI port scan's thread ended with a scan under way; a new one starts at the next scan");
                    self.scanner = None;
                    self.scanning = None;
                    return;
                }
            };
            match self.scanning.take_if(|p| p.id == done.id) {
                Some(pending) => {
                    if done.opened.is_some() && self.conn.as_ref().is_none_or(|c| !done.ports.contains(&c.port_name)) {
                        (self.incoming_tx, self.incoming_rx) = pending.input;
                        self.came_before.clear();
                    }
                    self.scanned(engine, done, pending.baseline);
                }
                None if done.opened.is_some() => tracing::info!("a port scan asked for before the port change opened a port; it closes unused"),
                None => {}
            }
        }
        if let Some(p) = self.scanning.as_mut()
            && !p.warned
            && now.saturating_duration_since(p.asked) >= SCAN_STUCK
        {
            p.warned = true;
            tracing::warn!(
                "the MIDI port scan has not returned for {} s (CoreMIDI's list or open has not); no port is looked for until it does",
                SCAN_STUCK.as_secs()
            );
        }
    }

    /// A scan's result: the port in use dropped when the list no longer has it, the port the scan
    /// opened taken as the connection, and the status set from the list. A scan that failed (a
    /// panic in the list or the open, caught on its thread) changes nothing and is logged.
    /// `baseline` is the live patch noted before the scan was asked for ([`Worker::scan_tick_with`]).
    fn scanned(&mut self, engine: &Engine, done: ScanDone, baseline: Option<Baseline>) {
        let ScanDone { ports, opened, began, finished, failed, .. } = done;
        if let Some(why) = failed {
            tracing::warn!("the MIDI port scan failed ({why}); the next scan, in {} s, tries again", SCAN_INTERVAL.as_secs());
            return;
        }
        // retire_input publishes Disconnected immediately. Compare to the
        // pre-scan state so an unplug still wakes the window.
        let previous = engine.connection_status();
        if let Some(c) = &self.conn
            && !ports.iter().any(|p| p == &c.port_name)
        {
            tracing::warn!(port = %c.port_name, "PS-3300 unplugged. Edits stay offline until reconnection");
            self.conn = None;
            if opened.is_none() { self.retire_input(engine, "no synth is connected"); }
            engine.invalidate_pulse();
            self.finish_pulse(true);
            // Nothing held for its connect can reach it now; the next connect holds its own.
            self.drop_connect_notes(false);
        }
        match opened {
            Some(port) if self.conn.is_none() => {
                let baseline = baseline.unwrap_or_else(|| engine.read(Baseline::of));
                self.open_port(engine, (began, finished), baseline, port);
            }
            Some(_) => tracing::info!("the port scan opened a port while one is in use; it closes unused"),
            None => {}
        }
        let connection = match &self.conn {
            Some(c) if self.activity.mode_mismatch_suspected(self.config.layout.multi_channel) => {
                ConnectionStatus::SingleChannelWarning { port_name: c.port_name.clone() }
            }
            Some(c) => ConnectionStatus::Connected { port_name: c.port_name.clone() },
            None => ConnectionStatus::Disconnected,
        };
        let changed = previous != connection;
        let probing = self.probe.is_some();
        let mut forgotten = Vec::new();
        engine.update_status(|s| {
            if matches!(connection, ConnectionStatus::Disconnected) {
                // Note-offs sent while the cable was out never arrive.
                forgotten = s.forget_port();
            } else if probing {
                s.mode_detected = false;
            }
            s.available_ports = ports;
            s.connection = connection;
        });
        keys_forgotten(engine, &forgotten, "no synth is connected");
        if changed {
            engine.touch();
        }
    }

    /// Take `port`, which the scan's thread opened, and run the connect on the worker's clock read
    /// here, as the tick takes it: not on the scan's start, nor on the moment the open
    /// returned (`scan`, both on the scan's thread). CoreMIDI's open blocks: on the unit, 2 of 10
    /// app starts logged "PS-3300 connected" 1.4 and 2.8 s after the line before it, and a connect
    /// timed from before the open started the mode probe with its reply wait
    /// ([`crate::mode_probe::REPLY_TIMEOUT`], 1500 ms) already spent: the probe gave up 36 and 309
    /// microseconds after the connect, so the connect's scrub did not run and the MIDI mode stayed
    /// unread. With the open on its own thread a second gap comes after it, from the open's return
    /// to the tick that takes the result (a tick, or more while the worker is held up), and the
    /// probe's request goes out here, so its wait counts from here. The log line says how long the
    /// scan and the open took and how long the result waited.
    ///
    /// `baseline` is the live patch noted before the scan was asked for
    /// ([`Worker::scan_tick_with`]): an edit made since is kept at the adoption.
    fn open_port(&mut self, engine: &Engine, scan: (Instant, Instant), baseline: Baseline, port: Opened) {
        engine.retire_route();
        self.connect_baseline = Some(baseline);
        match port {
            Opened::Port(c) => self.conn = Some(c),
            #[cfg(test)]
            Opened::Pretend => {}
        }
        let (began, returned) = scan;
        let taken = self.clock.now();
        tracing::info!(
            scan_and_open_ms = returned.saturating_duration_since(began).as_millis() as u64,
            waited_ms = taken.saturating_duration_since(returned).as_millis() as u64,
            "MIDI port open; the connect and its mode probe are timed from the tick that took it"
        );
        self.on_connected(engine, taken);
    }

    /// Tests only: a whole scan on the calling thread, with the port list (`list`) and the open
    /// (`open`, true for a port opened) given, so a test can act while the ports are listed. The
    /// baseline is noted before the list, and the result taken as a scan's thread's is
    /// ([`Worker::scanned`]), at `now` for its start and its open's return.
    #[cfg(test)]
    fn scan_with(&mut self, engine: &Engine, now: Instant, list: impl FnOnce() -> Vec<String>, open: impl FnOnce() -> bool) {
        self.last_scan = Some(now);
        let baseline = self.conn.is_none().then(|| engine.read(Baseline::of));
        let ports = list();
        let missing = self.conn.as_ref().is_none_or(|c| !ports.contains(&c.port_name));
        let opened = (missing && open()).then_some(Opened::Pretend);
        self.scanned(engine, ScanDone { id: 0, began: now, finished: now, ports, opened, failed: None }, baseline);
    }

    /// A port just opened (first connect, replug or port change): silence it first, forget the
    /// last device's identity, ask this one who it is, and start the mode probe. The whole patch
    /// goes out again, the fine stream's fields with it.
    ///
    /// All Notes Off and All Sound Off go out before anything else: a note-off sent while the
    /// cable was out never arrived, and a process that died may have left notes held. The
    /// auditions this worker holds are dropped with no note-off of their own (the All Notes Off
    /// ended them), so a drone's next renewal strikes its keys again instead of renewing keys
    /// that no longer sound. A trajectory or MIDI playback plays on; the notes it holds now are
    /// silent until it strikes them again. Their old releases do not follow to this port.
    ///
    /// From here until the probe's first reply is read and any attack hold in it cleared
    /// (`scrub_holds`), or the probe gives up, note messages wait off the wire (`notes_held`).
    /// Requests sent on the last connection are forgotten: their replies never come on this one, and
    /// one that came before and was not read is thrown away. A program change that never left is
    /// dropped, and one that left without its reply is read by the probe (`change_at_connect`).
    ///
    /// The handover record the last process to drive the synth left is read and removed here, at
    /// every connect, so it serves this connect only: used if the probe reads the synth and the
    /// synth still holds its sound, dropped if the probe gives up ([`Worker::probe_step`]).
    fn on_connected(&mut self, engine: &Engine, now: Instant) {
        let route = engine.route_generation();
        let mut forgotten = Vec::new();
        engine.update_status(|s| {
            forgotten = s.forget_port();
            s.midi_input_open = self.conn.as_ref().map(|c| c.has_input());
        });
        keys_forgotten(engine, &forgotten, "a MIDI port was opened");
        self.probe = None;
        self.decoder = WireDecoder::default();
        self.bank_lsb = 0;
        self.discard_fine_return("new connection");
        engine.invalidate_pulse();
        self.finish_pulse(true);
        if let Some(old) = self.handover.take() {
            tracing::info!(name = %old.metadata.name, "the handover record read at the last connect is dropped: a new connect began before its mode probe ended");
        }
        self.handover = self.take_handover();
        // What still waited for its spacing was for the last connection, which is gone (a port
        // unplugged and another opened in one scan): dropped, as a message sent to that port as it
        // went would have been lost, so this connect's All Notes Off goes first.
        if !self.outbox.is_empty() {
            tracing::warn!(
                messages = self.outbox.len(),
                program_change = self.change_waits(),
                "messages waiting for their spacing were for the last connection and are dropped at the connect"
            );
        }
        if std::mem::take(&mut self.change_lost) || self.change_waits() {
            // It never left: what was there before it counts again.
            let _state = engine.state_write();
            if let Some(before) = self.before_change.take() {
                engine.run_writes().also(before.runs);
                self.last_dump = before.copy;
                let mut read = engine.edit_buffer_dump.lock().unwrap_or_else(|e| e.into_inner());
                *read = read.take().or(before.read);
            }
            if let Some(w) = engine.program_wait().as_mut().filter(|w| w.epoch == Some(self.program_epoch)) {
                w.left = false;
            }
        }
        self.outbox.clear();
        if self.config.adopt_edit_buffer {
            self.drop_pots_from_before(engine);
        }
        for m in self.config.layout.panic_messages() {
            self.send_raw(&m);
            if engine.route_generation() != route {
                return;
            }
        }
        self.drop_connect_notes(true);
        self.dump_asks.clear();
        self.verification = None;
        self.late_asks.clear();
        self.rereads = 0;
        self.probe_reply_overdue = false;
        self.audition_offs.clear();
        self.sustain_offs.clear();
        self.owners = [[0; 128]; 16];
        self.deferred_notes.clear();
        self.pending_swoop = None;
        self.swoop = None;
        self.scheduler.reset();
        self.believed = self.last_dump.take();
        self.copy_lost();
        if self.went.is_none() {
            self.went = self.believed.clone();
            self.note_runs_as_it_went(engine);
        }
        self.sent_decoder = WireDecoder::default();
        if let Some(f) = self.fine.as_mut() {
            f.resend();
        }
        self.activity.reset();
        self.send_raw(&sysex::DEVICE_INQUIRY);
        if engine.route_generation() != route {
            return;
        }
        // An edit buffer among them answers a request forgotten above, not one of this connect's. A
        // knob turned before the connect is in the edit buffer the probe reads, or a program picked
        // since took its place: read now, it would pass for an edit made since. A bank select stays,
        // for the program change behind it.
        let adopts = self.config.adopt_edit_buffer;
        let stale = |m: &[u8]| match m {
            [status, cc, _] if status & 0xF0 == 0xB0 => adopts && *cc != ps3300_core::cc::CC_BANK_SELECT_LSB,
            _ => sysex::dump_image(m).is_some_and(|d| d.0.is_none()),
        };
        let unread: Vec<RawIncoming> = self.incoming_rx.try_iter().filter(|(_, m)| !stale(m)).collect();
        self.came_before.extend(unread);
        engine.read(|s| engine.run_writes().follow_load(s.sounds_loaded));
        self.drop_change_that_never_left(engine);
        self.change_at_connect = if self.config.adopt_edit_buffer { engine.program_wait().as_ref().and_then(|w| w.epoch) } else { None };
        self.probe_reads = 0;
        self.start_probe(now);
    }

    /// Pots someone asked for before the connect and that still wait (for a slot write) go the way of
    /// an edit from before it: the synth's take their place, and who asked is told. Those a run or its
    /// stop set, and those asked for over a run's, wait on for [`adopt_at_connect`] to judge: where the
    /// synth still has the run's, they stand.
    fn drop_pots_from_before(&mut self, engine: &Engine) {
        let state = engine.state_write();
        let live = &state.live_patch;
        let since = |f: (CcTarget, u8)| self.connect_baseline.as_ref().is_some_and(|b| b.loaded != state.sounds_loaded || b.patch.get(f.0, f.1) != live.get(f.0, f.1));
        let runs: Vec<(CcTarget, u8)> = engine.run_writes().0.iter().map(|w| (w.target, w.cc)).collect();
        let mut writes = engine.pot_writes();
        writes.keep_waiting(|p, k| {
            let f = (CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k]);
            runs.contains(&f) || since(f)
        });
        self.pots_at_connect = writes.pots;
    }

    /// End the wait of a program change that went to no port, asked for with no synth linked or
    /// still waiting for its spacing as the connect came: the reply to come is the program the synth
    /// has, not the one asked for, and which slot that is no one says.
    fn drop_change_that_never_left(&mut self, engine: &Engine) {
        let mut state = engine.state_write();
        // One with no epoch is still on its way to this worker, and goes out on this connection.
        let Some(wait) = engine.program_wait().take_if(|w| w.epoch.is_some() && !w.left) else { return };
        if state.live_patch.metadata.program_slot == Some(wait.slot) {
            state.live_patch.metadata.program_slot = None;
        }
        tracing::warn!(program = %wait.slot.label(), "the program change reached no synth and is dropped; the synth keeps the program it has");
    }

    /// Begin the mode probe at `now`, or begin it again: the edit buffer was replaced under it, so
    /// neither the pot it nudged nor the value it was to put back is there any more.
    fn start_probe(&mut self, now: Instant) {
        self.retired_reads.clear();
        self.probe_cancelled = false;
        let (probe, msgs) = ModeProbe::start(self.config.layout.global_channel, now);
        self.probe = Some(probe);
        self.send_for_probe(msgs);
    }

    /// Send the mode probe's messages, its request numbered ([`Worker::probe_asked`]).
    fn send_for_probe(&mut self, msgs: Vec<Vec<u8>>) {
        self.probe_asked += 1;
        for m in msgs {
            let ask = sysex::is_current_dump_request(&m).then_some(self.probe_asked);
            self.send_spaced_for(&m, ask, None);
            if self.probe.is_none() {
                return; // the send retired the input
            }
        }
        self.probe_edits = self.edits_sent;
    }

    fn incoming(&mut self, engine: &Engine) {
        let mut touched = false;
        // The mode probe's reply, and whether a dump left since its request, for its next step once
        // all that has come is read: a program picked on the synth right after the reply was made
        // replaces what the step would act on.
        let mut for_probe: Option<(u64, bool, ProgramImage)> = None;
        while let Some((at, bytes)) = self.came_before.pop_front().or_else(|| self.incoming_rx.try_recv().ok()) {
            engine.update_status(|s| s.messages_received += 1);
            if bytes.first() == Some(&sysex::SYSEX_START) {
                if let Some(id) = sysex::parse_identity_reply(&bytes) {
                    let identity = if id.is_ps3300() {
                        format!("Korg PS-3300, firmware {:?}", id.version)
                    } else {
                        format!("manufacturer {:02X?} family {:#x} member {:#x} version {:?}", id.manufacturer, id.family, id.member, id.version)
                    };
                    tracing::info!("device inquiry: {identity}");
                    engine.update_status(|s| {
                        if s.capabilities.as_ref().is_none_or(|old| {
                            old.manufacturer != id.manufacturer || old.family != id.family || old.member != id.member || old.version != id.version
                        }) {
                            *engine.session_tuning.lock().unwrap_or_else(|e| e.into_inner()) = [None; 3];
                        }
                        s.capabilities = Some(Capabilities {
                            identity: identity.clone(),
                            is_ps3300: id.is_ps3300(),
                            manufacturer: id.manufacturer.clone(),
                            family: id.family,
                            member: id.member,
                            version: id.version,
                            raw_reply: bytes.clone(),
                            midi_mode: s.mode_detected.then(|| mode_name(&s.layout)),
                            read_ms: now_ms(),
                        });
                        s.device_identity = Some(identity);
                    });
                    touched = true;
                } else if let Some(m) = sysex::parse_ps3300(&bytes) {
                    // A delayed reply on the previous Global channel cannot prove a backup.
                    if matches!(&m, sysex::Ps3300Exclusive::Program(..) | sysex::Ps3300Exclusive::Status(_))
                        && bytes[2] & 15 != self.config.layout.global_channel
                    {
                        continue;
                    }
                    let mut changed_to = None;
                    let mut new_program = None;
                    // The sound the synth holds now, for the live patch: the reply's with the edits
                    // sent since its request. The mode probe and the raw record read the reply.
                    let mut holds_now = None;
                    // The copy from before the reply takes its place, to tell the edits not sent yet.
                    let copy_before = self.last_dump.clone();
                    if let sysex::Ps3300Exclusive::CurrentProgram(patch) = &m {
                        let channel = bytes[2] & 15;
                        if self.unrelated_read(channel, at) {
                            continue;
                        }
                        let global = channel == self.config.layout.global_channel;
                        if global && self.passive_reply(engine, at, &bytes) {
                            continue;
                        }
                        // The previous program's sound, answering a request sent before a program
                        // change, is not taken: as the copy or the live patch it would be written
                        // into the new slot, or loaded back by the next dump.
                        let check = if global { self.verification.take() } else { None };
                        let mut probe_reply = false;
                        let asked = match self.edit_buffer_reply(engine, channel) {
                            Ok((slot, asked, probe)) => {
                                changed_to = slot;
                                self.rereads = 0;
                                if probe == Some(self.probe_asked) && self.probe.is_some() {
                                    self.probe_reads += 1;
                                    probe_reply = true;
                                }
                                asked
                            }
                            Err(why) => {
                                tracing::info!("an edit buffer from the synth was not taken: {why}");
                                continue;
                            }
                        };
                        // A matching check has no editor side effects. A mismatch is
                        // still a real instrument change and follows the normal read path.
                        if let Some(check) = check
                            && changed_to.is_none() && self.probe.is_none()
                            && at >= check.sent && at - check.sent < crate::mode_probe::REPLY_TIMEOUT
                            && asked == self.edits_sent
                            && let Some((None, image)) = sysex::dump_image(&bytes)
                            && self.last_dump.as_ref() == Some(&image)
                        {
                            let _ = check.reply.send(Ok(image));
                            continue;
                        }
                        // What the synth holds now, low bits included: every dump this worker
                        // builds starts from it, and every CC sent from here on is applied to it
                        // (`follow_cc`). Built on the raw edit buffer instead, a dump put back
                        // low bits a CC had since replaced at the same 7-bit reading. At a connect
                        // (the mode probe runs), a hold no armed audition here set is cleared on
                        // the synth first (`scrub_holds`), and the notes held since the connect
                        // go after it.
                        let route = engine.route_generation();
                        let Some((_, image)) = sysex::dump_image(&bytes) else { continue };
                        if probe_reply {
                            for_probe = Some((self.probe_asked, self.holds_sent.0 > self.probe_edits, image.clone()));
                        }
                        let image = self.with_edits_since(image, asked);
                        holds_now = Some(image.patch());
                        let image = if self.probe.is_some() { self.scrub_holds(image, "connect") } else { image };
                        // Both the clearing dump and the first held note can
                        // close the port. Publish nothing from a retired route.
                        if engine.route_generation() != route {
                            return;
                        }
                        self.release_held_notes("the connect's edit buffer was read, with no attack hold left in it");
                        if engine.route_generation() != route {
                            return;
                        }
                        self.edit_buffer_read(image);
                        let read = ReceivedEditBuffer { raw: bytes.clone(), patch: patch.clone(), received_at: at, received_ms: now_ms() };
                        if changed_to.is_some() {
                            // Recorded with the load below, in one step: from here pots can go by
                            // dump again, and none may be asked for over the old program's sound.
                            new_program = Some(read);
                        } else {
                            engine.record_edit_buffer_dump(read);
                        }
                        // The connect adopts the copy at its probe's end; loaded now, the reply would
                        // show the pot nudged. One that ends a program change's wait is the new
                        // program's sound: it becomes the live patch below, probe or not, before a
                        // slot write can start.
                        if self.probe.is_some() && changed_to.is_none() {
                            continue;
                        }
                    }
                    let mut dump = None;
                    let mut status = None;
                    let note = match m {
                        sysex::Ps3300Exclusive::CurrentProgram(reply) => {
                            let mut patch = holds_now.unwrap_or(reply);
                            let name = if patch.metadata.name.is_empty() { "edit buffer".to_string() } else { patch.metadata.name.clone() };
                            // A run under way takes a new program as the sound to go back to
                            // (`run_goes_on`). Locked before the state.
                            let mut run = changed_to.map(|_| engine.restore_slot());
                            let mut st = engine.state_write();
                            // An edit the synth has not been sent stays in the live patch, over a
                            // PULL's reply, and the next flush sends it: the scheduler takes the
                            // reply's value as the synth's. A program change's reply is a new sound
                            // and replaces it.
                            let unsent = match changed_to {
                                None => engine.unsent_edits(&st.live_patch, copy_before.as_ref(), &self.scheduler),
                                Some(_) => Vec::new(),
                            };
                            self.scheduler.reset();
                            for (ch, cc, v) in patch.implemented_ccs() {
                                self.scheduler.note_incoming(ch, cc, v);
                            }
                            for &(target, cc, v) in &unsent {
                                patch.set(target, cc, v);
                            }
                            // A dump names no slot: the one changed to, else the one already loaded.
                            patch.metadata.program_slot = changed_to.or(st.live_patch.metadata.program_slot);
                            let label = format!("Received from PS-3300: {name}");
                            // A program change brings a new sound; any other dump is the one playing.
                            if let Some(run) = run.as_deref_mut() {
                                let before = st.live_patch.clone();
                                let theirs = self.program_by_hand == Some(st.history.tagged());
                                st.load_program(label, patch);
                                if theirs {
                                    // The person's own sound: there is no earlier one to go back to.
                                    st.history.set_tag(0);
                                }
                                if let Some(read) = new_program.take() {
                                    engine.record_edit_buffer_dump(read);
                                }
                                engine.publish_fine_on_synth(self.last_dump.as_ref(), self.armed.as_ref().map_or([false; 3], |a| a.held), &mut self.ccs_held, false);
                                if self.probe.is_some() {
                                    // The connect goes on from here: an edit since is one on this
                                    // program, and what the synth holds is what it stores.
                                    self.connect_baseline = Some(Baseline::of(&st));
                                    (self.went, self.believed) = (self.last_dump.clone(), None);
                                    self.runs_as_it_went = Default::default();
                                }
                                // Only now: a slot write that found the wait over before the load
                                // would store the old program's sound in the new slot. Under the
                                // state's lock, so a stop finds the wait and the old sound, or
                                // neither. A change asked for since has a wait of its own, which
                                // stands.
                                if engine.program_wait().take_if(|w| w.epoch == Some(self.program_epoch)).is_some() {
                                    run_goes_on(engine, run, &before, &mut st);
                                }
                            } else {
                                st.follow_dump(label, patch);
                            }
                            name_synth_sound(&mut st);
                            drop(st);
                            format!("Received edit buffer ({name})")
                        }
                        sysex::Ps3300Exclusive::Program(slot, patch) => {
                            dump = ReceivedProgram::from_message(bytes.clone(), at, now_ms());
                            format!("Received program {} ({})", slot.label(), patch.metadata.name)
                        }
                        sysex::Ps3300Exclusive::Status(st) => {
                            engine.record_status(at, st);
                            status = Some(st);
                            st.sentence().to_string()
                        }
                    };
                    match status {
                        None => tracing::info!("{note}"),
                        Some(st) if st.is_ack() => tracing::info!("{note} (SysEx {})", st.technical()),
                        Some(st) => tracing::warn!("{note} (SysEx refused: {})", st.technical()),
                    }
                    engine.update_status(|s| s.last_sysex = Some(note));
                    // After the status, so a reader that sees the dump also
                    // sees the SysEx note it produced.
                    if let Some(d) = dump {
                        engine.record_program_dump(d);
                    }
                    touched = true;
                }
                continue;
            }
            match messages::parse(&bytes) {
                Incoming::ControlChange { channel, cc, value } => {
                    self.activity.record(channel, cc);
                    let layout = self.config.layout;
                    if channel == layout.global_channel && cc == ps3300_core::cc::CC_BANK_SELECT_LSB {
                        self.bank_lsb = value;
                    }
                    // The configured layout may still be wrong during detection.
                    // Keep a direct turn of a candidate even when expecting NRPN.
                    let mut incoming_layout = layout;
                    if self.probe.as_ref().is_some_and(|p| p.watches(CcTarget::Panel(channel), cc)) {
                        incoming_layout.multi_channel = true;
                    }
                    let Some((channel, cc, value)) = self.decoder.decode(&incoming_layout, channel, cc, value) else { continue };
                    let Some(target) = HardwarePatch::route_incoming(channel, cc) else { continue };
                    // Turned before this worker's own program change left: the load replaced it, and
                    // an edit made since is not to be lost to it.
                    let replaced = self.last_program_change.is_some_and(|left| at < left);
                    // A run writes the channel volumes up to every tick, inside the echo window, so
                    // there a knob is told from an echo by its value: whatever came in before it, and
                    // after the stop too. The run's own echo taken for a knob would become the
                    // person's setting.
                    let volume = is_volume(target, cc);
                    // So does a phrase write the controls it carries a turn on.
                    let ridden = engine.read(|s| s.ridden().contains(&(target, cc)));
                    let echo = (volume && self.scheduler.echoes_a_volume(cc, value, at))
                        || (ridden && self.scheduler.echoes_a_write(channel, cc, value, at));
                    let under_run = ridden || (volume && engine.read(|s| s.run_going()));
                    if !replaced && volume && under_run {
                        self.scheduler.volume_came_in(cc, value, at, echo);
                    }
                    if replaced || echo {
                        continue;
                    }
                    // Any other knob turned while an agent's job goes on is the person's until the
                    // job ends. The job writes inside the echo window, so there too the knob is told
                    // from an echo by its value.
                    let from_a_job = !under_run && engine.agent_at_work() == Some(true) && !self.scheduler.echoes_a_write(channel, cc, value, at);
                    if under_run
                        || from_a_job
                        || self.scheduler.accept_incoming(channel, cc, at)
                        || (volume && self.veto_return_for_volume(engine))
                    {
                        if target == CcTarget::Mixer {
                            // Logged: a mixer change from the synth's own panel is the one way
                            // an ON switch moves with no edit, and the 2026-12-11 log could not
                            // show whether one came.
                            tracing::info!(cc, value, "mixer control change from the synth");
                        }
                        self.cancel_pulse(engine);
                        self.scheduler.note_incoming(channel, cc, value);
                        let took = {
                            let mut st = engine.state_write();
                            engine.invalidate_probe();
                            st.shown(target, cc, value, at);
                            if st.knob_came_in(target, cc, value) {
                                engine.run_writes().turned(target, cc, value);
                                false
                            } else if st.run_holds(target, cc) && st.live_patch.get(target, cc) == value {
                                // The run's own value, come back late: nobody's setting.
                                false
                            } else {
                                st.set_cc_live(target, cc, value);
                                st.set_by_hand(target, cc);
                                from_a_job && st.hands.take(target, cc)
                            }
                        };
                        if took {
                            let name = ps3300_core::policy::field_name(target, cc);
                            tracing::info!(value, "{name} turned on the synth during an agent's job: it is the person's until the job ends");
                        }
                        // A knob turned on the synth moved its edit buffer: the one copy
                        // follows, so a reader of it and the next dump built on it carry the
                        // knob where it was turned, not the 10-bit value an earlier dump left. The
                        // synth's own value is its pot's reading, which the CC gives to 7 bits;
                        // the copy takes the CC's full-scale value, the reading the CC names, as
                        // for a CC this worker sends (`follow_cc`). A reply still to come may have
                        // been made before the knob moved, so it is laid over that too.
                        self.field_set(target, cc, value, true);
                        // The run's level leaves again if one was on its way as the hand moved.
                        if under_run {
                            self.scheduler.volume_crossed(cc, at);
                        }
                        touched = true;
                    }
                }
                Incoming::ProgramChange { channel, program } if channel == self.config.layout.global_channel => {
                    let slot = ProgramSlot::new(self.bank_lsb.min(15), program.min(15));
                    if self.last_program_change.is_some_and(|left| at < left) {
                        // Picked before this worker's own change left, and read after it: the synth
                        // took ours last, and its request is on its way.
                        tracing::info!(program = %slot.label(), "a program change from the synth came before the one sent, which stands");
                        continue;
                    }
                    self.cancel_pulse(engine);
                    engine.state_write().live_patch.metadata.program_slot = Some(slot);
                    tracing::info!(program = %slot.label(), "program change from the synth");
                    self.read_after_program_change(engine, slot, Instant::now(), ChangedBy::Synth);
                    // The synth sends in order, so any edit buffer that comes after this message
                    // was made after it loaded the program, whichever request it answers. A
                    // request still waiting for its spacing reaches the synth after it too.
                    // The load replaced every edit sent before it, so none of those counts either.
                    let (epoch, edits) = (self.program_epoch, self.edits_sent);
                    for ask in self.late_asks.iter_mut().chain(&mut self.dump_asks) {
                        (ask.epoch, ask.edits) = (epoch, edits);
                    }
                    for w in &mut self.outbox {
                        w.epoch = epoch;
                        w.retry_edits = None;
                    }
                    touched = true;
                }
                Incoming::NoteOn { channel, note, velocity } => {
                    self.cancel_pulse(engine);
                    record_keyboard_note(engine, channel, note, velocity, true, at);
                }
                Incoming::NoteOff { channel, note, velocity } => record_keyboard_note(engine, channel, note, velocity, false, at),
                _ => {}
            }
        }
        while let Some((cc, value)) = self.scheduler.settled_volume(self.clock.now()) {
            let mut st = engine.state_write();
            if st.run_going() {
                // The run has written this volume since, so the synth's copy stands as it is.
                tracing::info!(cc, value, "a mixer volume first taken for an echo was the knob on the synth");
                st.set_cc_live(CcTarget::Mixer, cc, value);
                st.set_by_hand(CcTarget::Mixer, cc);
                touched = true;
            }
        }
        // Not one a program change has since begun again.
        if let Some((_, dump_since, reply)) = for_probe.filter(|p| p.0 == self.probe_asked)
            && let Some(probe) = self.probe.as_mut()
        {
            if dump_since {
                tracing::info!("a dump left as the mode probe waited for its reply; it begins again");
                self.start_probe(Instant::now());
            } else if self.ccs_followed.iter().any(|c| c.edit > self.probe_edits && probe.watches(c.target, c.cc)) {
                // Even a turn within the same CC step can change the actual low bits.
                // Read again before choosing any candidate or writing a restore.
                self.start_probe(Instant::now());
            } else {
                let step = probe.on_image(&reply, self.last_dump.as_ref(), Instant::now());
                self.probe_step(engine, step);
            }
        }
        if touched {
            engine.touch();
        }
    }

    fn trajectory(&mut self, engine: &Engine, now: Instant) {
        let Some(runner) = self.runner.as_mut() else { return };
        let tick = runner.tick(now);
        let name = runner.name().to_string();
        let duration_ms = runner.duration_ms();
        let held = runner.held_notes();
        let held_keys = runner.held_keys();
        // A stop or a new start bumps the epoch before its caller writes a
        // patch or reads the status. Checking the epoch under each lock means
        // this tick lands before that write or not at all.
        let current = || engine.playback_epoch.load(Ordering::SeqCst) == self.runner_epoch;
        {
            let mut st = engine.state_write();
            if current() {
                runner.apply_sound(&mut st, &tick);
                if let Some(f) = self.fine.as_mut() {
                    f.offer(&st.beside_kept_sound(&tick.sound));
                }
            }
        }
        // Keep delayed trajectory messages cancellable until the connect releases them. Subsequent
        // notes join the backlog so a release cannot pass its own attack.
        let waiting = self.notes_held.is_some() || !self.notes_released.is_empty();
        self.trajectory_queued |= waiting && !tick.notes.is_empty();
        engine.update_status(|s| {
            if current() {
                s.held_notes = held;
                s.held_keys = held_keys;
                let started_ms = s.trajectory.as_ref().map_or_else(now_ms, |t| t.started_ms);
                s.trajectory = (!tick.finished || self.trajectory_queued).then_some(TrajectoryProgress {
                    name,
                    progress: tick.progress,
                    elapsed_ms: tick.elapsed_ms,
                    duration_ms,
                    started_ms,
                });
            }
        });
        if self.trajectory_queued {
            self.note_queue.extend(tick.notes);
        } else {
            self.send_notes(tick.notes);
        }
        if tick.finished {
            self.runner = None;
            if let Some(f) = self.fine.as_mut() {
                f.finish();
            }
        }
        engine.touch();
    }

    /// The armed audition's strike and clearing dumps that are due at `now`, the clock's time as
    /// they leave. The strike's notes leave at `now`, and each clear is due its offset after that
    /// moment, not after the strike's deadline: a strike that leaves late (a late tick) takes its
    /// entries with it, so each panel still comes in its entry after the notes.
    fn armed_tick(&mut self, engine: &Engine, now: Instant) {
        let Some(armed) = self.armed.as_mut() else { return };
        let strike = armed.strike.take_if(|s| s.0 <= now);
        if strike.is_some() {
            armed.struck = Some(now);
        }
        let due: Vec<u8> = armed.clears_due().filter(|c| c.0 <= now).map(|c| c.1).collect();
        armed.clears.retain(|c| !due.contains(&c.1));
        if let Some((_, notes, velocity, hold)) = strike {
            for n in notes {
                self.strike_audition(n, velocity, None, now + hold, false);
            }
        }
        if !due.is_empty() {
            self.clear_holds(Some(engine), &due);
        }
        if self.armed.as_ref().is_some_and(|a| a.strike.is_none() && a.clears.is_empty()) {
            self.armed = None;
        }
    }

    /// One dump with these panels' attack holds cleared, on the edit buffer as last sent, with the
    /// live patch merged in while there is an engine to read it from. With no copy of the edit
    /// buffer (a reconnect) no dump goes now, and a running fine stream's next one carries the clear.
    fn clear_holds(&mut self, engine: Option<&Engine>, panels: &[u8]) {
        if let Some(a) = self.armed.as_mut() {
            for &p in panels {
                a.held[usize::from(p)] = false;
            }
        }
        let mut image = match (self.last_dump.as_ref(), engine) {
            (Some(b), Some(e)) => self.merged(b, &e.live_patch()),
            (Some(b), None) => b.clone(),
            (None, _) => {
                if let Some(f) = self.fine.as_mut() {
                    f.clear_holds(panels);
                }
                return;
            }
        };
        for &p in panels {
            image = image.with_attack_hold(p, false);
        }
        self.send_raw(&sysex::current_dump_image(self.config.layout.global_channel, &image));
        self.dumped(image);
    }

    /// End an armed audition now: its strike is dropped and every hold still set is cleared, so no
    /// panel is left silent for the notes that come after.
    fn end_armed(&mut self, engine: Option<&Engine>) {
        let Some(armed) = self.armed.take() else { return };
        let held: Vec<u8> = (0..3u8).filter(|&p| armed.held[usize::from(p)]).collect();
        if !held.is_empty() {
            self.clear_holds(engine, &held);
        }
    }

    /// Take back the status of an audition the worker just dropped, and no other: the status
    /// shows the dropped audition's notes only while no audition accepted since has replaced
    /// it, and an accepted audition's keys are still down, so its status stays.
    fn clear_dropped_audition(engine: &Engine, dropped_notes: &[u8]) {
        engine.update_status(|s| {
            if s.audition.as_ref().is_some_and(|a| a.notes == dropped_notes) {
                s.audition = None;
            }
        });
    }

    // One pending or sounding strike per (key, destination). A swoop can
    // still be waiting for the COARSE flush when another strike arrives.
    fn strike_audition(&mut self, note: u8, velocity: u8, panel: Option<u8>, until: Instant, defer: bool) {
        if let Some(i) = self.audition_offs.iter().position(|&(_, n, p)| (n, p) == (note, panel)) {
            self.audition_offs.remove(i);
            self.finish_audition(note, panel);
        }
        if defer {
            self.deferred_notes.push((note, velocity, panel));
        } else {
            self.note_on_to(note, velocity, panel);
        }
        self.audition_offs.push((until, note, panel));
    }

    // An unsent start has no note to release. Retire it with its deadline
    // so it cannot borrow a later strike's release in send_step.
    fn finish_audition(&mut self, note: u8, panel: Option<u8>) {
        if let Some(i) = self.deferred_notes.iter().position(|&(n, _, p)| (n, p) == (note, panel)) {
            self.deferred_notes.remove(i);
        } else {
            self.note_off_to(note, panel);
        }
    }

    fn auditions(&mut self, now: Instant) {
        let mut i = 0;
        while i < self.sustain_offs.len() {
            if self.sustain_offs[i].0 <= now {
                let (_, n, p) = self.sustain_offs.swap_remove(i);
                self.sustained(n, p, None);
            } else { i += 1; }
        }
        let due: Vec<(u8, Option<u8>)> = self.audition_offs.iter().filter(|(t, ..)| *t <= now).map(|(_, n, p)| (*n, *p)).collect();
        if due.is_empty() {
            return;
        }
        self.audition_offs.retain(|(t, ..)| *t > now);
        for (n, p) in due {
            self.finish_audition(n, p);
        }
    }

    /// Advance the MIDI playback: apply due control changes to the live patch
    /// (the scheduler sends them, inside its budget) and queue due notes.
    fn sequence_tick(&mut self, engine: &Engine, now: Instant) {
        let Some(player) = self.sequence.as_mut() else { return };
        let tick = player.tick(now);
        let at = |ms| player.started() + Duration::from_millis(ms);
        let served_due = tick.first_control_ms.zip(tick.last_control_ms).map(|(first, last)| (at(first), at(last)));
        let held = player.held_keys();
        let started_ms = engine.status.read().unwrap_or_else(|e| e.into_inner()).midi_playback.as_ref().map_or_else(now_ms, |p| p.started_ms);
        let progress = TrajectoryProgress {
            name: player.name().to_string(),
            progress: tick.progress,
            elapsed_ms: tick.elapsed_ms,
            duration_ms: player.duration_ms(),
            started_ms,
        };
        // The write lock only on a tick that has something due.
        let due = !tick.controls.is_empty() || !tick.ccs.is_empty();
        let changed = due && {
            let mut st = engine.state_write();
            // Read under the lock, as a trajectory's tick reads its epoch: a stop moves it before
            // its caller writes a sound, so this tick lands before that write or not at all.
            let over = engine.playback_from.load(Ordering::SeqCst) > self.sequence_generation;
            let changed = !over && sequencer::apply_controls(&mut st, player, |ch, cc, from, to| self.scheduler.step(ch, cc, from, to));
            drop(st);
            self.served = (Wake { controls: tick.control_steps, ccs: tick.ccs.len() as u32, ..Default::default() }, served_due);
            changed
        };
        self.pot_dumps.extend_from_slice(&tick.pot_dumps);
        self.note_queue.extend(tick.notes);
        let generation = self.sequence_generation;
        engine.update_status(|s| {
            // A panic or a trajectory clears midi_playback, and a new playback replaces it with
            // its own and a new generation, before its command reaches this worker. A tick in
            // between must not bring a stopped playback back, nor clear or rename the new one's
            // status: only the playback of the current generation writes it.
            if engine.playback_generation.load(Ordering::SeqCst) != generation {
                return;
            }
            let running = (!tick.finished || !self.note_queue.is_empty()) && s.midi_playback.is_some();
            s.midi_playback = running.then_some(progress);
            s.playback_notes = if running { held } else { Vec::new() };
        });
        if tick.finished {
            self.sequence = None;
        }
        if tick.finished || changed {
            engine.touch();
        }
    }

    /// A grid tick's output. It begins the tick's 10 ms span: the CC budget is whole again, less what
    /// the mode probe put its pot back with earlier in this tick (`put_back_this_tick`), and the note
    /// budget less what a connect's release sent then (`notes_released_this_tick`). Then the send step
    /// ([`Worker::send_step`]).
    fn send_tick(&mut self, engine: &Engine, now: Instant) {
        self.scheduler.begin_span();
        let put_back = std::mem::take(&mut self.put_back_this_tick);
        self.scheduler.spend(put_back.div_ceil(self.config.layout.messages_per_panel_cc()));
        self.notes_spent = std::mem::take(&mut self.notes_released_this_tick);
        self.send_step(engine, now, true);
    }

    /// One send step, at a grid tick or a wake between ticks (`grid` false), on what the span's
    /// budgets have left, in the order the sequencer gives steps at equal times: note-offs of keys
    /// already sounding, then the control changes (one flush), then the other notes. The tuning
    /// buffer relies on it: a pot moving in the tick a note ends must reach the wire after that
    /// note-off (`ps3300_core::adaptive::retuned_while_held`). Offs past the span's note budget
    /// wait for a later step and so still follow this step's control changes. Nothing while a
    /// program change waits for its spacing: the wake that sends it runs the step. While a pot move
    /// waits for the next grid tick's dump (`retune_waits`, [`Worker::flush`]) the queued notes
    /// wait too, so a note the move tunes does not sound at the pitch it replaces; they keep their
    /// order and leave after that dump, less than a tick late.
    fn send_step(&mut self, engine: &Engine, now: Instant, grid: bool) {
        if self.change_waits() {
            return;
        }
        // Keep playback notes in their own queue through the connect's hold and release. If an
        // attack entered the mixed wire queue, Stop could no longer withdraw it, and a sustain
        // sharing that key would already have lost its own attack to playback.
        let left = |spent: usize| MAX_NOTE_MESSAGES_PER_TICK.saturating_sub(spent);
        let draining = self.sequence.is_none() && !self.note_queue.is_empty();
        self.notes_spent += self.send_released_notes(left(self.notes_spent));
        let connecting = self.notes_held.is_some() || !self.notes_released.is_empty();
        if !connecting && left(self.notes_spent) > 0 {
            // As in an ordinary trajectory tick, notes precede the patch flush, in order.
            self.notes_spent += if self.trajectory_queued {
                self.send_queued_notes_within(left(self.notes_spent))
            } else {
                self.send_queued_releases(left(self.notes_spent))
            };
        }
        let glide = self.begin_pending_glide(engine, now);
        self.flush(engine, now, grid);
        if let Some(batch) = glide {
            self.check_attack(engine, batch);
        }
        for (n, v, p) in std::mem::take(&mut self.deferred_notes) {
            if self.audition_offs.iter().any(|&(_, key, target)| (key, target) == (n, p)) {
                self.note_on_to(n, v, p);
            }
        }
        if !connecting && !self.trajectory_queued && !self.retune_waits && left(self.notes_spent) > 0 {
            self.notes_spent += self.send_queued_notes_within(left(self.notes_spent));
        }
        if draining && self.note_queue.is_empty() {
            self.finish_note_queue(engine);
        }
        // Through a connect's mode probe the pots stay those of the live patch, for a run that sets
        // some meanwhile to go back to: the synth's may be ones a run left there as the link went,
        // with the probe's own nudge among them.
        let keep_pots = self.probe.is_some() && engine.pots_on_synth(0).is_some();
        engine.publish_fine_on_synth(self.last_dump.as_ref(), self.armed.as_ref().map_or([false; 3], |a| a.held), &mut self.ccs_held, keep_pots);
    }

    /// Send the queued note-offs that may go ahead of the control changes, at most `budget` wire
    /// messages; returns the wire messages used.
    fn send_queued_releases(&mut self, budget: usize) -> usize {
        if self.note_queue.is_empty() || budget == 0 {
            return 0;
        }
        let layout = self.config.layout;
        let wire = sequencer::drain_releases(&mut self.note_queue, &layout, budget);
        for w in &wire {
            self.owned_note(PLAYBACK_OWNER, w);
        }
        wire.len()
    }

    #[cfg(test)]
    fn send_queued_notes(&mut self) {
        self.send_queued_notes_within(MAX_NOTE_MESSAGES_PER_TICK);
    }

    /// Send queued notes within `budget` wire messages, the first note whole whatever it costs
    /// ([`sequencer::take_notes`]); returns the wire messages used.
    fn send_queued_notes_within(&mut self, budget: usize) -> usize {
        if self.note_queue.is_empty() {
            return 0;
        }
        let layout = self.config.layout;
        let wire = sequencer::drain_notes(&mut self.note_queue, &layout, budget);
        for w in &wire {
            self.owned_note(PLAYBACK_OWNER, w);
        }
        wire.len()
    }

    /// Start (or restart) the swoop: every panel's COARSE jumps to its resting
    /// value plus the offset. A restart keeps the resting values it already has.
    fn start_swoop(&mut self, engine: &Engine, review: SwoopReview, now: Instant) -> Result<(), String> {
        let mut st = engine.state_write();
        let wire = review.check(engine, self, &st)?;
        let spec = review.spec;
        let loaded = st.sounds_loaded;
        let base: [u8; 3] = std::array::from_fn(|p| {
            let live = st.live_patch.get(CcTarget::Panel(p as u8), SG_COARSE);
            match &self.swoop {
                Some(a) if a.loaded == loaded && a.wrote[p] == Some(live) && a.still_ours(self.last_dump.as_ref(), p) => a.base[p],
                _ => live,
            }
        });
        let mut wrote = [None; 3];
        for (p, w) in wrote.iter_mut().enumerate() {
            let v = swoop_cc(base[p], spec.offset_at(0));
            st.set_cc_live(CcTarget::Panel(p as u8), SG_COARSE, v);
            *w = Some(v);
        }
        drop(st);
        self.swoop = Some(ActiveSwoop { start: now, spec, loaded, base, wrote, wire });
        engine.touch();
        Ok(())
    }

    /// Glide COARSE back toward rest. A panel whose COARSE someone else moved
    /// mid-glide (a preset load, the GUI, the agent) is left alone.
    fn swoop_tick(&mut self, engine: &Engine, now: Instant) {
        let Some(a) = self.swoop.as_mut() else { return };
        let elapsed = now.saturating_duration_since(a.start).as_millis() as u64;
        let done = elapsed >= a.spec.time_ms;
        let offset = a.spec.offset_at(elapsed);
        let mut st = engine.state_write();
        let hands = st.hands.on(Instant::now());
        let mut moved = false;
        for p in 0..3 {
            let Some(w) = a.wrote[p] else { continue };
            let target = CcTarget::Panel(p as u8);
            let live = st.live_patch.get(target, SG_COARSE);
            if a.loaded != st.sounds_loaded || live != w || !a.still_ours(self.last_dump.as_ref(), p)
                || hands.iter().any(|h| h.target == target && h.cc == SG_COARSE)
            {
                tracing::info!(panel = p + 1, "Leaving COARSE alone after a player or program edit during the glide");
                a.wrote[p] = None;
                continue;
            }
            let v = if done { a.base[p] } else { swoop_cc(a.base[p], offset) };
            if v != live {
                st.set_cc_live(target, SG_COARSE, v);
                moved = true;
            }
            a.wrote[p] = Some(v);
        }
        drop(st);
        if done {
            self.swoop = None;
        }
        if moved {
            engine.touch();
        }
    }

    /// Put COARSE back at rest now (panic).
    fn end_swoop(&mut self, engine: &Engine) {
        self.deferred_notes.clear();
        if let Some(mut a) = self.swoop.take() {
            a.start = Instant::now() - Duration::from_millis(a.spec.time_ms);
            self.swoop = Some(a);
            self.swoop_tick(engine, Instant::now());
        }
    }

    fn probe_replaced(&self, probe: &ModeProbe) -> bool {
        self.holds_sent.0 > self.probe_edits || self.ccs_followed.iter().any(|c| {
            c.edit > self.probe_edits && probe.is_probe_pot(c.target, c.cc)
        })
    }

    /// Commands precede incoming traffic in a tick. Look ahead for a turn,
    /// a program selection or a contrary readback before retiring a probe.
    /// Preserve pending events in order for a Global change. Running the
    /// normal handler here could start another nudge during shutdown.
    fn cancel_probe(&mut self, probe: ModeProbe) -> ProbeStep {
        const LIMIT: usize = 256;
        self.came_before.extend(self.incoming_rx.try_iter().take(LIMIT));
        let mut decoder = self.decoder.clone();
        let layout = WireLayout { multi_channel: true, ..self.config.layout };
        let replaced = self.probe_replaced(&probe) || self.came_before.len() >= LIMIT
            || self.came_before.iter().any(|(_, bytes)| {
                match messages::parse(bytes) {
                    Incoming::ProgramChange { channel, .. } => channel == layout.global_channel,
                    Incoming::ControlChange { channel, cc, value } => decoder.decode(&layout, channel, cc, value)
                        .is_some_and(|(p, cc, _)| probe.is_probe_pot(CcTarget::Panel(p), cc)),
                    _ => matches!(sysex::dump_image(bytes), Some((None, image)) if !probe.holds_nudge(&image)),
                }
            });
        probe.cancel(replaced)
    }

    /// A voluntary close still owns the old port. Restore only there, before
    /// dropping it. A failed send retires the route and ends the sequence.
    fn finish_probe_before_close(&mut self) {
        let Some(probe) = self.probe.take() else { return };
        if let ProbeStep::GaveUp { restore, .. } = self.cancel_probe(probe) {
            for msg in restore {
                if !self.linked() {
                    break;
                }
                self.wire(&msg);
            }
        }
    }

    /// The mode probe's clock at `now`: a reply overdue makes it give up. The step it gives is
    /// always a give-up with its request unanswered, so a reply that comes after is the probe's,
    /// late (`probe_reply_overdue`, [`Worker::edit_buffer_reply`]). The requests still unanswered
    /// count as late from the give-up on ([`Worker::late_asks`]): the probe's waited its whole
    /// reply wait, and every reply that came while it ran was read. Left to expire on their
    /// own (a request's wait counts from when it left, a moment after the probe's starts), a reply
    /// in that moment after the give-up would pair with the probe's request and be taken. Dropped
    /// instead, a program change after the give-up would take the probe's late reply, the old
    /// program's sound, for the answer to its own request.
    fn probe_tick(&mut self, engine: &Engine, now: Instant) {
        if let Some(probe) = self.probe.as_ref()
            && let Some(mut step) = probe.on_tick(now)
        {
            if self.probe_replaced(probe) && let ProbeStep::GaveUp { restore, .. } = &mut step {
                restore.clear();
            }
            self.late_asks.append(&mut self.dump_asks);
            self.probe_reply_overdue = true;
            self.probe_step(engine, step);
        }
    }

    fn probe_step(&mut self, engine: &Engine, step: ProbeStep) {
        if self.probe_cancelled {
            return;
        }
        let route = engine.route_generation();
        let (restore, connected) = match step {
            ProbeStep::Send(msgs) => return self.send_for_probe(msgs),
            ProbeStep::Detected { multi_channel, restore, edit_buffer } => (restore, Some((Ok(multi_channel), edit_buffer))),
            ProbeStep::Unconfirmed { reason, edit_buffer } => (vec![], Some((Err(reason), edit_buffer))),
            // A missing mode confirmation doesn't invalidate a sound we did
            // read. Otherwise the freshly reset scheduler flushes the old
            // editor over the instrument as soon as the probe ends.
            ProbeStep::GaveUp { reason, restore }
                if self.config.adopt_edit_buffer && self.probe_reads != 0 && self.last_dump.is_some() =>
            {
                let patch = self.last_dump.as_ref().expect("matched edit buffer").patch();
                (restore, Some((Err(reason), Box::new(patch))))
            }
            ProbeStep::GaveUp { reason, restore } => {
                engine.update_status(|s| s.mode_probe_error = Some(reason));
                engine.touch();
                tracing::warn!(reason, multi_channel = self.config.layout.multi_channel, "MIDI mode not detected; keeping the configured mode");
                if self.notes_held.is_some() {
                    tracing::warn!(
                        "no edit buffer was read at the connect, so an attack hold a killed process left in it can be neither seen \
                         nor cleared, and a panel it holds stays silent; notes go out from here on"
                    );
                }
                self.release_held_notes("the mode probe gave up before any edit buffer came");
                if let Some(left) = self.handover.take() {
                    let why = handover_dropped(self.probe_reads, reason);
                    tracing::info!(name = %left.metadata.name, "the handover record read at this connect is dropped: {why}");
                    #[cfg(test)]
                    self.handovers_dropped.push(why);
                }
                self.connect_baseline = None;
                self.change_at_connect = None;
                (self.went, self.believed) = (None, None);
                (restore, None)
            }
        };
        // In the mode it found, or the copy, which follows what leaves as that mode reads it, misses
        // the pot put back. The rest of the change waits: what holds notes stops on the old layout
        // ([`Worker::set_multi_channel`]).
        let was = self.config.layout.multi_channel;
        self.config.layout.multi_channel = connected.as_ref().map_or(was, |d| d.0.unwrap_or(was));
        self.put_back_this_tick += restore.len();
        for m in restore {
            self.send_raw(&m);
            if engine.route_generation() != route {
                self.config.layout.multi_channel = was;
                return;
            }
        }
        self.config.layout.multi_channel = was;
        self.probe = None;
        if let Some((mode, edit_buffer)) = connected {
            if let Ok(multi_channel) = mode {
                self.set_multi_channel(engine, multi_channel);
            }
            // Ending notes on the old layout can itself lose the port.
            if engine.route_generation() != route {
                return;
            }
            // What the synth holds now is the worker's one copy of its edit buffer: the
            // probe's last read, with every CC since applied, the probe's own restore and a knob
            // turned on the synth while the probe ran among them. The probe's first read is a stand-in
            // that misses both; it is used only when the copy is gone.
            let synth = match self.last_dump.as_ref() {
                Some(copy) => copy.patch(),
                None => {
                    tracing::warn!("no copy of the edit buffer is kept after the mode probe; the probe's first read stands in for it");
                    (*edit_buffer).clone()
                }
            };
            let left = self.handover.take();
            let (went, believed) = (self.went.take(), self.believed.take());
            if self.config.adopt_edit_buffer {
                let ends = LinkEnds {
                    synth: self.last_dump.as_ref(),
                    went: went.as_ref(),
                    believed: believed.as_ref(),
                    went_runs: Some(&self.runs_as_it_went),
                    pots: Some(&self.pots_at_connect),
                    by_hand: self.program_by_hand.filter(|_| self.change_at_connect == Some(self.program_epoch)),
                };
                adopt_at_connect(engine, synth.clone(), left, self.connect_baseline.take(), &ends);
                if let Some(epoch) = self.change_at_connect.take() {
                    // After the load, for a slot write that finds the wait over.
                    engine.program_wait().take_if(|w| w.epoch == Some(epoch));
                }
            }
            engine.update_status(|s| {
                s.mode_detected = mode.is_ok();
                s.mode_probe_error = mode.err();
                let name = mode.is_ok().then(|| mode_name(&s.layout));
                if let Some(c) = s.capabilities.as_mut() {
                    c.midi_mode = name;
                }
            });
            match mode {
                Ok(multi_channel) => tracing::info!(mode = if multi_channel { "multi-channel" } else { "single-channel (NRPN)" }, "MIDI mode detected"),
                Err(reason) => tracing::warn!(reason, "edit buffer read, keeping the configured MIDI mode"),
            }
            // Only what differs from the synth's real edit buffer goes out.
            self.scheduler.reset();
            for (ch, cc, v) in synth.implemented_ccs() {
                self.scheduler.note_incoming(ch, cc, v);
            }
            self.activity.reset();
            engine.touch();
        }
    }

    /// Switch the wire layout's MIDI mode. Everything holding notes across a
    /// change is stopped first, while the layout is still the old one: those
    /// notes went out on the old mode's channels, so their releases must too,
    /// and panel routing does not hold in single-channel mode. That is a MIDI
    /// playback, a trajectory, and pending auditions (their releases and any
    /// note-ons still waiting for the swoop).
    fn set_multi_channel(&mut self, engine: &Engine, multi_channel: bool) {
        if multi_channel != self.config.layout.multi_channel {
            let route = engine.route_generation();
            self.stop_note_holders(engine, "MIDI mode changed");
            if engine.route_generation() != route {
                return;
            }
        }
        self.config.layout.multi_channel = multi_channel;
        self.scheduler.set_budget(crate::scheduler::tick_budget(&self.config.layout));
        let layout = self.config.layout;
        engine.update_status(|s| s.layout = layout);
    }

    /// The playback this worker had is over: take its status away, and leave that of one started
    /// since, whose command is still in the queue.
    fn playback_status_over(&self, engine: &Engine) {
        engine.update_status(|s| {
            if engine.playback_generation.load(Ordering::SeqCst) == self.sequence_generation {
                s.midi_playback = None;
                s.playback_notes.clear();
            }
        });
    }

    /// Stop everything holding notes, on the layout in use now, before that layout changes
    /// (`what` says how, for the log): a MIDI playback, a trajectory, an armed audition and pending
    /// auditions (their releases and any note-ons still waiting for the swoop).
    fn stop_note_holders(&mut self, engine: &Engine, what: &str) {
        // Drain policy keys using their old physical destinations before remapping.
        self.release_owned_notes(POLICY_OWNERS);
        self.cancel_pulse(engine);
        if self.sequence_pending() {
            self.stop_sequence();
            self.playback_status_over(engine);
            tracing::warn!("{what} during MIDI file playback; playback stopped");
        }
        if self.stop_trajectory() {
            engine.update_status(|s| {
                s.trajectory = None;
                s.held_notes.clear();
                s.held_keys.clear();
            });
            tracing::warn!("{what} during a trajectory; trajectory stopped");
        }
        self.end_armed(Some(engine));
        if !self.audition_offs.is_empty() || !self.sustain_offs.is_empty() || !self.deferred_notes.is_empty() {
            self.end_auditions();
            engine.update_status(|s| s.audition = None);
            tracing::warn!("{what} while auditioning; held notes released");
        }
        self.finish_glide_before_switch(engine);
        // Earlier batches from a connect may already be sounding. A PANIC on the next command
        // can miss the old Global channel, so finish releases now, at most once per wire key.
        if !self.notes_released.is_empty() {
            let (connected, before) = (self.linked(), self.taken.0);
            let mut released = [[false; 128]; 16];
            let mut dropped = false;
            let mut count = 0;
            for m in std::mem::take(&mut self.notes_released) {
                if !matches!(m.as_slice(), [0x80..=0x8f, 0..=127, _] | [0x90..=0x9f, 0..=127, 0]) {
                    dropped = true;
                    continue;
                }
                let key = &mut released[usize::from(m[0] & 15)][usize::from(m[1])];
                if std::mem::replace(key, true) {
                    dropped = true;
                    continue;
                }
                self.wire(&m);
                count += 1;
            }
            let result = if dropped { Err(format!("Unsent notes were dropped because the {what}")) } else { self.sent_at(connected, count, before) };
            self.answer_timed_held(result);
        }
    }

    /// Switch the Global channel to `channel` (zero-based). As for a MIDI mode change
    /// ([`Worker::set_multi_channel`]), what holds notes is stopped first, while the layout is
    /// still the old one: the mixer, program changes and, with Multi-channel MIDI off, every panel
    /// edit and note went out on the old Global channel, so their releases go there too. A CC
    /// already sent is not sent again; the next change of each leaves on the new channel. A
    /// half-read NRPN and the incoming traffic the mode check counts were for the old channel and
    /// are forgotten.
    fn set_global_channel(&mut self, engine: &Engine, channel: u8) {
        let (old, channel) = (self.config.layout.global_channel, channel & 0x0F);
        if channel == old {
            return;
        }
        engine.retire_route();
        self.stop_note_holders(engine, "Global channel changed");
        self.outbox.retain(|w| !sysex::is_current_dump_request(&w.bytes));
        let now = self.clock.now();
        self.retired_reads.retain(|&(_, sent)| now.saturating_duration_since(sent) < LATE_REPLY_WAIT);
        for ask in self.late_asks.drain(..).chain(self.dump_asks.drain(..)) {
            self.retired_reads.push_back((ask.channel, ask.left));
        }
        self.verification = None;
        self.probe_reply_overdue = false;
        if self.notes_held.is_some() {
            // Nothing from this connect has sounded yet.
            self.drop_connect_notes(false);
        }
        if let Some(probe) = self.probe.take() {
            // Respect a more recent dump or a hand on the probe pot.
            let step = self.cancel_probe(probe);
            self.probe_step(engine, step);
            self.probe_cancelled = true;
        }
        self.config.layout.global_channel = channel;
        self.decoder = WireDecoder::default();
        self.sent_decoder = WireDecoder::default();
        self.activity.reset();
        self.scheduler.set_budget(crate::scheduler::tick_budget(&self.config.layout));
        let layout = self.config.layout;
        engine.update_status(|s| {
            s.layout = layout;
            s.mode_detected = false;
            s.mode_probe_error = None;
            s.last_sysex = None;
            if let Some(c) = s.capabilities.as_mut() {
                c.midi_mode = None;
            }
        });
        engine.touch();
        tracing::info!(from = old + 1, to = channel + 1, "Global MIDI channel changed; what held notes was released on the old channel");
    }

    /// Under a measured pot law table every pot move leaves by 41h dump, never by CC (the flush
    /// holds every TEMPERAMENT CC from the scheduler): the table is read at the 10-bit values
    /// dumps set, and the synth's map from a CC to its 10-bit value (`codec::cc_to_ten_bit`) is
    /// measured on FINE and pot A only, not on each pot. The dump is
    /// built as [`Worker::pot_dump_image`] builds it under the curve and carries the playback's
    /// pot moves due and the pots callers asked for at 10 bits ([`Engine::write_pots`]), each at
    /// its value. A pot the live patch moved with no 10-bit value asked for (an undo, a preset, a
    /// knob drag) goes at the full-scale value of its CC reading, which the table reads too, at
    /// most every [`POT_FOLLOW_EVERY`]. There is no CC fallback:
    ///
    /// - While a slot write runs nothing goes; the moves and the writes wait for it and go in the
    ///   first dump after it.
    /// - With no edit buffer read there is no image to build on; the moves wait, and the synth is
    ///   asked for its edit buffer every [`EDIT_BUFFER_ASK_EVERY`] until it arrives.
    fn table_pot_dump_image(&mut self, engine: &Engine, writing: bool, now: Instant) -> Option<(ProgramImage, HardwarePatch, bool)> {
        let asked = !self.pot_dumps.is_empty() || engine.pot_writes_pending();
        if writing {
            if asked {
                tracing::debug!(moves = self.pot_dumps.len(), "a slot write is running: the pot moves wait for it");
            }
            return None;
        }
        let prev = self.last_dump.clone().or_else(|| engine.edit_buffer_image());
        if prev.is_none() && self.fine.is_none() {
            if asked && self.edit_buffer_asked.is_none_or(|t| now.saturating_duration_since(t) >= EDIT_BUFFER_ASK_EVERY) {
                self.edit_buffer_asked = Some(now);
                tracing::info!(moves = self.pot_dumps.len(), "no edit buffer read: the pot moves wait for it, and the synth is asked for it");
                let msg = sysex::current_dump_request(self.config.layout.global_channel);
                self.send_raw(&msg);
            }
            return None;
        }
        let mut fine: [Option<u16>; 3] = [None; 3];
        let (want, acks, live, owned) = {
            let mut st = engine.state_write();
            let writes = engine.take_pot_writes(&st.live_patch);
            let owned = self.pot_dumps.is_empty() && self.fine.is_none()
                && writes.by.is_some_and(|t| t.0 == engine.restore_tickets.load(Ordering::SeqCst));
            let mut want: [[Option<u16>; 12]; 3] = [[None; 12]; 3];
            for d in std::mem::take(&mut self.pot_dumps) {
                let p = usize::from(d.panel.min(2));
                for (k, &x) in d.pots.iter().enumerate() {
                    want[p][k] = Some(x);
                    // This dump takes the move, unless a value a caller asked for takes its place.
                    if writes.pots[p][k].is_none() {
                        self.scheduler.carried(ps3300_core::cc::PANEL_CHANNELS[p], ps3300_core::cc::panel::TEMPERAMENT[k]);
                    }
                }
                if d.fine.is_some() {
                    fine[usize::from(d.panel.min(2))] = d.fine;
                }
            }
            // Only what the live patch does not read yet: naming a pot the run asked for here would
            // make it the player's own.
            let new = |st: &SynthEngineState, ccs: Vec<(CcTarget, u8, u8)>| -> Vec<(CcTarget, u8, u8)> {
                ccs.into_iter().filter(|&(t, cc, v)| st.live_patch.get(t, cc) != v).collect()
            };
            // A move's FINE goes in the same dump, at 10 bits, never by CC (`fine_into_dump`).
            let fine_ccs: Vec<(CcTarget, u8, u8)> =
                (0..3).filter_map(|p| fine[p].map(|x| (CcTarget::Panel(p as u8), ps3300_core::cc::panel::SG_FINE, sysex::tenbit_to_cc(x)))).collect();
            let fine_ccs = new(&st, fine_ccs);
            st.set_ccs_live(&fine_ccs);
            for (p, pots) in writes.pots.iter().enumerate() {
                for (k, x) in pots.iter().enumerate() {
                    if x.is_some() {
                        want[p][k] = *x;
                    }
                }
            }
            let ccs: Vec<(CcTarget, u8, u8)> = (0..3)
                .flat_map(|p| (0..12).filter_map(move |k| want[p][k].map(|x| (CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k], sysex::tenbit_to_cc(x)))))
                .collect();
            let ccs = new(&st, ccs);
            st.set_ccs_live(&ccs);
            // This dump merges all live fields. Observe setup on this
            // same snapshot, before the merge can erase the low bits. The player's
            // pot can share it, and the return it then retires has to be counted.
            if st.run_going() {
                let mut runs = engine.run_writes();
                runs.follow_load(st.sounds_loaded);
                self.observe_run_fine(engine, &st, &runs, None);
            }
            (want, writes.waiters, st.live_patch.clone(), owned)
        };
        self.pot_acks.extend(acks);
        // A waiter counts on its own: with every pot it asked for edited since, back to where the
        // synth has them (an undo), no pot is left to send and it would wait for good.
        let wanted = want.iter().any(|p| p.iter().any(Option::is_some)) || fine.iter().any(Option::is_some) || !self.pot_acks.is_empty();
        let reading = |img: &ProgramImage, p: usize, k: usize| img.ten_bit(CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k]).map(sysex::tenbit_to_cc);
        let moved = prev.as_ref().is_some_and(|img| {
            (0..3).any(|p| (0..12).any(|k| want[p][k].is_none() && reading(img, p, k) != Some(live.get(CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k]))))
        });
        let follow_due = moved && self.pots_followed.is_none_or(|t| now.saturating_duration_since(t) >= POT_FOLLOW_EVERY);
        if !wanted && !follow_due {
            return None;
        }
        for (p, pots) in want.iter().enumerate() {
            let ch = ps3300_core::cc::PANEL_CHANNELS[p];
            for (k, x) in pots.iter().enumerate() {
                if let Some(x) = x {
                    self.scheduler.mark_sent(ch, ps3300_core::cc::panel::TEMPERAMENT[k], sysex::tenbit_to_cc(*x), now);
                }
            }
        }
        let mut image = match (self.fine.as_ref(), prev) {
            (Some(f), _) => f.image(&live),
            (None, Some(b)) => {
                let mut sound = live.clone();
                sound.metadata.name.clear();
                b.with_patch(&sound)
            }
            (None, None) => return None,
        };
        for (p, pots) in want.iter().enumerate() {
            for (k, x) in pots.iter().enumerate() {
                if let Some(x) = x {
                    image.set_ten_bit(CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k], *x);
                }
            }
        }
        self.fine_into_dump(&fine, &mut image, now);
        if moved {
            self.pots_followed = Some(now);
        }
        if let Some(f) = self.fine.as_mut() {
            f.rebase(image.clone());
        }
        engine.touch();
        Some((image, live, owned && !moved))
    }

    /// Put each panel's FINE a pot move carries (`PotDump::fine`) into `image` at 10 bits, and
    /// record its 7-bit reading as sent, so the flush's drain does not send the CC the live patch
    /// now reads and put FINE back on the 7-bit grid behind the dump. The live patch takes the
    /// reading before this ([`sequencer::apply_controls`] and `set_ccs_live`).
    fn fine_into_dump(&mut self, fine: &[Option<u16>; 3], image: &mut ProgramImage, now: Instant) {
        for (p, x) in fine.iter().enumerate() {
            if let Some(x) = *x {
                image.set_ten_bit(CcTarget::Panel(p as u8), ps3300_core::cc::panel::SG_FINE, x);
                self.scheduler.carried(ps3300_core::cc::PANEL_CHANNELS[p], ps3300_core::cc::panel::SG_FINE);
                self.scheduler.mark_sent(ps3300_core::cc::PANEL_CHANNELS[p], ps3300_core::cc::panel::SG_FINE, sysex::tenbit_to_cc(x), now);
            }
        }
    }

    /// The one 41h dump for the playback's pot moves due (`TimedControl::pot_dump`). It is built as
    /// the fine stream builds its dumps: the image the last dump left (the running fine stream's,
    /// else the last dump this worker sent, else the edit buffer read from the synth) with the live
    /// patch merged in, and then each moved panel's 12 pots set at 10 bits, so only those pots
    /// change. Moves due at one wake share one dump: the image is cumulative, so a dump per move
    /// would only repeat the earlier ones. At most one dump for the moves leaves in a 10 ms span: a
    /// move due at a wake between ticks goes in that wake's dump when no 41h has left in the span
    /// yet; after one has, it waits in `pot_dumps` and the next grid tick's dump carries it, with
    /// any moves due then ([`Worker::flush`]). The pots go into the live patch at
    /// their 7-bit reading and are recorded as sent, so no CC repeats them. The record cannot be
    /// dropped for pots the dump left between steps: with none, this flush's drain sends the
    /// changed readings as CCs ahead of the dump and records them anyway, and a record dropped
    /// after the dump lets the next tick's CC put the pot back on the 7-bit grid behind it. So a
    /// later write of the same reading sends no CC either, and a caller that means the pots to
    /// sound their readings sends them again as given: every MCP tool's pitch write goes through
    /// `Ps3300McpServer::write_pitch`, which does, and calibrate_tuning and replay_session send
    /// `on_grid_ccs` before their takes. Under the curve, while a slot write runs or with no edit
    /// buffer read, no dump is built and the live patch's pots go by CC; under a measured table
    /// [`Worker::table_pot_dump_image`] builds the dump and the moves wait instead. With the image
    /// comes the live patch it was built from, for the CCs of the same flush.
    fn pot_dump_image(&mut self, engine: &Engine, writing: bool, now: Instant) -> Option<(ProgramImage, HardwarePatch, bool)> {
        if engine.pot_law.table() {
            return self.table_pot_dump_image(engine, writing, now);
        }
        let due = std::mem::take(&mut self.pot_dumps);
        if due.is_empty() {
            return None;
        }
        if writing {
            tracing::info!(moves = due.len(), "a slot write is running: the pot moves go by CC");
            return None;
        }
        let base = match self.fine.as_ref() {
            Some(_) => None,
            None => match self.last_dump.take().or_else(|| engine.edit_buffer_image()) {
                Some(b) => Some(b),
                None => {
                    tracing::info!(moves = due.len(), "no edit buffer read: the pot moves go by CC");
                    return None;
                }
            },
        };
        let mut fine: [Option<u16>; 3] = [None; 3];
        let live = {
            let mut st = engine.state_write();
            for d in &due {
                let mut ccs: Vec<(CcTarget, u8, u8)> = (0..12)
                    .map(|k| (CcTarget::Panel(d.panel.min(2)), ps3300_core::cc::panel::TEMPERAMENT[k], sysex::tenbit_to_cc(d.pots[k])))
                    .collect();
                if let Some(x) = d.fine {
                    fine[usize::from(d.panel.min(2))] = Some(x);
                    ccs.push((CcTarget::Panel(d.panel.min(2)), ps3300_core::cc::panel::SG_FINE, sysex::tenbit_to_cc(x)));
                }
                st.set_ccs_live(&ccs);
            }
            st.live_patch.clone()
        };
        for d in &due {
            let ch = ps3300_core::cc::PANEL_CHANNELS[usize::from(d.panel.min(2))];
            for (k, &x) in d.pots.iter().enumerate() {
                self.scheduler.carried(ch, ps3300_core::cc::panel::TEMPERAMENT[k]);
                self.scheduler.mark_sent(ch, ps3300_core::cc::panel::TEMPERAMENT[k], sysex::tenbit_to_cc(x), now);
            }
        }
        let mut image = match (self.fine.as_ref(), base) {
            (Some(f), _) => f.image(&live),
            (None, Some(b)) => {
                let mut sound = live.clone();
                sound.metadata.name.clear();
                b.with_patch(&sound)
            }
            (None, None) => return None,
        };
        for d in &due {
            for (k, &x) in d.pots.iter().enumerate() {
                image.set_ten_bit(CcTarget::Panel(d.panel.min(2)), ps3300_core::cc::panel::TEMPERAMENT[k], x);
            }
        }
        self.fine_into_dump(&fine, &mut image, now);
        if let Some(f) = self.fine.as_mut() {
            f.rebase(image.clone());
        }
        self.last_dump = Some(image.clone());
        engine.touch();
        Some((image, live, false))
    }

    /// How many TEMPERAMENT pots under a table still wait for a dump to carry them
    /// ([`Worker::table_pot_dump_image`]): asked for at 10 bits, moved by a playback, or read
    /// otherwise by the live patch than by the copy. 0 under the curve, where they go by CC, and
    /// with no edit buffer read, where no dump can be built.
    fn pots_waiting(&self, engine: &Engine) -> usize {
        let Some(copy) = self.last_dump.clone().or_else(|| engine.edit_buffer_image()).filter(|_| engine.pot_law.table()) else { return 0 };
        let live = engine.live_patch();
        let writes = engine.pot_writes.lock().unwrap_or_else(|e| e.into_inner());
        let differs = |p: usize, k: usize| !copy.holds(CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k], pot_reading(&live, p, k));
        (0..3)
            .flat_map(|p| (0..12).map(move |k| (p, k)))
            .filter(|&(p, k)| writes.pots[p][k].is_some() || self.pot_dumps.iter().any(|d| usize::from(d.panel.min(2)) == p) || differs(p, k))
            .count()
    }

    /// A shutdown's last flush: every edit the synth does not have yet goes out, one tick's budget
    /// at a time with a [`TICK`] between, as the ticks would have sent them, for at most
    /// [`STOP_FLUSH_WAIT`]. Pots that go by dump are counted with the CCs ([`Worker::pots_waiting`]):
    /// one turned within [`POT_FOLLOW_EVERY`] of the last dump, or held by a slot write, is waited
    /// for too. A single flush sent one tick's budget and dropped the rest, so a whole
    /// program loaded just before a stop reached the synth in part, and the window that took the
    /// synth next read a sound no process had made.
    ///
    /// How it ends: everything is out; the bound, with what is left logged; the link is
    /// gone (a port that fails a send closes in `wire`, and with no synth the sends reach nothing);
    /// a connect's mode probe is running (the flush sends nothing until it ends, and the next
    /// process reads the synth). A stop that comes meanwhile (a second shutdown, a signal's
    /// `stop_all`) waits for this worker's one end, which the bound keeps inside
    /// [`WORKER_STOP_WAIT`]; commands sent meanwhile are not read, as the worker ends after it. A
    /// panic in a flush ends the worker through its drop guard, which releases as on every way out.
    ///
    /// The events the other jobs list and why they apply here or not:
    /// - A field edited during the flush (a call still running on the engine, the window's knob):
    ///   applies. Each pass reads the live patch again, so an edit made before the last pass goes
    ///   out with the rest; one made after it does not, and the handover record written next
    ///   carries it, so the next connect finds the synth one field off and does not use the record.
    ///   Tested mid-run (`an_edit_made_during_the_shutdown_flush_goes_out`).
    /// - The window taking control (`lost_control`, the lease and its PANIC): does not apply. It is
    ///   an MCP session's check against this engine's lease, and the window that takes the synth at
    ///   a handover is another process with an engine of its own. A PANIC sent to this engine
    ///   meanwhile is a command, not read before the worker ends; the release on the way out sends
    ///   the same All Notes Off and All Sound Off.
    /// - A trajectory, MIDI file or audition running or starting: does not apply. No tick runs
    ///   during the flush, so none moves on, a start is a command not read, and the release on the
    ///   way out ends what ran.
    fn flush_for_stop(&mut self, engine: &Engine, now: Instant) {
        let deadline = Instant::now() + STOP_FLUSH_WAIT;
        let mut at = now;
        loop {
            // Each pass is a span of its own: the first at the grid tick that took the shutdown,
            // the next a TICK after the one before.
            self.scheduler.begin_span();
            self.flush(engine, at, true);
            let (left, pots) = (self.scheduler.pending(), self.pots_waiting(engine));
            if left + pots == 0 || self.probe.is_some() || !self.linked() {
                return;
            }
            if Instant::now() + TICK > deadline {
                tracing::warn!(
                    left,
                    pots,
                    slot_write = engine.slot_write_busy.load(Ordering::SeqCst),
                    "the shutdown's flush reached its {} ms bound with CCs or pots unsent; the synth keeps its old values for them",
                    STOP_FLUSH_WAIT.as_millis()
                );
                return;
            }
            std::thread::sleep(TICK);
            at = Instant::now();
        }
    }

    /// At a shutdown, after the last flush: leave the live patch for the process that drives the
    /// synth next ([`handover_path`]), which takes its name, virtual cables and program slot at its
    /// connect if the synth still holds its sound ([`adopt_at_connect`]). The synth holds the sound
    /// but none of those. Only an engine that drove a synth writes one: MIDI asked for (so never a
    /// test's or an offline engine's, which would write beside the real lock) and a synth linked.
    /// A failed write is logged and the stop goes on: the next process then keeps its own name,
    /// cables and slot.
    fn leave_handover(&self, engine: &Engine) {
        if !self.hardware_enabled() || !self.linked() {
            return;
        }
        let path = handover_path(&self.config.midi_lock);
        let patch = engine.live_patch();
        let written = serde_json::to_vec(&patch).map_err(|e| e.to_string()).and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string()));
        match written {
            Ok(()) => tracing::info!(
                name = %patch.metadata.name,
                cables = patch.virtual_cables.len(),
                slot = ?patch.metadata.program_slot.map(|s| s.label()),
                path = %path.display(),
                "left the live patch for the next process to drive the synth"
            ),
            Err(e) => tracing::warn!(path = %path.display(), "the live patch was not left for the next process ({e}); it keeps its own name, cables and slot"),
        }
    }

    /// The record the last process to drive the synth left ([`Worker::leave_handover`]), read and
    /// removed, so it serves one connect at most: a later connect in this process keeps this
    /// process's own cables. `None` without MIDI asked for (an offline engine or a test never reads
    /// the real one), when there is none, and when it cannot be read, which is logged. It is read
    /// as a preset file is ([`ps3300_core::preset::parse_lenient_with`]): a key this build's types
    /// refuse (a cord field another build wrote) is dropped with a warn line naming it, and the
    /// rest of the record is used.
    fn take_handover(&self) -> Option<HardwarePatch> {
        if !self.hardware_enabled() {
            return None;
        }
        let path = handover_path(&self.config.midi_lock);
        let bytes = std::fs::read(&path).ok()?;
        if let Err(e) = std::fs::remove_file(&path) {
            tracing::warn!(path = %path.display(), "the handover record was read and could not be removed ({e}); the next connect reads it again");
        }
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(e) => {
                tracing::warn!(path = %path.display(), "the handover record is not text ({e}); not used");
                return None;
            }
        };
        match ps3300_core::preset::parse_lenient_with::<HardwarePatch>(text, &handover_schema()) {
            Ok((patch, dropped)) => {
                for key in dropped {
                    tracing::warn!(path = %path.display(), "the handover record's {key} dropped, a key this build does not take; the rest of the record is used");
                }
                Some(patch)
            }
            Err(e) => {
                tracing::warn!(path = %path.display(), "the handover record is not a patch ({e}); not used");
                None
            }
        }
    }

    /// Send the CCs the span's budget has left ([`OutputScheduler::drain_in_span`]), then at most
    /// one 41h dump: the fine stream's when one is due (built on the pot moves, which rebased it),
    /// else the playback's pot moves' (`pot_dump_image`). The stream's fields are held from the CC
    /// path while it runs; while a slot write runs no dump goes out and the fields and pots go by
    /// CC (see [`crate::fine_stream`]). Each CC sent sets its field in the last dump and the
    /// stream's base ([`Worker::follow_cc`]). The fine stream steps at grid ticks alone (`grid`):
    /// its rate is a whole number of ticks, and a wake between ticks leaves its holds as the last
    /// tick set them.
    ///
    /// At most one 41h dump leaves in a 10 ms span for the pot moves (`dump_in_span`). A wake
    /// between ticks after any 41h has left in its span (the grid tick's, an earlier wake's retune,
    /// an armed audition's arm or clear, a command's) builds none: the pot moves due stay in
    /// `pot_dumps`, their pots (and FINE, when a move carries it) held from the CC path so no 7-bit
    /// CC runs ahead of the dump, and the next grid tick's dump carries them, merged with the fine
    /// stream's when one is due then (`retune_waits`). The grid tick's own flush always sends what
    /// is due. While a slot write runs nothing waits: no dump is built and the curve's moves go by
    /// CC, the table's wait for the write as before.
    fn flush(&mut self, engine: &Engine, now: Instant, grid: bool) {
        if self.probe.is_some() {
            return;
        }
        let writing = engine.slot_write_busy.load(Ordering::SeqCst);
        // While a slot write runs no dump is built at all, so nothing waits on the span's.
        let hold_dump = !grid && self.dump_in_span && !writing;
        if !hold_dump && std::mem::take(&mut self.retune_waits) {
            // The moves that waited go now, in this flush's dump or, while a slot write runs, by
            // CC: their pots' holds go. The holds that stay are set again: the fine stream's here
            // (and at a grid tick below), the table's after the dump is built.
            self.scheduler.release_held();
            if let Some(f) = self.fine.as_ref().filter(|_| !writing) {
                self.scheduler.hold(f.held_ccs());
            }
        }
        let mut step = Step::Idle;
        if let Some(f) = self.fine.as_mut().filter(|_| grid) {
            if writing {
                f.yield_tick();
                self.scheduler.release_held();
                if f.is_finishing() {
                    step = Step::Done;
                }
            } else {
                self.scheduler.hold(f.held_ccs());
                step = f.tick(now);
            }
        }
        if step == Step::Done {
            self.end_fine(now);
        }
        // One copy of the live patch for the dump and the CCs. The CCs leave first: read again for
        // them, the patch could have an edit that the dump behind them puts back.
        let read = Instant::now();
        let built = if hold_dump { None } else { self.pot_dump_image(engine, writing, now) };
        let mut reassert = Vec::new();
        let (pot_dump, live, kept, returning, owned) = match built {
            Some((image, live, owned)) => {
                let kept = engine.kept_for_reply(&live);
                (Some(image), live, kept, false, owned)
            }
            None => engine.read(|s| {
                {
                    let mut runs = engine.run_writes();
                    runs.follow_load(s.sounds_loaded);
                    if s.run_going() {
                        self.observe_run_fine(engine, s, &runs, Some(&mut reassert));
                    }
                }
                // A stop after this snapshot leaves this flush sending the
                // last policy tick. The next flush reads the restored CCs.
                (None, s.live_patch.clone(), engine.kept_for_reply(&s.live_patch), !s.run_going(), false)
            }),
        };
        #[cfg(test)]
        if let Some(edit) = self.in_flush.as_mut() {
            edit(engine);
        }
        if hold_dump && !self.pot_dumps.is_empty() {
            self.retune_waits = true;
            let waiting: Vec<(u8, u8)> = self
                .pot_dumps
                .iter()
                .flat_map(|d| {
                    let ch = ps3300_core::cc::PANEL_CHANNELS[usize::from(d.panel.min(2))];
                    ps3300_core::cc::panel::TEMPERAMENT.iter().map(move |&cc| (ch, cc)).chain(d.fine.map(|_| (ch, ps3300_core::cc::panel::SG_FINE)))
                })
                .collect();
            self.scheduler.hold(waiting);
        }
        if engine.pot_law.table() {
            // Pots leave by dump alone under a table (`table_pot_dump_image`); held again every
            // flush, since a fine stream's end or a slot write releases every hold.
            self.scheduler.hold(all_pot_ccs());
        }
        for (ch, cc, v) in live.implemented_ccs().filter(|c| !kept.contains(&(c.0, c.1))) {
            self.scheduler.stage_value(ch, cc, v, reassert.contains(&(ch, cc)));
        }
        let dump = match (step, self.fine.as_ref()) {
            (Step::Dump, Some(f)) => Some(f.image(&live)),
            _ => None,
        };
        let layout = self.config.layout;
        // Stamped with the clock as they leave, not the tick's logical time, which a late tick
        // trails: the echo guard measures its 40 ms from here against arrivals on the clock.
        let msgs = self.scheduler.drain_in_span(self.clock.now());
        let connected = self.linked();
        let mut n = 0;
        // The CCs that left: a port that closes part way takes none of the rest.
        let mut went = Vec::with_capacity(msgs.len());
        for m in msgs {
            let (wire, taken) = (layout.encode(m), self.taken.0);
            let parts = wire.len() as u64;
            for b in wire {
                self.send_raw(&b);
            }
            n += parts;
            if !connected || self.taken.0 - taken == parts {
                went.push(m);
            }
        }
        if !went.is_empty() {
            let left = Instant::now();
            let mut log = engine.cc_sent.lock().unwrap_or_else(|e| e.into_inner());
            for m in &went {
                log[usize::from(m[0] & 0x0F)][usize::from(m[1] & 0x7F)] = Some((m[2], left));
            }
        }
        if self.scheduler.pending() == 0 {
            *engine.all_sent.lock().unwrap_or_else(|e| e.into_inner()) = Some(read);
        }
        if let Some(image) = dump.or(pot_dump) {
            let (connected, before) = (self.linked(), self.taken.0);
            self.send_raw(&sysex::current_dump_image(layout.global_channel, &image));
            n += 1;
            let sent = self.sent_at(connected, 1, before);
            // Sing's own tuning dump may precede the last queued CC.
            // Keep the guarded return for the next ordinary grid flush.
            if owned && sent.is_ok() {
                self.remember_dump(image);
            } else {
                self.dumped(image);
            }
            for ack in self.pot_acks.drain(..) {
                let _ = ack.send(sent.clone());
            }
        }
        if grid && returning && self.fine_return.is_some() {
            self.return_fine(engine);
        }
        // Offline, count every edit applied to the live patch.
        if !connected {
            self.uncounted += n;
        }
        // For a connect to tell a level of a run's from the synth's own volume. A port that closed
        // under this flush may not have taken them.
        if self.linked() {
            let held = self.scheduler.volumes_held();
            if engine.read(|s| s.levels_on_synth_after(held).is_some()) {
                // Read again under the write: a run can start or stop between the two.
                let mut st = engine.state_write();
                st.levels_on_synth = st.levels_on_synth_after(held).unwrap_or(st.levels_on_synth);
            }
        }
        self.show_sent(engine);
    }
}

/// What a message sent as given does to the synth's edit buffer, as far as the worker's last
/// dump (the image its next 41h starts from) is concerned.
#[derive(Debug, PartialEq)]
enum EditBufferEffect {
    /// The edit buffer is as the last dump left it.
    Keeps,
    /// The edit buffer now holds exactly this image: a 41h sent as given.
    Becomes(Box<ProgramImage>),
    /// It may differ from any image the worker knows: a program change, or SysEx it cannot read.
    Unknown,
}

/// A program change loads a stored program. A 41h replaces the edit buffer with its image. A 4Dh
/// stores a slot (`write_program`); whether the synth also loads that slot into its edit buffer
/// is not measured, and either way the panels should go on sounding the pots the last dump sent,
/// so it keeps the last dump, as a universal message (the Device Inquiry) does. Any other SysEx
/// is unknown.
/// Why `m` may not go out through [`Engine::send_probe_messages`], or `None` when it may: a
/// note-off (8nh), note-on (9nh), poly aftertouch (Anh), control change (Bnh) or pitch bend
/// (Enh) of three bytes, or a channel aftertouch (Dnh) of two, with every data byte under 80h.
pub fn probe_message_refusal(m: &[u8]) -> Option<String> {
    let Some(&status) = m.first() else { return Some("an empty message".into()) };
    let len = match status & 0xF0 {
        0x80 | 0x90 | 0xA0 | 0xB0 | 0xE0 => 3,
        0xD0 => 2,
        0xC0 => return Some(format!("{m:02X?} is a program change, which replaces the edit buffer under test")),
        _ => return Some(format!("{m:02X?} is not a channel voice message the probe sends")),
    };
    if m.len() != len {
        return Some(format!("{m:02X?} has {} bytes; status {status:02X}h takes {len}", m.len()));
    }
    m[1..].iter().any(|b| *b > 0x7F).then(|| format!("{m:02X?} has a data byte over 7Fh"))
}

/// Panel `p` (0 LEFT to 2 RIGHT) as the tools number it, with its name.
fn panel_name(p: usize) -> String {
    let name = ["LEFT", "CENTER", "RIGHT"].get(p).copied().unwrap_or("?");
    format!("panel {} ({name})", p + 1)
}

/// The panels whose flag is set, named, joined with "and".
fn panels_named(set: [bool; 3]) -> String {
    (0..3).filter(|&p| set[p]).map(panel_name).collect::<Vec<_>>().join(" and ")
}

/// Why an armed audition is refused while the worker's copy holds an attack hold no armed audition
/// of this process set, and what clears it.
fn stray_hold_refusal(stray: [bool; 3]) -> String {
    format!(
        "the synth's edit buffer, as this process last read or sent it, holds the attack of {} (bit 7 of EM ATTACK's high byte) \
         and no armed audition of this process set it, so keys struck there stay silent. Sending the patch again does not clear \
         it: a patch carries no hold. A 41h dump with the bit clear does, and the workstation sends one at every connect: \
         reconnect the synth (choose its MIDI port again, or restart the workstation), then try again. Nothing was sent.",
        panels_named(stray)
    )
}

/// Why the handover record goes unused when the connect's mode probe gives up, after reading
/// `reads` edit buffers, for `reason` ([`ProbeStep::GaveUp`]). The record is checked against the
/// synth's sound only as the connect adopts that sound ([`adopt_at_connect`]), and a give-up
/// adopts nothing, so what the line says turns on what was read: with no reply, the sound was not
/// read at all; with a reply, it was read and the mode was not found.
fn handover_dropped(reads: u32, reason: &str) -> String {
    match reads {
        0 => format!("the mode probe gave up with no edit buffer read ({reason}), so the synth's sound was not read to check the record against"),
        n => format!(
            "the mode probe read the synth's edit buffer {n} time{} and then gave up ({reason}), so the MIDI mode is unknown and the \
             connect adopts nothing; the record is checked against the synth's sound only as the connect adopts it, and that sound \
             was read but not compared",
            if n == 1 { "" } else { "s" }
        ),
    }
}

/// What the banner calls a sound read from the synth: its program slot and name ("A-05: Strings"),
/// the slot alone when the dump has no name, and "Synth edit buffer" (with the name, when there is
/// one) when no slot is known.
pub fn synth_sound_title(slot: Option<ProgramSlot>, name: &str) -> String {
    let name = name.trim();
    match (slot, name.is_empty()) {
        (Some(s), false) => format!("{}: {name}", s.label()),
        (Some(s), true) => s.label(),
        (None, false) => format!("Synth edit buffer: {name}"),
        (None, true) => "Synth edit buffer".to_string(),
    }
}

/// Name the live patch, just loaded from the synth, on the banner ([`synth_sound_title`]), and
/// clear what the banner said about the sound before it: its description and its cord notes.
fn name_synth_sound(st: &mut SynthEngineState) {
    let m = &st.live_patch.metadata;
    st.assistant_banner.patch_name = synth_sound_title(m.program_slot, &m.name);
    st.assistant_banner.rationale.clear();
    st.assistant_banner.cable_instructions.clear();
}

/// The program changed to is loaded in `st`, over the live patch `before`: the run armed goes on
/// over it. The program is the sound its stop goes back to, as stored, with what others edited on
/// it since the change; what the run wrote since the change ([`RunWrites`]), kept back until now,
/// goes into the live patch over it, for the next flush to send. Taken from the live patch instead,
/// the run's own values would be the sound its stop goes back to. A volume the speaker saver lowered
/// under the run stays behind with the old sound: carried over, it could be louder than the
/// program's. The caller has published the program's edit buffer, whose pots the run's go back to at
/// 10 bits.
fn run_goes_on(engine: &Engine, run: &mut RestoreSlot, before: &HardwarePatch, st: &mut SynthEngineState) {
    // What was noted is of the program before; what goes on is noted again below, over the new one.
    let noted = std::mem::replace(&mut *engine.run_writes(), RunWrites(Vec::new(), st.sounds_loaded));
    let RestoreSlot::Armed(ticket, restore) = run else { return };
    restore.follow_load(&st.live_patch, st.sounds_loaded);
    let ccs: Vec<(CcTarget, u8, u8)> = noted.runs_in(before).filter(|w| w.set && !is_volume(w.target, w.cc) && w.by == Some(*ticket)).map(|w| (w.target, w.cc, before.get(w.target, w.cc))).collect();
    if !ccs.is_empty() {
        let named: Vec<(CcTarget, u8)> = ccs.iter().map(|c| (c.0, c.1)).collect();
        let under = engine.under_run(&st.live_patch);
        st.set_run_ccs(&ccs);
        engine.note_run(*ticket, restore, &named, &under, st);
    }
}

/// What a stop says it did, from what the end of the run moved. The pots of the panels `by_dump` go
/// back at 10 bits and are told apart, by panel.
fn put_back_of(over: &RunOver, by_dump: [bool; 3]) -> RestoreOutcome {
    let told = |&f: &(CcTarget, u8)| pot_of(f).is_none_or(|(p, _)| !by_dump[p]);
    let kept = |f: (CcTarget, u8)| over.kept.iter().any(|k| (k.0, k.1) == f);
    RestoreOutcome {
        put_back: over.back.iter().filter(|b| told(&(b.0, b.1)) && !kept((b.0, b.1))).map(|b| (ps3300_core::policy::field_name(b.0, b.1), b.2, b.3)).collect(),
        kept: over.kept.iter().filter(|k| told(&(k.0, k.1))).map(|k| (ps3300_core::policy::field_name(k.0, k.1), k.2)).collect(),
        ..Default::default()
    }
}

/// A note-on or note-off on any channel.
fn is_note_message(m: &[u8]) -> bool {
    matches!(m, [status, _, _] if (0x80..=0x9F).contains(status))
}

/// The synth's edit buffer on both sides of the time it was not linked, for [`adopt_at_connect`].
#[derive(Default)]
struct LinkEnds<'a> {
    /// As it is now.
    synth: Option<&'a ProgramImage>,
    /// [`Worker::went`] and [`Worker::believed`].
    went: Option<&'a ProgramImage>,
    believed: Option<&'a ProgramImage>,
    /// [`Worker::runs_as_it_went`].
    went_runs: Option<&'a RunWrites>,
    /// [`Worker::pots_at_connect`].
    pots: Option<&'a [[Option<AskedPot>; 12]; 3]>,
    /// [`Worker::program_by_hand`], for the change of program whose sound this connect reads.
    by_hand: Option<u64>,
}

impl LinkEnds<'_> {
    /// The synth holds `cc` of `target` as it did when the link went, and a run or its stop had
    /// written there by then: what a run first took after that is a sound on the synth. Nothing on it
    /// is taken for that when its program has another name: it was changed meanwhile. One picked
    /// again under the same name reads as kept where its value is the same, compared at all its 10
    /// bits for a pot that goes by dump (`by_dump`).
    fn synth_kept(&self, target: CcTarget, cc: u8, by_dump: bool) -> bool {
        let (Some(now), Some(went)) = (self.synth, self.went) else { return false };
        if !self.went_runs.is_some_and(|r| r.0.iter().any(|w| (w.target, w.cc) == (target, cc))) {
            return false;
        }
        let reads = |i: &ProgramImage| i.patch().get(target, cc);
        now.name() == went.name() && reads(now) == reads(went) && (!by_dump || now.ten_bit(target, cc) == went.ten_bit(target, cc))
    }
}

/// The TEMPERAMENT pot a field is, as (panel 0-based, pot).
fn pot_of((target, cc): (CcTarget, u8)) -> Option<(usize, usize)> {
    let CcTarget::Panel(p) = target else { return None };
    ps3300_core::cc::panel::TEMPERAMENT.iter().position(|&c| c == cc).map(|k| (usize::from(p.min(2)), k))
}

/// The synth's edit buffer at the end of a connect's mode probe (the worker's copy, `last_dump`,
/// which has followed every CC since the probe read it) becomes the live patch, as one
/// undo step ("Edit buffer read at connect"), so a sound dialled on the synth, or left there by
/// the process that had the synth before (the stdio bridge's headless engine, when the window
/// opens), is kept rather than overwritten. What the synth does not hold stays as it was: the
/// program slot and the virtual cables. The speaker saver applies as to any edit, so a level above
/// it goes back to the synth clamped. No attack hold comes with it: a patch carries none, and the
/// worker's copy had any hold cleared when it was read (`Worker::scrub_holds`).
///
/// `left` is the record the process that drove the synth before this one left at its shutdown
/// ([`Worker::leave_handover`]): when the synth still holds its sound, its name, virtual cables and
/// program slot come with the sound, so the stdio bridge's headless engine hands the window the
/// whole patch, not only the CCs. A record whose sound the synth no longer holds (a knob turned or a
/// program loaded since) is not used. `before` is the live patch as the connect began
/// ([`Worker::open_port`]): an edit made while the port opened and the probe read the synth (a
/// call the bridge forwarded the moment the window took the synth, a knob turned in the window) is
/// kept over the synth's value, and the next flush sends it. So is a pot asked for at 10 bits that
/// still waits for its dump.
///
/// A field a policy run wrote, or its stop put back, while the cable was out keeps the live patch's
/// value where the synth holds it as the link went (`ends`): what it has there is a value the run
/// passed through, and taken as the synth's sound it would stay after the run's stop. So does one
/// someone set under the run since the connect began. Otherwise, moved on the synth since or still
/// the sound's own from under the run, it is the synth's, and what the stop of a run still going
/// puts back; pots that run asked for since the connect began go out over it.
///
/// A sound loaded since the connect began is an edit of every field, where it reads as the live patch
/// did before it too: the live patch stands whole, its name, slot and cables with it.
///
/// Under a run going there are two sounds to settle, the player's own and what sounds. They differ
/// where the run's value stays: a field it kept, and the pots it asked for since the connect began.
fn adopt_at_connect(engine: &Engine, mut patch: HardwarePatch, left: Option<HardwarePatch>, before: Option<Baseline>, ends: &LinkEnds) {
    let mut run = engine.restore_slot();
    let mut st = engine.state_write();
    let (live, mine) = (st.shown_patch(), st.own_patch());
    let loaded = before.as_ref().is_some_and(|b| b.loaded != st.sounds_loaded);
    engine.run_writes().follow_load(st.sounds_loaded);
    // Under a table a run's pot can sit off the sound's own at 10 bits and read the same.
    let table = engine.pot_law.table();
    let own = |w: &RunWrite| patch.get(w.target, w.cc) == mine.get(w.target, w.cc) && !(table && w.is_pot());
    // The sound's own value under the run was set since the connect began.
    let edited_since = |w: &RunWrite| loaded || before.as_ref().is_some_and(|b| b.own.get(w.target, w.cc) != mine.get(w.target, w.cc));
    let (mut kept_runs, mut from_synth, mut over_synth) = (Vec::new(), Vec::new(), Vec::new());
    for w in &engine.run_writes().0 {
        // Volume ownership follows settings_over_levels, independently of pot and field restore.
        if is_volume(w.target, w.cc) { continue; }
        let field = (w.target, w.cc);
        if edited_since(w) || (ends.synth_kept(w.target, w.cc, table && w.is_pot()) && !own(w)) {
            kept_runs.push(field);
        } else if w.stands_in(&live) {
            // Pots the run going asked for since the connect began still go out, over the synth's.
            let asked = w.by.is_some() && pot_of(field).is_some_and(|(p, k)| engine.pot_writes().pots[p][k].is_some());
            if asked { over_synth.push((field, patch.get(w.target, w.cc))) } else { from_synth.push(field) }
        } else if pot_of(field).is_some_and(|(p, k)| ends.pots.is_some_and(|pots| pots[p][k].is_some() && pots[p][k] == engine.pot_writes().pots[p][k])) {
            from_synth.push(field);
        }
    }
    // A stop's, or someone's from before the connect, for a pot the synth's now takes the place of.
    engine.pot_writes().keep_waiting(|p, k| !from_synth.iter().any(|&f| pot_of(f) == Some((p, k))));
    // Within one step, as the mode probe reads a value back: the synth keeps 10 bits, and its
    // 7-bit reading of a field a CC set can come back one off.
    let handed = left.filter(|l| !loaded && l.diff(&patch).all(|(target, cc, v)| v.abs_diff(patch.get(target, cc)) <= 1));
    match &handed {
        Some(l) => {
            patch.metadata = l.metadata.clone();
            patch.virtual_cables = l.virtual_cables.clone();
        }
        None => {
            patch.metadata.program_slot = live.metadata.program_slot;
            patch.virtual_cables = live.virtual_cables.clone();
        }
    }
    let settings = st.settings_over_levels(&mut patch);
    if settings > 0 {
        tracing::info!("{settings} channel volumes stay where they are set: what the synth holds there is a policy's level, or was set since");
    }
    let mut kept = 0;
    // `patch` is the player's own sound from here on, and `sounds` what sounds.
    let mut sounds = patch.clone();
    for &(target, cc) in &kept_runs {
        patch.set(target, cc, mine.get(target, cc));
        sounds.set(target, cc, live.get(target, cc));
    }
    let over = |field: (CcTarget, u8)| over_synth.iter().any(|o| o.0 == field);
    for (p, k) in (0..3).flat_map(|p| (0..12).map(move |k| (p, k))) {
        let field = (CcTarget::Panel(p as u8), ps3300_core::cc::panel::TEMPERAMENT[k]);
        let waits = engine.pot_writes().pots[p][k].is_some_and(|a| a.read == pot_reading(&live, p, k));
        if waits && !from_synth.contains(&field) {
            sounds.set(field.0, field.1, pot_reading(&live, p, k));
            if !over(field) {
                patch.set(field.0, field.1, mine.get(field.0, field.1));
            }
        }
    }
    if loaded {
        kept = live.diff(&sounds).count();
        (patch, sounds) = (mine.clone(), live.clone());
    } else if let Some(before) = &before {
        let since = |&(t, cc, _): &(CcTarget, u8, u8)| !from_synth.contains(&(t, cc));
        for (target, cc, v) in live.diff(&before.patch).filter(since) {
            sounds.set(target, cc, v);
            kept += 1;
        }
        for (target, cc, v) in mine.diff(&before.own).filter(since) {
            patch.set(target, cc, v);
        }
        let before = &before.patch;
        if live.metadata.name != before.metadata.name {
            patch.metadata.name = live.metadata.name.clone();
        }
        if live.metadata.program_slot != before.metadata.program_slot {
            patch.metadata.program_slot = live.metadata.program_slot;
        }
        if live.virtual_cables != before.virtual_cables {
            patch.virtual_cables = live.virtual_cables.clone();
        }
    }
    let name = patch.metadata.name.clone();
    let runs: Vec<(CcTarget, u8)> = kept_runs.iter().copied().chain(over_synth.iter().map(|o| o.0)).collect();
    let outcome = st.follow_connect("Edit buffer read at connect", patch, &sounds, &runs);
    if ends.by_hand == Some(st.history.tagged()) {
        // The program the person picked: there is no earlier sound of theirs to go back to.
        st.history.set_tag(0);
    }
    // A sound new to the window is named from the synth; one the synth still holds as the window
    // shows it keeps its name and notes, as it is the same sound.
    if outcome.changed_ccs > 0 || st.assistant_banner.patch_name.is_empty() {
        name_synth_sound(&mut st);
    }
    if engine.pot_law.table() {
        let mut writes = engine.pot_writes();
        for &(target, cc) in &kept_runs {
            let Some((p, k)) = pot_of((target, cc)) else { continue };
            // The pot as the run or its stop set it, low bits and all, which went to no port.
            let believed = ends.believed.and_then(|i| i.ten_bit(target, cc)).filter(|&x| sysex::tenbit_to_cc(x) == st.live_patch.get(target, cc));
            if let Some(x) = believed {
                writes.pots[p][k].get_or_insert(AskedPot { by: None, x, read: sysex::tenbit_to_cc(x) });
            }
        }
    }
    // The run goes on over the synth's sound, and the pots its stop puts back are the synth's.
    if let RestoreSlot::Armed(_, restore) = &mut *run {
        // The panels whose pots no one has asked for since the run set them: they still count as the
        // run's below, with the pots now the synth's among them ([`Engine::plan_pots_back`]).
        let runs_last: [bool; 3] = {
            let last = engine.pot_writes().last;
            std::array::from_fn(|p| last[p].is_some() && last[p] == restore.pots_left(p as u8))
        };
        let ten = |(target, cc)| ends.synth.and_then(|i| i.ten_bit(target, cc));
        for &f in &from_synth {
            restore.rebase(f.0, f.1, st.live_patch.get(f.0, f.1), ten(f), false);
        }
        for &(f, value) in &over_synth {
            restore.rebase(f.0, f.1, value, ten(f), true);
        }
        // A program change this connect answers had emptied the record: nothing is the run's any more,
        // where the new program reads the same too.
        let noted: Vec<(CcTarget, u8)> = engine.run_writes().0.iter().map(|w| (w.target, w.cc)).collect();
        for (ch, cc, v) in st.live_patch.implemented_ccs() {
            let Some(target) = HardwarePatch::route_incoming(ch, cc) else { continue };
            let waits = pot_of((target, cc)).is_some_and(|(p, k)| engine.pot_writes().pots[p][k].is_some());
            if !noted.contains(&(target, cc)) && !waits {
                restore.rebase(target, cc, v, ten((target, cc)), false);
            }
        }
        // Set by the run with no copy held, a pot it kept goes back to the synth's low bits.
        for &f in &kept_runs {
            if let (Some((p, k)), Some(x)) = (pot_of(f), ten(f)) {
                restore.read_under(p as u8, k, x);
            }
        }
        for p in (0..3).filter(|&p| runs_last[p]) {
            engine.pot_writes().last[p] = restore.pots_left(p as u8);
        }
    }
    engine.run_writes().0.retain_mut(|w| {
        w.under = st.setting(w.target, w.cc);
        !from_synth.contains(&(w.target, w.cc))
    });
    drop(st);
    drop(run);
    tracing::info!(
        name,
        changed_ccs = outcome.changed_ccs,
        handed_over = handed.is_some(),
        edits_during_connect = kept,
        run_fields_kept = kept_runs.len(),
        "the synth's edit buffer read at the connect is the live patch (one undo step)"
    );
    for w in outcome.warnings {
        tracing::warn!("speaker saver on the edit buffer read at the connect: {w}");
    }
}

/// Where a process that drove the synth leaves its live patch for the next one: beside the MIDI
/// lock, which orders them. The record is written before the writer's worker ends and lets the
/// lock go, and read by the next holder at its connect, after it took the lock. Public so the stdio
/// bridge's tests can read what its headless engine left.
pub fn handover_path(lock: &std::path::Path) -> PathBuf {
    lock.with_extension("handover.json")
}

/// The handover record's schema as far as its lenient read needs it ([`Worker::take_handover`]):
/// where the record is closed. A [`HardwarePatch`] takes any key and has no schema of its own; the
/// one closed type it holds is the cord ([`ps3300_core::cables::VirtualCable`]), so this names
/// `virtual_cables` and the cord's schema. It stops being whole when a patch holds another closed
/// type: that type then stays strict, and a key it refuses fails the read as before
/// (`a_handover_patch_is_open_but_for_its_cords` fails first).
fn handover_schema() -> serde_json::Value {
    let mut cable = schemars::schema_for!(ps3300_core::cables::VirtualCable).to_value();
    let mut defs = cable.as_object_mut().and_then(|o| o.remove("$defs")).and_then(|d| d.as_object().cloned()).unwrap_or_default();
    if let Some(o) = cable.as_object_mut() {
        o.remove("$schema");
    }
    defs.insert("VirtualCable".into(), cable);
    serde_json::json!({
        "type": "object",
        "properties": { "virtual_cables": { "type": "array", "items": { "$ref": "#/$defs/VirtualCable" } } },
        "$defs": defs,
    })
}

/// True for a 41h edit-buffer dump to the PS-3300, read from its header: Korg's ID, the model ID
/// and function 41h.
fn is_edit_buffer_dump(m: &[u8]) -> bool {
    m.len() > 7
        && m[0] == sysex::SYSEX_START
        && m[1] == sysex::KORG_ID
        && m[2] & 0xF0 == 0x30
        && m[3..6] == sysex::PS3300_MODEL_ID
        && m[6] == sysex::FUNC_CURRENT_DUMP
}

/// `image` with each panel's attack hold as `holds` gives it.
fn with_holds(image: ProgramImage, holds: [bool; 3]) -> ProgramImage {
    (0..3u8).fold(image, |i, p| i.with_attack_hold(p, holds[usize::from(p)]))
}

fn edit_buffer_effect(m: &[u8]) -> EditBufferEffect {
    match m.first() {
        Some(&b) if b & 0xF0 == 0xC0 => EditBufferEffect::Unknown,
        Some(&0xF0) if matches!(m.get(1), Some(&0x7E | &0x7F)) => EditBufferEffect::Keeps,
        Some(&0xF0) => match sysex::dump_image(m) {
            Some((None, image)) => EditBufferEffect::Becomes(Box::new(image)),
            Some((Some(_), _)) => EditBufferEffect::Keeps,
            None => EditBufferEffect::Unknown,
        },
        _ => EditBufferEffect::Keeps,
    }
}

/// Count a note from the synth's keyboard and log it. It is not played,
/// echoed or held: the workstation's own notes are tracked elsewhere.
fn record_keyboard_note(engine: &Engine, channel: u8, note: u8, velocity: u8, on: bool, at: Instant) {
    let ch = usize::from(channel & 0x0F);
    tracing::info!(channel = ch + 1, note, velocity, on, "note from the synth's keyboard");
    engine.update_status(|s| {
        let seen = &mut s.keyboard_notes_seen;
        if on {
            seen.note_ons[ch] += 1;
            seen.key_down(note, ch, at);
            seen.forgotten = None;
        } else {
            seen.note_offs[ch] += 1;
            seen.key_up(note, ch, at);
            if let Some(f) = &mut seen.forgotten {
                f.keys.retain(|&k| k != note);
            }
            seen.forgotten = seen.forgotten.take().filter(|f| !f.keys.is_empty());
        }
        seen.last = Some(KeyboardNote { channel: ch as u8 + 1, note, velocity, on, received_ms: now_ms() });
    });
}

/// Says in the log that a trajectory or a MIDI file (`kind`) called `name` started, how long it
/// is, and which policy it stops when one was running (`stops`). Without the line a start left
/// nothing in the log: a window run stopped on 2026-12-22 could not be traced to the trajectory
/// that had started.
fn playback_started(kind: &str, name: &str, duration_ms: u64, stops: Option<&str>) {
    let stops = stops.map(|p| format!("; policy {p} was running and stops, its fields put back first")).unwrap_or_default();
    tracing::info!("{kind} {name} started, {duration_ms} ms long{stops}");
}

/// Says which keys read as held on the synth's keyboard were just forgotten
/// (`KeyboardNotesSeen::held` emptied), and why. A key still down then reads as let go until it
/// is pressed again, so a Stage mode that plays from the keys rests under it, and nothing in the
/// log told that apart from a key that never arrived. The status keeps them until a key is pressed
/// (`KeyboardNotesSeen::forgotten`). Silent when no key was held.
fn keys_forgotten(engine: &Engine, keys: &[u8], why: &str) {
    if !keys.is_empty() {
        let forgotten = KeysForgotten { keys: keys.to_vec(), why: why.into(), at_ms: now_ms() };
        engine.update_status(|s| s.keyboard_notes_seen.forgotten = Some(forgotten));
        tracing::warn!("keys {keys:?} held on the synth's keyboard are forgotten: {why}. A key still down reads as let go until it is pressed again");
    }
}

/// A swoop in flight: resting COARSE per panel and the value last written.
#[derive(Debug, Clone, Copy)]
struct ActiveSwoop {
    start: Instant,
    spec: NoteSwoop,
    loaded: u64,
    base: [u8; 3],
    wrote: [Option<u8>; 3],
    wire: Option<[u8; 3]>,
}

/// COARSE CC for `base` shifted by `semitones`.
fn swoop_cc(base: u8, semitones: f32) -> u8 {
    bipolar_to_cc(cc_to_bipolar(base, 7.0) + semitones, 7.0)
}

#[cfg(test)]
pub(crate) use tests::WarnLines;

#[cfg(test)]
mod tests {
    mod crossed_volume;
    mod drive;
    mod fine_return;
    mod low_bits;
    mod gaps;
    mod pulse_pair;
    mod revoked_policy;
    mod swoop;

    use super::*;
    use ps3300_core::cc::{mixer, panel};
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::semantic::{PartialPanelParams, PartialSemanticPatch, SemanticPatch};
    use ps3300_core::trajectory::{EasingCurve, NoteAction, NoteCluster, TrajectoryKeyframe, TrajectoryNoteEvent};

    /// An offline engine planning through the curve: the worker tests below pin what goes by CC,
    /// which under a table goes by dump alone (see `table_rig`).
    fn offline() -> Arc<Engine> {
        Engine::start(EngineConfig { midi_enabled: false, pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() })
    }

    /// The synthetic pot law table every table-mode test reads, `ps3300-core`'s fixture.
    fn synthetic_table() -> ps3300_core::pot_law::InUse {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ps3300-core/tests/fixtures/pot_law_synthetic.json");
        let t = ps3300_core::pot_law::InUse::read(&path);
        assert!(t.table(), "{}: {:?}", path.display(), t.error());
        t
    }

    /// The table that ships, `reference/calibration/pot_law.json`.
    fn shipped_table() -> ps3300_core::pot_law::InUse {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(ps3300_core::pot_law::TABLE_PATH);
        let t = ps3300_core::pot_law::InUse::read(&path);
        assert!(t.table(), "{}: {:?}", path.display(), t.error());
        t
    }

    /// Every table a table-mode test here runs under: the synthetic staircase and the shipped table.
    fn table_laws() -> [ps3300_core::pot_law::InUse; 2] {
        [synthetic_table(), shipped_table()]
    }

    /// A run's ticket: a finished run's late finish leaves the next run's restore alone, and a
    /// trajectory starting releases the notes a run holds before it plays. Seen failing with the
    /// ticket check off: run 1's late finish put back run 2's cutoff.
    #[test]
    fn a_restore_belongs_to_its_run_and_releases_its_notes() {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        assert!(wait_until(|| e.status().connection.is_connected(), 3000));
        let cutoff = || e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let was = cutoff();
        let first = e.arm_restore();
        assert!(e.finish_restore(first).is_some());
        let second = e.arm_restore();
        assert!(e.write_restorable(first, &[(CcTarget::Panel(0), panel::DLPF_CUTOFF, 5)], &[]).is_none(), "an old ticket writes nothing");
        e.write_restorable(second, &[(CcTarget::Panel(0), panel::DLPF_CUTOFF, 5)], &[NoteEvent { panel: 2, note: 84, velocity: 64 }]).unwrap();
        assert!(e.finish_restore(first).is_none(), "run 1 ending late leaves run 2's restore alone");
        assert_eq!(cutoff(), 5);
        let from = fake.received().len();
        e.play_trajectory(&sweep(200)).unwrap();
        assert!(wait_until(|| fake.received_since(from).iter().any(|m| m[..] == [0x82, 84, 0]), 1000), "the note held on RIGHT is released");
        let mut trace = note_trace::PolicyNoteTrace::default();
        let (out, why) = e.finish_restore_observed(second, Some(&mut trace)).unwrap();
        assert!(!trace.pending());
        assert!(trace.receipt(0).is_none(), "the trajectory already applied this restore");
        assert_eq!((out.notes_released, why.is_some()), (vec![(3, 84)], true));
        assert_eq!(out.put_back, vec![("panel_1.cutoff".to_string(), 5, was)]);
        e.shutdown();
    }

    /// A run's restore keeps what started and put its fields back, by name, after the status has
    /// stopped showing it: a MIDI file with no notes ends within a tick of the worker, and a
    /// trajectory is stopped here before the run looks. A PANIC names nothing, and nor does a
    /// ticket of another run. Seen failing with `apply_restore` dropping the name: `None` for
    /// `Some("MIDI file quick")`.
    #[test]
    fn a_restore_says_which_playback_applied_it_after_the_status_stopped_showing_it() {
        let e = offline();
        let first = e.arm_restore();
        assert_eq!(e.restored_by(first), None, "armed: nothing has put the fields back");
        e.play_sequence(NoteSequence { name: "quick".into(), notes: vec![], controls: vec![] }, 0).unwrap();
        assert!(wait_until(|| e.status().midi_playback.is_none(), 3000), "a file with no notes ends at once");
        assert_eq!(e.restored_by(first).as_deref(), Some("MIDI file quick"));
        assert!(e.finish_restore(first).is_some());
        let second = e.arm_restore();
        assert_eq!((e.restored_by(first), e.restored_by(second)), (None, None), "a new run's restore is armed");
        e.play_trajectory(&sweep(1000)).unwrap();
        assert_eq!(e.stop_trajectory().as_deref(), Some("sweep"));
        assert_eq!(e.status().trajectory, None);
        assert_eq!(e.restored_by(second).as_deref(), Some("trajectory sweep"));
        assert_eq!(e.restored_by(first), None, "not the old run's");
        assert!(e.finish_restore(second).is_some());
        let third = e.arm_restore();
        e.stop_and_panic();
        assert_eq!(e.restored_by(third), None, "a PANIC is no playback");
        assert_eq!(e.finish_restore(third).unwrap().1, Some(RESTORED_ON_PANIC));
        e.shutdown();
    }

    /// A trajectory refused for its panel notes on a synth in single-channel mode stops no run:
    /// the run's restore stays armed, so its field stays where the run put it, its next write
    /// goes out, and nothing is named as what put its fields back. Seen failing with the refusal
    /// decided after the restore was applied: `restored_by` gave `Some("trajectory aimed")`, the
    /// name of a trajectory that never played, for `None`.
    #[test]
    fn a_trajectory_refused_for_its_panel_notes_stops_no_run() {
        let single = WireLayout { global_channel: 5, multi_channel: false };
        let e = Engine::start(EngineConfig { midi_enabled: false, layout: single, ..Default::default() });
        let cutoff = || e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let was = cutoff();
        assert_ne!(was, 5, "the run moves the cutoff");
        let run = e.arm_restore();
        e.write_restorable(run, &[(CcTarget::Panel(0), panel::DLPF_CUTOFF, 5)], &[]).expect("the run's restore is armed");
        let refused = e.play_trajectory(&holding("aimed", &[(60, Some(1))])).unwrap_err();
        assert_eq!(refused, PlayError::Trajectory(TrajectoryError::PanelNeedsMultiChannel));
        assert_eq!(e.restored_by(run), None, "nothing started, so nothing is named as what stopped the run");
        assert_eq!(cutoff(), 5, "the run's field stays where the run put it");
        assert!(e.write_restorable(run, &[(CcTarget::Panel(0), panel::DLPF_CUTOFF, 6)], &[]).is_some(), "the run writes on");
        let (_, why) = e.finish_restore(run).expect("the run ends its own restore");
        assert_eq!((why, cutoff()), (None, was), "the run's own stop puts the field back");
        e.shutdown();
    }

    fn wait_until(mut f: impl FnMut() -> bool, ms: u64) -> bool {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < deadline {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        f()
    }

    fn sweep(duration_ms: u64) -> TrajectorySpec {
        TrajectorySpec {
            name: "sweep".into(),
            duration_ms,
            keyframes: vec![TrajectoryKeyframe {
                time_norm: 1.0,
                easing: EasingCurve::EaseInOutCubic,
                patch_target: PartialSemanticPatch {
                    all_panels: Some(PartialPanelParams { cutoff: Some(1.0), ..Default::default() }),
                    ..Default::default()
                },
                note_events: vec![NoteCluster { notes: vec![62], velocity: 90, action: NoteAction::Hold }],
                physical: None,
            }],
            audition_notes: vec![],
            release_notes_at_end: true,
        }
    }

    #[test]
    fn offline_engine_mirrors_the_patch_and_counts_messages() {
        let e = offline();
        assert!(wait_until(|| e.status().messages_sent > 0, 1000));
        assert_eq!(e.status().connection, ConnectionStatus::Disconnected);
        let before = e.status().messages_sent;
        e.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::DLPF_CUTOFF, 5));
        assert!(wait_until(|| e.status().messages_sent > before, 1000));
        e.shutdown();
    }

    #[test]
    fn trajectory_runs_to_completion_with_one_undo_entry() {
        let e = offline();
        let info = e.play_trajectory(&sweep(150)).unwrap();
        assert_eq!(info.duration_ms, 150);
        assert!(e.status().trajectory.is_some());
        assert!(wait_until(|| e.status().trajectory.is_none(), 2000));
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), 127);
        assert_eq!(e.read(|s| s.history.recent_labels(5)), vec!["Trajectory: sweep".to_string()]);
        e.write(|s| s.undo());
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), 96);
        e.shutdown();
    }

    #[test]
    fn panic_stops_a_running_trajectory() {
        let e = offline();
        let mut spec = sweep(10_000);
        spec.audition_notes.push(ps3300_core::trajectory::TrajectoryNoteEvent {
            time_norm: 0.0,
            notes: vec![62],
            velocity: 90,
            action: NoteAction::Hold,
            panel: None,
        });
        e.play_trajectory(&spec).unwrap();
        assert!(wait_until(|| e.status().held_notes == vec![62], 1000));
        e.stop_and_panic();
        assert!(wait_until(|| e.status().trajectory.is_none() && e.status().held_notes.is_empty(), 1000));
        let cutoff = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), cutoff, "knobs stop moving");
        e.shutdown();
    }

    fn agent() -> Claimant {
        Claimant { id: 9, label: "MCP session 9".into() }
    }

    #[test]
    fn launch_claim_invalidates_probes_only_on_take_and_actual_rollback() {
        let e = offline();
        let epoch = e.probe_epoch();
        let token = e.claim_for_launch(&agent(), Duration::ZERO).unwrap().unwrap();
        assert_eq!(e.probe_epoch(), epoch + 1);
        let other = Claimant { id: 10, label: "another session".into() };
        assert!(e.claim_for_launch(&other, Duration::ZERO).is_err());
        assert!(!e.undo_launch_claim(other.id, token));
        assert_eq!(e.probe_epoch(), epoch + 1);
        assert!(e.undo_launch_claim(agent().id, token));
        assert!(e.control_status().lease.is_none());
        assert!(!e.undo_launch_claim(agent().id, token));
        assert_eq!(e.probe_epoch(), epoch + 2);

        let next = e.claim_for_launch(&agent(), Duration::ZERO).unwrap().unwrap();
        assert_eq!(e.claim_control(&agent(), false, Duration::ZERO), Ok(Claim::Kept));
        assert!(!e.undo_launch_claim(agent().id, next));
        assert_eq!(e.claim_for_launch(&agent(), Duration::ZERO), Ok(None));
        assert_eq!(e.probe_epoch(), epoch + 3);
        assert_eq!(e.control_status().lease.unwrap().holder_id, agent().id);
        e.shutdown();
    }

    /// A MIDI file of notes on RIGHT for 10 s, with a cutoff move at 5 s when `moves_knobs`.
    fn song(moves_knobs: bool) -> NoteSequence {
        let mut dark = PartialSemanticPatch::default();
        dark.panel_mut(2).cutoff = Some(0.1);
        let control = ps3300_core::trajectory::TimedControl { at_ms: 5000, patch: dark, ccs: vec![], pot_dump: None };
        NoteSequence {
            name: "song".into(),
            notes: (0..50).map(|i| timed(i * 200, 150, 67, Some(2))).collect(),
            controls: if moves_knobs { vec![control] } else { vec![] },
        }
    }

    /// The window's own gesture plays on through a touch, with an agent's idle lease ending or
    /// none held.
    #[test]
    fn a_touch_leaves_the_window_s_own_gesture_playing() {
        let e = offline();
        e.play_trajectory(&sweep(10_000)).unwrap();
        let panics = e.panic_count();
        assert_eq!(e.window_touched("LEFT CUTOFF"), WindowAct::default());
        e.claim_control(&agent(), false, Duration::ZERO).unwrap();
        let act = e.window_touched("LEFT CUTOFF");
        assert_eq!((act.from.as_deref(), act.stopped), (Some("MCP session 9"), None));
        assert_eq!(e.panic_count(), panics);
        assert!(e.status().trajectory.is_some());
        e.shutdown();
    }

    /// A touch stops an agent's gesture and its MIDI file that moves knobs, though the agent gave
    /// control back once it had started them, and the agent must ask before it plays again.
    #[test]
    fn a_touch_stops_an_agent_s_moving_sound_after_release_control() {
        type Start = fn(&Engine);
        let starts: [Start; 2] = [
            |e| drop(e.play_trajectory(&sweep(10_000)).unwrap()),
            |e| drop(e.play_sequence(song(true), 0).unwrap()),
        ];
        for start in starts {
            let e = offline();
            e.claim_control(&agent(), false, Duration::ZERO).unwrap();
            e.start_playback_for(&agent(), || start(&e)).unwrap();
            assert!(e.release_control(9));
            let act = e.window_touched("LEFT CUTOFF");
            assert_eq!((act.from.as_deref(), act.stopped), (Some("MCP session 9"), Some("The music")));
            assert!(wait_until(|| e.status().trajectory.is_none() && e.status().midi_playback.is_none(), 1000));
            assert!(matches!(e.check_control(&agent(), false), Err(Refusal::TakenByWindow { .. })));
            assert_eq!(e.window_touched("LEFT CUTOFF"), WindowAct::default(), "said and stopped once");
            e.shutdown();
        }
    }

    /// A touch stops an agent's take or job with no lease held, and struck keys; a start that was
    /// let in before the touch does not play after it.
    #[test]
    fn a_touch_stops_an_agent_s_work_and_keys_and_a_start_let_in_before_it() {
        let e = offline();
        let work = e.begin_work(&agent());
        let panics = e.panic_count();
        assert_eq!(e.window_touched("LEFT CUTOFF").stopped, Some("The agent's work"));
        assert_eq!(e.panic_count(), panics + 1);
        assert_eq!(e.window_touched("LEFT CUTOFF").stopped, None, "one touch ends it");
        drop(work);

        e.claim_control(&agent(), true, Duration::ZERO).unwrap();
        e.strike_for(&agent(), Duration::from_secs(5), || e.try_audition_on(&[60], 90, 5000, None)).unwrap().unwrap();
        e.release_control(9);
        assert_eq!(e.window_touched("LEFT CUTOFF").stopped, Some("The music"));

        e.claim_control(&agent(), true, Duration::ZERO).unwrap();
        e.window_touched("LEFT CUTOFF");
        assert!(e.start_playback_for(&agent(), || e.play_trajectory(&sweep(10_000))).is_err());
        assert!(e.status().trajectory.is_none());
        e.shutdown();
    }

    /// An agent's MIDI file that writes no knob plays on when the person moves cutoff in the window
    /// or on the synth: its notes go on, nothing writes the knob back, no All Sound Off goes out
    /// and a chord the person holds stays down. The agent has lost control.
    #[test]
    fn a_notes_only_midi_file_plays_on_when_a_knob_is_touched() {
        let (e, fake) = holding_a_note();
        e.claim_control(&agent(), false, Duration::ZERO).unwrap();
        e.start_playback_for(&agent(), || e.play_sequence(song(false), 0)).unwrap().unwrap();
        let struck = |from: usize| fake.received_since(from).iter().filter(|m| m[..2] == [0x92, 67]).count();
        assert!(wait_until(|| struck(0) >= 1, 1000));

        let from = fake.received().len();
        let act = e.window_touched("RIGHT CUTOFF");
        assert_eq!((act.from.as_deref(), act.stopped, act.plays_on), (Some("MCP session 9"), None, true));
        assert_eq!(e.window_touched("RIGHT CUTOFF").from, None, "said once");
        e.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::DLPF_CUTOFF, 33));
        assert!(wait_until(|| struck(from) >= 2, 2000), "the notes go on");
        fake.send_cc(2, panel::DLPF_CUTOFF, 71);
        assert!(wait_until(|| e.live_patch().get(CcTarget::Panel(2), panel::DLPF_CUTOFF) == 71, 1000));
        let after = struck(from);
        assert!(wait_until(|| struck(from) >= after + 2, 2000), "and go on after a knob on the synth");

        let sent = fake.received_since(from);
        let cutoffs: Vec<_> = sent.iter().filter(|m| m[..2] == [0xB2, panel::DLPF_CUTOFF]).collect();
        assert_eq!(cutoffs, [&[0xB2, panel::DLPF_CUTOFF, 33]], "only the person's own move");
        assert!(!sent.iter().any(|m| m[0] & 0xF0 == 0xB0 && matches!(m[1], 120 | 123)), "{sent:?}");
        assert!(!sent.iter().any(|m| m[..2] == [0x80, 60]), "the person's key stays down");
        assert!(e.check_control(&agent(), false).is_err());

        // Stop ends the file alone; its sounding note is let go and the person's key is not.
        assert_eq!(e.stop_midi_file().as_deref(), Some("song"));
        assert!(e.status().midi_playback.is_none());
        let stopped = fake.received().len();
        std::thread::sleep(Duration::from_millis(500));
        assert!(struck(stopped) <= 1, "at most a note already on its way");
        let sent = fake.received_since(from);
        assert!(!sent.iter().any(|m| m[..2] == [0x80, 60] || (m[0] & 0xF0 == 0xB0 && matches!(m[1], 120 | 123))), "{sent:?}");
        assert_eq!(e.stop_midi_file(), None);
        e.shutdown();
    }

    /// A PANIC silences keys an agent struck, so a touch after it finds nothing of the agent's: the
    /// chord the person holds since is not cut, and a file of notes the agent starts plays on.
    /// Keys struck after the PANIC still stop.
    #[test]
    fn keys_a_panic_silenced_are_not_music_a_touch_stops() {
        let (e, fake) = holding_a_note();
        let strike = || {
            e.claim_control(&agent(), true, Duration::ZERO).unwrap();
            e.strike_for(&agent(), Duration::from_secs(15), || e.try_audition_on(&[48], 90, 15_000, None)).unwrap().unwrap();
        };
        strike();
        e.panic_confirmed(PANIC_ACK_WAIT).unwrap();
        let from = fake.received().len();
        e.sustain(&[(64, Some(0))], 90, 10_000).unwrap();
        assert!(wait_until(|| fake.received_since(from).iter().any(|m| m[..] == [0x90, 64, 90]), 1000), "the person's chord");
        assert_eq!(e.window_touched("LEFT CUTOFF").stopped, None, "the agent's chord was over");
        std::thread::sleep(Duration::from_millis(100));
        let sent = fake.received_since(from);
        assert!(!sent.iter().any(|m| m[..2] == [0x80, 64] || (m[0] & 0xF0 == 0xB0 && matches!(m[1], 120 | 123))), "{sent:?}");

        strike();
        e.stop_and_panic();
        let panics = e.panic_count();
        e.start_playback_for(&agent(), || e.play_sequence(song(false), 0)).unwrap().unwrap();
        let act = e.window_touched("LEFT CUTOFF");
        assert_eq!((act.stopped, act.plays_on, e.panic_count()), (None, true, panics));
        assert!(e.status().midi_playback.is_some());

        strike();
        assert_eq!(e.window_touched("LEFT CUTOFF").stopped, Some("The music"), "struck since");
        e.shutdown();
    }

    /// A stop, a PANIC or a trajectory that comes after a file is shown as playing and before its
    /// command goes to the worker ends that file: no note of it sounds. The next file plays.
    #[test]
    fn a_stop_between_a_file_s_status_and_its_command_keeps_it_from_starting() {
        type End = fn(&Engine);
        let ends: [(&str, End); 3] = [
            ("Stop file", |e| assert_eq!(e.stop_midi_file().as_deref(), Some("song"))),
            ("PANIC", |e| e.stop_and_panic()),
            ("a trajectory", |e| drop(e.play_trajectory(&sweep(300)).unwrap())),
        ];
        for (what, end) in ends {
            let (e, fake) = holding_a_note();
            let struck = || fake.received().iter().filter(|m| m[..2] == [0x92, 67]).count();
            let seq = song(false).sanitized();
            let info = SequenceInfo { name: "song".into(), duration_ms: seq.duration_ms(), lead_in_ms: 0, notes: 50, controls: 0, stopped_trajectory: None };
            let generation = e.show_playback(&info, [false, false, true]);
            end(&e);
            e.playback_command(Command::Sequence(Box::new(SequencePlayer::new(seq, Instant::now())), generation)).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            assert_eq!(struck(), 0, "{what}: the file played on with no status");
            assert!(e.status().midi_playback.is_none() && !e.send_log().playback_waits(), "{what}");

            e.play_sequence(song(false), 0).unwrap();
            assert!(wait_until(|| struck() >= 2, 2000), "{what}: the next file plays");
            assert_eq!(e.stop_midi_file().as_deref(), Some("song"));
            e.shutdown();
        }
    }

    /// With ordinary playback delegation the stale request advanced the epoch,
    /// recorded an undo entry and struck key 60 on the fake synth.
    #[test]
    fn lab_trajectory_review_before_panic_cannot_take_a_new_epoch() {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let (before, route) = (e.panic_count(), e.route_generation());
        e.panic_confirmed(Duration::from_secs(3)).unwrap();
        let epoch = e.playback_epoch();
        let history = || e.read(|s| s.history.revision());
        let undo = history();
        let from = fake.received().len();
        let notes = || notes_of(&fake.received_since(from), 0x90);
        let stale = e.play_lab_trajectory(&holding("stale", &[(60, Some(1))]), before, route);
        if stale.is_ok() {
            wait_until(|| !notes().is_empty(), 1000);
        }
        assert_eq!((e.playback_epoch(), history(), notes()), (epoch, undo, vec![]));
        assert!(stale.is_err());
        assert!(e.status().trajectory.is_none());

        let fresh = e.play_lab_trajectory(&holding("fresh", &[(62, Some(1))]), e.panic_count(), route).unwrap();
        assert_eq!(fresh.resolution, "cc");
        assert_eq!((e.playback_epoch(), history()), (epoch + 1, undo + 1));
        assert!(wait_until(|| notes() == [(0, 62)], 1000));
        e.shutdown();
    }

    #[test]
    fn lab_trajectory_panic_after_reservation_preserves_redo() {
        panic_between_reservation_and_undo(true);
    }

    #[test]
    fn ordinary_trajectory_panic_after_reservation_preserves_redo() {
        panic_between_reservation_and_undo(false);
    }

    fn panic_between_reservation_and_undo(lab: bool) {
        use crate::operation::Operation;
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.panic_confirmed(Duration::from_secs(3)).unwrap();
        let resolved = e.check_trajectory(&holding("stale", &[(60, Some(1))])).unwrap();
        let (panics, route, epoch) = (e.panic_count(), e.route_generation(), e.playback_epoch());
        let history = e.write(|s| {
            s.begin_gesture("knob");
            let moved = s.live_patch.get(CcTarget::Panel(1), panel::DLPF_PEAK) ^ 16;
            s.set_cc_live(CcTarget::Panel(1), panel::DLPF_PEAK, moved);
            assert_eq!(s.undo().as_deref(), Some("knob"));
            s.history.revision()
        });
        let from = fake.received().len();
        let admission = if lab {
            TrajectoryAdmission::Reviewed { panics, route }
        } else {
            TrajectoryAdmission::Restored(e.apply_restore(RESTORED_ON_TRAJECTORY, None))
        };
        let pending = std::thread::scope(|scope| {
            // Hold the state across reservation so PANIC wins before begin_gesture.
            let state = e.state_write();
            let start = scope.spawn(|| Operation::enter(lab.then(|| Operation::new(panics)), || {
                e.queue_trajectory(resolved, None, None, None, None, admission)
            }));
            let deadline = Instant::now() + Duration::from_secs(3);
            while e.playback_epoch() == epoch {
                assert!(Instant::now() < deadline, "trajectory never reserved its epoch");
                std::thread::yield_now();
            }
            let pending = e.send_panic().unwrap();
            drop(state);
            assert!(start.join().unwrap().is_err());
            pending
        });
        pending.wait(Duration::from_secs(3)).unwrap();
        assert_eq!(e.read(|s| (s.history.revision(), s.history.can_redo())), (history, true));
        assert_eq!(e.write(|s| s.redo()).as_deref(), Some("knob"));
        assert!(e.status().trajectory.is_none());
        assert!(notes_of(&fake.received_since(from), 0x90).is_empty());
        e.shutdown();
    }

    /// Both callers saw an idle engine. Decide their order at admission, before the
    /// policy publishes its status, and check the competing setup and key at the port.
    #[test]
    fn lab_trajectory_and_policy_share_admission_in_both_orders() {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        assert!(wait_until(|| e.status().connection.is_connected(), 3000));
        let spec = holding("review", &[(60, Some(1))]);
        let (panics, route) = (e.panic_count(), e.route_generation());
        let start = || e.play_lab_trajectory(&spec, panics, route);
        let peak = || e.live_patch().get(CcTarget::Panel(1), panel::DLPF_PEAK);
        let before = peak();
        let moved = before ^ 16;
        let ccs = [(CcTarget::Panel(1), panel::DLPF_PEAK, moved)];
        let notes = [NoteEvent { panel: 2, note: 84, velocity: 64 }];
        let setup = |ticket| e.write_restorable(ticket, &ccs, &notes);
        let from = fake.received().len();
        let strikes = || notes_of(&fake.received_since(from), 0x90);
        let sent = |value| fake.received_since(from).iter().any(|m| m[..] == [0xB1, panel::DLPF_PEAK, value]);
        assert!(e.playing_now().is_none());
        start().unwrap();
        let late = e.arm_restore();
        let wrote = setup(late);
        assert!(wait_until(|| strikes().contains(&(0, 60)), 1000));
        if wrote.is_some() {
            wait_until(|| sent(moved), 1000);
        }
        assert_eq!((strikes(), sent(moved), peak()), (vec![(0, 60)], false, before));
        assert!(wrote.is_none());
        assert!(!e.policy_timing_active.load(Ordering::Acquire));
        assert_eq!(e.stop_trajectory().as_deref(), Some("review"));
        assert!(setup(late).is_none());
        assert_eq!(e.restored_by(late).as_deref(), Some("trajectory review"));
        assert!(e.finish_restore(late).unwrap().0.put_back.is_empty());

        let first = e.arm_restore();
        assert!(start().is_err());
        assert!(setup(first).is_some());
        assert!(wait_until(|| sent(moved) && strikes().contains(&(2, 84)), 1000));
        // Ordinary playback still takes over and puts back the policy's controls.
        let takeover = fake.received().len();
        e.play_trajectory(&spec).unwrap();
        assert_eq!(peak(), before);
        assert!(wait_until(|| {
            let messages = fake.received_since(takeover);
            notes_of(&messages, 0x80).contains(&(2, 84)) && messages.iter().any(|m| m[..] == [0xB1, panel::DLPF_PEAK, before])
        }, 1000));
        assert_eq!(e.finish_restore(first).unwrap().1, Some(RESTORED_ON_TRAJECTORY));
        e.shutdown();
    }

    // Split at the real preparation boundary. A policy wins after the prior
    // run was restored, before the caller publishes its playback status.
    // Without the check, the fake port also received key 67 or 60.
    fn policy_during_preparation(file: bool) {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.panic_confirmed(Duration::from_secs(3)).unwrap();
        let spec = holding("ordinary", &[(60, Some(1))]);
        let resolved = e.check_trajectory(&spec).unwrap();
        let from = fake.received().len();
        let strikes = || notes_of(&fake.received_since(from), 0x90);
        let prior = e.arm_restore();
        let why = if file { RESTORED_ON_PLAYBACK } else { RESTORED_ON_TRAJECTORY };
        let restored = e.apply_restore(why, Some("earlier playback".into()));
        assert_eq!(e.finish_restore(prior).unwrap().1, Some(why));
        let live = e.arm_restore();
        let note = NoteEvent { panel: 2, note: 84, velocity: 64 };
        assert!(e.write_restorable(live, &[], &[note]).is_some());
        assert!(wait_until(|| strikes().contains(&(2, 84)), 1000));
        let before = (e.playback_epoch(), e.playback_generation(), e.read(|s| s.history.revision()));
        let result = if file {
            e.queue_sequence(song(true), 0, [false; 3], None, restored).map(|_| ())
        } else {
            e.queue_trajectory(resolved, None, None, None, None, TrajectoryAdmission::Restored(restored))
                .map(|_| ()).map_err(|e| e.to_string())
        };
        if result.is_ok() {
            wait_until(|| strikes().len() > 1, 1000);
        }
        assert_eq!(strikes(), vec![(2, 84)]);
        assert!(result.is_err());
        assert_eq!((e.playback_epoch(), e.playback_generation(), e.read(|s| s.history.revision())), before);
        assert!(e.playing_now().is_none());
        assert!(e.write_restorable(live, &[], &[]).is_some());
        assert_eq!(e.finish_restore(live).unwrap().1, None);
        assert!(wait_until(|| notes_of(&fake.received_since(from), 0x80).contains(&(2, 84)), 1000));
        e.shutdown();
    }

    #[test]
    fn policy_during_preparation_keeps_its_keys_against_a_file() {
        policy_during_preparation(true);
    }

    #[test]
    fn policy_during_preparation_keeps_its_keys_against_a_trajectory() {
        policy_during_preparation(false);
    }

    #[test]
    fn a_finished_policy_during_preparation_still_invalidates_both_starts() {
        let e = offline();
        let restored = e.apply_restore(RESTORED_ON_PLAYBACK, Some("old file".into()));
        let resolved = e.check_trajectory(&sweep(1000)).unwrap();
        let ticket = e.arm_restore();
        assert_eq!(e.finish_restore(ticket).unwrap().1, None);
        let before = (e.playback_epoch(), e.playback_generation(), e.read(|s| s.history.revision()));
        let file = e.queue_sequence(song(false), 0, [false; 3], None, restored);
        let motion = e.queue_trajectory(resolved, None, None, None, None, TrajectoryAdmission::Restored(restored));
        assert_eq!((e.playback_epoch(), e.playback_generation(), e.read(|s| s.history.revision())), before);
        assert!(file.is_err() && matches!(motion, Err(PlayError::Interrupted(_))));
        e.play_sequence(song(false), 0).unwrap();
        e.play_trajectory(&sweep(1000)).unwrap();
        e.shutdown();
    }

    #[test]
    fn a_late_policy_cannot_claim_midi_playback_or_erase_an_earlier_restore() {
        let e = offline();
        let first = e.arm_restore();
        e.play_sequence(song(true), 0).unwrap();
        let late = e.arm_restore();
        assert!(e.write_restorable(late, &[], &[]).is_none());
        assert!(e.finish_restore(late).is_none());
        assert_eq!(e.restored_by(first).as_deref(), Some("MIDI file song"));
        assert_eq!(e.finish_restore(first).unwrap().1, Some(RESTORED_ON_PLAYBACK));
        assert_eq!(e.stop_midi_file().as_deref(), Some("song"));
        e.shutdown();
    }

    #[test]
    fn lab_trajectory_leaves_pending_policy_and_outer_cancellation_intact() {
        use crate::operation::Operation;
        let e = offline();
        let (panics, route) = (e.panic_count(), e.route_generation());
        let start = || e.play_lab_trajectory(&sweep(1000), panics, route);
        let ticket = e.arm_restore();
        assert!(start().is_err());
        assert_eq!(e.finish_restore(ticket).unwrap().1, None);
        let op = Operation::new(panics);
        op.revoke();
        assert!(Operation::enter(Some(op), start).is_err());
        e.retire_route();
        assert!(start().is_err());
        assert_eq!(e.playback_epoch(), 0);
        assert!(!e.read(|s| s.history.can_undo()));
        assert!(e.status().trajectory.is_none());
        e.shutdown();
    }

    #[test]
    fn lab_trajectory_revoked_in_queue_clears_only_its_own_status() {
        use crate::operation::Operation;
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let spec = holding("review", &[(60, Some(1))]);
        let now = Instant::now();
        let op = Operation::new(e.panic_count());
        let show = || e.update_status(|st| {
            e.playback_epoch.fetch_add(1, Ordering::SeqCst);
            st.trajectory = Some(TrajectoryProgress {
                name: spec.name.clone(), progress: 0., elapsed_ms: 0, duration_ms: spec.duration_ms, started_ms: 1,
            });
        });
        show();
        let epoch = e.playback_epoch();
        let queue = || {
            e.send_log.playback_asked();
            let play = Command::Play(runner(&spec, now), epoch, None);
            tx.send(Command::Guarded(op.clone(), e.panic_count(), Box::new(play))).unwrap();
        };
        queue();
        op.revoke();
        w.commands(&e, now);
        assert!(e.status().trajectory.is_none());
        show();
        queue();
        w.commands(&e, now);
        assert!(e.status().trajectory.is_some());
        assert!(w.runner.is_none());
        e.shutdown();
    }

    /// Two starts at once whose commands reach the worker in the other order: the one whose status
    /// stands plays, and the other's notes never go out, a trajectory's or a MIDI file's. Seen
    /// failing with the epoch check in `Command::Play` off: the older trajectory took the newer
    /// one's place and struck its key; and with the check of the latest generation off in
    /// `Command::Sequence`: the older file did.
    #[test]
    fn of_two_starts_that_cross_only_the_later_one_plays() {
        let e = offline();
        let layout = WireLayout { global_channel: 0, multi_channel: true };
        let now = Instant::now();
        let (tx, mut w) = worker(&e, layout);
        let started = |name: &str, note: u8| {
            let spec = holding(name, &[(note, Some(1))]);
            e.play_trajectory(&spec).unwrap();
            Command::Play(runner(&spec, now), e.playback_epoch(), None)
        };
        let (older, newer) = (started("older", 60), started("newer", 62));
        tx.send(newer).unwrap();
        tx.send(older).unwrap();
        w.commands(&e, now);
        w.trajectory(&e, now);
        assert_eq!(w.runner.as_ref().map(|r| r.name()), Some("newer"));
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 62)]);
        assert_eq!(e.status().trajectory.map(|t| t.name).as_deref(), Some("newer"));

        let (tx, mut w) = worker(&e, layout);
        let started = |name: &str, note: u8| {
            let seq = NoteSequence { name: name.into(), notes: vec![timed(0, 5000, note, Some(0))], controls: vec![] };
            e.play_sequence(seq.clone(), 0).unwrap();
            Command::Sequence(Box::new(SequencePlayer::new(seq, now)), e.playback_generation())
        };
        let (older, newer) = (started("older", 60), started("newer", 62));
        tx.send(newer).unwrap();
        tx.send(older).unwrap();
        w.commands(&e, now);
        w.sequence_tick(&e, now);
        w.send_queued_notes();
        assert_eq!(w.sequence.as_ref().map(|s| s.name()), Some("newer"));
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 62)]);
        assert_eq!(e.status().midi_playback.map(|p| p.name).as_deref(), Some("newer"));
        e.shutdown();
    }

    /// A stop takes the status, another start comes, and the start's command reaches the worker
    /// first: the stop's command leaves the newer file or trajectory playing, with its status, and
    /// a stop of its own ends it. Seen failing with the worker's generation check off (the newer
    /// file ended under a status that showed it playing), and with its epoch check off (the newer
    /// trajectory ended).
    #[test]
    fn a_stop_that_crosses_a_new_start_leaves_the_new_one_playing() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let now = Instant::now();
        let start_file = |name: &str, note: u8| {
            let seq = NoteSequence { name: name.into(), notes: vec![timed(0, 60_000, note, Some(0))], controls: vec![] };
            e.play_sequence(seq.clone(), 0).unwrap();
            tx.send(Command::Sequence(Box::new(SequencePlayer::new(seq, now)), e.playback_generation())).unwrap();
        };
        let stop_file = || {
            e.stop_midi_file().expect("a file is shown");
            Command::StopSequence(e.playback_from.load(Ordering::SeqCst))
        };
        start_file("A", 60);
        w.commands(&e, now);
        w.sequence_tick(&e, now);
        w.send_queued_notes();
        let stop_a = stop_file();
        start_file("B", 62);
        tx.send(stop_a).unwrap();
        w.commands(&e, now);
        w.sequence_tick(&e, now);
        w.send_queued_notes();
        assert_eq!(w.sequence.as_ref().map(|s| s.name()), Some("B"));
        assert_eq!((notes_of(&w.sent, 0x90), notes_of(&w.sent, 0x80)), (vec![(0, 60), (0, 62)], vec![(0, 60)]));
        assert_eq!(e.status().midi_playback.map(|p| p.name).as_deref(), Some("B"));
        tx.send(stop_file()).unwrap();
        w.commands(&e, now);
        assert!(w.sequence.is_none() && e.status().midi_playback.is_none(), "its own stop ends it");

        let start = |name: &str, note: u8| {
            let spec = holding(name, &[(note, Some(1))]);
            e.play_trajectory(&spec).unwrap();
            tx.send(Command::Play(runner(&spec, now), e.playback_epoch(), None)).unwrap();
        };
        let stop = || {
            e.stop_trajectory().expect("a trajectory is shown");
            Command::StopTrajectory(e.playback_epoch())
        };
        start("older", 64);
        w.commands(&e, now);
        let stop_older = stop();
        start("newer", 65);
        tx.send(stop_older).unwrap();
        w.commands(&e, now);
        assert_eq!(w.runner.as_ref().map(|r| r.name()), Some("newer"));
        assert_eq!(e.status().trajectory.map(|t| t.name).as_deref(), Some("newer"));
        tx.send(stop()).unwrap();
        w.commands(&e, now);
        assert!(w.runner.is_none() && e.status().trajectory.is_none(), "its own stop ends it");
        e.shutdown();
    }

    /// A PANIC takes the status, a file starts, and the file's command reaches the worker first:
    /// the PANIC ends that file too, its status and its keys shown with it. A file still in the
    /// queue behind the PANIC keeps its status and plays. Seen failing with the PANIC not ending
    /// the status of the file it stopped: B read as playing with nothing sounding; and with the
    /// keys shown left as they were.
    #[test]
    fn a_panic_that_crosses_a_new_file_ends_its_status_with_it() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let now = Instant::now();
        // The engine's own worker would play its copy of each file and write the same status.
        e.shutdown();
        let show = |name: &str, note: u8| {
            let seq = NoteSequence { name: name.into(), notes: vec![timed(0, 60_000, note, Some(0))], controls: vec![] };
            let info = SequenceInfo { name: name.into(), duration_ms: 60_000, lead_in_ms: 0, notes: 1, controls: 0, stopped_trajectory: None };
            let generation = e.show_playback(&info, [true, false, false]);
            Command::Sequence(Box::new(SequencePlayer::new(seq, now)), generation)
        };
        let shown = || (e.status().midi_playback.map(|p| p.name), e.status().playback_notes);
        e.stop_and_panic();
        tx.send(show("B", 62)).unwrap();
        w.commands(&e, now);
        w.sequence_tick(&e, now);
        assert_eq!(shown(), (Some("B".into()), vec![(Some(0), 62)]));
        tx.send(Command::Panic(None)).unwrap();
        tx.send(show("C", 64)).unwrap();
        w.commands(&e, now);
        assert_eq!((w.sequence.as_ref().map(|s| s.name()), shown().0.as_deref()), (Some("C"), Some("C")));
        w.sequence_tick(&e, now);
        tx.send(Command::Panic(None)).unwrap();
        w.commands(&e, now);
        assert!(w.sequence.is_none());
        assert_eq!(shown(), (None, vec![]));
    }

    /// A start dropped as it was stopped before the worker took it up still ends what it had
    /// replaced: a file under a trajectory, and a trajectory under a file. Both had lost their
    /// status to it, so nothing else would stop their notes. Seen failing with `end_superseded`
    /// not called: the file played on under the dropped trajectory, and with that call alone put
    /// back, the trajectory under the dropped file.
    #[test]
    fn a_start_dropped_before_it_began_still_ends_what_it_replaced() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let now = Instant::now();
        let seq = NoteSequence { name: "song".into(), notes: vec![timed(0, 5000, 60, Some(0))], controls: vec![] };
        let song = |generation| Command::Sequence(Box::new(SequencePlayer::new(seq.clone(), now)), generation);
        let spec = holding("t", &[(64, Some(1))]);

        e.play_sequence(seq.clone(), 0).unwrap();
        tx.send(song(e.playback_generation())).unwrap();
        w.commands(&e, now);
        w.sequence_tick(&e, now);
        w.send_queued_notes();
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 60)], "the file plays");
        e.play_trajectory(&spec).unwrap();
        let replaced = e.playback_epoch();
        e.stop_trajectory();
        tx.send(Command::Play(runner(&spec, now), replaced, None)).unwrap();
        w.commands(&e, now);
        assert!(w.sequence.is_none() && w.runner.is_none(), "the file ended and the trajectory did not begin");
        assert_eq!(notes_of(&w.sent, 0x80), vec![(0, 60)], "the file's key is let go");

        w.sent.clear();
        e.play_trajectory(&spec).unwrap();
        tx.send(Command::Play(runner(&spec, now), e.playback_epoch(), None)).unwrap();
        w.commands(&e, now);
        w.trajectory(&e, now);
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 64)], "the trajectory plays");
        e.play_sequence(seq.clone(), 0).unwrap();
        let replaced = e.playback_generation();
        assert_eq!(e.stop_midi_file().as_deref(), Some("song"));
        tx.send(song(replaced)).unwrap();
        w.commands(&e, now);
        assert!(w.sequence.is_none() && w.runner.is_none(), "the trajectory ended and the file did not begin");
        assert_eq!(notes_of(&w.sent, 0x80), vec![(0, 64)], "the trajectory's key is let go");
        e.shutdown();
    }

    /// A file started right after a PANIC or a trajectory, before the worker has taken either up,
    /// keeps its status, so it can be seen and stopped.
    #[test]
    fn a_file_started_before_the_worker_takes_up_a_panic_keeps_its_status() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        e.play_sequence(song(false), 0).unwrap();
        for before in [Command::Panic(None), Command::Play(runner(&sweep(300), now), 0, None)] {
            w.sequence = Some(SequencePlayer::new(song(false), now));
            w.sequence_generation = e.playback_generation();
            e.stop_and_panic();
            e.play_sequence(song(false), 0).unwrap();
            tx.send(before).unwrap();
            w.commands(&e, now);
            assert!(w.sequence.is_none(), "the file before it ended");
            assert!(e.status().midi_playback.is_some());
        }
        e.shutdown();
    }

    #[test]
    fn lab_trajectory_queued_after_panic_keeps_its_guard_identity() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        // Drive only this worker. The previous gesture is already running.
        e.shutdown();
        let old = e.playback_epoch();
        tx.send(Command::Play(runner(&sweep(500), now), old, None)).unwrap();
        w.commands(&e, now);
        assert!(w.runner.is_some());
        e.stop_and_panic();
        tx.send(Command::Panic(None)).unwrap();
        // The UI has since published a fresh start, but the worker still
        // has the older PANIC ahead of the new command.
        let new = e.playback_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let spec = sweep(300);
        e.update_status(|st| st.trajectory = Some(TrajectoryProgress {
            name: spec.name.clone(), progress: 0., elapsed_ms: 0, duration_ms: 300, started_ms: 17,
        }));
        tx.send(Command::Play(runner(&spec, now), new, None)).unwrap();
        w.commands(&e, now);
        let start = || e.status().trajectory.map(|t| t.started_ms);
        assert_eq!(w.runner_epoch, new);
        assert_eq!(start(), Some(17), "PANIC cleared the newer level guard's identity");
        w.trajectory(&e, now);
        assert_eq!(start(), Some(17));
        // Reverse order. An intervening start already received by the
        // worker must end when the delayed PANIC actually stops it.
        tx.send(Command::Panic(None)).unwrap();
        w.commands(&e, now);
        assert!(w.runner.is_none() && start().is_none());
    }

    /// PANIC and the window taking the synth for something of its own each end a notes-only file.
    #[test]
    fn panic_and_a_window_takeover_end_a_notes_only_midi_file() {
        for end in [|e: &Engine| e.stop_and_panic(), |e: &Engine| drop(e.window_took_control("Stage switch: SING"))] {
            let e = offline();
            e.claim_control(&agent(), false, Duration::ZERO).unwrap();
            e.start_playback_for(&agent(), || e.play_sequence(song(false), 0)).unwrap().unwrap();
            assert!(e.window_touched("RIGHT CUTOFF").plays_on);
            end(&e);
            assert!(e.status().midi_playback.is_none());
            e.shutdown();
        }
    }

    /// The Voice Field draws a trajectory's keys on the panel that plays them, so the status
    /// carries the panel with each held key, and a stop clears them with the notes.
    #[test]
    fn held_keys_name_the_panel_each_trajectory_note_plays_on() {
        let e = offline();
        let mut spec = sweep(10_000);
        for (notes, panel) in [(vec![62], Some(3)), (vec![50], None)] {
            spec.audition_notes.push(ps3300_core::trajectory::TrajectoryNoteEvent {
                time_norm: 0.0,
                notes,
                velocity: 90,
                action: NoteAction::Hold,
                panel,
            });
        }
        e.play_trajectory(&spec).unwrap();
        assert!(wait_until(|| e.status().held_keys.len() == 2, 1000), "{:?}", e.status().held_keys);
        let mut keys = e.status().held_keys;
        keys.sort();
        assert_eq!(keys, vec![(None, 50), (Some(2), 62)], "RIGHT is panel index 2");
        e.stop_trajectory();
        assert!(e.status().held_keys.is_empty(), "a stop clears the keys with the notes");
        e.shutdown();
    }

    #[test]
    fn swoop_starts_coarse_high_and_glides_back_to_rest() {
        let e = offline();
        let rest = e.live_patch().get(CcTarget::Panel(0), panel::SG_COARSE);
        e.write(|s| s.note_swoop = Some(NoteSwoop { semitones: 5.0, time_ms: 300, easing: Default::default() }));
        e.audition(&[60], 90, 100);
        let high = swoop_cc(rest, 5.0);
        assert!(wait_until(|| e.live_patch().get(CcTarget::Panel(2), panel::SG_COARSE) == high, 500), "starts 5 semitones up");
        assert!(wait_until(|| (0..3).all(|p| e.live_patch().get(CcTarget::Panel(p), panel::SG_COARSE) == rest), 1000), "lands on the note");
        // A second note mid-glide restarts from the same rest, not from wherever the glide was.
        e.audition(&[62], 90, 100);
        std::thread::sleep(Duration::from_millis(100));
        e.audition(&[64], 90, 100);
        assert!(wait_until(|| e.live_patch().get(CcTarget::Panel(1), panel::SG_COARSE) == rest, 1000));
        assert!(!e.read(|s| s.history.can_undo()), "the swoop leaves no undo entries");
        e.shutdown();
    }

    fn timed(start_ms: u64, hold_ms: u64, note: u8, panel: Option<u8>) -> ps3300_core::trajectory::TimedNote {
        ps3300_core::trajectory::TimedNote { start_ms, hold_ms, note, velocity: 96, panel }
    }

    #[test]
    fn sequence_controls_move_the_live_patch_without_undo_and_playback_ends() {
        let e = offline();
        let mut vib = PartialSemanticPatch::default();
        vib.panel_mut(2).sg_mod_mg1 = Some(0.5);
        let seq = NoteSequence {
            name: "midi".into(),
            notes: vec![timed(0, 200, 67, Some(2))],
            controls: vec![ps3300_core::trajectory::TimedControl {
                at_ms: 50,
                patch: vib,
                ccs: vec![(CcTarget::Panel(1), panel::DLPF_CUTOFF, 99), (CcTarget::Mixer, mixer::CH3_VOLUME, 77)],
                pot_dump: None,
            }],
        };
        let before = e.live_patch().get(CcTarget::Panel(2), panel::SG_MOD_MG1);
        let info = e.play_sequence(seq, 0).unwrap();
        assert_eq!((info.notes, info.controls, info.duration_ms), (1, 1, 200));
        assert!(e.status().midi_playback.is_some());
        assert!(wait_until(|| e.live_patch().get(CcTarget::Panel(2), panel::SG_MOD_MG1) != before, 1000), "control lands");
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), 99, "a raw control change lands with it");
        assert_eq!(e.live_patch().get(CcTarget::Mixer, mixer::CH3_VOLUME), 77);
        assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::SG_MOD_MG1), before, "other panels untouched");
        assert!(wait_until(|| e.status().midi_playback.is_none(), 2000), "playback ends by itself");
        assert!(!e.read(|s| s.history.can_undo()), "automation leaves no undo entries");
        e.shutdown();
    }

    #[test]
    fn panic_stops_a_midi_playback() {
        let e = offline();
        let mut vib = PartialSemanticPatch::default();
        vib.panel_mut(0).cutoff = Some(1.0);
        let seq = NoteSequence {
            name: "long".into(),
            notes: (0..50).map(|i| timed(i * 200, 150, 60, Some(0))).collect(),
            controls: vec![ps3300_core::trajectory::TimedControl { at_ms: 1500, patch: vib, ccs: vec![], pot_dump: None }],
        };
        e.play_sequence(seq, 0).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        e.stop_and_panic();
        assert!(wait_until(|| e.status().midi_playback.is_none(), 1000));
        let cutoff = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        std::thread::sleep(Duration::from_millis(1600));
        assert!(e.status().midi_playback.is_none(), "stays stopped");
        assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), cutoff, "later controls never fire");
        e.shutdown();
    }

    #[test]
    fn a_mode_change_stops_a_midi_playback() {
        let e = offline();
        let (_tx, rx) = std::sync::mpsc::channel();
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, ..Default::default() });
        assert!(w.config.layout.multi_channel);
        let seq = NoteSequence { name: "grouped".into(), notes: vec![timed(0, 5000, 60, Some(0))], controls: vec![] };
        // As play_sequence does: the status first, then the player.
        e.update_status(|s| {
            s.midi_playback = Some(TrajectoryProgress { name: "grouped".into(), progress: 0.0, elapsed_ms: 0, duration_ms: 5000, started_ms: 1 })
        });
        w.sequence = Some(SequencePlayer::new(seq, Instant::now()));
        w.sequence_tick(&e, Instant::now());
        assert!(e.status().midi_playback.is_some());

        w.set_multi_channel(&e, true);
        assert!(w.sequence.is_some(), "the same mode keeps playing");
        w.set_multi_channel(&e, false);
        assert!(w.sequence.is_none() && w.note_queue.is_empty(), "panel routing no longer holds");
        assert!(e.status().midi_playback.is_none());
        assert!(!e.status().layout.multi_channel);
        e.shutdown();
    }

    /// A file's last logical step schedules 30 offs. Only 24 fit, so the remaining six still
    /// belong to the old Global channel if the layout changes at the very next tick.
    #[test]
    fn a_global_change_releases_the_last_batch_on_the_original_channel() {
        let e = offline();
        e.shutdown();
        let (tx, mut w, clock) = clocked_worker(&e);
        w.set_global_channel(&e, 15);
        w.set_multi_channel(&e, false);
        link_silent(&mut w);
        let t = clock.now();
        let life = WorkerLife::new();
        let seq = NoteSequence {
            name: "release".into(),
            notes: (50..80).map(|key| timed(0, 50, key, None)).collect(),
            controls: vec![],
        }.sanitized();
        tx.send(Command::Sequence(Box::new(SequencePlayer::new(seq, t)), e.playback_generation())).unwrap();
        for tick in 0..=5 {
            clock.sleep_until(at_tick(t, tick));
            assert!(w.wake(&life).is_none());
        }
        let expected: Vec<_> = (50..80).map(|key| (15, key)).collect();
        assert_eq!(notes_of(&w.sent, 0x90), expected);
        assert_eq!(notes_of(&w.sent, 0x80).len(), 24);
        assert!(w.sequence.is_none());
        assert_eq!(w.note_queue.len(), 6);

        tx.send(Command::SetGlobalChannel(7)).unwrap();
        clock.sleep_until(at_tick(t, 6));
        assert!(w.wake(&life).is_none());
        assert_eq!(w.config.layout.global_channel, 7);
        assert_eq!(notes_of(&w.sent, 0x80), expected);
        assert!(w.owners[15].iter().all(|&mask| mask == 0));
        assert!(w.note_queue.is_empty());
    }

    #[test]
    fn stopping_file_playback_leaves_a_shared_sustain_until_its_own_release() {
        let e = offline();
        e.shutdown();
        let (tx, mut w, clock) = clocked_worker(&e);
        let t = clock.now();
        let seq = NoteSequence { name: "shared".into(), notes: vec![timed(0, 5000, 60, None)], controls: vec![] };
        let generation = e.playback_generation();
        tx.send(Command::Sequence(Box::new(SequencePlayer::new(seq, t)), generation)).unwrap();
        assert!(w.wake(&WorkerLife::new()).is_none());
        assert_eq!(notes_of(&w.sent, 0x90), [(0, 60), (1, 60), (2, 60)]);

        tx.send(Command::Sustain { notes: vec![(60, Some(1))], velocity: 90, hold: Duration::from_secs(1) }).unwrap();
        tx.send(Command::StopSequence(generation + 1)).unwrap();
        w.commands(&e, t);
        assert_eq!(notes_of(&w.sent, 0x80), [(0, 60), (2, 60)], "CENTER is still held");
        tx.send(Command::Release(vec![(60, Some(1))])).unwrap();
        w.commands(&e, t);
        assert_eq!(notes_of(&w.sent, 0x80), [(0, 60), (1, 60), (2, 60)]);
    }

    /// A single late wake takes every remaining step. Four all-panel notes fill the span. Both
    /// ends of the fifth wait for the next one, unless the file is stopped or replaced first.
    #[test]
    fn a_late_final_batch_only_sounds_if_the_file_continues() {
        for action in ["continue", "global", "mode", "panic", "trajectory", "superseded"] {
            let e = offline();
            e.shutdown();
            let (tx, mut w, clock) = clocked_worker(&e);
            link_silent(&mut w);
            let t = clock.now();
            let life = WorkerLife::new();
            let seq = NoteSequence {
                name: "late".into(),
                notes: (0..5).map(|i| timed(10 + i * 10, 10, 60 + i as u8, None)).collect(),
                controls: vec![],
            }.sanitized();
            let info = SequenceInfo {
                name: seq.name.clone(), duration_ms: seq.duration_ms(), lead_in_ms: 0,
                notes: seq.notes.len(), controls: 0, stopped_trajectory: None,
            };
            let generation = e.show_playback(&info, [true; 3]);
            tx.send(Command::Sequence(Box::new(SequencePlayer::new(seq, t)), generation)).unwrap();
            assert!(w.wake(&life).is_none());
            clock.sleep_until(at_tick(t, 6));
            assert!(w.wake(&life).is_none());
            assert!(w.sequence.is_none());
            assert_eq!(w.note_queue.len(), 2);
            assert!(e.status().midi_playback.is_some(), "still waiting for the last span");

            let mark = w.sent.len();
            match action {
                "continue" => {}
                "global" => tx.send(Command::SetGlobalChannel(7)).unwrap(),
                "mode" => w.set_multi_channel(&e, false),
                "panic" => tx.send(Command::Panic(None)).unwrap(),
                "trajectory" => {
                    let r = runner(&holding("takeover", &[(64, Some(2))]), clock.now());
                    tx.send(Command::Play(r, e.playback_epoch(), None)).unwrap();
                }
                "superseded" => {
                    e.show_playback(&info, [true; 3]);
                    w.end_superseded(&e);
                }
                _ => unreachable!(),
            }
            clock.sleep_until(at_tick(t, 7));
            assert!(w.wake(&life).is_none());
            let sent = &w.sent[mark..];
            let last = vec![(0, 64), (1, 64), (2, 64)];
            let starts = match action {
                "continue" => last.clone(),
                "trajectory" => vec![(1, 64)],
                _ => vec![],
            };
            assert_eq!(notes_of(sent, 0x90), starts, "{action}");
            assert_eq!(notes_of(sent, 0x80), if action == "continue" { last } else { vec![] }, "{action}");
            assert!(w.note_queue.is_empty(), "{action}");
            assert_eq!(e.status().midi_playback.is_some(), action == "superseded", "{action}");
        }
    }

    /// A 10 s trajectory that holds `notes` from the start; panels are 1-based.
    fn holding(name: &str, notes: &[(u8, Option<u8>)]) -> TrajectorySpec {
        let mut s = sweep(10_000);
        s.name = name.into();
        s.keyframes[0].note_events.clear();
        s.audition_notes = notes
            .iter()
            .map(|&(n, panel)| TrajectoryNoteEvent { time_norm: 0.0, notes: vec![n], velocity: 90, action: NoteAction::Hold, panel })
            .collect();
        s
    }

    fn runner(spec: &TrajectorySpec, now: Instant) -> Box<TrajectoryRunner> {
        Box::new(TrajectoryRunner::new(spec.resolve(&SemanticPatch::default()).unwrap(), now))
    }

    fn worker(e: &Arc<Engine>, layout: WireLayout) -> (Sender<Command>, Worker) {
        // Its own worker, if it has been shut down, took its last pots.
        e.pot_writes().closed = None;
        let (tx, rx) = mpsc::channel();
        (tx, Worker::new(Arc::downgrade(e), rx, EngineConfig { midi_enabled: false, layout, ..Default::default() }))
    }

    fn swoop_strike(e: &Engine, panel: Option<u8>, velocity: u8, ms: u64) -> Command {
        Command::Audition { notes: vec![60], velocity, hold: Duration::from_millis(ms), panel, swoop: e.review_swoop().unwrap() }
    }

    #[test]
    fn swoop_restrike_before_flush_keeps_only_the_new_attack_and_deadline() {
        let e = offline();
        e.shutdown();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        let at = |ms| now + Duration::from_millis(ms);
        let home = e.live_patch();
        let revision = e.read(|s| s.history.revision());
        e.write(|s| s.note_swoop = ps3300_core::factory::rave_swoop().note_swoop);
        tx.send(swoop_strike(&e, Some(0), 81, 100)).unwrap();
        tx.send(swoop_strike(&e, Some(0), 97, 400)).unwrap();
        tx.send(swoop_strike(&e, Some(1), 76, 300)).unwrap();
        w.commands(&e, now);
        w.send_tick(&e, now);
        let notes = |w: &Worker| w.sent.iter().filter(|m| is_note_message(m)).cloned().collect::<Vec<_>>();
        assert_eq!(notes(&w), [vec![0x90, 60, 97], vec![0x91, 60, 76]]);
        w.auditions(at(100));
        assert!(notes_of(&w.sent, 0x80).is_empty(), "the replaced hold no longer ends the key");

        // After dispatch a restrike really does need the earlier release.
        tx.send(swoop_strike(&e, Some(0), 88, 300)).unwrap();
        w.commands(&e, at(150));
        w.send_tick(&e, at(150));
        w.auditions(at(400));
        assert_eq!(&notes(&w)[2..], [vec![0x80, 60, 0], vec![0x90, 60, 88], vec![0x81, 60, 0]]);
        w.auditions(at(450));
        assert_eq!(&notes(&w)[5..], [vec![0x80, 60, 0]]);
        assert!(w.owners.iter().all(|ch| ch[60] == 0));
        w.swoop_tick(&e, at(1500));
        assert_eq!(e.live_patch(), home);
        assert_eq!(e.read(|s| s.history.revision()), revision);
    }

    #[test]
    fn an_expired_swoop_cannot_borrow_a_later_strikes_release() {
        let e = offline();
        e.shutdown();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let t = Instant::now();
        e.write(|s| s.note_swoop = ps3300_core::factory::rave_swoop().note_swoop);
        tx.send(swoop_strike(&e, None, 81, 100)).unwrap();
        w.commands(&e, t);
        let later = t + Duration::from_millis(150);
        w.auditions(later);
        tx.send(swoop_strike(&e, None, 97, 500)).unwrap();
        w.commands(&e, later);
        w.send_tick(&e, later);
        assert_eq!(notes_of(&w.sent, 0x90), [(0, 60), (1, 60), (2, 60)]);
        assert!(notes_of(&w.sent, 0x80).is_empty());
        assert!(!w.sent.iter().any(|m| is_note_message(m) && m[2] == 81));
        w.auditions(later + Duration::from_millis(500));
        assert_eq!(notes_of(&w.sent, 0x80), [(0, 60), (1, 60), (2, 60)]);
    }

    #[test]
    fn an_armed_strike_can_replace_a_swoop_still_waiting_to_start() {
        let e = offline();
        e.shutdown();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        e.write(|s| s.note_swoop = ps3300_core::factory::rave_swoop().note_swoop);
        tx.send(armed_command([Some(500), None, None])).unwrap();
        w.commands(&e, now);
        let strike = now + Duration::from_millis(ARM_LEAD_MS);
        tx.send(swoop_strike(&e, None, 81, 500)).unwrap();
        w.commands(&e, strike);
        w.armed_tick(&e, strike);
        w.send_tick(&e, strike);
        assert_eq!(notes_of(&w.sent, 0x90).len(), 6, "just the armed chord across three panels");
        assert!(notes_of(&w.sent, 0x80).is_empty());
        assert!(!w.sent.iter().any(|m| is_note_message(m) && m[2] == 81));
        w.armed_tick(&e, strike + Duration::from_secs(2));
        w.auditions(strike + Duration::from_secs(2));
        assert_eq!(notes_of(&w.sent, 0x80).len(), 6);
        assert_eq!(holds_sent(&w.sent).last(), Some(&[false; 3]));
    }

    #[test]
    fn swoop_replacement_leaves_other_owners_and_panic_in_control() {
        let e = offline();
        e.shutdown();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        let home = e.live_patch();
        e.write(|s| s.note_swoop = ps3300_core::factory::rave_swoop().note_swoop);
        tx.send(Command::Sustain { notes: vec![(60, Some(0))], velocity: 75, hold: Duration::from_secs(2) }).unwrap();
        for velocity in [81, 97] {
            tx.send(swoop_strike(&e, None, velocity, 500)).unwrap();
        }
        w.commands(&e, now);
        w.send_tick(&e, now);
        assert_eq!(notes_of(&w.sent, 0x90), [(0, 60), (1, 60), (2, 60)]);
        w.auditions(now + Duration::from_secs(1));
        assert_eq!(notes_of(&w.sent, 0x80), [(1, 60), (2, 60)]);
        tx.send(swoop_strike(&e, Some(1), 95, 500)).unwrap();
        tx.send(Command::Panic(None)).unwrap();
        let stop = now + Duration::from_secs(1);
        w.commands(&e, stop);
        w.send_tick(&e, stop);
        assert_eq!(notes_of(&w.sent, 0x90).len(), 3);
        assert!(w.deferred_notes.is_empty() && w.audition_offs.is_empty() && w.sustain_offs.is_empty());
        assert!(w.owners.iter().all(|ch| ch[60] == 0));
        assert_eq!(e.live_patch(), home);
    }

    #[test]
    fn instrument_shared_destinations_release_only_the_final_owner() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let t = Instant::now();
        for (panel, length) in [(None, 1), (Some(0), 3)] {
            tx.send(Command::Audition { notes: vec![60], velocity: 90, hold: Duration::from_secs(length), panel, swoop: None }).unwrap();
        }
        tx.send(Command::Sustain { notes: vec![(60, Some(0))], velocity: 70, hold: Duration::from_secs(4) }).unwrap();
        w.commands(&e, t);
        assert_eq!(notes_of(&w.sent, 0x90), [(0, 60), (1, 60), (2, 60)]);
        w.auditions(t + Duration::from_secs(3));
        assert_eq!(notes_of(&w.sent, 0x80), [(1, 60), (2, 60)]);
        w.auditions(t + Duration::from_secs(4));
        assert_eq!(notes_of(&w.sent, 0x80), [(0, 60), (1, 60), (2, 60)]);
        e.shutdown();
    }

    #[test]
    fn instrument_withdrawal_and_commit_are_exclusive() {
        let now = Instant::now();
        let make = || Dispatch { deadline: now + Duration::from_secs(1), state: Default::default() };
        let d = make();
        assert!(d.withdraw());
        assert!(!d.claim(now));
        let d = make();
        assert!(d.claim(now));
        assert!(!d.withdraw());
        assert!(!d.claim(now));
        let d = make();
        assert!(!d.claim(d.deadline));
    }

    #[test]
    fn match_preview_uses_published_resonators_even_with_a_pending_edit() {
        let e = offline();
        let initial = e.live_patch();
        assert!(e.try_match_patch(&initial).is_none());
        {
            use ps3300_core::cc::panel;
            let mut seen = e.ccs_on_synth.lock().unwrap();
            for p in 0..3 {
                for cc in [panel::RESO_1, panel::RESO_2, panel::RESO_3] {
                    seen.set(CcTarget::Panel(p), cc, 42);
                }
            }
        }
        assert_eq!(e.try_match_patch(&initial).unwrap().panels[1][ps3300_core::cc::panel::RESO_1 as usize], 42);
        e.ccs_on_synth.lock().unwrap().lose();
        assert!(e.try_match_patch(&initial).is_none());
        let image = crate::fake_synth::filled_image(32, "Match");
        let expected = image.patch();
        {
            let mut publishing = e.image_on_synth.lock().unwrap();
            *publishing = Some(image);
            assert!(e.try_match_patch(&initial).is_none());
        }
        let cc = ps3300_core::cc::panel::RESO_1;
        e.write(|s| s.live_patch.panels[0][cc as usize] = expected.panels[0][cc as usize] ^ 1);
        assert_ne!(e.live_patch(), expected);
        assert_eq!(e.try_match_patch(&initial), Some(expected));
        e.shutdown();
    }

    #[test]
    fn passive_cord_read_rejects_a_sub_cc_difference_without_loading_the_reply() {
        let (e, mut w, home, rx) = passive_cord_request();
        let mut other = home.clone();
        assert!(other.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, 517));
        assert_ne!(other, home);
        assert!(other.patch().same_sound(&home.patch()));
        let before = e.read(|s| (s.live_patch.clone(), s.history.revision()));
        reply_now(&e, &mut w, &other);
        assert_eq!(e.read(|s| (s.live_patch.clone(), s.history.revision())), before);
        assert_eq!(w.last_dump, Some(home));
        assert!(e.last_edit_buffer_dump().is_none());
        assert!(rx.try_recv().unwrap().unwrap_err().contains("differs"));
    }

    fn passive_cord_request() -> (Arc<Engine>, Worker, ProgramImage, Receiver<Result<ProgramImage, String>>) {
        use ps3300_core::{JackId, VirtualCable};
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        link_silent(&mut w);
        let mut home = ProgramImage::from_patch(&e.live_patch());
        assert!(home.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, 516));
        w.last_dump = Some(home.clone());
        e.write(|s| {
            s.live_patch = home.patch();
            s.add_cables(vec![VirtualCable::new(JackId::Mg1Out(2), JackId::ExtFreqControl(1), "")], true).unwrap();
        });
        let (tx, rx) = mpsc::channel();
        command_now(&e, &mut w, Command::VerifyProbeImage(e.route_generation(), tx));
        assert_eq!(w.sent, vec![sysex::current_dump_request(0)]);
        (e, w, home, rx)
    }

    #[test]
    fn passive_cord_read_timestamps_a_released_reply_after_the_request_even_on_a_late_tick() {
        let (e, mut w, home, rx) = passive_cord_request();
        let logical = w.dump_asks[0].left - Duration::from_millis(1);
        let fake = w.config.fake_synth.as_ref().unwrap();
        fake.set_edit_buffer(home.clone());
        fake.set_answer_reads(true);
        fake.set_hold_replies(true);
        assert!(fake.answer(&w.sent[0]).is_empty());
        assert!(fake.release_reply(0));
        // A late grid tick can run the command, then drain a just-released response,
        // while the tick's scheduled time still precedes the actual send.
        let (_tx, commands) = mpsc::channel();
        w.rx = commands;
        assert!(w.tick(&e, logical));
        assert_eq!(rx.try_recv().unwrap().unwrap(), home);
    }

    #[test]
    fn passive_cord_read_rejects_an_identical_image_already_waiting_when_the_request_left() {
        let (e, mut w, home, rx) = passive_cord_request();
        let earlier = w.dump_asks[0].left - Duration::from_millis(1);
        w.incoming_tx.send((earlier, sysex::current_dump_image(0, &home))).unwrap();
        w.incoming(&e);
        assert!(rx.try_recv().unwrap().unwrap_err().contains("stale"));
        // The actual answer still belongs to that request. It must not turn into a PULL.
        assert_eq!(w.dump_asks.len(), 1);
        reply_now(&e, &mut w, &home);
        assert!(w.dump_asks.is_empty() && e.last_edit_buffer_dump().is_none());
    }

    #[test]
    fn passive_cord_read_takes_only_a_fresh_match_and_leaves_pull_alone() {
        let (e, mut w, home, rx) = passive_cord_request();
        let before = e.live_patch();
        reply_now(&e, &mut w, &home);
        assert_eq!(rx.try_recv().unwrap().unwrap(), home);
        assert_eq!(e.live_patch(), before);
        assert!(w.dump_asks.is_empty() && e.last_edit_buffer_dump().is_none());
        let edited = open_image(31, "Brass");
        command_now(&e, &mut w, Command::DumpRequest(None));
        reply_now(&e, &mut w, &edited);
        assert_eq!(e.live_patch().metadata.name, "Brass");
        assert_eq!(w.last_dump, Some(edited));
    }

    #[test]
    fn passive_cord_read_rejects_an_intervening_edit_without_a_second_request() {
        for expired in [false, true] {
            let (e, mut w, home, rx) = passive_cord_request();
            let before = e.live_patch();
            w.field_set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 37, true);
            let current = w.last_dump.clone();
            let mut at = w.dump_asks[0].left;
            if expired {
                at += crate::mode_probe::REPLY_TIMEOUT;
            }
            w.incoming_tx.send((at, sysex::current_dump_image(0, &home))).unwrap();
            w.incoming(&e);
            assert_eq!(w.sent, vec![sysex::current_dump_request(0)]);
            assert!(w.outbox.is_empty() && w.dump_asks.is_empty() && w.late_asks.is_empty());
            assert_eq!(e.live_patch(), before);
            assert_eq!(w.last_dump, current);
            assert!(e.last_edit_buffer_dump().is_none());
            assert!(!matches!(rx.try_recv(), Ok(Ok(_))));
        }
    }

    #[test]
    fn passive_cord_read_cannot_complete_a_program_change() {
        let (e, mut w, home, rx) = passive_cord_request();
        let next = ProgramSlot::new(1, 4);
        command_now(&e, &mut w, Command::Program(next));
        reply_now(&e, &mut w, &home);
        assert_eq!(e.program_change_pending(), Some(next));
        assert!(!matches!(rx.try_recv(), Ok(Ok(_))));
        assert_eq!(e.live_patch().virtual_cables.len(), 1);
        let brass = open_image(31, "Brass");
        reply_now(&e, &mut w, &brass);
        assert!(e.program_change_pending().is_none());
        assert_eq!(e.live_patch().metadata.name, "Brass");
        assert_eq!(w.last_dump, Some(brass));
    }

    #[test]
    fn passive_cord_read_rejects_a_late_reply_after_expiry_without_loading_it() {
        let (e, mut w, home, rx) = passive_cord_request();
        let before = e.live_patch();
        let late = w.dump_asks[0].left + crate::mode_probe::REPLY_TIMEOUT;
        w.expire_asks(late);
        assert_eq!(w.late_asks.len(), 1);
        assert!(rx.try_recv().is_err());
        w.incoming_tx.send((late, sysex::current_dump_image(0, &home))).unwrap();
        w.incoming(&e);
        assert_eq!(e.live_patch(), before);
        assert!(w.late_asks.is_empty() && e.last_edit_buffer_dump().is_none());
        assert_eq!(w.sent, vec![sysex::current_dump_request(0)]);
    }

    #[test]
    fn passive_cord_read_requires_the_same_channel_and_route() {
        for (channel, retire) in [(1, false), (0, true)] {
            let (e, mut w, home, rx) = passive_cord_request();
            if retire {
                e.retire_route();
            }
            let before = e.live_patch();
            w.incoming_tx.send((Instant::now(), sysex::current_dump_image(channel, &home))).unwrap();
            w.incoming(&e);
            assert!(matches!(rx.try_recv(), Ok(Err(_))), "channel {channel}, retired {retire}");
            assert_eq!(e.live_patch(), before);
            assert!(e.last_edit_buffer_dump().is_none());
        }
    }

    #[test]
    fn exact_release_verification_is_not_a_patch_load() {
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout::default());
        link_silent(&mut w);
        let mut home = ProgramImage::from_patch(&e.live_patch());
        home.set_ten_bit(CcTarget::Panel(0), panel::EM_RELEASE, 480);
        w.last_dump = Some(home.clone());
        e.write(|s| {
            s.load_patch("home", home.patch());
            s.edit("local name", |p| p.metadata.name = "My sound".into());
        });
        let revision = e.read(|s| s.history.revision());
        let (tx, rx) = mpsc::channel();
        command_now(&e, &mut w, Command::VerifyImage(e.route_generation(), tx));
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, &home))).unwrap();
        w.incoming(&e);
        assert_eq!(e.live_patch().metadata.name, "My sound");
        assert_eq!(revision, e.read(|s| s.history.revision()));
        assert_eq!(rx.try_recv().unwrap().unwrap(), home);
    }

    #[test]
    fn exact_release_keeps_low_bits_and_rejects_stale_restore() {
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout::default());
        link_silent(&mut w);
        let target = CcTarget::Panel(0);
        let cc = ps3300_core::cc::panel::EM_RELEASE;
        let mut home = ProgramImage::from_patch(&e.live_patch());
        assert!(home.set_ten_bit(target, cc, 480));
        assert!(home.set_ten_bit(CcTarget::Panel(2), cc, 517));
        let mut changed = home.clone();
        assert!(changed.set_ten_bit(target, cc, 671));
        w.last_dump = Some(home.clone());
        e.write(|s| s.load_patch("home", home.patch()));
        let make = |expected: &ProgramImage, value| DialEdit {
            dial: ExactDial::Release,
            expected: expected.clone(), values: [Some(value), None, None],
            route: e.route_generation(), panic: e.panic_count(),
            revision: e.read(|s| s.history.revision()),
            valid_until: Instant::now() + Duration::from_secs(1),
        };
        let send = |w: &mut Worker, edit| {
            let (tx, rx) = mpsc::channel();
            command_now(&e, w, Command::ExactEdit(Box::new(edit), tx));
            rx.recv().unwrap()
        };
        let mut expired = make(&home, 671);
        expired.valid_until = Instant::now();
        assert!(send(&mut w, expired).is_err());
        send(&mut w, make(&home, 671)).unwrap();
        assert!(w.last_dump.as_ref() == Some(&changed));
        let mut stale = make(&changed, 480);
        stale.route = stale.route.wrapping_add(1);
        assert!(send(&mut w, stale).is_err());
        let mut stopped = make(&changed, 480);
        stopped.panic = stopped.panic.wrapping_add(1);
        assert!(send(&mut w, stopped).is_err());
        let mut moved = changed.clone();
        moved.set_ten_bit(CcTarget::Panel(2), cc, 518);
        w.last_dump = Some(moved);
        assert!(send(&mut w, make(&changed, 480)).is_err());
        w.last_dump = Some(changed.clone());
        let lock = e.try_lock_slot_write().unwrap();
        assert!(send(&mut w, make(&changed, 480)).is_err());
        drop(lock);
        send(&mut w, make(&changed, 480)).unwrap();
        assert!(w.last_dump.as_ref() == Some(&home));
        let dumps: Vec<_> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).collect();
        assert!(dumps == vec![(None, changed), (None, home)]);
    }

    #[test]
    fn exact_release_family_round_trips_every_continuous_field() {
        use ExactDial::*;
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout::default());
        link_silent(&mut w);
        for dial in [Attack, Decay, Sustain, Release, Intensity, R1, R2, R3, Level] {
            let mut home = ProgramImage::from_patch(&e.live_patch());
            let mut idea = home.clone();
            for i in 0..3 {
                let (target, cc) = dial.field(i);
                assert!(home.set_ten_bit(target, cc, 517));
                assert!(idea.set_ten_bit(target, cc, [516, 517, 355][i]));
            }
            w.last_dump = Some(home.clone());
            e.write(|s| s.load_patch("home", home.patch()));
            for (from, to) in [(&home, &idea), (&idea, &home)] {
                let edit = DialEdit {
                    dial, expected: from.clone(),
                    values: [Some(dial.read(to,0)), None, Some(dial.read(to,2))],
                    route:e.route_generation(), panic:e.panic_count(),
                    revision:e.read(|s| s.history.revision()),
                    valid_until:Instant::now()+Duration::from_secs(1),
                };
                w.exact_edit(&e,edit).unwrap();
                assert_eq!(w.last_dump.as_ref(),Some(to),"{dial:?}");
                assert_eq!(sysex::dump_image(w.sent.last().unwrap()), Some((None,to.clone())));
                assert!(e.live_patch().diff(&to.patch()).next().is_none());
            }
        }
    }

    #[test]
    fn session_tuning_expires_on_reconnect_and_rejects_a_late_measurement() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let open = |w: &mut Worker| {
            w.config.fake_synth = Some(FakeSynth::new());
            w.scan_with(&e, Instant::now(), || vec!["PS-3300".into()], || true);
            e.route_generation()
        };
        let old = open(&mut w);
        let first = TuningCorrection { fine_cents: 8.0, ..Default::default() };
        let at = Instant::now();
        e.record_session_tuning([Some(first); 3], at, Some(45.0));
        assert_eq!(e.session_tuning().map(|p| p.map(|s| s.correction)), [Some(first); 3]);

        let new = open(&mut w);
        assert_ne!(new, old);
        assert_eq!(e.session_tuning(), [None; 3]);
        let second = TuningCorrection { fine_cents: -4.0, ..Default::default() };
        let now = Instant::now();
        assert!(e.record_session_tuning_on(new, None, [None, Some(second), None], now, Some(5.0)));
        assert!(e.record_session_tuning_on(new, None, [Some(second), None, None], now, Some(5.0)));
        assert!(!e.record_session_tuning_on(old, None, [Some(first); 3], at, Some(45.0)));
        let kept = Some(SessionTuning { correction: second, at: now, minutes_since_power_on: Some(5.0) });
        assert_eq!(e.session_tuning(), [kept, kept, None]);
        e.shutdown();
    }

    #[test]
    fn a_new_or_retired_port_cannot_display_the_last_synths_reply() {
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout::default());
        for reconnect in [false, true] {
            e.update_status(|s| {
                s.device_identity = Some("old instrument".into());
                s.last_sysex = Some("Received edit buffer (Init Program)".into());
                s.mode_detected = true;
            });
            if reconnect {
                w.on_connected(&e, Instant::now());
            } else {
                w.retire_input(&e, "port closed");
            }
            let s = e.status();
            assert!(!s.mode_detected && s.device_identity.is_none() && s.last_sysex.is_none());
        }
        e.shutdown();
    }

    #[test]
    fn shutdown_clears_the_last_port_evidence() {
        let e = offline();
        e.update_status(|s| {
            s.connection = ConnectionStatus::Connected { port_name: "old".into() };
            s.device_identity = Some("old instrument".into());
            s.last_sysex = Some("previous reply".into());
            s.mode_detected = true;
        });
        assert!(e.shutdown());
        let s = e.status();
        assert!(!s.on_hardware() && !s.mode_detected && s.device_identity.is_none() && s.last_sysex.is_none());
    }

    #[test]
    fn no_mode_confirmation_after_a_port_closes_mid_probe() {
        for failure in ["open", "restore", "release"] {
            let e = offline();
            e.shutdown();
            let (_, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
            e.update_status(|s| s.connection = ConnectionStatus::Connected { port_name: "first".into() });
            let route = e.route_generation();
            w.close_on_send = failure == "open";
            w.on_connected(&e, Instant::now());
            if failure != "open" {
                w.release_held_notes("test probe read the edit buffer");
                let restore = if failure == "restore" {
                    vec![vec![0xB0, 99, 2], vec![0xB0, 98, 34], vec![0xB0, 6, 24]]
                } else {
                    w.owners[0][60] = POLICY_OWNERS;
                    Vec::new()
                };
                w.close_on_send = true;
                let before = w.sent.len();
                w.probe_step(&e, ProbeStep::Detected { multi_channel: false, restore, edit_buffer: Box::default() });
                assert_eq!(w.sent.len(), before + 1, "stop at the failed {failure}");
            }
            assert_ne!(route, e.route_generation(), "{failure}");
            let s = e.status();
            assert!(!s.on_hardware() && !s.mode_detected, "{failure}");
            assert!(w.config.layout.multi_channel, "keep the old layout after a failed {failure}");
            assert!(w.probe.is_none() && w.notes_held.is_none(), "{failure}");
        }
    }

    #[test]
    fn losing_the_port_while_clearing_a_hold_discards_the_reply_and_pending_notes() {
        let e = offline();
        e.shutdown();
        let (_, mut w) = worker(&e, WireLayout::default());
        w.on_connected(&e, Instant::now());
        let route = e.route_generation();
        let (sent, answer) = mpsc::channel();
        w.timed_held.push(sent);
        w.notes_held.as_mut().unwrap().push(vec![0x90, 60, 64]);
        let mut synth = open_image(12, "First").with_attack_hold(1, true);
        play_synth(&mut w, &mut synth, 0);
        w.close_on_send = true;
        w.incoming(&e);
        assert_ne!(route, e.route_generation());
        assert!(answer.try_recv().unwrap().is_err());
        assert!(e.last_edit_buffer_dump().is_none() && e.status().last_sysex.is_none());
        assert!(w.notes_released.is_empty() && w.notes_held.is_none() && w.probe.is_none());
    }

    #[test]
    fn losing_the_port_on_the_first_held_note_does_not_load_or_report_the_reply() {
        let e = offline();
        e.shutdown();
        let (_, mut w) = worker(&e, WireLayout::default());
        w.on_connected(&e, Instant::now());
        let route = e.route_generation();
        let before = e.live_patch();
        w.notes_held.as_mut().unwrap().push(vec![0x90, 60, 64]);
        play_synth(&mut w, &mut open_image(12, "First"), 0);
        w.close_on_send = true;
        w.incoming(&e);
        assert_ne!(route, e.route_generation());
        assert!(w.last_dump.is_none() && e.last_edit_buffer_dump().is_none());
        assert!(e.status().last_sysex.is_none());
        assert_eq!(e.live_patch().diff(&before).count(), 0);
    }

    #[test]
    fn retired_reads_cannot_load_a_patch_on_the_new_global_channel() {
        let e = offline();
        let (_, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        let send = |w: &mut Worker, ch| {
            clock.sleep_until(clock.now() + TICK);
            w.send_raw(&sysex::current_dump_request(ch));
        };
        let receive = |w: &mut Worker, ch, name| {
            w.incoming_tx.send((clock.now(), sysex::current_dump_image(ch, &open_image(12, name)))).unwrap();
            w.incoming(&e);
        };
        w.on_connected(&e, clock.now());
        send(&mut w, 0);
        w.set_global_channel(&e, 7);
        send(&mut w, 7);
        for name in ["Baseline", "Old pull", "Duplicate"] {
            receive(&mut w, 0, name);
            assert!(e.status().last_sysex.is_none() && e.last_edit_buffer_dump().is_none());
        }
        receive(&mut w, 7, "New");
        assert!(e.status().last_sysex.unwrap().contains("New"));
        assert!(w.dump_asks.is_empty());
        // A diagnostic may still explicitly ask a different Global channel.
        send(&mut w, 3);
        receive(&mut w, 3, "Explicit");
        assert!(e.status().last_sysex.unwrap().contains("Explicit"));
        e.shutdown();
    }

    #[test]
    fn a_silent_channel_does_not_block_the_next_explicit_read() {
        let e = offline();
        let (tx, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        // The recovery scan waits 800 ms per channel. Only the last one answers.
        for channel in 0..=7 {
            tx.send(Command::DumpRequest(Some(channel))).unwrap();
            w.commands(&e, clock.now());
            assert_eq!(w.sent.last(), Some(&sysex::current_dump_request(channel)));
            clock.sleep_until(clock.now() + Duration::from_millis(800));
        }
        let found = sysex::current_dump_image(7, &open_image(12, "Found"));
        w.incoming_tx.send((clock.now(), found.clone())).unwrap();
        w.incoming(&e);
        assert_eq!(e.last_edit_buffer_dump().unwrap().raw, found);
        // Replies on other channels must still consume their own requests.
        let waiting: Vec<_> = w.late_asks.iter().chain(&w.dump_asks).map(|a| a.channel).collect();
        assert_eq!(waiting, (0..7).collect::<Vec<_>>());
        e.shutdown();
    }

    #[test]
    fn a_silent_explicit_read_cannot_block_a_later_global_pull() {
        let e = offline();
        let (tx, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        tx.send(Command::DumpRequest(Some(7))).unwrap();
        w.commands(&e, clock.now());
        clock.sleep_until(clock.now() + LATE_REPLY_WAIT + TICK);
        tx.send(Command::DumpRequest(None)).unwrap();
        w.commands(&e, clock.now());
        assert_eq!(w.sent.last(), Some(&sysex::current_dump_request(0)));
        let pulled = sysex::current_dump_image(0, &open_image(17, "Pulled"));
        w.incoming_tx.send((clock.now(), pulled.clone())).unwrap();
        w.incoming(&e);
        assert_eq!(e.last_edit_buffer_dump().unwrap().raw, pulled);
        assert!(w.late_asks.is_empty() && w.dump_asks.is_empty());
        e.shutdown();
    }

    #[test]
    fn a_diagnostic_reply_cannot_complete_a_global_program_change() {
        let e = offline();
        let (tx, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        let slot = ProgramSlot::new(1, 4);
        tx.send(Command::Program(slot)).unwrap();
        w.commands(&e, clock.now());
        clock.sleep_until(clock.now() + PROGRAM_CHANGE_SPACING);
        w.send_waiting(clock.now());
        clock.sleep_until(clock.now() + TICK);
        tx.send(Command::DumpRequest(Some(7))).unwrap();
        w.commands(&e, clock.now());
        assert_eq!(w.sent.last(), Some(&sysex::current_dump_request(7)));
        w.incoming_tx.send((clock.now(), sysex::current_dump_image(7, &open_image(17, "Other")))).unwrap();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), Some(slot));
        assert!(e.last_edit_buffer_dump().is_none());
        w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &open_image(20, "Program")))).unwrap();
        w.incoming(&e);
        assert!(e.program_change_pending().is_none());
        assert_eq!(e.live_patch().metadata.name, "Program");
        e.shutdown();
    }

    #[test]
    fn a_renewed_pull_preserves_edits_after_the_original_request() {
        for spaced in [false, true] {
            let e = offline();
            let (_, mut w, clock) = clocked_worker(&e);
            link_silent(&mut w);
            w.on_connected(&e, clock.now());
            w.set_global_channel(&e, 7);
            w.set_global_channel(&e, 0);
            clock.sleep_until(clock.now() + TICK);
            w.send_raw(&sysex::current_dump_request(0));
            let image = open_image(12, "Before");
            let target = CcTarget::Panel(1);
            let cc = panel::DLPF_PEAK;
            let newer = (image.patch().get(target, cc) + 33) % 128;
            w.send_raw(&[0xb1, cc, newer]);
            if !spaced {
                clock.sleep_until(clock.now() + TICK);
            }
            // The retired probe really did answer. Both its reply and the
            // original PULL's were made before the CC. The renewal is later.
            w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &image))).unwrap();
            w.incoming(&e);
            assert_eq!(!w.outbox.is_empty(), spaced);
            clock.sleep_until(clock.now() + TICK);
            w.send_waiting(clock.now());
            w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &image))).unwrap();
            w.incoming(&e);
            assert_eq!(w.last_dump.as_ref().unwrap().patch().get(target, cc), newer);
            e.shutdown();
        }
    }

    #[test]
    fn returning_to_a_channel_with_a_lost_probe_retries_an_ambiguous_pull_once() {
        let e = offline();
        let (_, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        w.on_connected(&e, clock.now());
        w.set_global_channel(&e, 7);
        w.set_global_channel(&e, 0);
        clock.sleep_until(clock.now() + TICK);
        let request = sysex::current_dump_request(0);
        w.send_raw(&request);
        let before = w.sent.len();
        clock.sleep_until(clock.now() + TICK);
        w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &open_image(10, "Ambiguous")))).unwrap();
        w.incoming(&e);
        assert!(e.status().last_sysex.is_none());
        assert_eq!(w.sent[before..], [request]);
        clock.sleep_until(clock.now() + TICK);
        w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &open_image(12, "Fresh")))).unwrap();
        w.incoming(&e);
        assert!(e.status().last_sysex.unwrap().contains("Fresh"));
        assert!(w.dump_asks.is_empty());
        e.shutdown();
    }

    #[test]
    fn the_wait_for_a_spaced_retry_does_not_admit_an_unsolicited_image() {
        let e = offline();
        let (_, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        w.on_connected(&e, clock.now());
        w.set_global_channel(&e, 7);
        w.set_global_channel(&e, 0);
        clock.sleep_until(clock.now() + TICK);
        w.send_raw(&sysex::current_dump_request(0));
        for name in ["Ambiguous", "Too soon"] {
            w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &open_image(11, name)))).unwrap();
            w.incoming(&e);
            assert!(w.dump_asks.is_empty() && e.status().last_sysex.is_none());
        }
        assert_eq!(w.outbox.len(), 1);
        clock.sleep_until(clock.now() + TICK);
        w.send_waiting(clock.now());
        w.incoming_tx.send((clock.now(), sysex::current_dump_image(0, &open_image(12, "Retry")))).unwrap();
        w.incoming(&e);
        assert!(e.status().last_sysex.unwrap().contains("Retry"));
        e.shutdown();
    }

    #[test]
    fn changing_global_before_the_baseline_discards_the_probe_without_a_nudge() {
        let e = offline();
        e.shutdown();
        let (_, mut w) = worker(&e, WireLayout::default());
        w.on_connected(&e, Instant::now());
        w.notes_held.as_mut().unwrap().push(vec![0x90, 60, 64]);
        let before = play_synth(&mut w, &mut open_image(12, "Old"), 0);
        w.set_global_channel(&e, 7);
        w.incoming(&e);
        assert_eq!(w.sent.len(), before, "no nudge, new request or held note");
        assert!(w.probe.is_none() && w.notes_held.is_none());
        assert!(e.status().last_sysex.is_none() && e.last_edit_buffer_dump().is_none());
    }

    #[test]
    fn the_probe_respects_a_turn_even_if_configured_for_the_other_mode() {
        for action in ["reply", "timeout", "reconnect", "switch", "exit", "global"] {
            for event in ["turn", "none", "pending turn", "pending program", "pending NRPN"] {
                let pending = event.starts_with("pending");
                if pending && matches!(action, "reply" | "timeout") {
                    continue;
                }
                let turned = event != "none";
                let e = offline();
                e.shutdown();
                let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: false });
                link_silent(&mut w);
                w.start_probe(Instant::now());
                let mut image = open_image(12, "Start");
                let cc = panel::TEMPERAMENT[1];
                image.set_ten_bit(CcTarget::Panel(0), panel::TEMPERAMENT[0], 512);
                image.set_cc(CcTarget::Panel(0), cc, 65);
                reply_now(&e, &mut w, &image);
                w.settle();
                assert_eq!(w.sent[w.sent.len() - 2], [0xb0, cc, 41], "{action}, hand {turned}: {:?}", w.sent);
                let start = w.sent.len();
                if action == "reply" {
                    image.set_cc(CcTarget::Panel(0), cc, 41);
                    w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, &image))).unwrap();
                }
                let messages = match event {
                    "pending program" => vec![vec![0xc0, 17]],
                    "pending NRPN" => vec![vec![0xb0, 99, 2], vec![0xb0, 98, cc], vec![0xb0, 6, 73]],
                    "none" => vec![],
                    _ => vec![vec![0xb0, cc, 73]],
                };
                for msg in messages {
                    w.incoming_tx.send((Instant::now(), msg)).unwrap();
                }
                if !pending {
                    w.incoming(&e);
                }
                match action {
                    "reply" => {}
                    "global" => w.set_global_channel(&e, 4),
                    "timeout" => w.probe_tick(&e, Instant::now() + crate::mode_probe::REPLY_TIMEOUT),
                    "exit" => { let _ = w.release_on_exit(); }
                    _ => {
                        tx.send(if action == "switch" { Command::SelectPort(Some("Next".into())) } else { Command::ReconnectPort }).unwrap();
                        w.commands(&e, Instant::now());
                    }
                }
                let sent = &w.sent[start..];
                let count = sent.iter().filter(|m| m.as_slice() == [0xb0, cc, 65]).count();
                assert_eq!(count, usize::from(!turned), "{action}, {event}: {sent:?}");
                if turned {
                    assert!(!sent.iter().any(|m| m.get(1) == Some(&6)), "no NRPN restore over the hand");
                }
            }
        }
    }

    #[test]
    fn changing_global_restores_only_the_active_nudge_and_ignores_its_reply() {
        for (multi, turned) in [(true, false), (false, false), (true, true), (false, true)] {
            let e = offline();
            e.shutdown();
            let old = WireLayout { global_channel: 4, multi_channel: !multi };
            let (_, mut w) = worker(&e, old);
            w.on_connected(&e, Instant::now());
            let mut image = open_image(12, "Old");
            let cc = panel::TEMPERAMENT[1];
            image.set_ten_bit(CcTarget::Panel(0), panel::TEMPERAMENT[0], 512);
            image.set_cc(CcTarget::Panel(0), cc, 65);
            let original = image.patch().get(CcTarget::Panel(0), cc);
            let reply = |w: &Worker, channel, image: &ProgramImage| {
                w.incoming_tx.send((Instant::now(), sysex::current_dump_image(channel, image))).unwrap();
            };
            reply(&w, 4, &image);
            w.incoming(&e);
            if !multi {
                // The single-channel instrument ignored the plain CC.
                reply(&w, 4, &image);
                w.incoming(&e);
            }
            let nudged = w.sent[w.sent.len() - 2][2];
            assert_ne!(nudged, original);
            image.set_cc(CcTarget::Panel(0), cc, nudged);
            reply(&w, 4, &image);
            if turned {
                w.field_set(CcTarget::Panel(0), cc, 73, true);
            }
            let before = w.sent.len();
            w.set_global_channel(&e, 7);
            let expected: Vec<Vec<u8>> = if turned { vec![] } else {
                WireLayout { multi_channel: multi, ..old }.encode([0xB0, cc, original]).into_iter().map(Vec::from).collect()
            };
            assert_eq!(w.sent[before..], expected, "the original channel and form only");
            w.incoming(&e);
            assert!(w.probe.is_none() && !e.status().mode_detected);
            assert_eq!(e.status().layout, WireLayout { global_channel: 7, ..old });
            assert!(e.status().last_sysex.is_none());
            // The retired request does not consume a new channel's PULL.
            w.send_raw(&sysex::current_dump_request(7));
            reply(&w, 7, &open_image(7, "New"));
            w.incoming(&e);
            assert!(e.status().last_sysex.as_deref().is_some_and(|note| note.contains("New")));
        }
    }

    #[test]
    fn a_previous_global_channel_cannot_confirm_the_new_one() {
        let e = offline();
        e.shutdown();
        let (_, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        w.start_probe(Instant::now());
        e.update_status(|s| {
            s.mode_detected = true;
            s.last_sysex = Some("previous reply".into());
        });
        w.set_global_channel(&e, 7);
        assert!(!e.status().mode_detected && e.status().last_sysex.is_none());
        w.set_global_channel(&e, 0);
        w.probe_step(&e, ProbeStep::Detected { multi_channel: true, restore: vec![], edit_buffer: Box::default() });
        assert!(!e.status().mode_detected, "A to B to A cannot revive the original probe");
        w.start_probe(Instant::now());
        w.probe_step(&e, ProbeStep::Detected { multi_channel: true, restore: vec![], edit_buffer: Box::default() });
        assert!(e.status().mode_detected);
    }

    #[test]
    fn instrument_retired_input_and_queued_write_never_reach_replacement() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let old = FakeSynth::new();
        let new = FakeSynth::new();
        w.config.fake_synth = Some(old.clone());
        let old_input = w.incoming_tx.clone();
        old_input.send((Instant::now(), vec![0x9f, 84, 64])).unwrap();
        w.incoming(&e);
        let first = e.status().keyboard_notes_seen.hold_id(84).unwrap();
        let route = e.route_generation();
        let slot = ProgramSlot::new(0, 0);
        let image = crate::fake_synth::filled_image(32, "A");
        let original = crate::fake_synth::filled_image(72, "B");
        new.set_program(slot, original.clone());
        let msg = sysex::program_dump(0, slot, &image);
        let (reply, rx) = mpsc::channel();
        let dispatch = Arc::new(Dispatch { deadline: Instant::now() + Duration::from_secs(1), state: Default::default() });
        tx.send(Command::SlotCommit(route, e.panic_count(), msg.clone(), dispatch, reply)).unwrap();
        w.retire_input(&e, "the MIDI port closed during a send");
        w.config.fake_synth = Some(new.clone());
        assert_eq!(e.status().keyboard_notes_seen.hold_id(84), None, "no hold survives a retired input");
        w.incoming_tx.send((Instant::now(), vec![0x90, 84, 64])).unwrap();
        w.incoming(&e);
        assert!(e.status().keyboard_notes_seen.hold_id(84).unwrap() > first);
        w.incoming_tx.send((Instant::now(), vec![0x80, 84, 64])).unwrap();
        w.incoming(&e);
        assert!(e.status().keyboard_notes_seen.held.is_empty(), "the old channel is gone too");
        assert!(old_input.send((Instant::now(), msg)).is_err());
        w.commands(&e, Instant::now());
        assert!(rx.try_recv().unwrap().is_err());
        assert!(new.program_writes().is_empty() && old.program_writes().is_empty());
        assert_eq!(new.program(slot), Some(original));
        e.shutdown();
    }

    #[test]
    fn instrument_revoked_queue_and_new_attack_have_distinct_owners() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        for (key, revoked) in [(60, true), (64, false)] {
            let op = crate::operation::Operation::new(e.panic_count());
            let cmd = Command::Audition { notes: vec![key], velocity: 90, hold: Duration::from_secs(1), panel: Some(0), swoop: None };
            tx.send(Command::Guarded(op.clone(), e.panic_count(), Box::new(cmd))).unwrap();
            if revoked { op.revoke(); }
        }
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x90), [(0, 64)]);
        e.shutdown();
    }

    /// `(channel, note)` of every message of one kind (0x90 on, 0x80 off), sorted.
    fn notes_of(sent: &[Vec<u8>], kind: u8) -> Vec<(u8, u8)> {
        let mut v: Vec<(u8, u8)> = sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == kind).map(|m| (m[0] & 0x0F, m[1])).collect();
        v.sort();
        v
    }

    /// The attack holds each dump the worker sent carries, in order.
    fn holds_sent(sent: &[Vec<u8>]) -> Vec<[bool; 3]> {
        sent.iter().filter_map(|m| sysex::dump_image(m)).map(|(_, i)| [0, 1, 2].map(|p| i.attack_hold(p))).collect()
    }

    fn armed_command(entries_ms: [Option<u64>; 3]) -> Command {
        Command::ArmedAudition {
            notes: vec![60, 67],
            velocity: 90,
            hold: Duration::from_secs(2),
            entries: entries_ms.map(|e| e.map(Duration::from_millis)),
            image: Box::new(ProgramImage::from_patch(&HardwarePatch::default())),
        }
    }

    /// An armed audition: one dump arms LEFT and RIGHT, the notes go out `ARM_LEAD_MS` later,
    /// LEFT's hold clears `ARM_ENTRY_LAG_MS` before its 500 ms entry and RIGHT's before its
    /// 1000 ms one, each in its own dump, and the notes end at the hold.
    #[test]
    fn an_armed_audition_strikes_after_the_arming_dump_and_clears_each_panel_on_time() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let t0 = Instant::now();
        tx.send(armed_command([Some(500), None, Some(1000)])).unwrap();
        w.commands(&e, t0);
        assert_eq!(holds_sent(&w.sent), vec![[true, false, true]], "one arming dump");
        assert!(notes_of(&w.sent, 0x90).is_empty(), "no note before the lead");
        let ms = |m: u64| t0 + Duration::from_millis(m);
        w.armed_tick(&e, ms(ARM_LEAD_MS - 10));
        assert!(notes_of(&w.sent, 0x90).is_empty());
        w.armed_tick(&e, ms(ARM_LEAD_MS));
        assert_eq!(notes_of(&w.sent, 0x90).len(), 6, "two notes on all three panels");
        w.armed_tick(&e, ms(ARM_LEAD_MS + 500 - ARM_ENTRY_LAG_MS - 10));
        assert_eq!(holds_sent(&w.sent).len(), 1, "LEFT not cleared early");
        w.armed_tick(&e, ms(ARM_LEAD_MS + 500 - ARM_ENTRY_LAG_MS));
        assert_eq!(holds_sent(&w.sent), vec![[true, false, true], [false, false, true]]);
        w.armed_tick(&e, ms(ARM_LEAD_MS + 1000 - ARM_ENTRY_LAG_MS));
        assert_eq!(holds_sent(&w.sent).last(), Some(&[false, false, false]));
        assert!(w.armed.is_none(), "done once the strike and both clears are out");
        w.auditions(ms(ARM_LEAD_MS + 2000));
        assert_eq!(notes_of(&w.sent, 0x80).len(), 6, "released at the hold");
        e.shutdown();
    }

    /// PANIC during an armed audition clears every hold still set in one dump and drops the
    /// strike, so no panel stays silent for later notes. Without an edit buffer sent before, the
    /// engine's image is the base.
    #[test]
    fn panic_clears_an_armed_audition_s_holds() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let t0 = Instant::now();
        tx.send(armed_command([Some(500), Some(800), None])).unwrap();
        tx.send(Command::Panic(None)).unwrap();
        w.commands(&e, t0);
        assert_eq!(holds_sent(&w.sent), vec![[true, true, false], [false, false, false]]);
        assert!(w.armed.is_none());
        w.armed_tick(&e, t0 + Duration::from_secs(1));
        assert!(notes_of(&w.sent, 0x90).is_empty(), "the strike never goes out");
        e.shutdown();
    }

    /// The engine refuses an armed audition it cannot carry out.
    #[test]
    fn an_armed_audition_is_refused_without_an_edit_buffer_or_a_usable_entry() {
        let e = offline();
        assert!(e.audition_armed(&[60], 90, 2000, [None; 3]).unwrap_err().contains("no panel is armed"));
        assert!(e.audition_armed(&[60], 90, 2000, [Some(50), None, None]).unwrap_err().contains("outside"));
        assert!(e.audition_armed(&[60], 90, 2000, [Some(2000), None, None]).unwrap_err().contains("outside"));
        assert!(e.audition_armed(&[60], 90, 2000, [Some(500), None, None]).unwrap_err().contains("no edit buffer"));
        e.shutdown();
    }

    /// An engine on the test stand-in, connected from the start, holding key 60 on LEFT for 10 s.
    fn holding_a_note() -> (Arc<Engine>, FakeSynth) {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        e.sustain(&[(60, Some(0))], 90, 10_000).unwrap();
        assert!(wait_until(|| fake.received().iter().any(|m| m[..] == [0x90, 60, 90]), 1000), "the note went out");
        (e, fake)
    }

    /// Whether `msgs` carry key 60's release on LEFT and All Notes Off on channel 1.
    fn released(msgs: &[Vec<u8>]) -> bool {
        msgs.iter().any(|m| m[..] == [0x80, 60, 0]) && msgs.iter().any(|m| m[..] == [0xB0, 123, 0])
    }

    /// A panic in a tick ends the worker through its drop guard: the key it held is released and
    /// All Notes Off goes out, the status reads panicked with the message and what the release
    /// did, the connection reads disconnected, and PANIC is refused with the reason. Seen failing
    /// with the guard's release switched off: no note-off came.
    #[test]
    fn a_panic_in_a_tick_releases_the_synth_and_the_worker_reads_as_panicked() {
        let (e, fake) = holding_a_note();
        let op = crate::operation::Operation::new(e.panic_count());
        op.bind_route(e.route_generation());
        assert!(e.worker_status().alive, "{:?}", e.worker_status());
        let from = fake.received().len();
        e.command(Command::Fault(TestFault::Panic)).unwrap();
        assert!(wait_until(|| e.worker_status().state == WorkerState::Panicked, 1000), "{:?}", e.worker_status());
        assert!(!op.valid(&e), "worker panic left Call's instrument route valid");
        let after = fake.received_since(from);
        assert!(released(&after), "the guard released the key and sent All Notes Off: {after:?}");
        let st = e.worker_status();
        let reason = st.reason.unwrap_or_default();
        assert!(!st.alive && reason.contains("a test asked the worker to panic") && reason.contains("All Notes Off went to the synth"), "{reason}");
        assert!(!e.status().connection.is_connected(), "the port closed with the worker");
        let refused = e.send_panic().unwrap_err();
        assert!(matches!(&refused, PanicFailed::Refused(why) if why.contains("a test asked the worker to panic")), "{refused}");
    }

    /// The last handle dropped with no shutdown (a runtime torn down with the stdio bridge in it)
    /// ends the worker through its guard, which releases the key and sends All Notes Off. Seen
    /// failing with the guard's release switched off: the worker returned at its next tick and
    /// sent nothing.
    #[test]
    fn dropping_the_engine_releases_what_its_worker_holds() {
        let (e, fake) = holding_a_note();
        let from = fake.received().len();
        drop(e);
        assert!(wait_until(|| released(&fake.received_since(from)), 1000), "{:?}", fake.received_since(from));
    }

    /// A shutdown (the window closing, `--headless` stopping, the stdio bridge handing the synth
    /// to the GUI) returns only once the worker has released the key, sent All Notes Off and
    /// ended. Seen failing with the wait switched off: shutdown returned before the worker's next
    /// tick, with nothing sent yet.
    #[test]
    fn shutdown_releases_everything_before_it_returns() {
        let (e, fake) = holding_a_note();
        let route = e.route_generation();
        let from = fake.received().len();
        assert!(e.shutdown(), "the worker ended within the wait");
        assert_ne!(e.route_generation(), route);
        let after = fake.received_since(from);
        assert!(released(&after), "out before shutdown returned: {after:?}");
        let st = e.worker_status();
        assert_eq!((st.alive, st.state), (false, WorkerState::Stopped), "{st:?}");
        assert!(st.reason.unwrap_or_default().starts_with("shut down"));
        assert!(e.shutdown(), "a second shutdown returns at once");
    }

    /// A shutdown in the middle of an armed audition clears the attack holds it set, so the
    /// panels are not left silent for the next process's notes. Seen failing with
    /// `release_everything` not calling `end_armed`: the last dump left LEFT and RIGHT held.
    #[test]
    fn shutdown_during_an_armed_audition_clears_its_holds() {
        let fake = FakeSynth::new();
        fake.set_edit_buffer(ProgramImage::from_patch(&HardwarePatch::default()));
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.has_edit_buffer(), 1000));
        e.audition_armed(&[60], 90, 2000, [Some(500), None, Some(800)]).unwrap();
        assert!(wait_until(|| holds_sent(&fake.received()).contains(&[true, false, true]), 1000), "the arming dump went out");
        assert!(e.shutdown());
        assert_eq!(holds_sent(&fake.received()).last(), Some(&[false, false, false]), "the shutdown cleared both holds");
    }

    /// PANIC answers where its All Notes Off went, and once the worker has ended it is refused
    /// with why, while a take or job still sees the panic count move. Seen failing with the
    /// refusal in `Engine::command` switched off: the PANIC came back `EndedFirst`, without the
    /// worker's reason.
    #[test]
    fn panic_says_where_it_went_and_is_refused_once_the_worker_is_gone() {
        let (e, _fake) = holding_a_note();
        assert_eq!(e.panic_confirmed(PANIC_ACK_WAIT), Ok(PanicSent::ToSynth));
        let off = offline();
        assert_eq!(off.send_panic().unwrap().wait(PANIC_ACK_WAIT), Ok(PanicSent::NoSynth));
        off.shutdown();
        e.shutdown();
        let panics = e.panic_count();
        let why = e.panic_confirmed(PANIC_ACK_WAIT).unwrap_err();
        assert!(matches!(&why, PanicFailed::Refused(r) if r.contains("shut down")), "{why}");
        assert_eq!(e.panic_count(), panics + 1, "a running take or job still sees the panic");
    }

    /// A PANIC the worker does not answer is not reported as done. A worker stuck in a step gives
    /// no answer within the wait (`NoAnswer`), and `poll` says nothing until the PANIC limit has
    /// passed, then says the same; a worker that dies before it takes the PANIC gives
    /// `EndedFirst`. Each text says the synth may still sound or that nothing was sent. Seen
    /// failing with `PanicPending::wait` answering `NoSynth` on a timeout or a hang-up, as a
    /// caller that took a missing answer for "nothing to send to" would.
    #[test]
    fn a_panic_the_worker_does_not_answer_is_an_error() {
        let e = offline();
        assert!(wait_until(|| e.worker_status().alive, 1000));
        e.command(Command::Fault(TestFault::Block(PANIC_ACK_WAIT * 2))).unwrap();
        let short = Duration::from_millis(200);
        let stuck = e.panic_confirmed(short).unwrap_err();
        assert_eq!(stuck, PanicFailed::NoAnswer(short));
        assert!(stuck.to_string().contains("did not answer within 200 ms") && stuck.to_string().contains("may still sound"), "{stuck}");
        let pending = e.send_panic().unwrap();
        assert_eq!(pending.poll(), None, "still within the limit");
        assert!(wait_until(|| pending.poll().is_some(), 2000));
        assert_eq!(pending.poll(), Some(Err(PanicFailed::NoAnswer(PANIC_ACK_WAIT))), "the worker is still blocked at the limit");
        assert!(wait_until(|| e.worker_status().alive, 3000), "it ticks again");
        assert_eq!(pending.poll(), Some(Ok(PanicSent::NoSynth)), "the late answer is read once it comes");
        assert_eq!(pending.poll(), Some(Ok(PanicSent::NoSynth)), "and again on the next poll");
        e.shutdown();

        let e = offline();
        assert!(wait_until(|| e.worker_status().alive, 1000));
        // Blocked first, so the PANIC is in the queue behind the panic before the worker ends.
        e.command(Command::Fault(TestFault::Block(Duration::from_millis(200)))).unwrap();
        e.command(Command::Fault(TestFault::Panic)).unwrap();
        let first = e.panic_confirmed(PANIC_ACK_WAIT).unwrap_err();
        assert_eq!(first, PanicFailed::EndedFirst);
        assert!(first.to_string().contains("this PANIC sent nothing"), "{first}");
        assert_eq!(e.worker_status().state, WorkerState::Panicked);
    }

    /// A release whose port was open before and closed after may have cut the All Notes Off short:
    /// that is an error, not a stop. No port before is "no synth"; open throughout is "sent". The
    /// port cannot be closed mid-send without a MIDI device, so the mapping is checked here.
    /// Seen failing with the closed port mapped to `ToSynth`, as before the outcome was an error.
    #[test]
    fn a_port_that_closes_during_the_release_makes_the_panic_an_error() {
        assert_eq!(panic_outcome(true, true), Ok(PanicSent::ToSynth));
        assert_eq!(panic_outcome(true, false), Err(PanicFailed::PortClosed));
        assert_eq!(panic_outcome(false, false), Ok(PanicSent::NoSynth));
        assert!(PanicFailed::PortClosed.to_string().contains("may still sound"));
    }

    /// Stops at once all wait for the release: a shutdown is waiting (stdin closed) when a second
    /// shutdown comes, and a SIGTERM's stop of every engine with it. Each returns only once the
    /// key's release and All Notes Off are out. Seen failing with `join_worker` as it was, waiting
    /// on the thread handle that only the first stop holds: the second shutdown returned false at
    /// once, before the slow release sent anything.
    #[test]
    fn a_second_stop_waits_for_the_release_the_first_one_started() {
        let (e, fake) = holding_a_note();
        e.command(Command::Fault(TestFault::SlowRelease(Duration::from_millis(300)))).unwrap();
        let from = fake.received().len();
        let first = std::thread::spawn({
            let e = e.clone();
            move || e.shutdown()
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!released(&fake.received_since(from)), "the release is still waiting");
        let registered = [Registered { engine: Arc::downgrade(&e), life: e.life.clone() }];
        let sigterm = std::thread::spawn(move || stop_registered(&registered, WORKER_STOP_WAIT));
        let second = e.shutdown();
        let at_second = fake.received_since(from);
        assert!(second && released(&at_second), "the second shutdown returned {second} with {at_second:?}");
        assert_eq!(sigterm.join().unwrap(), (1, 1), "the stop of every engine saw the worker end");
        assert!(e.shutdown(), "and a third, after the end, returns true at once");
        assert!(first.join().unwrap());
    }

    /// A stop waiting for the worker's thread to return holds no lock over the wait: with the
    /// release out and the thread slow to return, a second stop comes back at once. The thread here
    /// is a stand-in that returns when told. Seen failing with the handle taken in the `if let`
    /// that waits on it: the lock stayed taken for the whole 20 s.
    #[test]
    fn a_stop_reaping_the_worker_s_thread_does_not_hold_up_another() {
        let e = offline();
        assert!(e.shutdown());
        let (let_go, held) = mpsc::channel::<()>();
        *e.worker.lock().unwrap() = Some(std::thread::spawn(move || {
            let _ = held.recv();
        }));
        let first = std::thread::spawn({
            let e = e.clone();
            move || e.join_worker(Duration::from_secs(60))
        });
        let taken = wait_until(|| e.worker.try_lock().is_ok_and(|h| h.is_none()), 20_000);
        let waiting = !first.is_finished();
        let second = taken && e.shutdown();
        let_go.send(()).unwrap();
        assert!(first.join().unwrap());
        assert!(taken, "the first stop has the handle and has let the lock go");
        assert!(waiting && second, "the second stop returned while the first still waited");
    }

    /// A stop of every engine (a signal) that comes while another thread is dropping an engine's
    /// last handle still waits for that engine's worker to release the synth, though the engine
    /// can no longer be reached. Seen failing with `stop_registered` skipping an engine it cannot
    /// upgrade, as `stop_all` did: it returned (0, 0) before the release went out.
    #[test]
    fn stopping_every_engine_waits_for_one_being_dropped() {
        let (e, fake) = holding_a_note();
        e.command(Command::Fault(TestFault::SlowRelease(Duration::from_millis(300)))).unwrap();
        // The fault is taken at the next tick; the drop comes after it.
        std::thread::sleep(Duration::from_millis(50));
        let registered = [Registered { engine: Arc::downgrade(&e), life: e.life.clone() }];
        let from = fake.received().len();
        let dropping = std::thread::spawn(move || drop(e));
        std::thread::sleep(Duration::from_millis(100));
        assert!(registered[0].engine.upgrade().is_none(), "the engine is mid-drop");
        assert_eq!(stop_registered(&registered, WORKER_STOP_WAIT), (1, 1));
        assert!(released(&fake.received_since(from)), "out before the stop returned: {:?}", fake.received_since(from));
        dropping.join().unwrap();
    }

    /// A note swoop in flight when the worker ends is put back at rest, as a PANIC puts it: the
    /// live patch reads COARSE at rest and the synth is sent it, not left mid-glide. Seen failing
    /// without `end_swoop_on_exit`: COARSE stayed at the glide's value in the live patch and on
    /// the wire.
    #[test]
    fn shutdown_puts_a_note_swoop_back_at_rest() {
        let home = ProgramImage::from_patch(&HardwarePatch::default());
        let fake = FakeSynth::with_panel_response(home.clone());
        let e = Engine::start(EngineConfig {
            midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(fake.clone()),
            pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default()
        });
        assert!(wait_until(|| e.status().mode_detected && e.image_on_synth().as_ref() == Some(&home), 4000));
        let before = fake.received().len();
        let rest = e.live_patch().get(CcTarget::Panel(0), panel::SG_COARSE);
        e.write(|s| s.note_swoop = Some(NoteSwoop { semitones: 5.0, time_ms: 5000, easing: Default::default() }));
        e.audition(&[60], 90, 3000);
        let high = swoop_cc(rest, 5.0);
        assert_ne!(high, rest);
        let coarse_on_left = |msgs: &[Vec<u8>]| msgs.iter().rev().find(|m| m.len() == 3 && m[..2] == [0xB0, panel::SG_COARSE]).map(|m| m[2]);
        assert!(wait_until(|| fake.received_since(before).contains(&vec![0x92, 60, 90]), 1000));
        assert_ne!(coarse_on_left(&fake.received_since(before)).unwrap(), rest);
        assert!(e.shutdown());
        assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::SG_COARSE), rest, "the live patch reads COARSE at rest");
        assert_eq!(coarse_on_left(&fake.received()), Some(rest), "the synth was sent COARSE at rest");
        assert_eq!(fake.edit_buffer(), Some(home));
        let notes = fake.received_since(before).into_iter().filter(|m| is_note_message(m)).collect::<Vec<_>>();
        assert_eq!(notes, [
            vec![0x90, 60, 90], vec![0x91, 60, 90], vec![0x92, 60, 90],
            vec![0x80, 60, 0], vec![0x81, 60, 0], vec![0x82, 60, 0],
        ]);
    }

    /// A worker stuck inside a tick reads as stalled, not alive, once it has begun no tick for
    /// `WORKER_STALL`, and alive again once it ticks. Seen failing with the stall check switched
    /// off: it read as running throughout.
    #[test]
    fn a_worker_stuck_in_a_tick_reads_as_stalled_until_it_ticks_again() {
        let e = offline();
        assert!(wait_until(|| e.worker_status().alive, 1000));
        e.command(Command::Fault(TestFault::Block(WORKER_STALL + Duration::from_millis(400)))).unwrap();
        assert!(wait_until(|| e.worker_status().state == WorkerState::Stalled, 3000), "{:?}", e.worker_status());
        assert!(!e.worker_status().alive);
        assert!(wait_until(|| e.worker_status().alive, 3000), "it ticks again: {:?}", e.worker_status());
        e.shutdown();
    }

    /// A port that opens (a replug, a port change, the first connect) hears All Notes Off and All
    /// Sound Off on every channel before anything else, and the key an audition held before it
    /// counts as released, so a drone's next renewal strikes it again. Seen failing without the
    /// connect's panic messages: the Device Inquiry went first.
    #[test]
    fn a_new_connection_hears_all_notes_off_before_anything_else() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let hold = |tx: &Sender<Command>| tx.send(Command::Sustain { notes: vec![(60, Some(0))], velocity: 90, hold: Duration::from_secs(10) }).unwrap();
        hold(&tx);
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 60)]);
        let from = w.sent.len();
        w.on_connected(&e, Instant::now());
        let panic: Vec<Vec<u8>> = w.config.layout.panic_messages().iter().map(|m| m.to_vec()).collect();
        assert_eq!(panic.len(), 8, "CC 123 and 120 on channels 1 to 3 and the Global channel 16");
        assert_eq!(w.sent[from..(from + panic.len()).min(w.sent.len())], panic[..], "the new port hears All Notes Off first");
        hold(&tx);
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent[from..], 0x90), vec![(0, 60)], "the renewal struck the key again");
        e.shutdown();
    }

    /// Once the worker has stopped, every send that a tool reports on is refused with why, and the
    /// status shows nothing playing or held. Seen failing with `Engine::command` and
    /// `Engine::worker_takes_commands` logging the refusal and saying Ok, as every send did before:
    /// the trajectory was said to play.
    #[test]
    fn a_stopped_worker_refuses_each_send_and_nothing_shows_playing() {
        let e = offline();
        assert!(e.shutdown(), "the worker ended");
        let stopped = |r: Result<(), String>| r.is_err_and(|why| why.contains("the MIDI worker has stopped"));
        assert!(matches!(e.play_trajectory(&sweep(500)), Err(PlayError::WorkerStopped(_))));
        assert!(e.status().trajectory.is_none(), "no trajectory shows playing");
        let song = NoteSequence { name: "song".into(), notes: vec![timed(0, 150, 60, Some(0))], controls: vec![] };
        assert!(stopped(e.play_sequence(song, 0).map(|_| ())));
        assert!(e.status().midi_playback.is_none(), "no playback shows playing");
        assert!(stopped(e.try_audition_on(&[60], 90, 500, None).map(|_| ())));
        assert!(stopped(e.sustain(&[(60, Some(0))], 90, 500).map(|_| ())));
        assert!(e.status().audition.is_none(), "no key shows held");
        assert!(stopped(e.trim_fine(1, 3.0)));
        assert!(stopped(e.try_request_program_dump(ProgramSlot::new(0, 0))));
        assert_eq!(e.audition_on(&[60, 60], 90, 500, None), vec![60], "the old call still folds the keys");

        // An armed audition needs an edit buffer, read before the worker stopped.
        let fake = FakeSynth::new();
        fake.set_edit_buffer(ProgramImage::from_patch(&HardwarePatch::default()));
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.has_edit_buffer(), 1000));
        assert!(e.shutdown(), "the worker ended");
        assert!(stopped(e.audition_armed(&[60], 90, 2000, [Some(500), None, None]).map(|_| ())));
        assert!(e.status().audition.is_none(), "no key shows held");
    }

    /// The window's sends (PULL, SEND, the port picker) and the spikes' requests say when a
    /// stopped worker refused them, and a refused port change leaves the status's choice as it
    /// was. Seen failing with each send handing its command over as before (`let _ =`, Ok
    /// returned) and `select_port` setting the status first: none was refused, and the port
    /// picker read "another port".
    #[test]
    fn a_stopped_worker_refuses_the_windows_sends() {
        let e = offline();
        e.select_port(Some("first port".into())).expect("a running worker takes a port change");
        assert!(e.shutdown(), "the worker ended");
        let said = [
            ("select_port", e.select_port(Some("another port".into()))),
            ("try_device_inquiry", e.try_device_inquiry()),
            ("try_request_current_dump", e.try_request_current_dump()),
            ("request_current_dump_on", e.request_current_dump_on(3)),
            ("send_current_dump", e.send_current_dump()),
        ];
        let not_refused: Vec<String> = said
            .iter()
            .filter(|(_, r)| !r.as_ref().is_err_and(|why| why.contains("the MIDI worker has stopped")))
            .map(|(what, r)| format!("{what}: {r:?}"))
            .collect();
        assert!(not_refused.is_empty(), "sends a stopped worker did not refuse: {not_refused:?}");
        assert_eq!(e.status().port_override.as_deref(), Some("first port"), "the refused choice is not shown");
    }

    #[test]
    fn a_trajectory_and_a_midi_playback_stop_each_other() {
        let e = offline();
        let song = NoteSequence { name: "song".into(), notes: (0..50).map(|i| timed(i * 200, 150, 60, Some(0))).collect(), controls: vec![] };
        assert_eq!(e.play_sequence(song.clone(), 0).unwrap().stopped_trajectory, None);
        let info = e.play_trajectory(&sweep(10_000)).unwrap();
        assert_eq!(info.stopped_midi_playback.as_deref(), Some("song"));
        assert!(e.status().midi_playback.is_none() && e.status().trajectory.is_some());
        std::thread::sleep(Duration::from_millis(100));
        assert!(e.status().midi_playback.is_none(), "the playback stays stopped");
        assert!(e.status().trajectory.is_some());

        let info = e.play_sequence(song, 0).unwrap();
        assert_eq!(info.stopped_trajectory.as_deref(), Some("sweep"));
        assert!(e.status().trajectory.is_none() && e.status().midi_playback.is_some());
        let cutoff = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        std::thread::sleep(Duration::from_millis(100));
        assert!(e.status().trajectory.is_none() && e.status().held_notes.is_empty());
        assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), cutoff, "knobs stop moving");
        e.stop_and_panic();
        assert!(wait_until(|| e.status().midi_playback.is_none(), 1000));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(e.play_trajectory(&sweep(150)).unwrap().stopped_midi_playback, None, "nothing to stop");
        e.shutdown();
    }

    /// A note ends in the tick a control change retunes its pot: the note-off reaches the wire
    /// before the CC, as the sequencer orders steps at equal times. A key whose note-on is in the
    /// same tick keeps its off after the on, so it is never left sounding.
    #[test]
    fn a_tick_sends_releases_before_its_control_changes() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let mut pots = PartialSemanticPatch::default();
        pots.panel_mut(0).temperament_cents = Some([-20.0; 12]);
        let seq = NoteSequence {
            name: "retune".into(),
            notes: vec![timed(0, 100, 60, Some(0)), timed(95, 10, 64, Some(0))],
            controls: vec![ps3300_core::trajectory::TimedControl { at_ms: 100, patch: pots, ccs: vec![], pot_dump: None }],
        };
        let t0 = Instant::now();
        w.sequence = Some(SequencePlayer::new(seq, t0));
        w.sequence_tick(&e, t0);
        // Settle the scheduler's first pass over the whole patch before looking.
        for _ in 0..20 {
            w.send_tick(&e, t0);
        }
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 60)]);
        w.sent.clear();

        // A late tick: 60's off, 64's on and off, and the pot move all fall due together.
        let late = t0 + Duration::from_millis(110);
        w.sequence_tick(&e, late);
        w.send_tick(&e, late);
        let pos = |m: &[u8]| w.sent.iter().position(|s| s.as_slice() == m);
        let pot_c = w.sent.iter().position(|s| s[0] == 0xB0 && s[1] == ps3300_core::cc::panel::TEMPERAMENT[0]).expect("pot C moved");
        let off_60 = pos(&[0x80, 60, 0]).expect("60 released");
        assert!(off_60 < pot_c, "60's note-off at {off_60} came after the pot move at {pot_c}: {:?}", w.sent);
        let (on_64, off_64) = (pos(&[0x90, 64, 96]).expect("64 starts"), pos(&[0x80, 64, 0]).expect("64 ends"));
        assert!(on_64 < off_64, "64 is released after it starts: {:?}", w.sent);
        assert!(w.note_queue.is_empty());
        e.shutdown();
    }

    #[test]
    fn starting_one_releases_the_others_notes_on_their_channels() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 5, multi_channel: true });
        let now = Instant::now();
        let seq = NoteSequence { name: "song".into(), notes: vec![timed(0, 5000, 60, Some(2))], controls: vec![] };
        w.sequence = Some(SequencePlayer::new(seq, now));
        w.sequence_tick(&e, now);
        w.send_queued_notes();
        assert_eq!(notes_of(&w.sent, 0x90), vec![(2, 60)]);

        w.sent.clear();
        tx.send(Command::Play(runner(&holding("t", &[(64, Some(2))]), now), 0, None)).unwrap();
        w.commands(&e, now);
        assert!(w.sequence.is_none() && w.note_queue.is_empty());
        assert_eq!(notes_of(&w.sent, 0x80), vec![(2, 60)], "the playback's note ends on RIGHT, where it started");
        w.trajectory(&e, now);
        assert_eq!(notes_of(&w.sent, 0x90), vec![(1, 64)], "panel 2 is CENTER, MIDI channel 2");

        w.sent.clear();
        let seq = NoteSequence { name: "again".into(), notes: vec![timed(0, 5000, 62, None)], controls: vec![] };
        tx.send(Command::Sequence(Box::new(SequencePlayer::new(seq, now)), 0)).unwrap();
        w.commands(&e, now);
        assert!(w.runner.is_none());
        assert_eq!(notes_of(&w.sent, 0x80), vec![(1, 64)], "the trajectory's note ends on CENTER only");
        assert!(e.status().trajectory.is_none() && e.status().held_notes.is_empty());
        e.shutdown();
    }

    /// play_trajectory and the panic clear midi_playback before their command
    /// reaches the worker. A sequence tick in between must not set it again,
    /// or a stopped playback reads as running.
    #[test]
    fn a_playback_stopped_before_the_worker_hears_of_it_stays_stopped() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        let seq = NoteSequence { name: "song".into(), notes: vec![timed(0, 5000, 60, None)], controls: vec![] };
        e.update_status(|s| {
            s.midi_playback = Some(TrajectoryProgress { name: "song".into(), progress: 0.0, elapsed_ms: 0, duration_ms: 5000, started_ms: 1 })
        });
        w.sequence = Some(SequencePlayer::new(seq, now));
        w.sequence_tick(&e, now);
        assert!(e.status().midi_playback.is_some() && !e.status().playback_notes.is_empty(), "running");
        e.update_status(|s| s.midi_playback = None);
        w.sequence_tick(&e, now + Duration::from_millis(10));
        assert!(e.status().midi_playback.is_none(), "the stopped playback stays stopped");
        assert!(e.status().playback_notes.is_empty());
        e.shutdown();
    }

    #[test]
    fn a_stopped_trajectory_never_overwrites_a_patch_applied_after_the_stop() {
        let e = offline();
        e.play_trajectory(&sweep(5000)).unwrap();
        assert!(wait_until(|| e.status().trajectory.as_ref().is_some_and(|t| t.progress > 0.0), 1000));
        for _ in 0..20 {
            e.stop_trajectory();
            e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, 3));
            std::thread::sleep(Duration::from_millis(15));
            assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 3);
            e.play_trajectory(&sweep(5000)).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(e.stop_trajectory().as_deref(), Some("sweep"));
        assert_eq!(e.stop_trajectory(), None);
        e.shutdown();
    }

    #[test]
    fn panel_notes_are_refused_in_single_channel_mode() {
        let single = WireLayout { global_channel: 5, multi_channel: false };
        let e = Engine::start(EngineConfig { midi_enabled: false, layout: single, ..Default::default() });
        let spec = holding("p", &[(60, Some(1))]);
        assert_eq!(e.play_trajectory(&spec).unwrap_err(), PlayError::Trajectory(TrajectoryError::PanelNeedsMultiChannel));
        assert!(!e.read(|s| s.history.can_undo()), "a refused trajectory leaves no undo entry");
        assert!(e.play_trajectory(&holding("all", &[(60, None)])).is_ok());

        // The mode can change between the check and the worker: the worker then plays the notes on every panel.
        let (tx, mut w) = worker(&e, single);
        let now = Instant::now();
        tx.send(Command::Play(runner(&spec, now), e.playback_epoch(), None)).unwrap();
        w.commands(&e, now);
        assert!(!w.runner.as_ref().unwrap().has_panel_notes());
        w.trajectory(&e, now);
        assert_eq!(notes_of(&w.sent, 0x90), vec![(5, 60)], "the Global channel plays all panels");
        e.shutdown();
    }

    #[test]
    fn a_mode_change_releases_trajectory_and_audition_notes_on_the_old_channels() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 5, multi_channel: true });
        let now = Instant::now();
        tx.send(Command::Play(runner(&holding("t", &[(60, Some(3)), (64, None)]), now), 0, None)).unwrap();
        tx.send(Command::Audition { notes: vec![67], velocity: 90, hold: Duration::from_secs(5), panel: Some(1), swoop: None }).unwrap();
        w.commands(&e, now);
        w.trajectory(&e, now);
        // A note-on still waiting for the swoop, with its release pending.
        w.deferred_notes.push((69, 90, Some(0)));
        w.audition_offs.push((now + Duration::from_secs(5), 69, Some(0)));
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 64), (1, 64), (1, 67), (2, 60), (2, 64)]);

        w.sent.clear();
        w.set_multi_channel(&e, true);
        assert!(w.sent.is_empty() && w.runner.is_some(), "the same mode changes nothing");

        w.set_multi_channel(&e, false);
        assert_eq!(notes_of(&w.sent, 0x80), vec![(0, 64), (0, 69), (1, 64), (1, 67), (2, 60), (2, 64)], "released where they were sent");
        assert!(notes_of(&w.sent, 0x90).is_empty(), "the waiting note-on is dropped, not sent on the new layout");
        assert!(w.runner.is_none() && w.audition_offs.is_empty() && w.deferred_notes.is_empty());
        assert!(e.status().trajectory.is_none() && e.status().held_notes.is_empty());
        assert!(!e.status().layout.multi_channel);

        // And back: an all-panel audition went out on the Global channel, so it ends there.
        tx.send(Command::Audition { notes: vec![72], velocity: 90, hold: Duration::from_secs(5), panel: None, swoop: None }).unwrap();
        w.commands(&e, now);
        assert_eq!(notes_of(&w.sent, 0x90), vec![(5, 72)]);
        w.sent.clear();
        w.set_multi_channel(&e, true);
        assert_eq!(notes_of(&w.sent, 0x80), vec![(5, 72)]);
        // Nothing is left to go out on the new layout's channels later.
        w.auditions(now + Duration::from_secs(10));
        assert_eq!(notes_of(&w.sent, 0x80), vec![(5, 72)]);
        e.shutdown();
    }

    /// A Global channel change, with Multi-channel MIDI off so notes and panel edits ride the
    /// Global channel: an audition and a held key sounding on channel 6 are released there before
    /// the layout moves, nothing is struck on channel 10, and the next mixer edit leaves on
    /// channel 10 (and a panel edit as NRPN there). The public setter reaches the worker, and a
    /// stopped worker refuses it. Seen failing twice: with the command's arm doing nothing, no
    /// note-off went out; with the layout's channel left as it was, the mixer CC left on 6 (B5h).
    #[test]
    fn a_global_channel_change_releases_held_notes_on_the_old_channel_and_the_next_cc_leaves_on_the_new_one() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 5, multi_channel: false });
        let now = Instant::now();
        // What the synth holds is what was sent: only an edit made from here goes out.
        for (ch, cc, v) in e.live_patch().implemented_ccs() {
            w.scheduler.note_incoming(ch, cc, v);
        }
        tx.send(Command::Audition { notes: vec![60], velocity: 90, hold: Duration::from_secs(5), panel: None, swoop: None }).unwrap();
        tx.send(Command::Sustain { notes: vec![(64, None)], velocity: 90, hold: Duration::from_secs(5) }).unwrap();
        w.commands(&e, now);
        assert_eq!(notes_of(&w.sent, 0x90), vec![(5, 60), (5, 64)], "the Global channel plays all panels");

        w.sent.clear();
        tx.send(Command::SetGlobalChannel(9)).unwrap();
        w.commands(&e, now);
        assert_eq!(notes_of(&w.sent, 0x80), vec![(5, 60), (5, 64)], "released on the channel they were struck on");
        assert!(notes_of(&w.sent, 0x90).is_empty() && w.audition_offs.is_empty());

        w.sent.clear();
        let attack = e.live_patch().get(CcTarget::Mixer, ps3300_core::cc::mixer::GEG_ATTACK);
        e.write(|s| s.set_cc_live(CcTarget::Mixer, ps3300_core::cc::mixer::GEG_ATTACK, (attack + 9) % 128));
        w.flush(&e, now + Duration::from_millis(50), true);
        assert_eq!(w.sent, vec![vec![0xB9, ps3300_core::cc::mixer::GEG_ATTACK, (attack + 9) % 128]], "the mixer edit leaves on channel 10");
        w.sent.clear();
        let cutoff = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, (cutoff + 9) % 128));
        w.flush(&e, now + Duration::from_millis(100), true);
        assert!(!w.sent.is_empty() && w.sent.iter().all(|m| m[0] == 0xB9), "a panel edit is NRPN on channel 10: {:02X?}", w.sent);
        assert_eq!(e.status().layout, WireLayout { global_channel: 9, multi_channel: false });

        let live = offline();
        live.set_global_channel(12).unwrap();
        assert!(wait_until(|| live.status().layout.global_channel == 12, 2000), "the setter reaches the worker: {:?}", live.status().layout);
        live.shutdown();
        assert!(live.set_global_channel(3).is_err(), "a stopped worker refuses it");
        e.shutdown();
    }

    /// Every load from the synth names the sound on the banner and clears what the banner said
    /// about the one before: an edit buffer read after a program change reads "B-05: Brass", and
    /// one read with no slot known "Synth edit buffer: Choir". The old description, cord notes and
    /// cords go. At a connect a sound new to the window is named and the one it shows keeps its
    /// notes. Seen failing with the banner left as it was where the dump is applied (it still read
    /// "UFO" over Brass), and with the naming left out of the connect ("UFO" over Bells).
    #[test]
    fn a_sound_read_from_the_synth_names_the_banner_and_clears_the_old_notes() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let ufo = |s: &mut SynthEngineState| {
            s.assistant_banner.patch_name = "UFO".into();
            s.assistant_banner.rationale = "A saucer hum".into();
            s.assistant_banner.cable_instructions = "S&H OUT to EXT FREQ".into();
            s.add_cables(vec![ps3300_core::VirtualCable::new(ps3300_core::JackId::SampleHoldOut1, ps3300_core::JackId::ExtFreqControl(2), "S&H pitch")], false).unwrap();
        };
        e.write(ufo);
        w.incoming_tx.send((Instant::now(), vec![0xBF, ps3300_core::cc::CC_BANK_SELECT_LSB, 1])).unwrap();
        w.incoming_tx.send((Instant::now(), vec![0xCF, 4])).unwrap();
        w.incoming(&e);
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &open_image(31, "Brass")))).unwrap();
        w.incoming(&e);
        let banner = e.read(|s| s.assistant_banner.clone());
        assert_eq!(banner.patch_name, "B-05: Brass");
        assert!(banner.rationale.is_empty() && banner.cable_instructions.is_empty(), "{banner:?}");
        assert!(e.live_patch().virtual_cables.is_empty(), "the old sound's cords go with it");

        e.write(ufo);
        e.write(|s| s.live_patch.metadata.program_slot = None);
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &open_image(32, "Choir")))).unwrap();
        w.incoming(&e);
        assert_eq!(e.read(|s| s.assistant_banner.patch_name.clone()), "Synth edit buffer: Choir");

        // At a connect: a sound new to the window is named; the one the window shows is kept.
        e.write(ufo);
        let shown = e.live_patch();
        adopt_at_connect(&e, shown.clone(), None, None, &LinkEnds::default());
        assert_eq!(e.read(|s| s.assistant_banner.rationale.clone()), "A saucer hum", "the same sound keeps its notes");
        adopt_at_connect(&e, open_image(33, "Bells").patch(), None, None, &LinkEnds::default());
        assert_eq!(e.read(|s| (s.assistant_banner.patch_name.clone(), s.assistant_banner.rationale.clone())), ("Synth edit buffer: Bells".to_string(), String::new()));
        assert_eq!(synth_sound_title(Some(ProgramSlot::new(0, 4)), "  "), "A-05");
        assert_eq!(synth_sound_title(None, ""), "Synth edit buffer");
        e.shutdown();
    }

    #[test]
    fn final_releases_on_a_shared_key_report_only_one_physical_off() {
        use note_trace::{NoteDispatch, PolicyNoteTrace};
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig {
            midi_enabled: false,
            fake_synth: Some(fake.clone()),
            layout: WireLayout { global_channel: 4, multi_channel: false },
            ..Default::default()
        });
        assert!(wait_until(|| e.status().connection.is_connected(), 3000));
        let t = e.arm_restore();
        let keys = [0, 1].map(|panel| NoteEvent { panel, note: 60, velocity: 80 });
        e.write_restorable(t, &[], &keys).unwrap();
        let mut trace = PolicyNoteTrace::default();
        let (out, by) = e.finish_restore_observed(t, Some(&mut trace)).unwrap();
        assert!(by.is_none());
        assert_eq!(out.notes_released, [(1, 60), (2, 60)]);
        assert!(wait_until(|| !trace.pending(), 1000));
        assert_eq!(trace.receipt(0).unwrap().dispatch, NoteDispatch::Shared);
        let last = trace.receipt(1).unwrap();
        assert_eq!(last.channel, 4);
        let NoteDispatch::Port(m) = last.dispatch else { panic!("{last:?}") };
        let t = trace.timing(1).unwrap();
        assert_eq!(trace.timing(0), Some(t));
        assert!(t.enqueue <= t.drain && t.drain <= e.send_log().instant(m.at));
        assert!(t.grid.unwrap() <= t.drain);
        assert_eq!(m.outcome, crate::send_log::Outcome::Accepted);
        assert_eq!(notes_of(&fake.received(), 0x80), [(4, 60)]);
        e.shutdown();
    }

    #[test]
    fn note_trace_keeps_the_served_grid_after_a_delayed_drain_and_omits_cancelled_batches() {
        use note_trace::PolicyNoteTrace;
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let fake = FakeSynth::new();
        w.config.fake_synth = Some(fake.clone());
        let mut trace = PolicyNoteTrace::default();
        // Two separately guarded batches with identical bytes. Simulate the
        // producer handing them off two ticks ago, then revoke only the first.
        let served = Instant::now();
        let enqueue = served - TICK * 2;
        for cancelled in [true, false] {
            let op = crate::operation::Operation::new(e.panic_count());
            let notes = Command::PolicyNotes(vec![[0x90, 63, 70]], trace.reserve(1));
            let mut cmd = Command::Guarded(op.clone(), e.panic_count(), Box::new(notes));
            cmd.traced_notes().unwrap().enqueue = Some(enqueue);
            tx.send(cmd).unwrap();
            if cancelled { op.revoke(); }
        }
        assert!(trace.timing(1).is_none());
        w.grid = Some(served + TICK);
        let before = Instant::now();
        w.commands(&e, served);
        assert!(!trace.pending());
        assert!(trace.timing(0).is_none() && trace.receipt(0).is_none());
        let t = trace.timing(1).unwrap();
        assert_eq!((t.enqueue, t.grid), (enqueue, Some(served)));
        assert!((before..=Instant::now()).contains(&t.drain));
        assert_eq!(fake.received(), [[0x90, 63, 70]]);
    }

    #[test]
    fn note_trace_keeps_its_own_send_and_the_reason_for_a_shared_or_unowned_key() {
        use note_trace::{NoteDispatch, NoteReceipt, PolicyNoteTrace};
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 4, multi_channel: false });
        let fake = FakeSynth::new();
        w.config.fake_synth = Some(fake.clone());
        let mut trace = PolicyNoteTrace::default();
        // A different sender plays exactly the same bytes on either side.
        w.send_raw(&[0x94, 60, 80]);
        let notes = vec![[0x90, 60, 80], [0x91, 60, 80], [0x80, 60, 0], [0x81, 60, 0], [0x81, 60, 0]];
        let batch = trace.reserve(notes.len());
        tx.send(Command::PolicyNotes(notes, batch)).unwrap();
        assert!(trace.receipt(0).is_none());
        assert!(trace.pending());
        w.commands(&e, Instant::now());
        assert!(!trace.pending());
        w.send_raw(&[0x94, 60, 80]);
        let wire = fake.received();
        assert_eq!(wire, [[0x94, 60, 80], [0x94, 60, 80], [0x84, 60, 0], [0x94, 60, 80]]);
        for (i, n) in [(0, 1), (3, 2)] {
            let Some(NoteReceipt { channel: 4, dispatch: NoteDispatch::Port(m) }) = trace.receipt(i) else {
                panic!("no port receipt for {i}");
            };
            assert_eq!(m.number as usize, n);
            assert_eq!(m.bytes(), Some(wire[n].as_slice()));
            assert_eq!(m.outcome, Outcome::Accepted);
        }
        assert_eq!(trace.receipt(1).unwrap().dispatch, NoteDispatch::Shared);
        assert_eq!(trace.receipt(2).unwrap().dispatch, NoteDispatch::Shared);
        assert_eq!(trace.receipt(4).unwrap().dispatch, NoteDispatch::Unowned);
    }

    #[test]
    fn note_trace_never_guesses_a_deferred_send_or_limits_the_notes_themselves() {
        use note_trace::{NoteDispatch, PolicyNoteTrace, TRACE_NOTES};
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout::default());
        let fake = FakeSynth::new();
        w.config.fake_synth = Some(fake.clone());
        let mut trace = PolicyNoteTrace::default();
        let unused = trace.reserve(TRACE_NOTES - 1);
        assert!(trace.pending());
        drop(unused);
        assert!(!trace.pending());
        assert!(trace.receipt(0).is_none());
        w.notes_held = Some(vec![]);
        let pair = vec![[0x90, 67, 45], [0x80, 67, 0]];
        tx.send(Command::PolicyNotes(pair.clone(), trace.reserve(2))).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(w.notes_held.take().unwrap(), pair);
        assert!(fake.received().is_empty());
        assert!(trace.reserve(1).is_none());
        assert!(trace.receipt(0).is_none() && trace.receipt(TRACE_NOTES).is_none());
        assert_eq!(trace.receipt(TRACE_NOTES - 1).unwrap().dispatch, NoteDispatch::Deferred);
    }

    #[test]
    fn instrument_policy_releases_old_channel_once_even_when_two_panels_share_it() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 4, multi_channel: false });
        tx.send(Command::PolicyNotes(vec![[0x90, 60, 80], [0x91, 60, 80], [0x80, 60, 0]], None)).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x90), [(4, 60)]);
        assert!(notes_of(&w.sent, 0x80).is_empty());
        w.set_global_channel(&e, 7);
        tx.send(Command::PolicyNotes(vec![[0x81, 60, 0]], None)).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(notes_of(&w.sent, 0x80), [(4, 60)]);
    }

    #[test]
    fn instrument_old_channel_dump_cannot_authorize_new_route() {
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout { global_channel: 4, multi_channel: true });
        let slot = ProgramSlot::new(1, 2);
        let image = ProgramImage::from_patch(&HardwarePatch::default());
        w.set_global_channel(&e, 7);
        for channel in [4, 7] {
            w.incoming_tx.send((Instant::now(), sysex::program_dump(channel, slot, &image))).unwrap();
            w.incoming(&e);
            assert_eq!(e.received_program(slot).is_some(), channel == 7);
        }
    }

    /// What the window shows for each status the synth can send is one plain sentence, with neither
    /// the function byte nor a name from this code; those are for the log.
    #[test]
    fn a_status_reply_reads_as_a_plain_sentence() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 4, multi_channel: true });
        for function in 0x20..=0x2Fu8 {
            w.incoming_tx.send((Instant::now(), vec![0xF0, 0x42, 0x34, 0x00, 0x01, 0x6E, function, 0xF7])).unwrap();
            w.incoming(&e);
            let said = e.status().last_sysex.expect("a reply is shown");
            let status = DumpStatus::from_function(function).unwrap();
            if function == 0x23 {
                assert_eq!(said, "The synth took the sound.");
            }
            assert!(said.starts_with("The synth ") && said.ends_with('.'), "{function:02X}h: {said}");
            for code in [format!("{status:?}"), format!("{function:02X}h"), "SysEx".into(), "data load".into()] {
                assert!(!said.contains(&code), "{function:02X}h shows {code}: {said}");
            }
            assert!(status.technical().contains(&format!("{function:02X}h")), "the log names the byte: {}", status.technical());
        }
    }

    #[test]
    fn a_program_dump_reply_is_kept_per_slot_and_gates_the_write() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 4, multi_channel: true });
        let slot = ProgramSlot::new(1, 2);
        let asked = Instant::now();
        tx.send(Command::ProgramDumpRequest(slot)).unwrap();
        w.commands(&e, asked);
        assert_eq!(w.sent, vec![sysex::program_dump_request(4, slot)], "1Dh on the Global channel");
        let gate = crate::backup::WriteGate::new(slot, asked);
        let never = |_: &ReceivedProgram| -> std::io::Result<std::path::PathBuf> { panic!("no reply yet") };
        assert_eq!(gate.poll(&e.received_programs_since(asked), Instant::now(), never), crate::GateStep::Waiting);

        let mut old = HardwarePatch::default();
        old.metadata.name = "Factory".into();
        let reply = sysex::program_dump(4, slot, &ProgramImage::from_patch(&old));
        w.incoming_tx.send((Instant::now(), reply.clone())).unwrap();
        w.incoming(&e);
        let got = e.received_program(slot).expect("kept");
        assert_eq!(got.raw, reply);
        assert_eq!(got.patch.metadata.name, "Factory");
        assert!(got.received_at >= asked);
        assert_eq!(e.status().last_sysex.as_deref(), Some("Received program B-03 (Factory)"));

        let dir = std::env::temp_dir().join(format!("ps3300-gate-reply-{}", std::process::id()));
        let step = gate.poll(&e.received_programs_since(asked), Instant::now(), |d| crate::backup::save_backup(&dir, d));
        let crate::GateStep::Write(receipt) = step else { panic!("expected a write, got {step:?}") };
        assert_eq!(std::fs::read(receipt.path()).unwrap(), reply);
        std::fs::remove_file(receipt.path()).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert_eq!(receipt.slot(), slot);

        // A later request ignores this reply: it arrived before the request.
        let again = crate::backup::WriteGate::new(slot, Instant::now() + Duration::from_millis(1));
        assert!(e.received_programs_since(again.requested_at()).is_empty());
        e.shutdown();
    }

    #[test]
    fn mode_timeout_is_distinct_from_waiting_and_the_identity_channel_is_advisory() {
        let e = offline();
        let (_, mut w) = worker(&e, WireLayout::default());
        e.update_status(|s| s.connection = ConnectionStatus::Connected { port_name: "SOUND".into() });
        let now = Instant::now();
        w.on_connected(&e, now);
        let configured = e.status().layout.global_channel;
        assert_eq!(e.status().mode_probe_error, None);
        w.probe_tick(&e, now + crate::mode_probe::REPLY_TIMEOUT);
        assert_eq!(e.status().mode_probe_error, Some(crate::mode_probe::NO_EDIT_REPLY));
        assert_eq!(e.status().reported_global_channel(), None);

        // Even a late identity can help diagnose the timeout. It cannot prove
        // mode detection or change where edits and notes will go.
        for (device, expected) in [(0x7f, None), (0x00, Some(1)), (0x0f, Some(16)), (0x06, Some(7))] {
            let reply = vec![0xf0, 0x7e, device, 6, 2, 0x42, 0x6e, 1, 1, 0, 3, 0, 1, 0, 0xf7];
            w.incoming_tx.send((Instant::now(), reply)).unwrap();
            w.incoming(&e);
            assert_eq!(e.status().reported_global_channel(), expected);
            assert_eq!(e.status().layout.global_channel, configured);
            assert!(!e.status().mode_detected);
        }
        e.update_status(|s| s.midi_input_open = Some(false));
        w.on_connected(&e, Instant::now());
        let s = e.status();
        assert_eq!((s.reported_global_channel(), s.mode_probe_error, s.midi_input_open), (None, None, None));
        e.shutdown();
    }

    #[test]
    fn a_connect_sends_a_device_inquiry_and_the_reply_fills_capabilities() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        e.update_status(|s| s.device_identity = Some("the last synth".into()));
        w.on_connected(&e, Instant::now());
        let silence = w.config.layout.panic_messages().len();
        assert_eq!(w.sent.get(silence).map(Vec::as_slice), Some(&sysex::DEVICE_INQUIRY[..]), "after All Notes Off, the inquiry, then the mode probe");
        assert!(w.probe.is_some());
        assert_eq!(e.status().device_identity, None, "a new connection forgets the old identity");

        // Korg (42), family 6E 01, member 01 00, version 00 01 01 00.
        let reply = vec![0xF0, 0x7E, 0x00, 0x06, 0x02, 0x42, 0x6E, 0x01, 0x01, 0x00, 0x00, 0x01, 0x01, 0x00, 0xF7];
        w.incoming_tx.send((Instant::now(), reply.clone())).unwrap();
        w.incoming(&e);
        let caps = e.status().capabilities.expect("filled from the reply");
        assert!(caps.is_ps3300);
        assert_eq!(caps.identity, "Korg PS-3300, firmware [0, 1, 1, 0]");
        assert_eq!(caps.version, [0, 1, 1, 0]);
        assert_eq!((caps.manufacturer.as_slice(), caps.family, caps.member), (&[0x42u8][..], 0xEE, 1));
        assert_eq!(caps.raw_reply, reply);
        assert_eq!(caps.midi_mode, None, "the probe has not read the mode yet");
        assert!(caps.read_ms > 0);
        assert_eq!(e.status().device_identity.as_deref(), Some("Korg PS-3300, firmware [0, 1, 1, 0]"));

        w.probe_step(&e, ProbeStep::Detected { multi_channel: false, restore: vec![], edit_buffer: Box::default() });
        assert_eq!(e.status().capabilities.unwrap().midi_mode.as_deref(), Some("single_channel_nrpn"));

        // Another maker's device is described, not passed off as a PS-3300.
        let other = vec![0xF0, 0x7E, 0x10, 0x06, 0x02, 0x41, 0x10, 0x02, 0x03, 0x00, 1, 2, 3, 4, 0xF7];
        w.incoming_tx.send((Instant::now(), other)).unwrap();
        w.incoming(&e);
        let caps = e.status().capabilities.unwrap();
        assert!(!caps.is_ps3300);
        assert_eq!(caps.midi_mode.as_deref(), Some("single_channel_nrpn"), "a mode already read is carried over");
        assert!(caps.identity.starts_with("manufacturer [41]"), "{}", caps.identity);
        e.shutdown();
    }

    #[test]
    fn keyboard_notes_are_counted_per_channel_and_never_echoed() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let before = e.status();
        for msg in [vec![0x91, 60, 100], vec![0x81, 60, 64], vec![0x91, 62, 0], vec![0x9F, 72, 90]] {
            w.incoming_tx.send((Instant::now(), msg)).unwrap();
        }
        w.incoming(&e);
        let seen = e.status().keyboard_notes_seen;
        assert_eq!((seen.note_ons[1], seen.note_offs[1]), (1, 2), "channel 2: one press, two releases");
        assert_eq!(seen.note_ons[15], 1);
        assert_eq!(seen.note_ons.iter().sum::<u64>() + seen.note_offs.iter().sum::<u64>(), 4);
        let last = seen.last.expect("the last note is kept");
        assert_eq!((last.channel, last.note, last.velocity, last.on), (16, 72, 90, true));
        assert!(last.received_ms > 0);
        assert_eq!(seen.held, vec![72], "60 was released, 62 only ever released");
        assert!(w.sent.is_empty(), "nothing is echoed back to the synth");
        let after = e.status();
        assert!(after.held_notes.is_empty() && after.audition.is_none() && after.playback_notes.is_empty(), "not our notes");
        assert_eq!(after.messages_received, before.messages_received + 4);
        e.shutdown();
    }

    #[test]
    fn keyboard_hold_id_changes_on_a_repeat_between_status_reads() {
        let e = offline();
        e.shutdown();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let read = |w: &mut Worker, messages: &[[u8; 3]]| {
            for m in messages {
                w.incoming_tx.send((Instant::now(), m.to_vec())).unwrap();
            }
            w.incoming(&e);
            e.status().keyboard_notes_seen
        };
        let opened = read(&mut w, &[[0x90, 84, 64]]);
        let first = opened.hold_id(84).unwrap();
        let chord = read(&mut w, &[[0x90, 84, 96], [0x90, 81, 64]]);
        let lower = chord.hold_id(81).unwrap();
        assert_eq!(chord.held, [81, 84]);
        assert_eq!(chord.hold_id(84), Some(first), "a duplicate and a lower key do not restart C6");
        let solo = read(&mut w, &[[0x80, 81, 64]]);
        assert_eq!((solo.hold_id(81), solo.hold_id(84)), (None, Some(first)));
        let repeated = read(&mut w, &[[0x90, 84, 0], [0x90, 84, 64]]);
        assert_eq!(opened.held, repeated.held);
        assert!(repeated.hold_id(84).unwrap() > first, "a full release and re-press between reads");
        assert!(lower > first && lower < repeated.hold_id(84).unwrap());
        assert_eq!(opened.hold_id(84), Some(first), "previous snapshots keep their identity");
        assert_eq!((repeated.note_ons[0], repeated.note_offs[0]), (4, 2));
        assert!(w.sent.is_empty());
    }

    /// By the times the messages came: a reader that looks every 10 ms misses these gaps, or takes
    /// them for 10 or 20 ms.
    #[test]
    fn a_press_that_found_every_key_up_says_for_how_long() {
        let e = offline();
        e.shutdown();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let t0 = Instant::now();
        // The press, and the ms no key and its own key had been down.
        let mut read = |notes: &[(u64, u8, bool)]| {
            for &(ms, key, on) in notes {
                w.incoming_tx.send((t0 + Duration::from_millis(ms), vec![if on { 0x90 } else { 0x80 }, key, 64])).unwrap();
            }
            w.incoming(&e);
            let ms = |d: Option<Duration>| d.map(|d| d.as_millis());
            e.status().keyboard_notes_seen.after_rest().map(|a| (a.hold, ms(a.rest), ms(a.own)))
        };
        assert_eq!(read(&[]), None);
        assert_eq!(read(&[(0, 60, true)]), Some((1, None, None)), "nothing was let go before it");
        assert_eq!(read(&[(100, 60, false), (104, 67, true)]), Some((2, Some(4), None)));
        assert_eq!(read(&[(200, 72, true), (210, 67, false), (300, 72, false)]), Some((2, Some(4), None)), "72 found 67 down");
        assert_eq!(read(&[(335, 72, true)]), Some((4, Some(35), Some(35))));
        // A chord let go key by key, and its first key struck again.
        assert_eq!(read(&[(400, 76, true), (500, 72, false), (503, 76, false), (511, 72, true), (513, 76, true)]), Some((6, Some(8), Some(11))));
        // A key a PANIC forgot was not let go, so the next press knows of no lift.
        e.update_status(|s| drop(s.keyboard_notes_seen.forget_held()));
        assert_eq!(read(&[(600, 60, true)]), Some((8, None, None)));
    }

    #[test]
    fn keyboard_hold_id_spans_overlapping_input_channels() {
        let e = offline();
        e.shutdown();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let mut send = |status, velocity| {
            w.incoming_tx.send((Instant::now(), vec![status, 84, velocity])).unwrap();
            w.incoming(&e);
            e.status().keyboard_notes_seen
        };
        let first = send(0x90, 64).hold_id(84).unwrap();
        for (status, velocity) in [(0x9f, 80), (0x80, 64), (0x81, 0), (0x9f, 72)] {
            let seen = send(status, velocity);
            assert_eq!(seen.held, [84], "channel 16 still owns the key after {status:#x}");
            assert_eq!(seen.hold_id(84), Some(first));
        }
        let released = send(0x9f, 0);
        assert!(released.held.is_empty());
        assert_eq!(released.hold_id(84), None);
        assert!(send(0x90, 64).hold_id(84).unwrap() > first);
    }

    #[test]
    fn keyboard_hold_id_stays_local_and_ends_on_worker_exit() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        w.incoming_tx.send((Instant::now(), vec![0x90, 84, 64])).unwrap();
        w.incoming(&e);
        let seen = e.status().keyboard_notes_seen;
        assert!(seen.hold_id(84).is_some());
        e.shutdown();
        let stopped = e.status().keyboard_notes_seen;
        let json = serde_json::to_value(&seen).unwrap();
        assert_eq!(json, serde_json::json!({
            "note_ons": seen.note_ons, "note_offs": seen.note_offs, "last": seen.last,
            "held": [84], "forgotten": null
        }));
        assert!(stopped.held.is_empty() && stopped.hold_id(84).is_none());
    }

    /// Keys played on the fake synth reach the held list as the real keyboard's do, and a CC the
    /// flush sends is logged with the value and the moment it left.
    #[test]
    fn fake_keyboard_keys_are_held_and_flushed_ccs_are_timed() {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let wait = |f: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(3);
            while !f() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            f()
        };
        fake.play_key(64, true);
        fake.play_key(60, true);
        assert!(wait(&|| e.status().keyboard_notes_seen.held == vec![60, 64]), "{:?}", e.status().keyboard_notes_seen);
        fake.play_key(64, false);
        assert!(wait(&|| e.status().keyboard_notes_seen.held == vec![60]));
        assert_eq!(e.status().keyboard_notes_seen.last.map(|n| (n.channel, n.velocity)), Some((1, 64)));

        let wrote = Instant::now();
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::RESO_1, 77));
        assert!(wait(&|| e.cc_last_sent(CcTarget::Panel(1), panel::RESO_1).is_some_and(|(v, _)| v == 77)));
        let (_, at) = e.cc_last_sent(CcTarget::Panel(1), panel::RESO_1).unwrap();
        assert!(at >= wrote);
        let on_wire = fake.received_timed().into_iter().find(|(_, m)| m == &vec![0xB1, panel::RESO_1, 77]).expect("sent on channel 2");
        assert!(on_wire.0 <= at && on_wire.0 >= wrote, "the log time follows the bytes leaving");
        assert!(e.cc_last_sent(CcTarget::Panel(2), panel::RESO_1).is_none_or(|(v, _)| v != 77), "kept per channel");
        e.shutdown();
    }

    /// A key whose note-off never arrives is not held for good: a PANIC empties the held list,
    /// and so does a port change (the path a disconnect takes).
    #[test]
    fn a_panic_or_a_port_change_forgets_keys_whose_note_off_was_lost() {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let wait = |f: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(3);
            while !f() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            f()
        };
        fake.play_key(60, true);
        assert!(wait(&|| e.status().keyboard_notes_seen.held == vec![60]));
        e.stop_and_panic();
        assert!(wait(&|| e.status().keyboard_notes_seen.held.is_empty()), "PANIC: {:?}", e.status().keyboard_notes_seen.held);
        fake.play_key(62, true);
        assert!(wait(&|| e.status().keyboard_notes_seen.held == vec![62]), "a new press counts again");
        e.select_port(None).expect("the worker takes the port change");
        assert!(wait(&|| e.status().keyboard_notes_seen.held.is_empty()), "port change: {:?}", e.status().keyboard_notes_seen.held);
        e.shutdown();
    }

    /// Every path that empties the keys read as held on the synth's keyboard says so in the log,
    /// with the keys and why: a PANIC, a port change, a scan that finds no synth, a port opened,
    /// and the demo synth starting and stopping. A PANIC with no key held says nothing. Seen
    /// failing with the warn line taken out of `keys_forgotten`: none of the six lines came.
    #[test]
    fn keys_forgotten_while_held_are_named_in_the_log() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let (lines, _guard) = WarnLines::capture();
        let now = Instant::now();
        let mut previous = None;
        let mut hold = |w: &mut Worker, keys: &[u8]| {
            let cleared = e.status().keyboard_notes_seen;
            assert!(cleared.held.is_empty());
            if let Some((key, _)) = previous {
                assert_eq!(cleared.hold_id(key), None);
            }
            for &k in keys {
                w.incoming_tx.send((Instant::now(), vec![0x90, k, 64])).unwrap();
            }
            w.incoming(&e);
            let seen = e.status().keyboard_notes_seen;
            assert_eq!(seen.held.len(), keys.len(), "the keys are read as held");
            let id = seen.hold_id(keys[0]).unwrap();
            assert!(previous.is_none_or(|(_, before)| id > before), "forgetting must not recycle a press");
            previous = Some((keys[0], id));
        };
        let panic = |w: &mut Worker| {
            tx.send(Command::Panic(None)).unwrap();
            w.commands(&e, now);
        };
        panic(&mut w);
        hold(&mut w, &[64, 60]);
        panic(&mut w);
        hold(&mut w, &[62]);
        tx.send(Command::SelectPort(None)).unwrap();
        w.commands(&e, now);
        hold(&mut w, &[65]);
        w.scan_with(&e, now, Vec::new, || false);
        hold(&mut w, &[67]);
        w.scan_with(&e, now, Vec::new, || true);
        hold(&mut w, &[69]);
        w.demo(&e, Some(FakeSynth::demo(sysex::ProgramImage::from_patch(&HardwarePatch::default()))), now).unwrap();
        hold(&mut w, &[71]);
        w.demo(&e, None, now).unwrap();
        assert!(e.status().keyboard_notes_seen.held.is_empty());
        let said: Vec<String> = lines.lines().into_iter().filter(|l| l.contains("are forgotten")).collect();
        let line = |keys: &[u8], why: &str| {
            format!("keys {keys:?} held on the synth's keyboard are forgotten: {why}. A key still down reads as let go until it is pressed again")
        };
        let want = [
            line(&[60, 64], "PANIC"),
            line(&[62], "the MIDI port changed"),
            line(&[65], "no synth is connected"),
            line(&[67], "a MIDI port was opened"),
            line(&[69], "the demo synth took the PS-3300's place"),
            line(&[71], "the demo synth stopped"),
        ];
        assert_eq!(said, want);
        e.shutdown();
    }

    /// Keys forgotten while held stand in the status with why, through a second loss that finds no key
    /// held, until any key is pressed. One let go meanwhile is taken off, and the last takes the
    /// status with it. A MIDI mode is read at a connect, which forgets them as every connect does.
    /// Seen failing with the status not written (None after the PANIC), with a press not clearing it,
    /// and with a release not taking its key off.
    #[test]
    fn keys_forgotten_stand_in_the_status_until_one_is_pressed() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let now = Instant::now();
        let send = |w: &mut Worker, key: u8, velocity: u8| {
            w.incoming_tx.send((Instant::now(), vec![0x90, key, velocity])).unwrap();
            w.incoming(&e);
        };
        let panic = |w: &mut Worker| {
            tx.send(Command::Panic(None)).unwrap();
            w.commands(&e, now);
        };
        let stands = || e.status().keyboard_notes_seen.forgotten.map(|f| (f.keys, f.why));
        let before = now_ms();
        panic(&mut w);
        assert_eq!(stands(), None, "no key was held");
        send(&mut w, 64, 64);
        send(&mut w, 60, 64);
        assert_eq!(stands(), None);
        panic(&mut w);
        let both = Some((vec![60, 64], "PANIC".to_string()));
        assert_eq!(stands(), both);
        assert!(e.status().keyboard_notes_seen.forgotten.is_some_and(|f| f.at_ms >= before));
        w.scan_with(&e, now, Vec::new, || false);
        assert_eq!(stands(), both, "the cable coming out found no key held");
        send(&mut w, 60, 0);
        assert_eq!(stands(), Some((vec![64], "PANIC".to_string())), "let go: it is not down any more");
        send(&mut w, 72, 64);
        assert_eq!((stands(), e.status().keyboard_notes_seen.held), (None, vec![72]), "any key pressed");
        w.scan_with(&e, now, Vec::new, || true);
        assert_eq!(stands(), Some((vec![72], "a MIDI port was opened".to_string())));
        send(&mut w, 72, 0);
        assert_eq!(stands(), None, "the last one let go");
        e.shutdown();
    }

    /// An output with no input to go with it is said at warn, with the output and the inputs
    /// listed: the connection opens and the light reads connected, while nothing the synth sends
    /// arrives. An input found says nothing. Seen failing with the warn line taken out of
    /// `ports::input_for`: no line came.
    #[test]
    fn an_output_with_no_input_says_that_nothing_the_synth_sends_will_arrive() {
        let (lines, _guard) = WarnLines::capture();
        let other = ["IAC Bus".to_string()];
        assert_eq!(crate::ports::input_for(&other, Some("PS-3300 SOUND"), "PS-3300 SOUND"), None);
        assert_eq!(
            lines.lines(),
            ["no MIDI input goes with the output PS-3300 SOUND: the connection sends, but no key, knob move or reply from the synth \
              will arrive. Inputs listed: [\"IAC Bus\"]. Pick Auto (PS-3300), or a port whose input is listed"]
        );
        let synths = ["PS-3300 MIDI IN".to_string(), "PS-3300 KBD/KNOB".to_string()];
        assert_eq!(crate::ports::input_for(&synths, Some("PS-3300 SOUND"), "PS-3300 SOUND"), Some(1));
        assert_eq!(lines.lines().len(), 1, "an input found says nothing");
    }

    /// A trajectory or a MIDI file starting leaves a line that names it and its length, and the
    /// policy it stops when one runs: a Stage mode stopped by one could not be traced to it in the
    /// log. Seen failing with the info line taken out of `playback_started`: no line for either.
    #[test]
    fn a_trajectory_or_a_midi_file_starting_is_named_in_the_log() {
        let e = offline();
        let (lines, _guard) = WarnLines::capture_every_level();
        let started = || lines.lines().into_iter().filter(|l| l.contains(" started, ")).collect::<Vec<String>>();
        e.play_trajectory(&sweep(1000)).unwrap();
        assert_eq!(started(), ["trajectory sweep started, 1000 ms long"]);
        e.set_policy_status(Some(PolicyStatus {
            guard_job: None,
            name: "weird".into(),
            started_ms: 1,
            duration_ms: Some(600_000),
            pipeline_median_ms: None,
            pipeline_p95_ms: None,
            latency_samples: 0,
            estimate_voice_to_synth_ms: None,
            ccs_sent: 0,
            from_window: true,
            echo: None,
            sing_key_found: None,
            sing_beat: None,
            voice_trim_db: None,
            voice_over_gate_db: None,
            voice_spread: None,
            keys_wait_for_voice: false,
            panels_off: None,
            phrase: None,
        }));
        let song = NoteSequence { name: "song".into(), notes: vec![timed(0, 300, 60, None)], controls: vec![] };
        e.play_sequence(song, 0).unwrap();
        assert_eq!(started()[1..], ["MIDI file song started, 300 ms long; policy weird was running and stops, its fields put back first"]);
        e.shutdown();
    }

    #[test]
    fn an_edit_buffer_dump_is_kept_raw_with_its_arrival_time() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 2, multi_channel: true });
        assert!(e.last_edit_buffer_dump().is_none());
        let mut p = HardwarePatch::default();
        p.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 17);
        let reply = sysex::current_dump(2, &p);
        let at = Instant::now();
        w.incoming_tx.send((at, reply.clone())).unwrap();
        w.incoming(&e);
        let got = e.last_edit_buffer_dump().expect("kept");
        assert_eq!(got.raw, reply);
        assert_eq!(got.received_at, at);
        assert_eq!(got.patch.get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 17);

        // The same bytes go back out unchanged; a program dump never does.
        assert!(e.send_edit_buffer_dump(sysex::program_dump(2, ProgramSlot::new(0, 0), &ProgramImage::from_patch(&p))).is_err());
        assert!(e.send_channel_messages(&[[0xF0, 0x42, 0xF7]]).is_err(), "SysEx is not a channel message");
        let (sent_tx, sent_rx) = mpsc::channel();
        tx.send(Command::Timed { msgs: vec![got.raw.clone()], sent: sent_tx }).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(w.sent, vec![reply]);
        assert_eq!(sent_rx.try_recv().unwrap().unwrap_err(), "no synth connected", "no false send time offline");
        e.shutdown();
    }

    /// From the connect to the end, what the status counts as sent is every message the synth was
    /// handed but the notes the engine plays: the connect's messages, the patch, whole-patch dumps,
    /// an inquiry, a program change and its request, an audition's arming and clearing dumps, and
    /// a shutdown's All Notes Off. Notes sent as given count. Seen failing with the count kept at
    /// the flush and the timed send alone; with the notes sent as given left out; with none shown
    /// at the end of a wake (the dump and the inquiry); and with the shutdown's left out.
    #[test]
    fn the_status_counts_every_message_the_synth_was_handed_but_played_notes() {
        let fake = FakeSynth::new();
        fake.set_edit_buffer(open_image(12, "Pad"));
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        let counted = |given: usize| {
            let handed = fake.received();
            e.status().messages_sent == (handed.iter().filter(|m| !is_note_message(m)).count() + given) as u64
        };
        assert!(wait_until(|| fake.edit_buffer().is_some() && counted(0) && e.status().messages_sent > 0, 10_000), "the connect");
        e.request_current_dump();
        assert!(wait_until(|| e.image_on_synth().is_some(), 10_000));
        // Nothing is left to send after this: what the dump and the inquiry add shows by itself.
        let quiet = || {
            let n = fake.received().len();
            std::thread::sleep(Duration::from_millis(60));
            fake.received().len() == n
        };
        assert!(wait_until(quiet, 10_000));
        let from = fake.received().len();
        e.send_current_dump().unwrap();
        e.device_inquiry();
        assert!(wait_until(|| fake.received().len() >= from + 2, 10_000));
        assert!(wait_until(|| counted(0), 10_000), "a dump and an inquiry: {} of {}", e.status().messages_sent, fake.received().len());

        e.program_change(ProgramSlot::new(1, 4)).unwrap();
        assert!(wait_until(|| e.program_change_pending().is_none(), 10_000));
        e.audition_armed(&[60], 90, 400, [Some(200), None, None]).unwrap();
        let notes = || fake.received().iter().filter(|m| is_note_message(m)).count();
        assert!(wait_until(|| fake.received().iter().any(|m| m.starts_with(&[0x80, 60])), 10_000), "struck and released");
        assert!(notes() > 0 && wait_until(|| counted(0), 10_000), "an armed audition's dumps count and its notes do not");

        let sent = e.send_channel_messages(&[[0x90, 62, 90], [0x80, 62, 0]]).unwrap();
        sent.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert!(wait_until(|| counted(2), 10_000), "notes sent as given count");
        assert!(e.shutdown());
        assert!(counted(2), "the shutdown's All Notes Off counts");
    }

    /// A port that closes part way through: what is counted and reported is what it took. A timed
    /// send of three with one taken names one of three; a flush counts and logs the CCs before the
    /// close and no later one. Seen failing with the batch's length counted (3, not 1), with the
    /// timed answer judged by the link alone ("Ok"), and with the flush's own count and CC log of
    /// what it drained.
    #[test]
    fn a_port_that_closes_part_way_counts_only_what_it_took() {
        let e = offline();
        // The engine's own worker, offline, would count the edit below too, so it ends first.
        assert!(e.shutdown());
        **e.cc_sent.lock().unwrap() = [[None; 128]; 16];
        let from = e.status().messages_sent;
        let count = |e: &Engine| e.status().messages_sent - from;
        let (tx, mut w) = worker(&e, WireLayout::default());
        w.config.fake_synth = Some(FakeSynth::new());
        w.port_takes = Some(1);
        let (sent, answer) = mpsc::channel();
        tx.send(Command::Timed { msgs: (0..3).map(|v| vec![0xB0, 34, v]).collect(), sent }).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(count(&e), 1);
        assert_eq!(answer.try_recv().unwrap().unwrap_err(), "the MIDI port closed while sending: 1 of 3 messages left");

        // All taken: the moment is the last one's, not the first one's.
        w.port_takes = None;
        let (sent, answer) = mpsc::channel();
        tx.send(Command::Timed { msgs: (0..3).map(|v| vec![0xB0, 34, v]).collect(), sent }).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(count(&e), 4);
        assert_eq!(Some(answer.try_recv().unwrap().unwrap()), w.taken.1);

        w.port_takes = Some(2);
        e.write(|s| {
            for (i, cc) in panel::TEMPERAMENT.into_iter().take(5).enumerate() {
                s.live_patch.set(CcTarget::Panel(0), cc, 20 + i as u8);
            }
        });
        w.flush(&e, Instant::now(), true);
        assert_eq!(count(&e), 6, "two of the flush's CCs left");
        assert_eq!(e.cc_sent.lock().unwrap().iter().flatten().flatten().count(), 2, "and only they are logged as sent");
    }

    /// More CCs than one span takes have all left after the second flush and not after the first. A later
    /// question waits for a later flush. Seen failing with the count of what waits left out.
    #[test]
    fn all_is_sent_once_a_flush_leaves_nothing_waiting() {
        let e = offline();
        assert!(e.shutdown());
        let (_tx, mut w) = worker(&e, WireLayout::default());
        w.flush(&e, Instant::now(), true);
        while w.scheduler.pending() > 0 {
            w.scheduler.begin_span();
            w.flush(&e, Instant::now(), true);
        }
        let asked = Instant::now();
        assert!(!e.all_sent_since(asked));
        e.write(|s| {
            let moved = s.live_patch.implemented_ccs().take(crate::scheduler::MAX_PER_TICK + 5).map(|(ch, cc, v)| (ch, cc, v ^ 1)).collect::<Vec<_>>();
            for (ch, cc, v) in moved {
                s.live_patch.set(if ch == 0 && mixer::ALL.contains(&cc) { CcTarget::Mixer } else { CcTarget::Panel(ch) }, cc, v);
            }
        });
        let mut after = Vec::new();
        for _ in 0..2 {
            w.scheduler.begin_span();
            w.flush(&e, Instant::now(), true);
            after.push((w.scheduler.pending() > 0, e.all_sent_since(asked)));
        }
        assert_eq!(after, [(true, false), (false, true)]);
        assert!(!e.all_sent_since(Instant::now()));
    }

    /// Notes sent as given while a connect reads the edit buffer wait for it, and so does the
    /// answer to their sender: the moment the last leaves, or an error once they are dropped. Seen
    /// failing with the answer given at the send, for notes that had not left.
    #[test]
    fn a_timed_send_a_connect_holds_answers_when_its_notes_leave() {
        let fake = FakeSynth::new();
        fake.set_answer_reads(false);
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        w.config.fake_synth = Some(fake);
        let send = |w: &mut Worker, t: Instant, key: u8| {
            let (sent, answer) = mpsc::channel();
            tx.send(Command::Timed { msgs: vec![vec![0x90, key, 100], vec![0x80, key, 0]], sent }).unwrap();
            w.commands(&e, t);
            assert!(answer.try_recv().is_err(), "no answer while the notes are held");
            answer
        };
        let t0 = Instant::now();
        w.on_connected(&e, t0);
        let answer = send(&mut w, t0, 60);
        let held_until = Instant::now();
        w.probe_tick(&e, t0 + crate::mode_probe::REPLY_TIMEOUT);
        assert!(w.sent.iter().any(|m| m[..] == [0x80, 60, 0]), "both went out at the give-up");
        assert!(answer.try_recv().unwrap().unwrap() >= held_until);

        w.on_connected(&e, t0);
        let answer = send(&mut w, t0, 62);
        tx.send(Command::Panic(None)).unwrap();
        w.commands(&e, t0);
        assert!(answer.try_recv().unwrap().unwrap_err().contains("were dropped"));
        assert!(!w.sent.iter().any(|m| m[..] == [0x90, 62, 100]));
        e.shutdown();
    }

    /// The probe path passes pitch bend, both aftertouches, notes and CCs to the synth as given
    /// and refuses a program change, SysEx and a malformed message before anything leaves. Seen
    /// failing with C0h added to the accepted statuses (the C0h batch went out: "refused:
    /// Receiver") and with channel aftertouch taken as three bytes ("[D2, 7F] has 2 bytes").
    #[test]
    fn the_probe_path_sends_bend_and_aftertouch_and_refuses_a_program_change() {
        let fake = FakeSynth::new();
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let ok: Vec<Vec<u8>> = vec![vec![0x90, 60, 100], vec![0xA1, 60, 64], vec![0xD2, 127], vec![0xE0, 0, 64], vec![0xB3, 3, 0], vec![0x80, 60, 0]];
        let sent = e.send_probe_messages(&ok).expect("accepted");
        assert!(sent.recv_timeout(Duration::from_secs(2)).expect("answered").is_ok());
        // The worker's own flush also reaches the fake, so read the probe's messages out of it.
        let mine = |m: &Vec<u8>| ok.contains(m) || matches!(m.first(), Some(&(0xC0 | 0xF0 | 0xD0)));
        let got: Vec<Vec<u8>> = fake.received().into_iter().filter(mine).collect();
        assert_eq!(got, ok, "sent as given, in order");

        for (bad, why) in [
            (vec![0xC0, 5], "program change"),
            (vec![0xF0, 0x42, 0xF7], "not a channel voice message"),
            (vec![0xD0, 1, 2], "takes 2"),
            (vec![0xE0, 0x80, 0], "over 7Fh"),
            (vec![], "empty"),
        ] {
            let err = e.send_probe_messages(&[vec![0x90, 60, 100], bad.clone()]).expect_err("refused");
            assert!(err.contains(why), "{bad:02X?}: {err}");
        }
        std::thread::sleep(Duration::from_millis(50));
        let got: Vec<Vec<u8>> = fake.received().into_iter().filter(mine).collect();
        assert_eq!(got, ok, "a refusal sends nothing, not even the good message before it");
        e.shutdown();
    }

    #[test]
    fn send_keeps_the_edit_buffer_the_synth_sent_and_changes_only_the_edit() {
        let fake = FakeSynth::new();
        let original = crate::fake_synth::filled_image(5, "Pad");
        fake.set_edit_buffer(original.clone());
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.last_edit_buffer_dump().is_some(), 1000), "the synth's edit buffer arrives");
        let mut live = original.patch();
        let cutoff = live.get(CcTarget::Panel(1), panel::DLPF_CUTOFF);
        live.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, (cutoff + 30) % 128);
        e.write(|s| s.live_patch = live);
        e.send_current_dump().expect("the worker takes the SEND");
        assert!(wait_until(|| fake.edit_buffer().is_some_and(|i| i != original), 1000), "the SEND arrives");
        let sent = fake.edit_buffer().unwrap();
        let moved = sent.diff(&original);
        assert!(!moved.is_empty() && moved.iter().all(|&o| o == 256 + 48 || o == 256 + 49), "only CENTER CUTOFF moves: {moved:?}");
        assert_eq!(sent.name(), "Pad");
        e.shutdown();
    }

    #[test]
    fn adopting_the_edit_buffer_sends_nothing_at_connect() {
        let mut synth = HardwarePatch::default();
        synth.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 5);
        for adopt in [true, false] {
            let e = offline();
            let (tx, rx) = mpsc::channel();
            drop(tx);
            let layout = WireLayout { global_channel: 0, multi_channel: true };
            let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, adopt_edit_buffer: adopt, ..Default::default() });
            w.probe_step(&e, ProbeStep::Detected { multi_channel: true, restore: vec![], edit_buffer: Box::new(synth.clone()) });
            w.flush(&e, Instant::now(), true);
            let cutoffs: Vec<&Vec<u8>> = w.sent.iter().filter(|m| m.len() == 3 && m[1] == panel::DLPF_CUTOFF).collect();
            if adopt {
                assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 5, "the synth's sound becomes the live patch");
                assert!(w.sent.is_empty(), "nothing changes on the synth: {:?}", w.sent);
            } else {
                assert_ne!(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 5);
                assert!(!cutoffs.is_empty(), "the app's live patch goes to the synth");
            }
            e.shutdown();
        }
    }

    #[test]
    fn audition_folds_notes() {
        let e = offline();
        assert_eq!(e.audition(&[36, 60, 60, 100], 200, 50), vec![48, 60, 88]);
        e.shutdown();
    }

    #[test]
    fn empty_trajectory_is_rejected() {
        let e = offline();
        let mut s = sweep(1000);
        s.keyframes.clear();
        assert!(e.play_trajectory(&s).is_err());
        assert!(!e.read(|s| s.history.can_undo()));
        e.shutdown();
    }

    /// LEFT cutoff from `from` to `to` over `duration_ms`, and LEFT peak along with it when
    /// `peak` is given.
    fn left_sweep(duration_ms: u64, from: f32, to: f32, peak: Option<(f32, f32)>) -> TrajectorySpec {
        let at = |time_norm: f32, cutoff: f32, peak: Option<f32>| TrajectoryKeyframe {
            time_norm,
            easing: EasingCurve::Linear,
            patch_target: PartialSemanticPatch {
                panel_1: Some(PartialPanelParams { cutoff: Some(cutoff), peak, ..Default::default() }),
                ..Default::default()
            },
            note_events: vec![],
            physical: None,
        };
        TrajectorySpec {
            name: "fine sweep".into(),
            duration_ms,
            keyframes: vec![at(0.0, from, peak.map(|p| p.0)), at(1.0, to, peak.map(|p| p.1))],
            audition_notes: vec![],
            release_notes_at_end: true,
        }
    }

    /// An offline engine whose live patch is `base`'s, speaker saver off so the live patch reads
    /// `base` back byte for byte, and a worker whose scheduler has already sent it.
    fn fine_rig(base: &ProgramImage) -> (Arc<Engine>, Sender<Command>, Worker, Instant) {
        let e = offline();
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch = base.patch();
        });
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let t0 = Instant::now();
        for _ in 0..30 {
            w.send_tick(&e, t0);
        }
        w.sent.clear();
        (e, tx, w, t0)
    }

    /// Start `spec` on the worker at `t0` with a fine stream at `rate_hz`.
    fn start_fine(e: &Engine, w: &mut Worker, base: &ProgramImage, spec: &TrajectorySpec, rate_hz: f32, t0: Instant) {
        let resolved = e.read(|s| spec.resolve(&s.semantic())).unwrap();
        let mut stream = fine_stream::choose(&resolved, &fine_stream::set_by(spec), Some(base.clone()), Some(base), rate_hz).unwrap();
        stream.start_at(t0);
        w.fine = Some(stream);
        w.runner = Some(TrajectoryRunner::new(resolved, t0));
        w.runner_epoch = e.playback_epoch.load(Ordering::SeqCst);
    }

    fn at_tick(t0: Instant, k: u64) -> Instant {
        t0 + Duration::from_millis(k * 10)
    }

    fn is_dump(m: &[u8]) -> bool {
        sysex::dump_image(m).is_some_and(|(slot, _)| slot.is_none())
    }

    fn is_cc(m: &[u8], cc: u8) -> bool {
        m.len() == 3 && m[0] == 0xB0 && m[1] == cc
    }

    /// A three-second LEFT audition goes out and back. RIGHT moves on the synth just
    /// before the worker reads the last tick. The return must reach LEFT alone.
    #[test]
    fn a_sparse_trajectory_keeps_the_other_panels_last_tick_knob_move() {
        for grid in [KeyframeGrid::Cc, KeyframeGrid::TenBit] {
            let (left, right, cutoff) = (CcTarget::Panel(0), CcTarget::Panel(2), panel::DLPF_CUTOFF);
            let mut base = open_image(12, "Pad");
            assert!(base.set_cc(left, cutoff, 60));
            assert!(base.set_cc(right, cutoff, 33));
            let (e, _tx, mut w, t0) = fine_rig(&base);
            let fake = FakeSynth::with_panel_response(base.clone());
            w.config.fake_synth = Some(fake.clone());
            w.last_dump = Some(base.clone());
            let mut spec = left_sweep(3000, 60.0 / 127.0, 92.0 / 127.0, None);
            let mut home = spec.keyframes[0].clone();
            home.time_norm = 1.0;
            spec.keyframes[1].time_norm = 0.1;
            let mut away = spec.keyframes[1].clone();
            away.time_norm = 0.9;
            spec.keyframes.extend([away, home]);
            let resolved = e.read(|s| spec.resolve_on(&s.semantic(), grid)).unwrap();
            if grid == KeyframeGrid::TenBit {
                let mut stream = fine_stream::choose(&resolved, &fine_stream::set_by(&spec), Some(base.clone()), Some(&base), 10.0).unwrap();
                stream.start_at(t0);
                w.fine = Some(stream);
            }
            w.runner = Some(TrajectoryRunner::new(resolved, t0));
            w.runner_epoch = e.playback_epoch.load(Ordering::SeqCst);
            for k in [0, 30, 270] {
                assert!(w.tick(&e, at_tick(t0, k)));
            }
            let mut turned = fake.edit_buffer().unwrap();
            assert_eq!(turned.cc(left, cutoff), Some(92));
            assert_eq!(turned.cc(right, cutoff), Some(33));
            assert!(turned.set_cc(right, cutoff, 71));
            fake.set_edit_buffer(turned);
            fake.send_cc(2, cutoff, 71);
            let before = w.sent.len();
            assert!(w.tick(&e, at_tick(t0, 300)));
            assert!(w.runner.is_none());
            let end = fake.edit_buffer().unwrap();
            assert_eq!(end.cc(left, cutoff), Some(60));
            assert_eq!(end.cc(right, cutoff), Some(71), "the final tick on {grid:?}");
            assert_eq!(w.sent[before..].iter().any(|m| is_dump(m)), grid == KeyframeGrid::TenBit);
            assert_eq!(e.live_patch().get(right, cutoff), 71);
            assert_eq!(w.last_dump.as_ref(), Some(&end));
            assert!(!w.sent.iter().any(|m| m.starts_with(&[0xB2, cutoff])));
            e.shutdown();
        }
    }

    /// The ownership rule. The stream owns LEFT cutoff: no cutoff CC goes out while it runs, not
    /// even one the window stages, and every dump carries the stream's 10-bit value. LEFT peak
    /// moves by CC alongside, and each dump carries the peak the CC path last sent, so a dump
    /// never undoes a CC. Nothing else in the image moves. Once the last dump is out, no CC
    /// repeats it at 7 bits.
    #[test]
    fn a_fine_stream_holds_its_fields_from_the_cc_path_and_merges_the_rest() {
        let base = crate::fake_synth::filled_image(8, "Pad");
        let (e, _tx, mut w, t0) = fine_rig(&base);
        start_fine(&e, &mut w, &base, &left_sweep(1000, 0.30, 0.40, Some((0.10, 0.50))), 10.0, t0);
        let mut ended_at = None;
        for k in 0..=120 {
            let now = at_tick(t0, k);
            let from = w.sent.len();
            w.trajectory(&e, now);
            if k == 60 {
                // The window turns LEFT cutoff between the trajectory's tick and the flush.
                e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, 5));
            }
            w.send_tick(&e, now);
            if w.fine.is_none() && ended_at.is_none() {
                // The tick the stream ended in counts as after it.
                ended_at = Some(from);
            }
        }
        let ended_at = ended_at.expect("the stream ended");
        let (during, after) = w.sent.split_at(ended_at);
        assert!(!during.iter().any(|m| is_cc(m, panel::DLPF_CUTOFF)), "no cutoff CC while the stream owns it");
        assert!(during.iter().any(|m| is_cc(m, panel::DLPF_PEAK)), "peak still moves by CC");
        assert!(!after.iter().any(|m| is_cc(m, panel::DLPF_CUTOFF)), "the last dump is not repeated at 7 bits: {after:?}");

        let mut peak = base.patch().get(CcTarget::Panel(0), panel::DLPF_PEAK);
        let mut cutoffs = Vec::new();
        for m in during {
            if is_cc(m, panel::DLPF_PEAK) {
                peak = m[2];
            }
            let Some((None, image)) = sysex::dump_image(m) else { continue };
            let moved = image.diff(&base);
            assert!(moved.iter().all(|o| (448 + 48..448 + 52).contains(o)), "only LEFT cutoff and peak move: {moved:?}");
            assert_eq!(image.patch().get(CcTarget::Panel(0), panel::DLPF_PEAK), peak, "the dump carries the peak the CCs sent");
            cutoffs.push(image.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF).unwrap());
        }
        // A dump at 0, 100, ..., 1000 ms; the one at 600 ms ignores the window's 5.
        assert_eq!(cutoffs.len(), 11, "{cutoffs:?}");
        assert!(cutoffs.windows(2).all(|c| c[1] > c[0]), "rising: {cutoffs:?}");
        assert!(cutoffs[6] > 300, "{cutoffs:?}");
        let off_grid = cutoffs.iter().filter(|&&x| sysex::cc_to_10bit(sysex::tenbit_to_cc(x)) != x).count();
        assert!(off_grid > 0, "the dumps carry values between CC steps: {cutoffs:?}");
        assert!(!w.scheduler.is_held(0, panel::DLPF_CUTOFF), "the field is back on the CC path");
        e.shutdown();
    }

    /// A loaded worker can take a playback up in a tick that ran late, with the next tick due at
    /// once: the runner, which reads the time, then gets one more tick before its end than an
    /// ideal clock gives it. The run still sends no more dumps than the plan counts, and no two
    /// closer than a period less half a tick.
    #[test]
    fn a_late_first_tick_sends_no_more_dumps_than_the_plan() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, _tx, mut w, t0) = fine_rig(&base);
        let spec = left_sweep(500, 0.30, 0.40, None);
        let resolved = e.read(|s| spec.resolve(&s.semantic())).unwrap();
        start_fine(&e, &mut w, &base, &spec, 20.0, t0);
        let plan = fine_stream::FinePlan::of(w.fine.as_ref().unwrap(), &resolved);
        // Slots every 10 ms from t0 less 5 ms: the first ran 9 ms late, the rest on time.
        let slot = |k: u64| if k == 0 { t0 + Duration::from_millis(4) } else { t0 + Duration::from_millis(10 * k - 5) };
        let mut at = Vec::new();
        let mut k = 0;
        while w.fine.is_some() && k < 200 {
            let from = w.sent.len();
            w.trajectory(&e, slot(k));
            w.send_tick(&e, slot(k));
            if w.sent[from..].iter().any(|m| is_dump(m)) {
                at.push(slot(k));
            }
            k += 1;
        }
        assert!(at.len() as u64 <= plan.dumps, "{} dumps for a plan of {}", at.len(), plan.dumps);
        let least = Duration::from_millis(50) - TICK / 2;
        assert!(at.windows(2).all(|d| d[1] - d[0] >= least), "{:?}", at.windows(2).map(|d| d[1] - d[0]).collect::<Vec<_>>());
        e.shutdown();
    }

    /// While a slot write runs no dump goes out (the synth's status reply to it would be taken
    /// for the write's) and the owned field moves by CC; after the write, dumps resume at once.
    #[test]
    fn a_slot_write_stops_the_dumps_and_the_field_goes_by_cc() {
        let base = crate::fake_synth::filled_image(9, "Pad");
        let (e, _tx, mut w, t0) = fine_rig(&base);
        start_fine(&e, &mut w, &base, &left_sweep(2000, 0.20, 0.60, None), 10.0, t0);
        let tick = |w: &mut Worker, k: u64| -> Vec<Vec<u8>> {
            let from = w.sent.len();
            w.trajectory(&e, at_tick(t0, k));
            w.send_tick(&e, at_tick(t0, k));
            w.sent[from..].to_vec()
        };
        let before: Vec<Vec<u8>> = (0..=20).flat_map(|k| tick(&mut w, k)).collect();
        assert_eq!(before.iter().filter(|m| is_dump(m)).count(), 3);
        let lock = e.try_lock_slot_write().expect("no write runs");
        let writing: Vec<Vec<u8>> = (21..=50).flat_map(|k| tick(&mut w, k)).collect();
        assert!(!writing.iter().any(|m| is_dump(m)), "no dump while the write runs");
        assert!(writing.iter().filter(|m| is_cc(m, panel::DLPF_CUTOFF)).count() > 3, "the cutoff moves by CC meanwhile");
        drop(lock);
        let resumed = tick(&mut w, 51);
        assert!(resumed.iter().any(|m| is_dump(m)), "the first tick after the write sends a dump");
        assert!(!resumed.iter().any(|m| is_cc(m, panel::DLPF_CUTOFF)), "and the CCs stop");
        e.shutdown();
    }

    /// A sequence holding one pot move on LEFT at 0 ms, as a dump and as the patch that goes with it.
    fn pot_move(pots: [u16; 12]) -> NoteSequence {
        let mut patch = PartialSemanticPatch::default();
        patch.panel_mut(0).temperament_cents = Some(pots.map(|x| ps3300_core::codec::ten_bit_to_bipolar(x, 100.0)));
        NoteSequence {
            name: "retune".into(),
            notes: vec![],
            controls: vec![ps3300_core::trajectory::TimedControl { at_ms: 0, patch, ccs: vec![], pot_dump: Some(PotDump { panel: 0, pots, fine: None }) }],
        }
    }

    fn left_pots(image: &ProgramImage) -> [u16; 12] {
        panel::TEMPERAMENT.map(|cc| image.ten_bit(CcTarget::Panel(0), cc).unwrap())
    }

    /// A playback's pot move while the beat servo's FINE trim streams on CENTER: the move goes as
    /// one dump built on the stream's image, so it carries the trim's 10-bit FINE, and the stream's
    /// next dump keeps the 10-bit pots. No TEMPERAMENT CC repeats them. While a slot write runs the
    /// next move sends no dump, and the pots go by CC at their 7-bit reading. Once the trim has
    /// ended, the next move's dump keeps the trim's last FINE, and a trim started after it keeps
    /// the pots. After a program change the worker asks for the edit buffer, a move before the
    /// reply builds no dump on the previous program's image, and the next move is built on the new
    /// program's edit buffer. Seen failing with the stream left on its old image (its next dump put
    /// the pots back on the 7-bit grid), with pot dumps built on the playback's last pot dump alone
    /// (the move after the trim ended put FINE back to the value of the dump before), with a new
    /// trim not rebased (the pots fell to the 7-bit grid), and with the program change keeping the
    /// last dump (FINE kept the trim's low bits).
    #[test]
    fn a_pot_dump_merges_with_a_running_trim_and_yields_to_a_slot_write() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, tx, mut w, t0) = fine_rig(&base);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        let mut trim = FineStream::new(base.clone(), vec![fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine }], 10.0);
        let mut sound = e.read(|s| s.semantic());
        sound.panels[1].fine_cents = 3.3;
        trim.offer(&sound);
        w.fine = Some(trim);
        w.send_tick(&e, t0);
        let fine_x = w.sent.iter().find_map(|m| sysex::dump_image(m)).unwrap().1.ten_bit(CcTarget::Panel(1), panel::SG_FINE).unwrap();
        assert_eq!(fine_x, ps3300_core::codec::bipolar_to_ten_bit(3.3, 100.0));
        w.sent.clear();

        let pots: [u16; 12] = std::array::from_fn(|k| 520 + 5 * k as u16);
        w.sequence = Some(SequencePlayer::new(pot_move(pots), at_tick(t0, 1)));
        w.sequence_tick(&e, at_tick(t0, 1));
        w.send_tick(&e, at_tick(t0, 1));
        let dumps: Vec<ProgramImage> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|d| d.1).collect();
        assert_eq!(dumps.len(), 1, "one dump for the move");
        assert_eq!(left_pots(&dumps[0]), pots);
        assert_eq!(dumps[0].ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(fine_x), "the trim's FINE rides along");
        assert!(!w.sent.iter().any(|m| m.len() == 3 && panel::TEMPERAMENT.contains(&m[1])), "no pot CC: {:?}", w.sent);

        // The trim moves on; its next dump keeps the pots at 10 bits.
        sound.panels[1].fine_cents = 3.7;
        w.fine.as_mut().unwrap().offer(&sound);
        w.sent.clear();
        for k in 2..=12 {
            w.send_tick(&e, at_tick(t0, k));
        }
        let next = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the trim's next dump").1;
        assert_eq!(left_pots(&next), pots, "the trim's dump keeps the pots");
        assert!(!w.sent.iter().any(|m| m.len() == 3 && panel::TEMPERAMENT.contains(&m[1])), "no pot CC: {:?}", w.sent);

        // A move while a slot write runs: no dump, the pots by CC.
        let lock = e.try_lock_slot_write().expect("no write runs");
        // Below the centre, so every pot's 7-bit reading differs from the move before.
        let later: [u16; 12] = std::array::from_fn(|k| 400 - 7 * k as u16);
        w.sequence = Some(SequencePlayer::new(pot_move(later), at_tick(t0, 13)));
        w.sent.clear();
        w.sequence_tick(&e, at_tick(t0, 13));
        w.send_tick(&e, at_tick(t0, 13));
        assert!(!w.sent.iter().any(|m| sysex::dump_image(m).is_some()), "no dump while the write runs");
        for (k, &cc) in panel::TEMPERAMENT.iter().enumerate() {
            let want = sysex::tenbit_to_cc(later[k]);
            assert!(w.sent.contains(&vec![0xB0, cc, want]), "pot {k} by CC at {want}: {:?}", w.sent);
        }
        drop(lock);

        // The trim ends between two moves, the live patch holding its last FINE: the next move's
        // dump keeps that FINE at 10 bits. The live patch holds FINE as `Engine::trim_fine` writes
        // it: the CC step the 10-bit value reads as (3.9 cents goes to 536, halfway between CC 66
        // and 67, which reads 67).
        sound.panels[1].fine_cents = 3.9;
        let step = sysex::tenbit_to_cc(ps3300_core::codec::bipolar_to_ten_bit(3.9, 100.0));
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::SG_FINE, step));
        let f = w.fine.as_mut().unwrap();
        f.offer(&sound);
        f.finish();
        w.sent.clear();
        let mut k = 14;
        while w.fine.is_some() {
            w.send_tick(&e, at_tick(t0, k));
            k += 1;
            assert!(k < 60, "the trim ends");
        }
        let last = w.sent.iter().rev().find_map(|m| sysex::dump_image(m)).expect("the trim's last dump").1;
        let last_fine = last.ten_bit(CcTarget::Panel(1), panel::SG_FINE).unwrap();
        assert_eq!(last_fine, ps3300_core::codec::bipolar_to_ten_bit(3.9, 100.0));
        let third: [u16; 12] = std::array::from_fn(|k| 700 + 3 * k as u16);
        w.sequence = Some(SequencePlayer::new(pot_move(third), at_tick(t0, k)));
        w.sent.clear();
        w.sequence_tick(&e, at_tick(t0, k));
        w.send_tick(&e, at_tick(t0, k));
        let moved: Vec<ProgramImage> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|d| d.1).collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(left_pots(&moved[0]), third);
        assert_eq!(moved[0].ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(last_fine), "the ended trim's last FINE stays");

        // A trim that starts now is built on that dump: its dumps keep the pots.
        let mut again = FineStream::new(base.clone(), vec![fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine }], 10.0);
        sound.panels[1].fine_cents = 4.2;
        again.offer(&sound);
        tx.send(Command::Trim(TrimCommand::Start(Box::new(again)))).unwrap();
        w.commands(&e, at_tick(t0, k + 1));
        w.sent.clear();
        w.send_tick(&e, at_tick(t0, k + 1));
        let first = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the new trim's first dump").1;
        assert_eq!(left_pots(&first), third, "the new trim keeps the pots at 10 bits");

        // A program change loads a stored program: the next move is built on the edit buffer
        // again, not on the dumps sent before it. The live patch holds the trim's FINE, so only
        // the last dump's bytes could carry its low bits.
        e.write(|s| {
            let mut p = PartialSemanticPatch::default();
            p.panel_mut(1).fine_cents = Some(4.2);
            s.apply_semantic("trim", &p);
        });
        tx.send(Command::Trim(TrimCommand::End)).unwrap();
        w.commands(&e, at_tick(t0, k + 2));
        let mut k = k + 2;
        while w.fine.is_some() {
            w.send_tick(&e, at_tick(t0, k));
            k += 1;
            assert!(k < 120, "the trim ends");
        }
        w.sent.clear();
        link_silent(&mut w);
        tx.send(Command::Program(ps3300_core::hardware::ProgramSlot { bank: 0, program: 1 })).unwrap();
        w.commands(&e, at_tick(t0, k));
        w.settle();
        assert!(w.sent.contains(&sysex::current_dump_request(0)), "the new program's edit buffer is asked for: {:?}", w.sent);
        let fourth: [u16; 12] = std::array::from_fn(|k| 450 + 2 * k as u16);
        w.sequence = Some(SequencePlayer::new(pot_move(fourth), at_tick(t0, k + 1)));
        w.sent.clear();
        w.sequence_tick(&e, at_tick(t0, k + 1));
        w.send_tick(&e, at_tick(t0, k + 1));
        assert!(!w.sent.iter().any(|m| sysex::dump_image(m).is_some()), "no dump on the previous program's image before the reply");
        // The new program's edit buffer arrives: CENTER FINE at a 10-bit value no dump sent.
        let mut program_b = (0..3).fold(crate::fake_synth::filled_image(31, "Brass"), |i, p| i.with_attack_hold(p, false));
        program_b.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, 301);
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, &program_b))).unwrap();
        w.incoming(&e);
        let fifth: [u16; 12] = std::array::from_fn(|k| 600 + 2 * k as u16);
        w.sequence = Some(SequencePlayer::new(pot_move(fifth), at_tick(t0, k + 2)));
        w.sent.clear();
        w.sequence_tick(&e, at_tick(t0, k + 2));
        w.send_tick(&e, at_tick(t0, k + 2));
        let after = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move's dump").1;
        assert_eq!(left_pots(&after), fifth);
        assert_eq!(after.name(), "Brass", "built on the new program's edit buffer");
        assert_eq!(after.ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(301), "FINE comes from the new program, not the trim's dump");
        e.shutdown();
    }

    /// `fine_rig` under the table `law`, with no edit buffer read.
    fn table_rig(base: &ProgramImage, law: ps3300_core::pot_law::InUse) -> (Arc<Engine>, Worker, Instant) {
        let e = Engine::start(EngineConfig { midi_enabled: false, pot_law: law, ..Default::default() });
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch = base.patch();
        });
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let t0 = Instant::now();
        for _ in 0..30 {
            w.send_tick(&e, t0);
        }
        w.sent.clear();
        (e, w, t0)
    }

    fn pot_ccs(sent: &[Vec<u8>]) -> Vec<Vec<u8>> {
        sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && is_pot_cc(m[0] & 0x0F, m[1])).cloned().collect()
    }

    /// Under a table no pot leaves by CC while no edit buffer has been read: a tool's pot write is
    /// refused with the reason, and a playback's pot move waits while the synth is asked for its
    /// edit buffer (once a second, not every tick); when the edit buffer arrives the move goes in
    /// one dump at its 10-bit values. A pot CC a caller sends as given is refused too. Seen
    /// failing with the table branch of `pot_dump_image` switched off: the move went as 12 pot
    /// CCs at their 7-bit readings and no edit buffer was asked for.
    #[test]
    fn under_a_table_pot_moves_wait_for_the_edit_buffer_and_never_go_by_cc() {
        for law in table_laws() {
            pot_moves_wait_for_the_edit_buffer_under(law);
        }
    }

    fn pot_moves_wait_for_the_edit_buffer_under(law: ps3300_core::pot_law::InUse) {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, mut w, t0) = table_rig(&base, law);
        let pots: [u16; 12] = std::array::from_fn(|k| 400 + 9 * k as u16);
        let refused = e.write_pots(&[(0, pots)], |_| ()).expect_err("no edit buffer: refused");
        assert_eq!(refused, NO_EDIT_BUFFER_FOR_POTS);
        let cc = e.send_channel_messages(&[[0xB0, panel::TEMPERAMENT[3], 70]]).expect_err("a pot CC is refused");
        assert!(cc.contains("measured table"), "{cc}");
        assert!(e.send_channel_messages(&[[0xB0, panel::SG_FINE, 70]]).is_ok(), "FINE still goes by CC");

        w.sequence = Some(SequencePlayer::new(pot_move(pots), at_tick(t0, 1)));
        w.sequence_tick(&e, at_tick(t0, 1));
        for k in 1..=20 {
            w.send_tick(&e, at_tick(t0, k));
        }
        assert!(pot_ccs(&w.sent).is_empty(), "no pot CC while the edit buffer is missing: {:?}", pot_ccs(&w.sent));
        assert!(!w.sent.iter().any(|m| is_dump(m)), "no dump without an image to build it on");
        let request = sysex::current_dump_request(0);
        assert_eq!(w.sent.iter().filter(|m| **m == request).count(), 1, "the edit buffer is asked for once in 200 ms");
        for k in 21..=120 {
            w.send_tick(&e, at_tick(t0, k));
        }
        assert_eq!(w.sent.iter().filter(|m| **m == request).count(), 2, "and again a second later");

        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        w.sent.clear();
        w.send_tick(&e, at_tick(t0, 121));
        let dumps: Vec<ProgramImage> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|d| d.1).collect();
        assert_eq!(dumps.len(), 1, "the waiting move goes once the edit buffer is in");
        assert_eq!(left_pots(&dumps[0]), pots);
        assert!(pot_ccs(&w.sent).is_empty(), "{:?}", pot_ccs(&w.sent));
        assert_eq!(e.read(|s| panel::TEMPERAMENT.map(|cc| s.live_patch.get(CcTarget::Panel(0), cc))), pots.map(sysex::tenbit_to_cc));
        e.shutdown();
    }

    /// Under a table a slot write holds every pot move: a tool's pot write and a playback's move
    /// made while it runs send neither a dump nor a CC, the tool's waiter hears nothing, and the
    /// first tick after the write sends both in one dump at their 10-bit values and answers the
    /// waiter. A knob move with no 10-bit value asked for follows in a dump at its CC reading.
    /// Seen failing with the table branch switched off: the moves went by CC during the write.
    #[test]
    fn under_a_table_a_slot_write_holds_the_pot_moves_and_they_follow_it_by_dump() {
        for law in table_laws() {
            a_slot_write_holds_the_pot_moves_under(law);
        }
    }

    fn a_slot_write_holds_the_pot_moves_under(law: ps3300_core::pot_law::InUse) {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, mut w, t0) = table_rig(&base, law);
        only_the_tests_worker(&e);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        let lock = e.try_lock_slot_write().expect("no write runs");
        let left: [u16; 12] = std::array::from_fn(|k| 430 + 11 * k as u16);
        let (_, sent) = e
            .write_pots(&[(0, left)], |s| {
                let mut p = PartialSemanticPatch::default();
                p.panel_mut(0).temperament_cents = Some(left.map(|x| ps3300_core::codec::ten_bit_to_bipolar(x, 100.0)));
                s.apply_semantic("Assistant: pots", &p)
            })
            .unwrap();
        let centre: [u16; 12] = std::array::from_fn(|k| 600 - 13 * k as u16);
        w.sequence = Some(SequencePlayer::new(pot_move_on(1, centre), at_tick(t0, 1)));
        w.sequence_tick(&e, at_tick(t0, 1));
        for k in 1..=30 {
            w.send_tick(&e, at_tick(t0, k));
        }
        assert!(pot_ccs(&w.sent).is_empty(), "no pot CC during the write: {:?}", pot_ccs(&w.sent));
        assert!(!w.sent.iter().any(|m| is_dump(m)), "no dump during the write");
        assert!(sent.try_recv().is_err(), "the waiter hears nothing yet");
        drop(lock);
        w.send_tick(&e, at_tick(t0, 31));
        let dumps: Vec<ProgramImage> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|d| d.1).collect();
        assert_eq!(dumps.len(), 1, "one dump after the write");
        assert_eq!(left_pots(&dumps[0]), left);
        assert_eq!(panel::TEMPERAMENT.map(|cc| dumps[0].ten_bit(CcTarget::Panel(1), cc).unwrap()), centre);
        assert!(pot_ccs(&w.sent).is_empty(), "{:?}", pot_ccs(&w.sent));
        assert!(matches!(sent.try_recv(), Ok(Err(_))), "the waiter is answered (no synth is linked here)");
        assert_eq!(e.pots_on_synth(0), Some(left), "the pots the synth holds are read from the last dump");

        // A knob move with no 10-bit value: it follows the live patch in a dump at its reading.
        w.sent.clear();
        e.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::TEMPERAMENT[5], 90));
        w.send_tick(&e, at_tick(t0, 40));
        let followed = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move follows by dump").1;
        assert_eq!(followed.ten_bit(CcTarget::Panel(2), panel::TEMPERAMENT[5]).map(sysex::tenbit_to_cc), Some(90));
        assert_eq!(left_pots(&followed), left, "the 10-bit pots stay");
        assert!(pot_ccs(&w.sent).is_empty(), "{:?}", pot_ccs(&w.sent));
        e.shutdown();
    }

    /// End the engine's own worker, and let the test's go on taking the pots asked for. The engine's
    /// looks every 10 ms, and on a busy machine it took them before the test's did.
    fn only_the_tests_worker(e: &Engine) {
        assert!(e.shutdown());
        e.pot_writes().closed = None;
    }

    /// `table_rig` with the synth holding `base`, read and published, and a policy run armed. The
    /// engine's own worker has ended, so the test's worker alone takes the pots asked for.
    fn run_rig(law: ps3300_core::pot_law::InUse) -> (Arc<Engine>, Worker, Instant, RestoreTicket) {
        let base = open_image(12, "Pad");
        let (e, mut w, t0) = table_rig(&base, law);
        only_the_tests_worker(&e);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        w.last_dump = Some(base);
        w.send_tick(&e, t0);
        w.sent.clear();
        let run = e.arm_restore();
        (e, w, t0, run)
    }

    /// Ask for `pots` on `panel` at 10 bits, their readings in the live patch, as a tool does.
    fn ask_pots(e: &Engine, panel: usize, pots: [u16; 12]) -> Receiver<SentAt> {
        let ccs: Vec<(CcTarget, u8, u8)> = (0..12).map(|k| (CcTarget::Panel(panel as u8), panel::TEMPERAMENT[k], sysex::tenbit_to_cc(pots[k]))).collect();
        e.write_pots(&[(panel, pots)], |s| s.set_ccs_live(&ccs)).expect("the rig holds an edit buffer").1
    }

    /// A run detunes LEFT as `detune_restorable` does; returns the pots from before.
    fn detune(e: &Engine, run: RestoreTicket, left: [u16; 12]) -> [u16; 12] {
        let before = e.pots_on_synth(0).expect("the copy is published");
        let _ = ask_pots_for(e, run, left);
        before
    }

    /// The run asks for LEFT's pots; who hears when they leave.
    fn ask_pots_for(e: &Engine, run: RestoreTicket, pots: [u16; 12]) -> Receiver<SentAt> {
        let ccs: Vec<(CcTarget, u8, u8)> = (0..12).map(|k| (CcTarget::Panel(0), panel::TEMPERAMENT[k], sysex::tenbit_to_cc(pots[k]))).collect();
        let (_, sent) = e.for_run(run).write_pots(&[(0, pots)], &ccs).expect("the run goes on");
        sent.expect("the rig holds an edit buffer")
    }

    /// A PANIC comes after a run asked for its pots and before the synth's published copy shows
    /// them: before the worker takes them, or once it has and the copy is not published yet. The
    /// pots go back either way, and `patch_under_run` reads them so before the stop. Seen failing
    /// with the stop planned from `pots_on_synth` alone: the run's pots were the last dump's in
    /// both; and with the pots taken but not published (`PotWrites::leaving`) left out: in the
    /// second.
    #[test]
    fn a_panic_before_a_runs_pots_show_on_the_synth_puts_them_back() {
        for law in table_laws() {
            for taken in [false, true] {
                let (e, mut w, t0, run) = run_rig(law);
                let left: [u16; 12] = std::array::from_fn(|k| 430 + 11 * k as u16);
                let before = detune(&e, run, left);
                if taken {
                    w.flush(&e, at_tick(t0, 1), true);
                    let out = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the run's dump").1;
                    assert_eq!((left_pots(&out), e.pots_on_synth(0)), (left, Some(before)), "out, and not published yet");
                }
                let reads = |p: &HardwarePatch| panel::TEMPERAMENT.map(|cc| p.get(CcTarget::Panel(0), cc));
                assert_eq!(reads(&e.patch_under_run()), before.map(sysex::tenbit_to_cc), "taken {taken}: the sound under the run");
                e.stop_and_panic();
                for k in 2..=40 {
                    w.send_tick(&e, at_tick(t0, k));
                }
                assert_eq!(e.pots_on_synth(0), Some(before), "taken {taken}: the synth is in tune again");
                assert_eq!(reads(&e.live_patch()), before.map(sysex::tenbit_to_cc), "taken {taken}");
                assert_eq!(e.finish_restore(run).unwrap().0.pots_put_back, vec![1], "taken {taken}: and the report says so");
            }
        }
    }

    /// What someone else asked for and has not left yet survives a run's stop: pots written over
    /// the run's own, whether those had left or still waited, another panel's, and a pot turned in
    /// the window. Seen failing with the stop planned from `pots_on_synth` alone: the pots written
    /// over the run's went back to those from before it; with the live patch left out of
    /// `pots_to_come`: the turned pot did.
    #[test]
    fn a_runs_stop_keeps_the_pots_someone_else_asked_for() {
        for law in table_laws() {
            let left: [u16; 12] = std::array::from_fn(|k| 430 + 11 * k as u16);
            let theirs: [u16; 12] = std::array::from_fn(|k| 700 - 7 * k as u16);
            for out in [true, false] {
                let (e, mut w, t0, run) = run_rig(law);
                detune(&e, run, left);
                if out {
                    w.send_tick(&e, at_tick(t0, 1));
                    assert_eq!(e.pots_on_synth(0), Some(left));
                }
                ask_pots(&e, 0, theirs);
                e.stop_and_panic();
                w.send_tick(&e, at_tick(t0, 2));
                assert_eq!(e.pots_on_synth(0), Some(theirs), "the run's pots out {out}: the later ones stand");
                assert_eq!(e.finish_restore(run).unwrap().0.pots_kept, vec![1]);
            }

            let (e, mut w, t0, run) = run_rig(law);
            let before = detune(&e, run, left);
            ask_pots(&e, 2, theirs);
            e.stop_and_panic();
            w.send_tick(&e, at_tick(t0, 1));
            assert_eq!((e.pots_on_synth(0), e.pots_on_synth(2)), (Some(before), Some(theirs)), "LEFT goes back and RIGHT's go out");

            let (e, mut w, t0, run) = run_rig(law);
            detune(&e, run, left);
            w.send_tick(&e, at_tick(t0, 1));
            e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::TEMPERAMENT[5], 90));
            e.stop_and_panic();
            for k in 2..=40 {
                w.send_tick(&e, at_tick(t0, k));
            }
            assert_eq!(sysex::tenbit_to_cc(e.pots_on_synth(0).unwrap()[5]), 90, "the pot turned as the run stopped");
        }
    }

    /// `cmd` reaches the worker, as at the start of a tick.
    fn command_now(e: &Engine, w: &mut Worker, cmd: Command) {
        let (tx, rx) = mpsc::channel();
        w.rx = rx;
        tx.send(cmd).unwrap();
        w.commands(e, Instant::now());
        w.settle();
    }

    /// A synth is linked that takes what is sent and answers nothing, so the test brings its replies.
    fn link_silent(w: &mut Worker) {
        let synth = FakeSynth::new();
        synth.set_answer_reads(false);
        w.config.fake_synth = Some(synth);
    }

    /// `image` arrives from the synth, whose Global channel is 1, as the worker's edit-buffer reply.
    fn reply_now(e: &Engine, w: &mut Worker, image: &ProgramImage) {
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, image))).unwrap();
        w.incoming(e);
    }

    /// The player set all three volumes before PULL. The readings are 113, 114, 105
    /// both before and after the policy, even if CENTER and RIGHT lose their low bits.
    #[test]
    fn a_policy_returns_the_mixer_read_after_a_hand_turn_before_the_run() {
        const M: CcTarget = CcTarget::Mixer;
        let levels = |image: &ProgramImage| mixer::CH_VOLUME.map(|cc| image.ten_bit(M, cc).unwrap());
        for edit_during_run in [false, true] {
            let e = offline();
            e.shutdown();
            let (_, mut w) = worker(&e, WireLayout::default());
            let mut home = ProgramImage::from_patch(&e.live_patch());
            assert!(home.set_ten_bit(CcTarget::Panel(2), panel::RESO_1, 517));
            for (cc, x) in mixer::CH_VOLUME.into_iter().zip([911, 921, 849]) {
                assert!(home.set_ten_bit(M, cc, x));
                w.incoming_tx.send((Instant::now(), vec![0xb0, cc, home.cc(M, cc).unwrap()])).unwrap();
            }
            let fake = FakeSynth::with_panel_response(home.clone());
            w.config.fake_synth = Some(fake.clone());
            w.incoming(&e);
            for _ in 0..2 {
                reply_now(&e, &mut w, &home);
                assert_eq!(w.last_dump.as_ref(), Some(&home));
            }
            let run = e.arm_restore();
            let channels = e.read(|s| s.channels_under_run().unwrap());
            assert_eq!(channels.map(|c| (c.set, c.limits)), [(113, true), (114, true), (105, true)]);
            e.write_restorable(run, &mixer::CH_VOLUME.map(|cc| (M, cc, 0)), &[]).unwrap();
            w.send_tick(&e, Instant::now());
            assert_eq!(levels(&fake.edit_buffer().unwrap()), [0; 3]);
            assert!(!w.sent.iter().any(|m| is_dump(m)));
            if edit_during_run {
                // A window edit at the very same CC still takes this channel back.
                e.write(|s| {
                    s.set_cc_live(M, mixer::CH2_VOLUME, 114);
                    s.set_by_hand(M, mixer::CH2_VOLUME);
                });
                home.set_cc(M, mixer::CH2_VOLUME, 114);
            }
            e.finish_restore(run).unwrap();
            for _ in 0..3 {
                w.send_tick(&e, Instant::now());
            }
            let arrived = fake.edit_buffer().unwrap();
            assert_eq!(arrived.patch(), home.patch());
            assert_eq!(levels(&arrived), levels(&home), "edit during run = {edit_during_run}");
            assert_eq!(arrived, home);
            assert_eq!(w.last_dump, Some(home));
            assert_eq!(w.sent.iter().filter(|m| is_dump(m)).count(), 1);
            assert!(fake.program_writes().is_empty());
        }
    }

    fn runs_left() -> [u16; 12] {
        std::array::from_fn(|k| 430 + 11 * k as u16)
    }

    /// A program change, sent or picked on the synth, comes while pots wait for a dump: a run's, or
    /// those a PANIC has just put back, with another caller's beside them. None lands on the new
    /// program, whichever side of the change and its reply the PANIC comes, and each waiter hears
    /// why. Pots asked for once the reply is read go out. Seen failing with the pots kept in
    /// `read_after_program_change`: RIGHT's waiter was not told at the change.
    #[test]
    fn a_program_change_drops_the_pots_waiting_for_a_dump() {
        let theirs = [600; 12];
        for law in table_laws() {
            for picked in [false, true] {
                // Whether the run's dump leaves first; the PANIC before the change, between it and
                // its reply, after the reply, or a tick later.
                for (out, panic_at) in [(false, 0), (true, 0), (false, 1), (false, 2), (false, 3)] {
                    let case = format!("picked {picked}, out {out}, PANIC at {panic_at}");
                    let (e, mut w, t0, run) = run_rig(law);
                    link_silent(&mut w);
                    detune(&e, run, runs_left());
                    if out {
                        w.send_tick(&e, at_tick(t0, 1));
                    }
                    let waits = ask_pots(&e, 2, theirs);
                    if panic_at == 0 {
                        e.stop_and_panic();
                    }
                    if picked {
                        w.incoming_tx.send((Instant::now(), vec![0xC0, 4])).unwrap();
                        w.incoming(&e);
                        w.settle();
                    } else {
                        command_now(&e, &mut w, Command::Program(ProgramSlot::new(1, 4)));
                    }
                    let told = waits.try_recv();
                    assert!(matches!(&told, Ok(Err(why)) if why.contains("RIGHT") && why.contains("changed to program")), "{case}: {told:?}");
                    assert!(e.write_pots(&[(1, theirs)], |_| ()).is_err(), "{case}: refused until the reply");
                    if panic_at == 1 {
                        e.stop_and_panic();
                    }
                    let brass = open_image(31, "Brass");
                    reply_now(&e, &mut w, &brass);
                    if panic_at == 3 {
                        w.send_tick(&e, at_tick(t0, 2));
                    }
                    if panic_at >= 2 {
                        e.stop_and_panic();
                    }
                    for k in 3..=40 {
                        w.send_tick(&e, at_tick(t0, k));
                    }
                    let on_synth = [0, 1, 2].map(|p| e.pots_on_synth(p).unwrap());
                    assert_eq!(on_synth, [0, 1, 2].map(|p| pots_of(&brass, p)), "{case}: the new program's");
                    ask_pots(&e, 1, theirs);
                    w.send_tick(&e, at_tick(t0, 41));
                    assert_eq!(e.pots_on_synth(1), Some(theirs), "{case}: asked for on the new program");
                }
            }
        }
    }

    /// Pots are refused until the new program is the live patch and go out as asked from there on,
    /// and an edit not sent before the reply does not come back over the program. Seen failing with
    /// every unsent edit kept over it: the cutoff was the old program's edit.
    #[test]
    fn pots_asked_for_as_a_new_program_is_read_go_out() {
        let (e, mut w, t0, _) = run_rig(synthetic_table());
        link_silent(&mut w);
        reply_now(&e, &mut w, &open_image(12, "Pad"));
        command_now(&e, &mut w, Command::Program(ProgramSlot::new(1, 4)));
        let brass = open_image(31, "Brass");
        let cutoff = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let stored = brass.patch().get(cutoff.0, cutoff.1);
        e.write(|s| s.set_cc_live(cutoff.0, cutoff.1, (stored + 64) % 128));
        assert!(e.write_pots(&[(2, [600; 12])], |_| ()).is_err(), "refused before the reply");
        reply_now(&e, &mut w, &brass);
        assert_eq!(e.live_patch().get(cutoff.0, cutoff.1), stored);
        ask_pots(&e, 2, [600; 12]);
        w.send_tick(&e, at_tick(t0, 1));
        assert_eq!((e.pots_on_synth(0), e.pots_on_synth(2)), (Some(left_pots(&brass)), Some([600; 12])));
    }

    /// A pot turned after 10-bit pots were asked for is the later edit: it wins while they wait for
    /// a dump, a slot write's length or a tick, and once they are in a dump not published yet. The
    /// other eleven go as asked, and on a stop go back to those from before the run, with the panel
    /// reported both put back and kept. All of them undone, with nothing left to send, still
    /// answers who waited. Seen failing with the readings not compared (`AskedPot::read`): pot 6
    /// ended at the run's value; with the panel planned whole: the other eleven stayed detuned; and
    /// with the waiter not counted: it was not answered.
    #[test]
    fn a_pot_turned_while_pots_wait_for_a_dump_wins() {
        for law in table_laws() {
            for (stop, how) in [(false, "waiting"), (true, "waiting"), (false, "slot write"), (true, "slot write"), (true, "taken"), (true, "out")] {
                let case = format!("stop {stop}, {how}");
                let (e, mut w, t0, run) = run_rig(law);
                let lock = (how == "slot write").then(|| e.try_lock_slot_write().expect("no write runs"));
                let before = detune(&e, run, runs_left());
                match how {
                    "slot write" => (1..=50).for_each(|k| w.send_tick(&e, at_tick(t0, k))),
                    "taken" => w.flush(&e, at_tick(t0, 1), true),
                    "out" => (1..=50).for_each(|k| w.send_tick(&e, at_tick(t0, k))),
                    _ => {}
                }
                e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::TEMPERAMENT[5], 90));
                if stop {
                    e.stop_and_panic();
                }
                drop(lock);
                for k in 51..=100 {
                    w.send_tick(&e, at_tick(t0, k));
                }
                let mut want = if stop { before } else { runs_left() };
                want[5] = sysex::cc_to_10bit(90);
                assert_eq!(e.pots_on_synth(0), Some(want), "{case}");
                assert_eq!(e.live_patch().get(CcTarget::Panel(0), panel::TEMPERAMENT[5]), 90, "{case}: the live patch");
                if stop {
                    let done = e.finish_restore(run).unwrap().0;
                    assert_eq!((done.pots_put_back, done.pots_kept), (vec![1], vec![1]), "{case}");
                }
            }

            let (e, mut w, t0, _) = run_rig(law);
            let was = e.live_patch();
            // Every one at another reading than the synth's.
            let waits = ask_pots(&e, 0, [30; 12]);
            e.write(|s| s.set_ccs_live(&panel::TEMPERAMENT.map(|cc| (CcTarget::Panel(0), cc, was.get(CcTarget::Panel(0), cc)))));
            let before = e.pots_on_synth(0);
            w.send_tick(&e, at_tick(t0, 1));
            assert_eq!(e.pots_on_synth(0), before);
            assert!(waits.try_recv().is_ok(), "answered");
        }
    }

    /// A second run detunes before the first one's put-back pots have left, in the same tick or
    /// during a slot write. Its own stop goes back to the pots from before the first. The second
    /// reads its `before` from the published copy, which still shows the first's. Seen failing with
    /// `LastAsk::before` not read: LEFT ended at the first run's detune.
    #[test]
    fn a_run_started_as_another_stops_goes_back_to_before_both() {
        for law in table_laws() {
            for writing in [false, true] {
                let (e, mut w, t0, first) = run_rig(law);
                let before = detune(&e, first, runs_left());
                w.send_tick(&e, at_tick(t0, 1));
                let lock = writing.then(|| e.try_lock_slot_write().expect("no write runs"));
                e.finish_restore(first).unwrap();
                if writing {
                    (2..=30).for_each(|k| w.send_tick(&e, at_tick(t0, k)));
                }
                let second = e.arm_restore();
                assert_eq!(detune(&e, second, [600; 12]), runs_left(), "the published copy is behind");
                drop(lock);
                w.send_tick(&e, at_tick(t0, 31));
                assert_eq!(e.pots_on_synth(0), Some([600; 12]));
                e.stop_and_panic();
                w.send_tick(&e, at_tick(t0, 32));
                assert_eq!(e.pots_on_synth(0), Some(before), "slot write {writing}");
            }
        }
    }

    /// Edits made after the last flush, or still queued behind the budget, when a PULL's reply is
    /// read stay in the live patch and reach the synth: a knob, a pot, a whole patch of CCs, FINE in
    /// the same edit as 10-bit pots, and the fields a PANIC puts back. A field no edit touched reads
    /// as the reply has it, one moved on the synth or by a message sent as given among them. Seen
    /// failing with the unsent edits not laid over the reply: the cutoff went back to the reply's;
    /// and with the CC queue not read: the field sent as given went back to the live patch's.
    #[test]
    fn an_edit_not_sent_yet_stands_when_a_pulls_reply_comes() {
        let cutoff = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let pot = (CcTarget::Panel(0), panel::TEMPERAMENT[5]);
        let fine = (CcTarget::Panel(0), panel::SG_FINE);
        let other = (CcTarget::Panel(1), panel::RESO_1);
        let given = (CcTarget::Panel(1), panel::RESO_2);
        let [table, shipped] = table_laws();
        for law in [ps3300_core::pot_law::InUse::CURVE, table, shipped] {
            for what in ["cutoff", "pot", "patch", "pots with FINE", "PANIC"] {
                if what == "pots with FINE" && !law.table() {
                    continue;
                }
                let case = format!("table {}: {what}", law.table());
                let (e, mut w, t0, run) = run_rig(law);
                // Every CC known to be on the synth, as after a connect.
                reply_now(&e, &mut w, &open_image(12, "Pad"));
                let start = e.live_patch();
                if what == "PANIC" {
                    e.write_restorable(run, &[(cutoff.0, cutoff.1, (start.get(cutoff.0, cutoff.1) + 50) % 128)], &[]).unwrap();
                }
                for k in 1..=5 {
                    w.send_tick(&e, at_tick(t0, k));
                }
                command_now(&e, &mut w, Command::Raw(vec![vec![0xB1, given.1, 77]]));
                command_now(&e, &mut w, Command::DumpRequest(None));
                w.send_tick(&e, at_tick(t0, 6));
                let mut reply = w.last_dump.clone().unwrap();
                reply.set_cc(other.0, other.1, 33);

                let mut want = start.clone();
                want.set(other.0, other.1, 33);
                want.set(given.0, given.1, 77);
                let mut set = |ccs: &[(CcTarget, u8, u8)]| {
                    e.write(|s| s.set_ccs_live(ccs));
                    ccs.iter().for_each(|&(t, cc, v)| want.set(t, cc, v));
                };
                let mut pots = None;
                match what {
                    "cutoff" => set(&[(cutoff.0, cutoff.1, 99)]),
                    "pot" => set(&[(pot.0, pot.1, 99)]),
                    "patch" => {
                        let ccs: Vec<(CcTarget, u8, u8)> = [CcTarget::Panel(0), CcTarget::Panel(2)]
                            .iter()
                            .flat_map(|&t| panel::ALL.map(|cc| (t, cc, 127 - start.get(t, cc))))
                            // A pot leaves in a dump, which carries the whole patch at once.
                            .filter(|c| !panel::TEMPERAMENT.contains(&c.1))
                            .collect();
                        assert!(ccs.len() > crate::scheduler::MAX_PER_TICK);
                        set(&ccs);
                        w.send_tick(&e, at_tick(t0, 7));
                        assert!(w.scheduler.pending() > 0, "some still wait");
                    }
                    "pots with FINE" => {
                        let ccs: Vec<(CcTarget, u8, u8)> = (0..12)
                            .map(|k| (CcTarget::Panel(0), panel::TEMPERAMENT[k], sysex::tenbit_to_cc(runs_left()[k])))
                            .chain([(fine.0, fine.1, (start.get(fine.0, fine.1) + 20) % 128)])
                            .collect();
                        e.write_pots(&[(0, runs_left())], |s| s.set_ccs_live(&ccs)).unwrap();
                        ccs.iter().for_each(|&(t, cc, v)| want.set(t, cc, v));
                        pots = Some(runs_left());
                    }
                    _ => e.stop_and_panic(),
                }
                reply_now(&e, &mut w, &reply);
                let read = e.live_patch();
                assert_eq!(read.diff(&want).collect::<Vec<_>>(), [], "{case}: the live patch as the reply is read");
                for k in 8..=60 {
                    w.send_tick(&e, at_tick(t0, k));
                }
                let copy = w.last_dump.clone().unwrap();
                let off: Vec<_> = want.implemented_ccs().filter(|&(ch, cc, v)| !copy.holds(HardwarePatch::route_incoming(ch, cc).unwrap(), cc, v)).collect();
                assert_eq!(off, [], "{case}: the synth");
                assert_eq!(e.live_patch().diff(&want).collect::<Vec<_>>(), [], "{case}: the live patch");
                if let Some(pots) = pots {
                    assert_eq!(left_pots(&copy), pots, "{case}");
                }
            }
        }
    }

    /// Two fields a PULL's reply may not be taken for as they look. A pot waiting for a dump whose
    /// asker left the live patch as it was: a reply with that pot moved on the synth is no edit of
    /// it, and it goes as asked. And a cutoff a whole dump carried, which the CC queue does not know
    /// as sent: moved on the synth since, it reads as the reply has it. Seen failing with a waiting
    /// pot not kept in `unsent_edits`: the synth's reading took its place; and with the copy not
    /// read there: the cutoff went back to the edit's.
    #[test]
    fn a_pulls_reply_is_no_edit_of_a_waiting_pot_and_shows_a_knob_moved_after_a_dump() {
        let (e, mut w, t0, _) = run_rig(synthetic_table());
        let mut reply = w.last_dump.clone().unwrap();
        reply.set_cc(CcTarget::Panel(0), panel::TEMPERAMENT[5], 90);
        command_now(&e, &mut w, Command::DumpRequest(None));
        e.write_pots(&[(0, runs_left())], |_| ()).unwrap();
        reply_now(&e, &mut w, &reply);
        w.send_tick(&e, at_tick(t0, 1));
        assert_eq!(e.pots_on_synth(0), Some(runs_left()));

        let cutoff = (CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let was = e.live_patch().get(cutoff.0, cutoff.1);
        e.write(|s| s.set_cc_live(cutoff.0, cutoff.1, (was + 40) % 128));
        let image = Box::new(w.last_dump.clone().unwrap());
        command_now(&e, &mut w, Command::CurrentDump(image));
        command_now(&e, &mut w, Command::DumpRequest(None));
        let mut reply = w.last_dump.clone().unwrap();
        reply.set_cc(cutoff.0, cutoff.1, (was + 80) % 128);
        reply_now(&e, &mut w, &reply);
        assert_eq!(e.live_patch().get(cutoff.0, cutoff.1), (was + 80) % 128);
    }

    /// Pots wait and there is no edit buffer to build their dump on: the stop takes the run's back
    /// unsent and tells who waited for them, whoever else still waits, and the next edit buffer is
    /// not detuned by them. Another caller's go on waiting, and its waiter hears when they leave.
    /// Seen failing with the waiting pots left in place: LEFT was not as read; and with the waiters
    /// told only once nothing waits: with RIGHT's still waiting, the run's was not told.
    #[test]
    fn a_stop_with_no_edit_buffer_drops_the_runs_waiting_pots() {
        for theirs in [None, Some([600; 12])] {
            let (e, mut w, t0, run) = run_rig(synthetic_table());
            // Linked, so a waiter whose pots leave hears when.
            let synth = FakeSynth::new();
            synth.set_answer_reads(false);
            w.config.fake_synth = Some(synth);
            let waits = ask_pots_for(&e, run, runs_left());
            let their_wait = theirs.map(|pots| ask_pots(&e, 2, pots));
            e.edit_buffer_dump.lock().unwrap().take();
            w.last_dump = None;
            e.stop_and_panic();
            let told = waits.try_recv();
            let read = open_image(31, "Brass");
            reply_now(&e, &mut w, &read);
            for k in 1..=40 {
                w.send_tick(&e, at_tick(t0, k));
            }
            assert_eq!(e.pots_on_synth(0), Some(left_pots(&read)), "LEFT is as read");
            assert_eq!(e.pots_on_synth(2), Some(theirs.unwrap_or(pots_of(&read, 2))));
            assert!(matches!(&told, Ok(Err(why)) if why.contains("LEFT") && why.contains("stopped first")), "the run's waiter: {told:?}");
            if let Some(wait) = their_wait {
                assert!(matches!(wait.try_recv(), Ok(Ok(_))), "RIGHT's left");
            }
        }
    }

    /// Under a table a playback's pot move that shifts FINE (`PotDump::fine`, a table plan keeping
    /// a chord's pots inside the table) carries FINE in the same dump at its 10-bit value, sends
    /// no FINE CC, and leaves the live patch reading FINE's 7-bit value; a later dump keeps the 10
    /// bits. Seen failing with `fine_into_dump` switched off: the dump held 532, FINE's 7-bit
    /// reading at full scale, not 531.
    #[test]
    fn under_a_table_a_pot_moves_fine_goes_in_its_dump_at_ten_bits() {
        for law in table_laws() {
            let base = crate::fake_synth::filled_image(12, "Pad");
            let (e, mut w, t0) = table_rig(&base, law);
            e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
            let pots: [u16; 12] = std::array::from_fn(|k| 500 + 3 * k as u16);
            let fine = 531;
            let mut s = pot_move_on(1, pots);
            s.controls[0].pot_dump = Some(PotDump { panel: 1, pots, fine: Some(fine) });
            w.sequence = Some(SequencePlayer::new(s, at_tick(t0, 1)));
            w.sequence_tick(&e, at_tick(t0, 1));
            w.send_tick(&e, at_tick(t0, 1));
            let dumps: Vec<ProgramImage> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|d| d.1).collect();
            assert_eq!(dumps.len(), 1);
            assert_eq!(dumps[0].ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(fine), "FINE rides in the dump");
            assert_eq!(pots_of(&dumps[0], 1), pots);
            let fine_ccs = w.sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == panel::SG_FINE).count();
            assert_eq!(fine_ccs, 0, "no FINE CC: {:?}", w.sent);
            assert_eq!(e.read(|s| s.live_patch.get(CcTarget::Panel(1), panel::SG_FINE)), sysex::tenbit_to_cc(fine));
            // A later pot move on another panel keeps FINE's 10 bits.
            w.sent.clear();
            w.sequence = Some(SequencePlayer::new(pot_move_on(0, pots), at_tick(t0, 2)));
            w.sequence_tick(&e, at_tick(t0, 2));
            w.send_tick(&e, at_tick(t0, 2));
            let next = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the second move's dump").1;
            assert_eq!(next.ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(fine));
            e.shutdown();
        }
    }

    /// A sequence holding one pot move on `panel` at 0 ms.
    fn pot_move_on(panel: u8, pots: [u16; 12]) -> NoteSequence {
        let mut s = pot_move(pots);
        let c = &mut s.controls[0];
        c.patch = PartialSemanticPatch::default();
        c.patch.panel_mut(usize::from(panel)).temperament_cents = Some(pots.map(|x| ps3300_core::codec::ten_bit_to_bipolar(x, 100.0)));
        c.pot_dump = Some(PotDump { panel, pots, fine: None });
        s
    }

    fn pots_of(image: &ProgramImage, panel: u8) -> [u16; 12] {
        panel::TEMPERAMENT.map(|cc| image.ten_bit(CcTarget::Panel(panel), cc).unwrap())
    }

    /// Play one pot move on the worker at tick `k` and return the dumps it sent.
    fn play_move(e: &Engine, w: &mut Worker, t0: Instant, k: u64, panel: u8, pots: [u16; 12]) -> Vec<ProgramImage> {
        w.sequence = Some(SequencePlayer::new(pot_move_on(panel, pots), at_tick(t0, k)));
        w.sent.clear();
        w.sequence_tick(e, at_tick(t0, k));
        w.send_tick(e, at_tick(t0, k));
        w.sent.iter().filter_map(|m| sysex::dump_image(m)).filter(|d| d.0.is_none()).map(|d| d.1).collect()
    }

    /// A tuned playback retunes LEFT at 10 bits; a slot write then stores a program (the 4Dh
    /// `write_program` sends, as the worker receives it), and a device inquiry goes out.
    /// Neither replaces the edit buffer the pots were sent into, so CENTER's next move keeps
    /// LEFT's pots at their 10-bit values, off the 7-bit grid. An edit-buffer dump sent as given
    /// does replace it: the move after that is built on the image sent. Seen failing with every
    /// SysEx dropping the last dump (LEFT's pots fell back to the 7-bit grid, 518 to 520 and 573
    /// to 577 of 1023), and with the 41h dropping it (the move was built on the connect-time "Pad").
    #[test]
    fn a_slot_write_and_a_device_inquiry_keep_the_pots_other_panels_hold() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, tx, mut w, t0) = fine_rig(&base);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        let left: [u16; 12] = std::array::from_fn(|k| 518 + 5 * k as u16);
        let off_grid = left.iter().filter(|&&x| sysex::cc_to_10bit(sysex::tenbit_to_cc(x)) != x).count();
        assert!(off_grid >= 10, "the move sits between 7-bit steps: {left:?}");
        let first = play_move(&e, &mut w, t0, 1, 0, left);
        assert_eq!(first.len(), 1);
        assert_eq!(pots_of(&first[0], 0), left);

        // The write as `write_program` sends it: the slot's backup image with the live patch
        // applied, as one 4Dh through `send_timed`.
        let slot = ProgramSlot::new(1, 2);
        let lock = e.try_lock_slot_write().expect("no write runs");
        let backup = crate::fake_synth::filled_image(3, "Old");
        let msg = sysex::program_dump(0, slot, &backup.with_patch(&e.live_patch()));
        let (sent_tx, sent_rx) = mpsc::channel();
        tx.send(Command::Timed { msgs: vec![msg], sent: sent_tx }).unwrap();
        w.sent.clear();
        w.commands(&e, at_tick(t0, 2));
        assert!(w.sent.iter().any(|m| sysex::dump_image(m).is_some_and(|d| d.0 == Some(slot))), "the program dump went out");
        drop((lock, sent_rx));
        tx.send(Command::Raw(vec![sysex::DEVICE_INQUIRY.to_vec()])).unwrap();
        w.commands(&e, at_tick(t0, 3));

        let center: [u16; 12] = std::array::from_fn(|k| 610 - 3 * k as u16);
        let next = play_move(&e, &mut w, t0, 4, 1, center);
        assert_eq!(next.len(), 1);
        assert_eq!(pots_of(&next[0], 1), center);
        assert_eq!(pots_of(&next[0], 0), left, "LEFT keeps its 10-bit pots through the write and the inquiry");

        // `send_edit_buffer_dump`: a 41h as given, through `send_timed`.
        let given = crate::fake_synth::filled_image(5, "Given");
        let (sent_tx, _sent_rx) = mpsc::channel();
        tx.send(Command::Timed { msgs: vec![sysex::current_dump_image(0, &given)], sent: sent_tx }).unwrap();
        w.commands(&e, at_tick(t0, 5));
        let after = play_move(&e, &mut w, t0, 6, 2, center);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].name(), given.name(), "built on the edit buffer sent as given");
        e.shutdown();
    }

    /// LEFT's 10-bit pots as a tuned playback leaves them, 518 to 573 of 1023: at least 10 of the
    /// 12 sit between 7-bit steps.
    fn off_grid_left() -> [u16; 12] {
        let left: [u16; 12] = std::array::from_fn(|k| 518 + 5 * k as u16);
        let off_grid = left.iter().filter(|&&x| sysex::cc_to_10bit(sysex::tenbit_to_cc(x)) != x).count();
        assert!(off_grid >= 10, "the move sits between 7-bit steps: {left:?}");
        left
    }

    /// A tuned playback leaves LEFT's pots between 7-bit steps. Then the pots go out again as CCs
    /// at their readings, sent as given the way `on_grid_ccs` sends them (calibrate_tuning,
    /// replay_session, set_microtuning), and the synth holds each at the CC's full-scale value.
    /// The beat servo's trim that starts next is built on the last dump: its first dump holds the
    /// pots at the CCs' values, not at the playback's low bits. Seen failing with `follow_cc` off:
    /// the trim's dump put back 518, 523, 528 ... for the grid's 520, 520, 528 ...
    #[test]
    fn a_trim_after_the_pots_went_out_by_cc_keeps_them_where_the_ccs_put_them() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, tx, mut w, t0) = fine_rig(&base);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        let left = off_grid_left();
        let first = play_move(&e, &mut w, t0, 1, 0, left);
        assert_eq!(pots_of(&first[0], 0), left);

        let readings = left.map(sysex::tenbit_to_cc);
        let on_grid = readings.map(sysex::cc_to_10bit);
        let ccs: Vec<Vec<u8>> = panel::TEMPERAMENT.iter().zip(readings).map(|(&cc, v)| vec![0xB0, cc, v]).collect();
        let (sent_tx, _sent_rx) = mpsc::channel();
        tx.send(Command::Timed { msgs: ccs, sent: sent_tx }).unwrap();
        w.commands(&e, at_tick(t0, 2));

        let mut trim = FineStream::new(base.clone(), vec![fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine }], 10.0);
        let mut sound = e.read(|s| s.semantic());
        sound.panels[1].fine_cents = 3.3;
        trim.offer(&sound);
        tx.send(Command::Trim(TrimCommand::Start(Box::new(trim)))).unwrap();
        w.commands(&e, at_tick(t0, 3));
        w.sent.clear();
        w.send_tick(&e, at_tick(t0, 3));
        let dump = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the trim's first dump").1;
        assert_eq!(pots_of(&dump, 0), on_grid, "the trim keeps the pots where the CCs put them, not at {left:?}");
        e.shutdown();
    }

    /// The same through the flush, while the trim runs: after a tuned playback the window turns
    /// LEFT's C pot one step up and back, so two scheduler CCs go out and the second sends the
    /// pot's own reading. The trim's next dump holds C at that CC's full-scale value, and the
    /// other 11 pots, which no CC touched, at their 10-bit values. A pot move after that, built on
    /// the last dump, does the same. Seen failing with `follow_cc` off (C went back to 518 from
    /// the grid's 520 in the trim's dump), and with it updating the last dump but not the running
    /// stream's base (the same 518 in the trim's dump).
    #[test]
    fn a_scheduler_cc_sets_its_field_in_the_dumps_that_follow() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, tx, mut w, t0) = fine_rig(&base);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        let left = off_grid_left();
        play_move(&e, &mut w, t0, 1, 0, left);

        let mut trim = FineStream::new(base.clone(), vec![fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine }], 10.0);
        let mut sound = e.read(|s| s.semantic());
        sound.panels[1].fine_cents = 3.3;
        trim.offer(&sound);
        tx.send(Command::Trim(TrimCommand::Start(Box::new(trim)))).unwrap();
        w.commands(&e, at_tick(t0, 2));
        w.send_tick(&e, at_tick(t0, 2));

        let c = panel::TEMPERAMENT[0];
        let v = sysex::tenbit_to_cc(left[0]);
        w.sent.clear();
        e.write(|s| s.set_cc_live(CcTarget::Panel(0), c, v + 1));
        w.send_tick(&e, at_tick(t0, 3));
        e.write(|s| s.set_cc_live(CcTarget::Panel(0), c, v));
        w.send_tick(&e, at_tick(t0, 4));
        assert!(w.sent.contains(&vec![0xB0, c, v + 1]) && w.sent.contains(&vec![0xB0, c, v]), "C went up a step and back by CC: {:?}", w.sent);

        let mut want = left;
        want[0] = sysex::cc_to_10bit(v);
        assert_ne!(want[0], left[0], "the CC's value is not the playback's");
        sound.panels[1].fine_cents = 3.7;
        w.fine.as_mut().unwrap().offer(&sound);
        w.sent.clear();
        for k in 5..=14 {
            w.send_tick(&e, at_tick(t0, k));
        }
        let next = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the trim's next dump").1;
        assert_eq!(pots_of(&next, 0), want, "the trim's dump holds C at the CC's value and the rest at 10 bits");

        let center: [u16; 12] = std::array::from_fn(|k| 610 - 3 * k as u16);
        let moved = play_move(&e, &mut w, t0, 15, 1, center);
        assert_eq!(moved.len(), 1);
        assert_eq!(pots_of(&moved[0], 0), want, "a pot move's dump does too");
        e.shutdown();
    }

    /// A CC is read as the synth reads it before its field is set in the last dump. Channel 1
    /// carries LEFT and, with the Global channel at 1, the mixer: the CC number tells them apart.
    /// With the Global channel elsewhere the mixer CC goes there. In single-channel mode a panel
    /// CC travels as an NRPN run on the Global channel with the units numbered RIGHT first, and
    /// only its data entry sets a field. Seen failing with `follow_cc` off (no field moved: the
    /// mixer's CH1 volume read 122 for 725).
    #[test]
    fn a_sent_cc_sets_the_field_the_synth_reads_it_for() {
        for layout in [
            WireLayout { global_channel: 0, multi_channel: true },
            WireLayout { global_channel: 3, multi_channel: true },
            WireLayout { global_channel: 3, multi_channel: false },
        ] {
            let e = offline();
            let (_tx, mut w) = worker(&e, layout);
            let image = crate::fake_synth::filled_image(7, "Pad");
            w.last_dump = Some(image.clone());
            let sent = [(CcTarget::Mixer, mixer::CH1_VOLUME, 90), (CcTarget::Panel(0), panel::TEMPERAMENT[0], 70), (CcTarget::Panel(2), panel::DLPF_CUTOFF, 30)];
            for &(target, cc, v) in &sent {
                for m in layout.encode([0xB0 | target.channel(), cc, v]) {
                    w.send_raw(&m);
                }
            }
            let got = w.last_dump.clone().unwrap();
            let mut fields = Vec::new();
            for &(target, cc, v) in &sent {
                assert_eq!(got.ten_bit(target, cc), Some(sysex::cc_to_10bit(v)), "{layout:?}: {target:?} CC {cc}");
                let (at, _) = sysex::ten_bit_field(target, cc).unwrap();
                fields.extend([at, at + 1]);
            }
            let moved = got.diff(&image);
            assert!(!moved.is_empty() && moved.iter().all(|o| fields.contains(o)), "{layout:?}: only the three fields move: {moved:?}");
            e.shutdown();
        }
    }

    /// Retunes that fall due in one tick go out as one dump: the images are cumulative, so the
    /// last carries every move. Two moves (LEFT and CENTER) in one tick send one dump with both
    /// panels' pots; two more in a tick where the beat servo's trim also has a dump due send one
    /// dump with all three panels' pots and the trim's FINE. Seen failing with a dump per move (2
    /// dumps for the first tick) and with the stream's due dump sent beside the moves' (2 for the
    /// second). A retune due at a wake between ticks after the span's dump has left waits for the
    /// next tick's dump, with the notes behind it
    /// (`retunes_a_few_ms_apart_leave_in_one_dump_and_their_notes_wait_for_it`).
    #[test]
    fn retunes_due_in_one_tick_go_out_as_one_dump() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let (e, _tx, mut w, t0) = fine_rig(&base);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: t0, received_ms: 0 });
        let two = |a: (u8, [u16; 12]), b: (u8, [u16; 12])| {
            let mut s = pot_move_on(a.0, a.1);
            s.controls.extend(pot_move_on(b.0, b.1).controls);
            s
        };
        let dumps_at = |w: &mut Worker, k: u64, seq: NoteSequence| -> Vec<ProgramImage> {
            w.sequence = Some(SequencePlayer::new(seq, at_tick(t0, k)));
            w.sent.clear();
            w.sequence_tick(&e, at_tick(t0, k));
            w.send_tick(&e, at_tick(t0, k));
            w.sent.iter().filter_map(|m| sysex::dump_image(m)).filter(|d| d.0.is_none()).map(|d| d.1).collect()
        };
        let left: [u16; 12] = std::array::from_fn(|k| 518 + 5 * k as u16);
        let center: [u16; 12] = std::array::from_fn(|k| 610 - 3 * k as u16);
        let sent = dumps_at(&mut w, 1, two((0, left), (1, center)));
        assert_eq!(sent.len(), 1, "one dump for the tick's two moves");
        assert_eq!((pots_of(&sent[0], 0), pots_of(&sent[0], 1)), (left, center));

        let mut trim = FineStream::new(base.clone(), vec![fine_stream::FineField { panel: 2, knob: fine_stream::FineKnob::Fine }], 10.0);
        let mut sound = e.read(|s| s.semantic());
        sound.panels[2].fine_cents = 3.3;
        trim.offer(&sound);
        w.fine = Some(trim);
        w.build_fine_on_last_dump();
        let right: [u16; 12] = std::array::from_fn(|k| 401 + 7 * k as u16);
        let left2: [u16; 12] = std::array::from_fn(|k| 700 + 3 * k as u16);
        let sent = dumps_at(&mut w, 2, two((2, right), (0, left2)));
        assert_eq!(sent.len(), 1, "one dump for two moves and the trim's due dump");
        assert_eq!((pots_of(&sent[0], 0), pots_of(&sent[0], 1), pots_of(&sent[0], 2)), (left2, center, right));
        assert_eq!(sent[0].ten_bit(CcTarget::Panel(2), panel::SG_FINE), Some(ps3300_core::codec::bipolar_to_ten_bit(3.3, 100.0)));
        e.shutdown();
    }

    /// At most one 41h dump in a 10 ms span, driven through the worker's own wakes on its clock. A
    /// playback retunes LEFT at the grid tick (0 ms, the span's dump), CENTER at 3 ms and RIGHT at
    /// 6 ms, each with a note on its panel, then LEFT again at 23 ms with a note. The two retunes 3
    /// ms apart leave as one dump at the 10 ms tick, holding both, and their notes leave after it,
    /// not at 3 and 6 ms over the old pots; no pot goes by CC meanwhile. The retune at 23 ms, in a
    /// span with no dump yet, leaves at once with its note. Seen failing with `hold_dump` false in
    /// `Worker::flush` (dumps at 0, 3, 6 and 23 ms), with the notes not waiting in
    /// `Worker::send_step` (the note on CENTER left at 3 ms, ahead of the dump that tunes it) and
    /// with the waiting pots not held (23 pot CCs went at 7 bits ahead of the dump).
    #[test]
    fn retunes_a_few_ms_apart_leave_in_one_dump_and_their_notes_wait_for_it() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let e = offline();
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch = base.patch();
        });
        let (_tx, mut w, clock) = clocked_worker(&e);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: clock.now(), received_ms: 0 });
        let life = WorkerLife::new();
        // Send the patch the worker starts with, so what follows holds only this test's sends.
        loop {
            let before = w.sent.len();
            assert!(w.wake(&life).is_none());
            w.wait();
            if w.sent.len() == before {
                break;
            }
        }
        let t = clock.now();
        assert_eq!(w.ticks_seen.last().map(|&k| k + TICK), Some(t), "the next wake is a grid tick");
        let left: [u16; 12] = std::array::from_fn(|k| 518 + 5 * k as u16);
        let center: [u16; 12] = std::array::from_fn(|k| 610 - 3 * k as u16);
        let right: [u16; 12] = std::array::from_fn(|k| 401 + 7 * k as u16);
        let left2: [u16; 12] = std::array::from_fn(|k| 700 + 3 * k as u16);
        let moves = [(0u64, 0u8, left), (3, 1, center), (6, 2, right), (23, 0, left2)];
        let controls = moves
            .iter()
            .map(|&(at_ms, p, pots)| {
                let mut c = pot_move_on(p, pots).controls.remove(0);
                c.at_ms = at_ms;
                c
            })
            .collect();
        let notes = vec![timed(0, 300, 57, Some(0)), timed(3, 300, 60, Some(1)), timed(6, 300, 62, Some(2)), timed(23, 300, 64, Some(0))];
        w.sequence = Some(SequencePlayer::new(NoteSequence { name: "retunes".into(), notes, controls }, t));
        let from = w.sent.len();
        while clock.now() < t + Duration::from_millis(40) {
            assert!(w.wake(&life).is_none());
            w.wait();
        }
        let sent: Vec<(usize, u64, &Vec<u8>)> = w.sent[from..].iter().zip(&w.sent_at[from..]).enumerate().map(|(i, (m, &at))| (i, (at - t).as_millis() as u64, m)).collect();
        let dumps: Vec<(usize, u64, ProgramImage)> = sent.iter().filter(|(_, _, m)| is_dump(m)).map(|&(i, ms, m)| (i, ms, sysex::dump_image(m).unwrap().1)).collect();
        assert_eq!(dumps.iter().map(|d| d.1).collect::<Vec<_>>(), [0, 10, 23], "one dump a span, at these ms");
        assert_eq!((pots_of(&dumps[1].2, 0), pots_of(&dumps[1].2, 1), pots_of(&dumps[1].2, 2)), (left, center, right), "the 10 ms dump carries both retunes");
        assert_eq!(pots_of(&dumps[2].2, 0), left2);
        let on = |key: u8| sent.iter().find(|(_, _, m)| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[1] == key && m[2] > 0).map(|&(i, ms, _)| (i, ms)).unwrap();
        for (key, dump) in [(57, 0), (60, 1), (62, 1), (64, 2)] {
            let (i, ms) = on(key);
            assert!(i > dumps[dump].0, "key {key} left at {ms} ms, ahead of the dump at {} ms that tunes it", dumps[dump].1);
            assert_eq!(ms, dumps[dump].1, "key {key} left with that dump");
        }
        let pot_ccs = sent.iter().filter(|(_, _, m)| m.len() == 3 && m[0] & 0xF0 == 0xB0 && panel::TEMPERAMENT.contains(&m[1])).count();
        assert_eq!(pot_ccs, 0, "no pot went by CC");
        e.shutdown();
    }

    /// A stop between dumps ends the stream at once; the CC path sends the live value where the
    /// patch has moved past the last dump.
    #[test]
    fn a_stop_between_dumps_hands_the_field_back_to_the_cc_path() {
        let base = crate::fake_synth::filled_image(10, "Pad");
        let (e, tx, mut w, t0) = fine_rig(&base);
        start_fine(&e, &mut w, &base, &left_sweep(1000, 0.20, 0.60, None), 10.0, t0);
        for k in 0..=15 {
            w.trajectory(&e, at_tick(t0, k));
            w.send_tick(&e, at_tick(t0, k));
        }
        assert_eq!(w.sent.iter().filter(|m| is_dump(m)).count(), 2);
        let live = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        w.sent.clear();
        e.stop_trajectory();
        tx.send(Command::StopTrajectory(e.playback_epoch())).unwrap();
        w.commands(&e, at_tick(t0, 16));
        assert!(w.fine.is_none());
        w.send_tick(&e, at_tick(t0, 16));
        assert!(!w.sent.iter().any(|m| is_dump(m)), "no last dump after a stop");
        assert!(w.sent.contains(&vec![0xB0, panel::DLPF_CUTOFF, live]), "the live cutoff {live} goes by CC: {:?}", w.sent);
        e.shutdown();
    }

    /// End to end through the fake synth: the dumps that reach it hold only the swept field, no
    /// more of them than planned, and its edit buffer ends at the trajectory's last value.
    #[test]
    fn a_fine_trajectory_reaches_the_synth_as_dumps_of_its_field() {
        let fake = FakeSynth::new();
        let original = crate::fake_synth::filled_image(11, "Pad");
        fake.set_edit_buffer(original.clone());
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.write(|s| s.limiter.speaker_saver = false);
        e.request_current_dump();
        assert!(wait_until(|| e.last_edit_buffer_dump().is_some(), 1000), "the synth's edit buffer arrives");
        std::thread::sleep(Duration::from_millis(50));
        let from = fake.received().len();
        let info = e.play_trajectory_at(&left_sweep(500, 0.30, 0.40, None), Resolution::Fine { rate_hz: 20.0 }).unwrap();
        assert_eq!(info.resolution, "fine");
        let plan = info.fine.expect("a plan");
        assert_eq!((plan.fields.clone(), plan.rate_hz, plan.dumps), (vec!["panel_1.cutoff".to_string()], 20.0, 11));
        assert!(wait_until(|| e.status().trajectory.is_none(), 2000));
        std::thread::sleep(Duration::from_millis(150));
        let sent: Vec<Vec<u8>> = fake.received()[from..].to_vec();
        let dumps: Vec<ProgramImage> = sent.iter().filter_map(|m| sysex::dump_image(m)).filter(|(s, _)| s.is_none()).map(|(_, i)| i).collect();
        assert!(dumps.len() > 1 && dumps.len() as u64 <= plan.dumps, "{} dumps for a plan of {}", dumps.len(), plan.dumps);
        for d in &dumps {
            let moved = d.diff(&original);
            assert!(moved.iter().all(|&o| o == 448 + 48 || o == 448 + 49), "only LEFT cutoff moves: {moved:?}");
        }
        assert!(!sent.iter().any(|m| is_cc(m, panel::DLPF_CUTOFF)), "no cutoff CC reached the synth");
        // The last keyframe, cutoff 0.40, is held at its own 10-bit value, 409, not at 411, the
        // value of its 7-bit step (CC 51), and the live patch reads it on that step. Seen failing
        // with keyframes snapped to the 7-bit grid: the synth ended at 411.
        let end = fake.edit_buffer().unwrap().ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF).unwrap();
        assert_eq!(end, (0.40f32 * 1023.0).round() as u16, "the synth ends at the trajectory's last value");
        assert_eq!((end, sysex::cc_to_10bit(e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF))), (409, 411));
        e.shutdown();
    }

    #[test]
    fn a_fine_request_with_no_image_or_no_moving_field_plays_by_cc() {
        let e = offline();
        let info = e.play_trajectory_at(&left_sweep(200, 0.3, 0.4, None), Resolution::Fine { rate_hz: 10.0 }).unwrap();
        assert_eq!(info.resolution, "cc");
        assert!(info.fine.is_none());
        assert!(info.fine_fallback.as_deref().is_some_and(|w| w.contains("no edit buffer")), "{:?}", info.fine_fallback);
        assert!(wait_until(|| e.status().trajectory.is_none(), 2000));
        let info = e.play_trajectory(&left_sweep(200, 0.3, 0.4, None)).unwrap();
        assert_eq!((info.resolution, info.fine_fallback), ("cc", None), "cc asked, cc played, nothing to explain");
        e.shutdown();
    }

    /// A drone renews its hold without a second note-on, so the envelope never restarts; a
    /// release ends one note at once and the other at its own time.
    #[test]
    fn a_sustain_moves_the_release_without_striking_the_note_again() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let t0 = Instant::now();
        let drone = vec![(60, Some(0)), (67, Some(1))];
        tx.send(Command::Sustain { notes: drone.clone(), velocity: 100, hold: Duration::from_secs(5) }).unwrap();
        w.commands(&e, t0);
        tx.send(Command::Sustain { notes: drone.clone(), velocity: 100, hold: Duration::from_secs(5) }).unwrap();
        w.commands(&e, t0 + Duration::from_secs(4));
        assert_eq!(notes_of(&w.sent, 0x90), vec![(0, 60), (1, 67)], "each struck once");
        w.auditions(t0 + Duration::from_secs(6));
        assert!(notes_of(&w.sent, 0x80).is_empty(), "the release moved to 9 s");
        tx.send(Command::Release(vec![(60, Some(0))])).unwrap();
        w.commands(&e, t0 + Duration::from_secs(7));
        assert_eq!(notes_of(&w.sent, 0x80), vec![(0, 60)]);
        w.auditions(t0 + Duration::from_secs(10));
        assert_eq!(notes_of(&w.sent, 0x80), vec![(0, 60), (1, 67)]);
        e.shutdown();
    }

    /// A new connection (a replug, a power cycle) may hold anything: the trim stream's last dump
    /// went to the old one, or to no port at all. Once the mode probe is over the stream sends its
    /// value again although it has not changed, since its field is held from the CC path and
    /// nothing else would reach the synth.
    #[test]
    fn a_reconnect_sends_the_fine_streams_value_again() {
        let base = crate::fake_synth::filled_image(12, "Drone");
        let (e, tx, mut w, t0) = fine_rig(&base);
        let field = fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine };
        tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::SG_FINE, bipolar_to_cc(7.3, 100.0)));
        tx.send(Command::Trim(TrimCommand::Set { panel: 1, cents: 7.3 })).unwrap();
        for k in 0..20 {
            let now = at_tick(t0, k);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        let fines = |w: &Worker| -> Vec<u16> {
            w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|(_, i)| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE).unwrap()).collect()
        };
        let want = ps3300_core::codec::bipolar_to_ten_bit(7.3, 100.0);
        assert_eq!(fines(&w), vec![want], "one dump while the value stands");
        let reconnect = |w: &mut Worker, k: u64| -> u64 {
            w.on_connected(&e, at_tick(t0, k));
            let (mut k, end) = (k + 1, k + 400);
            while w.probe.is_some() && k < end {
                let now = at_tick(t0, k);
                if let Some(step) = w.probe.as_mut().and_then(|p| p.on_tick(now)) {
                    w.probe_step(&e, step);
                }
                w.send_tick(&e, now);
                k += 1;
            }
            assert!(w.probe.is_none(), "the probe gave up on a port that does not answer");
            for j in k..k + 20 {
                let now = at_tick(t0, j);
                w.commands(&e, now);
                w.send_tick(&e, now);
            }
            k + 20
        };
        let k = reconnect(&mut w, 20);
        assert_eq!(fines(&w), vec![want, want], "the value went out again on the new connection");
        assert!(w.scheduler.is_held(1, panel::SG_FINE), "the stream still owns FINE");

        // A stream that has had no value yet holds FINE all the same; its dump carries the live one.
        // It is built on the last dump sent, whose FINE has the live patch's 7-bit reading, so it
        // carries that dump's 10-bit FINE and does not move it.
        tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
        for j in k..k + 20 {
            let now = at_tick(t0, j);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        assert_eq!(fines(&w).len(), 2, "no value, no dump");
        reconnect(&mut w, k + 20);
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::SG_FINE), sysex::tenbit_to_cc(want));
        assert_eq!(fines(&w), vec![want, want, want], "the live FINE went out in a dump, at the last dump's 10 bits");
        e.shutdown();
    }

    /// The synth's edit buffer, read at connect, holds LEFT's FINE 3 of 1023 under the full-scale
    /// value of its 7-bit reading, as a fine playback or the front panel leaves it. A CC resend at
    /// that same reading (calibrate_tuning's on-grid step) puts the synth on the full-scale value.
    /// The next 41h dump, a trim on CENTER, must carry LEFT's FINE where the CC put it, not the
    /// low bits read at connect. Seen failing with dumps built on the raw edit buffer: LEFT went
    /// out at 541, 0.59 cents under the 544 the CC set.
    #[test]
    fn a_dump_after_a_cc_resend_keeps_the_ccs_value_not_the_edit_buffers_low_bits() {
        let fake = FakeSynth::new();
        let mut held = crate::fake_synth::filled_image(12, "Low bits");
        let reading = 68u8;
        let full = sysex::cc_to_10bit(reading);
        held.set_ten_bit(CcTarget::Panel(0), panel::SG_FINE, full - 3);
        assert_eq!(sysex::tenbit_to_cc(full - 3), reading, "the same 7-bit reading");
        fake.set_edit_buffer(held);
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.last_edit_buffer_dump().is_some(), 1000));
        assert!(wait_until(|| e.live_patch().get(CcTarget::Panel(0), panel::SG_FINE) == reading, 1000));
        let sent = e.send_channel_messages(&[[0xB0, panel::SG_FINE, reading]]).unwrap();
        sent.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        e.start_fine_trim(1, 10.0).unwrap();
        e.trim_fine(1, 3.3).unwrap();
        assert!(wait_until(|| fake.received().iter().any(|m| is_dump(m)), 1000), "the trim's dump went out");
        let dump = fake.received().into_iter().rev().find(|m| is_dump(m)).unwrap();
        let (_, image) = sysex::dump_image(&dump).unwrap();
        assert_eq!(image.ten_bit(CcTarget::Panel(0), panel::SG_FINE), Some(full), "LEFT's FINE where the CC put it");
        e.shutdown();
    }

    /// `trim_fine` puts the live patch on the CC step its 10-bit value reads as, so a later dump,
    /// built with the live patch applied, keeps the trim's value. 3.9 cents goes to 536, halfway
    /// between CC 66 (532) and 67 (540), and reads 67. Seen failing with the patch on the cents'
    /// own CC, 66: the next dump, a trim on LEFT, carried CENTER's FINE at 532.
    #[test]
    fn a_trim_leaves_the_live_patch_on_the_step_its_ten_bit_value_reads_as() {
        let fake = FakeSynth::new();
        fake.set_edit_buffer(crate::fake_synth::filled_image(12, "Trim"));
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.last_edit_buffer_dump().is_some(), 1000));
        let x = ps3300_core::codec::bipolar_to_ten_bit(3.9, 100.0);
        assert_eq!((x, bipolar_to_cc(3.9, 100.0), sysex::tenbit_to_cc(x)), (536, 66, 67));
        let fine_in = |m: &Vec<u8>, p: u8| sysex::dump_image(m).and_then(|(_, i)| i.ten_bit(CcTarget::Panel(p), panel::SG_FINE));
        e.start_fine_trim(1, 10.0).unwrap();
        e.trim_fine(1, 3.9).unwrap();
        assert!(wait_until(|| fake.received().iter().any(|m| fine_in(m, 1) == Some(536)), 1000), "CENTER's trim went out at 536");
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::SG_FINE), 67);
        e.end_fine_trim();
        let left = ps3300_core::codec::bipolar_to_ten_bit(1.0, 100.0);
        e.start_fine_trim(0, 10.0).unwrap();
        e.trim_fine(0, 1.0).unwrap();
        assert!(wait_until(|| fake.received().iter().any(|m| fine_in(m, 0) == Some(left)), 1000), "LEFT's trim went out");
        let dump = fake.received().into_iter().find(|m| fine_in(m, 0) == Some(left)).unwrap();
        assert_eq!(fine_in(&dump, 1), Some(536), "CENTER keeps the trim's 10-bit value");
        e.shutdown();
    }

    /// After a 10-bit trim the live patch reads FINE at its nearest CC step; the synth holds the
    /// dump's value, and `sounding_fine_cents` gives it, before and after the stream ends. A CC
    /// that sets FINE to another step puts the synth back on the grid, and the reading follows.
    /// Seen failing with the status read from the patch: a trim to 7.3 cents (7.241 at 10 bits)
    /// read 7.937, the CC step.
    #[test]
    fn the_sounding_fine_is_the_trims_ten_bit_value_until_a_cc_replaces_it() {
        let base = crate::fake_synth::filled_image(12, "Drone");
        let (e, tx, mut w, t0) = fine_rig(&base);
        let field = fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine };
        tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
        let c = 7.3f32;
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::SG_FINE, bipolar_to_cc(c, 100.0)));
        tx.send(Command::Trim(TrimCommand::Set { panel: 1, cents: c })).unwrap();
        tx.send(Command::Trim(TrimCommand::End)).unwrap();
        for k in 0..30 {
            let now = at_tick(t0, k);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        assert!(w.fine.is_none(), "the stream ended");
        let ten = ps3300_core::codec::ten_bit_to_bipolar(ps3300_core::codec::bipolar_to_ten_bit(c, 100.0), 100.0);
        let patch = e.read(|s| s.semantic().panels[1].fine_cents);
        assert!((patch - ten).abs() > 0.1, "the patch reads the CC step, {patch}, not {ten}");
        assert_eq!(e.sounding_fine_cents()[1], ten, "the synth holds the dump's value");
        // LEFT went out in the same dump at the low bits the base image held under its CC step.
        let left = w.last_dump.as_ref().and_then(|i| i.ten_bit(CcTarget::Panel(0), panel::SG_FINE)).unwrap();
        assert_eq!(e.sounding_fine_cents()[0], ps3300_core::codec::ten_bit_to_bipolar(left, 100.0), "LEFT reads the dump's value too");
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::SG_FINE, bipolar_to_cc(-20.0, 100.0)));
        for k in 30..40 {
            let now = at_tick(t0, k);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        let patch = e.read(|s| s.semantic().panels[1].fine_cents);
        assert_eq!(e.sounding_fine_cents()[1], patch, "a CC put FINE back on the grid");
        e.shutdown();
    }

    /// While a trim holds FINE, a CC that moves the live patch's FINE to another step never
    /// reaches the synth, and the reading stays on the value the synth holds: the trim's 10-bit
    /// value, read from the one stored copy (`Worker::last_dump`), not the patch. Seen failing with
    /// the reading that took the patch's step whenever the stored value did not read as it: it gave
    /// -20.3125, the CC step, while the synth held 7.341.
    #[test]
    fn the_sounding_fine_reads_the_synths_value_while_a_trim_holds_back_a_cc() {
        let base = crate::fake_synth::filled_image(12, "Drone");
        let (e, tx, mut w, t0) = fine_rig(&base);
        let field = fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine };
        tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
        let c = 7.3f32;
        tx.send(Command::Trim(TrimCommand::Set { panel: 1, cents: c })).unwrap();
        for k in 0..20 {
            let now = at_tick(t0, k);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        let x = ps3300_core::codec::bipolar_to_ten_bit(c, 100.0);
        assert_eq!(w.last_dump.as_ref().and_then(|i| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE)), Some(x), "the trim went out");
        let from = w.sent.len();
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::SG_FINE, bipolar_to_cc(-20.0, 100.0)));
        for k in 20..30 {
            let now = at_tick(t0, k);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        assert!(!w.sent[from..].iter().any(|m| is_cc(m, panel::SG_FINE)), "no FINE CC went out while the trim held it");
        assert_eq!(w.last_dump.as_ref().and_then(|i| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE)), Some(x), "the synth still holds the trim");
        assert_eq!(e.sounding_fine_cents()[1], ps3300_core::codec::ten_bit_to_bipolar(x, 100.0));
        e.shutdown();
    }

    /// A pot CC in the live patch that has not gone out yet is not on the synth: the pots read
    /// from the one stored copy until the worker sends it, then read exactly that CC's cents.
    /// Seen failing with the reading that took the patch's step whenever the stored value did not
    /// read as it: it gave 57.143, the unsent CC's cents, while the synth held -16.797.
    #[test]
    fn the_sounding_pots_read_the_synth_until_a_cc_reaches_it() {
        let base = crate::fake_synth::filled_image(12, "Drone");
        let (e, _tx, mut w, t0) = fine_rig(&base);
        w.last_dump = Some(base.clone());
        w.send_tick(&e, at_tick(t0, 0));
        let held = w.last_dump.as_ref().and_then(|i| i.ten_bit(CcTarget::Panel(2), panel::TEMPERAMENT[4])).unwrap();
        assert_eq!(e.sounding_pot_cents()[2][4], ps3300_core::codec::ten_bit_to_bipolar(held, 100.0));
        let cc = if sysex::tenbit_to_cc(held) > 64 { 20 } else { 100 };
        e.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::TEMPERAMENT[4], cc));
        assert_eq!(e.sounding_pot_cents()[2][4], ps3300_core::codec::ten_bit_to_bipolar(held, 100.0), "the CC has not gone out");
        for k in 1..10 {
            w.send_tick(&e, at_tick(t0, k));
        }
        assert_eq!(e.sounding_pot_cents()[2][4], ps3300_core::codec::ten_bit_to_bipolar(sysex::cc_to_10bit(cc), 100.0));
        assert!((e.sounding_pot_cents()[2][4] - ps3300_core::codec::cc_to_bipolar(cc, 100.0)).abs() < 1e-5, "a CC's value reads as its cents");
        e.shutdown();
    }

    /// A worker streaming a 3 s LEFT cutoff sweep at 10 dumps a second over `base`, stepped by hand
    /// a tick at a time.
    fn sweeping(base: &ProgramImage) -> (Arc<Engine>, Sender<Command>, Worker, Instant) {
        let (e, tx, mut w, t0) = fine_rig(base);
        w.last_dump = Some(base.clone());
        start_fine(&e, &mut w, base, &left_sweep(3000, 0.1, 0.9, None), 10.0, t0);
        (e, tx, w, t0)
    }

    /// Run the grid ticks `ticks` on `w` as [`Worker::tick`] orders them, and return the edit
    /// buffer dumps each sent, with its tick.
    fn dumps_over(e: &Engine, w: &mut Worker, t0: Instant, ticks: std::ops::Range<u64>) -> Vec<(u64, ProgramImage)> {
        let mut out = Vec::new();
        for k in ticks {
            let (from, now) = (w.sent.len(), at_tick(t0, k));
            w.commands(e, now);
            w.incoming(e);
            w.trajectory(e, now);
            w.armed_tick(e, now);
            w.send_tick(e, now);
            out.extend(w.sent[from..].iter().filter_map(|m| sysex::dump_image(m)).map(|(_, i)| (k, i)));
        }
        out
    }

    /// An armed audition while a fine stream runs: every dump the stream sends between the arming
    /// and the clear keeps the armed panel's attack hold, and none after the clear sets it again.
    /// The arming dump carries the stream's own cutoff at 10 bits, not the live patch's 7-bit
    /// reading of it. Two edit buffers the synth sent before our dump reached it, one with no hold
    /// and one with it, change neither. Seen failing with `dumped` not rebasing the stream: the
    /// stream's first dump after the arming cleared the hold 280 ms ahead of the strike; with the
    /// stream rebased on the edit buffer as read: the first of the two took the hold away; and with
    /// the stream's fields left out of `merged`: the arming dump set the cutoff to 177, not 159.
    #[test]
    fn a_fine_stream_keeps_an_armed_auditions_hold_until_its_clear() {
        let base = open_image(12, "Pad");
        let (e, tx, mut w, t0) = sweeping(&base);
        let cutoff = |i: &ProgramImage| i.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF).unwrap();
        let before = dumps_over(&e, &mut w, t0, 0..28);
        assert!(before.len() >= 2 && before.iter().all(|(_, i)| !i.attack_hold(0)), "the stream runs, nothing held");
        tx.send(armed_command([Some(500), None, None])).unwrap();
        let clear = 28 + (ARM_LEAD_MS + 500 - ARM_ENTRY_LAG_MS) / 10;
        let mut held = dumps_over(&e, &mut w, t0, 28..35);
        assert_eq!(held.len(), 2, "the arming dump and a stream dump before the reply comes");
        assert_eq!(cutoff(&held[0].1), cutoff(&before.last().unwrap().1), "the arming dump leaves the stream's field where its last dump put it");
        // The reply to a PULL that left before the arming dump, then one that left before the clear.
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, &base))).unwrap();
        held.extend(dumps_over(&e, &mut w, t0, 35..clear));
        assert!(held.len() >= 6, "the arming dump and the stream's: {}", held.len());
        for (k, i) in &held {
            assert_eq!([0, 1, 2].map(|p| i.attack_hold(p)), [true, false, false], "the hold stands at tick {k}");
        }
        let after = dumps_over(&e, &mut w, t0, clear..clear + 1);
        assert!(w.armed.is_none(), "struck and cleared");
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, &base.with_attack_hold(0, true)))).unwrap();
        let after: Vec<_> = after.into_iter().chain(dumps_over(&e, &mut w, t0, clear + 1..clear + 60)).collect();
        assert!(after.len() >= 4, "the stream runs on: {}", after.len());
        for (k, i) in &after {
            assert!(!i.attack_hold(0), "LEFT stays open after its clear, at tick {k}");
        }
        e.shutdown();
    }

    /// A PULL that left before an arming dump, or before the clearing one, is answered after it
    /// with the holds from before. The copy keeps the holds the dump set, so the whole patch sent
    /// next neither clears an armed panel early nor sets a cleared one's hold again, and the next
    /// armed audition is not refused. A hold in a reply to a PULL sent after the last dump is read
    /// as it is: a stray, which refuses one. Seen failing with the copy taken as read: the patch
    /// cleared the armed hold; with the holds of the last dump taken whatever the request's place:
    /// the stray went unseen; for the clearing dump alone, with only a set hold put right: the
    /// patch set it again; and, with no copy left, with the last dump's holds not laid over the
    /// reply: RIGHT's was gone.
    #[test]
    fn a_reply_from_before_an_arming_or_clearing_dump_leaves_its_holds() {
        let fake = FakeSynth::new();
        let base = open_image(12, "Pad");
        fake.set_edit_buffer(base.clone());
        fake.set_hold_replies(true);
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        w.config.fake_synth = Some(fake.clone());
        w.last_dump = Some(base.clone());
        e.write(|s| s.live_patch = base.patch());
        let send = |w: &mut Worker, c: Command, now: Instant| {
            tx.send(c).unwrap();
            w.commands(&e, now);
            w.settle();
        };
        let answered = |w: &mut Worker| {
            assert!(fake.release_reply(0), "a reply was held");
            let (released, msg) = fake.take_keyboard().remove(0);
            w.incoming_tx.send((released.unwrap(), msg)).unwrap();
            w.incoming(&e);
        };
        let on_synth = || [0, 1, 2].map(|p| fake.edit_buffer().unwrap().attack_hold(p));
        let copy = |w: &Worker| [0, 1, 2].map(|p| w.last_dump.as_ref().unwrap().attack_hold(p));
        let whole = || Command::CurrentDump(Box::new(base.clone()));
        let (armed, open) = ([true, false, false], [false; 3]);

        let t = Instant::now();
        send(&mut w, Command::DumpRequest(None), t);
        send(&mut w, armed_command([Some(500), None, None]), t);
        assert_eq!(on_synth(), armed);
        answered(&mut w);
        assert_eq!(copy(&w), armed, "the reply is from before the arming dump");
        send(&mut w, whole(), t);
        assert_eq!(on_synth(), armed, "LEFT stays armed until its entry");

        send(&mut w, Command::DumpRequest(None), t);
        let strike = t + Duration::from_millis(ARM_LEAD_MS);
        w.armed_tick(&e, strike);
        w.armed_tick(&e, strike + Duration::from_millis(500));
        assert!(w.armed.is_none() && on_synth() == open, "struck and cleared");
        answered(&mut w);
        assert_eq!(copy(&w), open, "the reply is from before the clearing dump");
        send(&mut w, whole(), t);
        assert_eq!(on_synth(), open, "LEFT is not left silent");
        w.send_tick(&e, t);
        assert_eq!(*e.stray_holds.lock().unwrap(), open);

        fake.set_edit_buffer(base.with_attack_hold(1, true));
        send(&mut w, Command::DumpRequest(None), t);
        answered(&mut w);
        assert_eq!(copy(&w), [false, true, false], "a hold no dump of ours set is read as it is");
        w.send_tick(&e, t);
        assert_eq!(*e.stray_holds.lock().unwrap(), [false, true, false], "and refuses an armed audition");

        send(&mut w, Command::DumpRequest(None), t);
        send(&mut w, Command::Raw(vec![sysex::current_dump_image(15, &base.with_attack_hold(2, true))]), t);
        w.last_dump = None;
        answered(&mut w);
        assert_eq!(copy(&w), [false, false, true], "with the copy gone the reply takes the last dump's holds");
        e.shutdown();
    }

    /// A reconnect takes the copy of the edit buffer away while a panel is armed. Its clear has
    /// nothing to be built on, so the running fine stream carries it: the next stream dump goes out
    /// with the hold clear. Seen failing with the stream's image left as the arming set it: every
    /// dump after the clear was due held LEFT silent.
    #[test]
    fn a_clear_with_no_copy_of_the_edit_buffer_goes_in_the_streams_next_dump() {
        let (e, tx, mut w, t0) = sweeping(&open_image(12, "Pad"));
        tx.send(armed_command([Some(500), None, None])).unwrap();
        let armed = dumps_over(&e, &mut w, t0, 0..60);
        assert!(armed.len() >= 5 && armed.iter().all(|(_, i)| i.attack_hold(0)));
        w.last_dump = None;
        w.clear_holds(Some(&e), &[0]);
        assert_eq!(w.armed.as_ref().map(|a| a.held), Some([false; 3]), "no hold of ours is left");
        let after = dumps_over(&e, &mut w, t0, 60..80);
        assert!(!after.is_empty() && after.iter().all(|(_, i)| !i.attack_hold(0)), "{} dumps after the clear", after.len());
        e.shutdown();
    }

    /// The whole live patch sent while a fine stream runs keeps the stream's field at its 10-bit
    /// value and becomes what the stream builds on: a name it set stays in the next stream dump.
    /// Seen failing with `dumped` not rebasing the stream: the next dump put the old name back.
    #[test]
    fn a_fine_stream_goes_on_from_a_patch_sent_whole() {
        let base = open_image(12, "Pad");
        let (e, tx, mut w, t0) = sweeping(&base);
        let before = dumps_over(&e, &mut w, t0, 0..28);
        e.write(|s| s.live_patch.metadata.name = "Renamed".into());
        tx.send(Command::CurrentDump(Box::new(base.clone()))).unwrap();
        let dumps = dumps_over(&e, &mut w, t0, 28..60);
        let cutoff = |i: &ProgramImage| i.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF).unwrap();
        assert_eq!(cutoff(&dumps[0].1), cutoff(&before.last().unwrap().1), "the field stays where the stream put it");
        assert!(dumps.len() >= 3);
        for (k, i) in &dumps {
            assert_eq!(i.name(), "Renamed", "at tick {k}");
        }
        e.shutdown();
    }

    /// The beat servo's trim stream owns one panel's FINE: each value goes out in a dump at 10
    /// bits, between the CC steps, and no FINE CC goes out while it runs although the live patch's
    /// FINE moves with it. Other fields still move by CC. The end hands FINE back with no CC
    /// repeating the last dump, and a trajectory takes the stream over.
    #[test]
    fn a_fine_trim_streams_one_panels_fine_at_ten_bits() {
        let base = crate::fake_synth::filled_image(12, "Drone");
        let (e, tx, mut w, t0) = fine_rig(&base);
        let field = fine_stream::FineField { panel: 1, knob: fine_stream::FineKnob::Fine };
        tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
        let fine_cc = |m: &Vec<u8>| m.len() == 3 && m[0] == 0xB1 && m[1] == panel::SG_FINE;
        let cents = [7.3f32, 7.5, -3.1];
        for (i, c) in cents.iter().enumerate() {
            e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::SG_FINE, bipolar_to_cc(*c, 100.0)));
            tx.send(Command::Trim(TrimCommand::Set { panel: 1, cents: *c })).unwrap();
            if i == 1 {
                e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::DLPF_PEAK, 33));
            }
            for k in 0..20 {
                let now = at_tick(t0, 20 * i as u64 + k);
                w.commands(&e, now);
                w.send_tick(&e, now);
            }
        }
        tx.send(Command::Trim(TrimCommand::End)).unwrap();
        for k in 60..80 {
            let now = at_tick(t0, k);
            w.commands(&e, now);
            w.send_tick(&e, now);
        }
        assert!(w.fine.is_none(), "the stream ended");
        let dumps: Vec<u16> = w.sent.iter().filter_map(|m| sysex::dump_image(m)).map(|(_, i)| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE).unwrap()).collect();
        let want: Vec<u16> = cents.iter().map(|c| ps3300_core::codec::bipolar_to_ten_bit(*c, 100.0)).collect();
        assert_eq!(dumps, want, "one dump per value, at 10 bits");
        assert_ne!(want[0], want[1], "7.3 and 7.5 cents differ at 10 bits");
        assert_eq!(bipolar_to_cc(7.3, 100.0), bipolar_to_cc(7.5, 100.0), "and are one CC step");
        assert!(!w.sent.iter().any(fine_cc), "no FINE CC during or after the stream");
        assert!(w.sent.iter().any(|m| m.len() == 3 && m[0] == 0xB1 && m[1] == panel::DLPF_PEAK), "peak moved by CC");
        assert!(!w.scheduler.is_held(1, panel::SG_FINE), "FINE is back on the CC path");

        tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
        w.commands(&e, at_tick(t0, 80));
        tx.send(Command::Play(runner(&sweep(1000), at_tick(t0, 81)), e.playback_epoch.load(Ordering::SeqCst), None)).unwrap();
        tx.send(Command::Trim(TrimCommand::Set { panel: 1, cents: 20.0 })).unwrap();
        w.commands(&e, at_tick(t0, 81));
        assert!(w.fine.is_none(), "the trajectory took the stream over and the trim's value was dropped");
        e.shutdown();

        let fake = FakeSynth::new();
        fake.set_edit_buffer(crate::fake_synth::filled_image(12, "Pad"));
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.last_edit_buffer_dump().is_some() && e.image_on_synth().is_some(), 1000));
        // A cutoff held where the synth already holds it: nothing to stream, no dump.
        let held = e.image_on_synth().unwrap().ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF).unwrap();
        let cutoff = f32::from(held) / 1023.0;
        let info = e.play_trajectory_at(&left_sweep(200, cutoff, cutoff, Some((0.1, 0.5))), Resolution::Fine { rate_hz: 10.0 }).unwrap();
        assert_eq!(info.resolution, "cc");
        assert!(info.fine_fallback.as_deref().is_some_and(|w| w.contains("moves none")), "{:?}", info.fine_fallback);
        assert!(wait_until(|| e.status().trajectory.is_none(), 2000));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!fake.received().iter().any(|m| is_dump(m)), "no dump was sent");
        e.shutdown();
    }

    /// A fine trajectory that holds a field at one value the synth does not hold streams it, so the
    /// synth lands on that exact 10-bit value, not the 7-bit step: the synth's copy is compared, not
    /// only the keyframes with each other. The night of 2026-12-10 a restore held 12 pots at 0.0
    /// while the synth held 4.7619 and fell back to CC ("moves none of the 10-bit fields"). Here
    /// FINE sits 3 values over CC 66 on the synth and the keyframes hold it at 3.9 cents (536),
    /// between the CC steps, where the live patch reads CC 66 too, so no CC would move it. Seen
    /// failing with `moving_fields` comparing keyframes only with each other: resolution "cc",
    /// "moves none of the 10-bit fields".
    #[test]
    fn a_fine_hold_at_one_value_lands_on_it_when_the_synth_holds_another() {
        let fake = FakeSynth::new();
        let mut image = crate::fake_synth::filled_image(12, "Pad");
        image.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, sysex::cc_to_10bit(66) + 3);
        fake.set_edit_buffer(image);
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.image_on_synth().is_some(), 1000));
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::SG_FINE), 66, "the live patch reads the CC step");
        let want = ps3300_core::codec::bipolar_to_ten_bit(3.9, 100.0);
        assert_eq!((want, sysex::tenbit_to_cc(want)), (536, 67), "3.9 cents sits between the steps");
        let at = |time_norm: f32| TrajectoryKeyframe {
            time_norm,
            easing: EasingCurve::Linear,
            patch_target: PartialSemanticPatch { panel_2: Some(PartialPanelParams { fine_cents: Some(3.9), ..Default::default() }), ..Default::default() },
            note_events: vec![],
            physical: None,
        };
        let spec = TrajectorySpec { name: "hold".into(), duration_ms: 200, keyframes: vec![at(0.0), at(1.0)], audition_notes: vec![], release_notes_at_end: true };
        let info = e.play_trajectory_at(&spec, Resolution::Fine { rate_hz: 10.0 }).unwrap();
        assert_eq!((info.resolution, info.fine_fallback.as_deref()), ("fine", None));
        assert_eq!(info.fine.as_ref().unwrap().fields, vec!["panel_2.fine_cents".to_string()]);
        assert!(wait_until(|| e.status().trajectory.is_none(), 2000));
        assert!(wait_until(|| e.image_on_synth().and_then(|i| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE)) == Some(want), 1000));
        let dumps: Vec<u16> = fake.received().iter().filter_map(|m| sysex::dump_image(m)).filter_map(|(_, i)| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE)).collect();
        assert!(!dumps.is_empty() && dumps.iter().all(|&x| x == want), "{dumps:?}");
        e.shutdown();
    }

    /// A filled image with no attack hold set, as a synth's edit buffer is outside an armed audition.
    fn open_image(seed: u32, name: &str) -> ProgramImage {
        (0..3).fold(crate::fake_synth::filled_image(seed, name), |i, p| i.with_attack_hold(p, false))
    }

    /// A program change picked on the synth's panel loads a stored program: the worker drops its
    /// copy of the edit buffer, asks for the new one, refuses an armed audition until it comes,
    /// and the reply becomes the copy and the live patch with the slot, as one undo step. The next
    /// dump is built on the new program, not on a 10-bit value the old copy held. A PULL sent
    /// before the synth's program change and answered after it is the new program's sound (the
    /// synth sends in order), so it ends the wait. Seen failing with the received program change
    /// only noting the slot (`read_after_program_change` not called): no 11h went out; and with
    /// the requests out not moved to the new epoch: that reply was dropped and the wait went on.
    #[test]
    fn a_program_change_from_the_synth_reads_its_edit_buffer_again() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let mut old = open_image(12, "Pad");
        old.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, 301);
        e.write(|s| s.live_patch = old.patch());
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(15, &old), patch: old.patch(), received_at: Instant::now(), received_ms: 0 });
        w.last_dump = Some(old.clone());
        tx.send(Command::DumpRequest(None)).unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(w.dump_asks.len(), 1, "the PULL waits for its answer");

        w.incoming_tx.send((Instant::now(), vec![0xBF, ps3300_core::cc::CC_BANK_SELECT_LSB, 1])).unwrap();
        w.incoming_tx.send((Instant::now(), vec![0xCF, 4])).unwrap();
        w.incoming(&e);
        let slot = ProgramSlot::new(1, 4);
        assert!(w.sent.contains(&sysex::current_dump_request(15)), "the new program's edit buffer is asked for: {:?}", w.sent);
        assert!(w.last_dump.is_none(), "the old copy is gone");
        assert_eq!(e.program_change_pending(), Some(slot));
        assert!(e.last_edit_buffer_dump().is_none(), "the old program's edit buffer as read is gone too");
        let refused = e.audition_armed(&[60], 100, 1000, [Some(200), None, None]).unwrap_err();
        assert!(refused.contains("changed to program") && refused.contains("nothing was sent") && refused.contains("PULL"), "{refused}");

        let mut new = open_image(31, "Brass");
        new.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, 777);
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &new))).unwrap();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), None);
        assert_eq!(w.last_dump.as_ref().map(ProgramImage::name), Some("Brass".to_string()));
        let live = e.live_patch();
        assert_eq!((live.metadata.name.as_str(), live.metadata.program_slot), ("Brass", Some(slot)));
        assert_eq!(e.write(|s| s.undo()).as_deref(), Some("Received from PS-3300: Brass"));
        assert_eq!(e.live_patch().metadata.name, "Pad", "the new program is one undo step");
        e.write(|s| s.redo());
        let pots: [u16; 12] = std::array::from_fn(|k| 600 + 2 * k as u16);
        let t = Instant::now();
        w.sequence = Some(SequencePlayer::new(pot_move(pots), t));
        w.sent.clear();
        w.sequence_tick(&e, t);
        w.send_tick(&e, t);
        let dump = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move's dump").1;
        assert_eq!(dump.name(), "Brass", "built on the new program");
        assert_eq!(dump.ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(777));
        e.shutdown();
    }

    /// An armed audition the worker drops (a pending program change, then a stray attack hold)
    /// takes back only its own status: an audition the worker accepted before it still sounds,
    /// so its status stays. Fails with the unconditional clear (`s.audition = None`) back in
    /// place: the accepted audition's status went with the dropped one's, showing no keys held while
    /// its notes sounded until the hold ran out.
    #[test]
    fn an_armed_audition_dropped_in_the_worker_keeps_an_accepted_auditions_status() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        // A held C4 from an audition the worker accepted; its status shows it.
        e.update_status(|s| s.audition = Some(AuditionStatus { notes: vec![60], panel: None, started_ms: 1, until_ms: u64::MAX }));

        // A program change on the synth waits for its edit buffer; the armed audition drops.
        w.incoming_tx.send((Instant::now(), vec![0xBF, ps3300_core::cc::CC_BANK_SELECT_LSB, 1])).unwrap();
        w.incoming_tx.send((Instant::now(), vec![0xCF, 4])).unwrap();
        w.incoming(&e);
        assert!(e.program_change_pending().is_some(), "the program change waits");
        tx.send(Command::ArmedAudition {
            notes: vec![72],
            velocity: 100,
            hold: Duration::from_millis(500),
            entries: [Some(Duration::from_millis(200)), None, None],
            image: Box::new(open_image(7, "Pad")),
        })
        .unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(
            e.status().audition.as_ref().map(|a| a.notes.as_slice()),
            Some(&[60][..]),
            "the dropped audition's refusal leaves the accepted audition's status"
        );

        // The stray-hold path drops the same way: the wait answered, a hold left in the copy.
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &open_image(31, "Brass")))).unwrap();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), None);
        let stray = open_image(9, "Pad").with_attack_hold(0, true);
        e.write(|s| s.live_patch = stray.patch());
        w.last_dump = Some(stray);
        tx.send(Command::ArmedAudition {
            notes: vec![64],
            velocity: 100,
            hold: Duration::from_millis(500),
            entries: [Some(Duration::from_millis(200)), None, None],
            image: Box::new(open_image(7, "Pad")),
        })
        .unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(
            e.status().audition.as_ref().map(|a| a.notes.as_slice()),
            Some(&[60][..]),
            "the stray-hold drop leaves the accepted audition's status too"
        );

        // The dropped audition's own status still goes: with nothing accepted since, the
        // status showing its notes is the one taken back.
        e.update_status(|s| s.audition = Some(AuditionStatus { notes: vec![64], panel: None, started_ms: 2, until_ms: u64::MAX }));
        tx.send(Command::ArmedAudition {
            notes: vec![64],
            velocity: 100,
            hold: Duration::from_millis(500),
            entries: [Some(Duration::from_millis(200)), None, None],
            image: Box::new(open_image(7, "Pad")),
        })
        .unwrap();
        w.commands(&e, Instant::now());
        assert_eq!(e.status().audition, None, "the dropped audition's own status is taken back");
        e.shutdown();
    }

    /// A knob turned on the synth moves the worker's copy of the edit buffer: the copy
    /// held CENTER FINE at 301 (CC 37), the synth sends FINE at 50 and then 37, and the copy and
    /// the next dump carry 37's full-scale 10-bit value, as for a CC the worker sends, not the 301
    /// an earlier dump left. Seen failing with the incoming CC applied to the live patch only: the
    /// copy kept 301.
    #[test]
    fn a_knob_turned_on_the_synth_moves_the_copy_of_its_edit_buffer() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let mut image = open_image(12, "Pad");
        image.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, 301);
        assert_eq!(sysex::tenbit_to_cc(301), 37);
        e.write(|s| s.live_patch = image.patch());
        w.last_dump = Some(image);
        for v in [50, 37] {
            w.incoming_tx.send((Instant::now(), vec![0xB1, panel::SG_FINE, v])).unwrap();
        }
        w.incoming(&e);
        let full = sysex::cc_to_10bit(37);
        assert_ne!(full, 301);
        assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::SG_FINE), 37);
        assert_eq!(w.last_dump.as_ref().and_then(|i| i.ten_bit(CcTarget::Panel(1), panel::SG_FINE)), Some(full), "the copy follows the knob");

        let pots: [u16; 12] = std::array::from_fn(|k| 600 + 2 * k as u16);
        let t = Instant::now();
        w.sequence = Some(SequencePlayer::new(pot_move(pots), t));
        w.sent.clear();
        w.sequence_tick(&e, t);
        w.send_tick(&e, t);
        let dump = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move's dump").1;
        assert_eq!(dump.ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(full), "the next dump carries the knob");
        e.shutdown();
    }

    /// Whether `m` is a note-on of key `n` with a velocity, on any channel.
    fn is_key_on(m: &[u8], n: u8) -> bool {
        matches!(m, [s, k, v] if s & 0xF0 == 0x90 && *k == n && *v > 0)
    }

    /// A process killed during an armed audition leaves an attack hold in the synth's edit buffer.
    /// The next connect reads it (the mode probe's first reply, after All Notes Off), clears the
    /// hold in its copy and sends one dump that clears it on the synth; a key asked for before that
    /// reply came (here an audition, as a playback playing on through a reconnect would) waits off
    /// the wire and goes after the dump. The next dump keeps the hold clear. Seen failing with the
    /// scrub switched off (no clearing dump went out), and with the note hold at the connect
    /// switched off (the key went out before the clearing dump).
    #[test]
    fn a_hold_left_in_the_edit_buffer_is_cleared_at_connect_before_anything_plays() {
        let fake = FakeSynth::new();
        let held = open_image(12, "Pad").with_attack_hold(1, true);
        fake.set_edit_buffer(held.clone());
        let e = offline();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake.clone()), ..Default::default() });
        let t0 = Instant::now();
        w.on_connected(&e, t0);
        tx.send(Command::Audition { notes: vec![60], velocity: 100, hold: Duration::from_secs(2), panel: None, swoop: None }).unwrap();
        w.commands(&e, t0);
        w.send_tick(&e, t0);
        assert!(!w.sent.iter().any(|m| is_key_on(m, 60)), "the key waits for the edit buffer: {:?}", w.sent);
        w.incoming(&e);
        let silence = layout.panic_messages().len();
        let first_dump = w.sent.iter().position(|m| sysex::dump_image(m).is_some()).expect("a clearing dump went out");
        assert!(first_dump >= silence, "after All Notes Off");
        assert!(!w.sent[..first_dump].iter().any(|m| m.len() == 3 && m[0] & 0xF0 == 0x90), "no note before it");
        assert!(w.sent[first_dump..].iter().any(|m| is_key_on(m, 60)), "the key goes out after it: {:?}", &w.sent[first_dump..]);
        let cleared = sysex::dump_image(&w.sent[first_dump]).unwrap().1;
        assert_eq!(cleared.diff(&held), vec![321], "only CENTER's EM ATTACK high byte changes");
        assert!((0..3).all(|p| !cleared.attack_hold(p)));
        assert!(fake.edit_buffer().is_some_and(|i| (0..3).all(|p| !i.attack_hold(p))), "the synth's hold is cleared");
        assert!(w.last_dump.as_ref().is_some_and(|i| !i.attack_hold(1)), "the copy carries it clear");

        let mut k = 1;
        while w.probe.is_some() {
            let now = at_tick(t0, k);
            if let Some(step) = w.probe.as_mut().and_then(|p| p.on_tick(now)) {
                w.probe_step(&e, step);
            }
            w.incoming(&e);
            k += 1;
            assert!(k < 600, "the probe ends");
        }
        let pots: [u16; 12] = std::array::from_fn(|k| 600 + 2 * k as u16);
        let t = at_tick(t0, k);
        w.sequence = Some(SequencePlayer::new(pot_move(pots), t));
        w.sent.clear();
        w.sequence_tick(&e, t);
        w.send_tick(&e, t);
        let next = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move's dump").1;
        assert!((0..3).all(|p| !next.attack_hold(p)), "the next dump keeps the holds clear");
        drop(tx);
        e.shutdown();
    }

    /// A hold read after the connect (here an edit buffer the synth sends on request) is not one
    /// this process set: an armed audition is refused, naming the panel and what clears it, and
    /// nothing is sent. The worker checks again when the command lands, since a read can come
    /// between the engine's check and the worker's act. Seen failing with the old refusal text
    /// ("send the patch again first", which does not clear a hold), and with the worker's check
    /// switched off (the arming dump went out).
    #[test]
    fn a_stray_hold_refuses_an_armed_audition_and_names_what_clears_it() {
        let fake = FakeSynth::new();
        fake.set_edit_buffer(open_image(12, "Pad").with_attack_hold(1, true));
        let e = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        e.request_current_dump();
        assert!(wait_until(|| e.image_on_synth().is_some_and(|i| i.attack_hold(1)), 1000));
        let from = fake.received().len();
        let refused = e.audition_armed(&[60], 100, 1000, [Some(200), None, None]).unwrap_err();
        assert!(refused.contains("panel 2 (CENTER)") && refused.contains("reconnect") && refused.contains("Nothing was sent"), "{refused}");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!fake.received_since(from).iter().any(|m| is_dump(m)), "no arming dump");
        e.shutdown();

        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        w.last_dump = Some(open_image(12, "Pad").with_attack_hold(2, true));
        let image = Box::new(open_image(12, "Pad"));
        tx.send(Command::ArmedAudition { notes: vec![60], velocity: 100, hold: Duration::from_secs(1), entries: [Some(Duration::from_millis(200)), None, None], image })
            .unwrap();
        w.commands(&e, Instant::now());
        assert!(!w.sent.iter().any(|m| is_dump(m)) && w.armed.is_none(), "the worker drops it: {:?}", w.sent);
        e.shutdown();
    }

    /// A playback started while another runs: the old player's last tick, before the worker hears
    /// of the new one, must not clear or rename the new playback's status. Seen failing without
    /// the generation check: the old playback's finishing tick cleared `midi_playback`.
    #[test]
    fn a_replaced_playbacks_last_tick_leaves_the_new_ones_status() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let now = Instant::now();
        let first = NoteSequence { name: "first".into(), notes: vec![timed(0, 50, 60, None)], controls: vec![] };
        e.play_sequence(first.clone(), 0).expect("the offline worker takes the first playback");
        w.sequence = Some(SequencePlayer::new(first, now));
        w.sequence_generation = e.playback_generation();
        let second = NoteSequence { name: "second".into(), notes: vec![timed(0, 5000, 62, None)], controls: vec![] };
        e.play_sequence(second, 0).expect("the offline worker takes the second playback");
        assert_eq!(e.playback_generation(), w.sequence_generation + 1);
        w.sequence_tick(&e, now + Duration::from_secs(1));
        assert!(w.sequence.is_none(), "the first playback ended");
        assert_eq!(e.status().midi_playback.map(|p| p.name), Some("second".to_string()), "the new playback still reads as running");
        e.shutdown();
    }

    /// Choosing another MIDI port releases what the port in use holds before it closes: the
    /// sustained key's note-off and All Notes Off reach the old port. Seen failing with the port
    /// change only dropping the connection: patch CCs went out, and no note-off or All Notes Off.
    #[test]
    fn a_port_change_releases_the_old_port_first() {
        let (e, fake) = holding_a_note();
        let from = fake.received().len();
        e.select_port(Some("another port".into())).expect("the worker takes the port change");
        assert!(wait_until(|| released(&fake.received_since(from)), 1000), "{:?}", fake.received_since(from));
        e.shutdown();
    }

    #[test]
    fn reconnect_uses_the_selection_ahead_of_it_in_the_worker_queue() {
        let e = offline();
        e.shutdown();
        let (tx, mut w) = worker(&e, WireLayout::default());
        // Route IDs are process-wide. Another engine may claim one between
        // commands. Test the queued pair and observe each retirement separately.
        for queued in [true, false] {
            for port in [Some("PS-3300 SOUND".to_owned()), None] {
                let before = e.route_generation();
                tx.send(Command::SelectPort(port.clone())).unwrap();
                if !queued {
                    w.commands(&e, Instant::now());
                    assert_ne!(e.route_generation(), before, "select retires the old route");
                    assert_eq!(w.config.port_override, port);
                }
                let previous = e.route_generation();
                let other = next_route();
                tx.send(Command::ReconnectPort).unwrap();
                w.commands(&e, Instant::now());
                assert_eq!(w.config.port_override, port);
                assert_ne!(e.route_generation(), previous, "the retry retires the old route");
                assert_ne!(e.route_generation(), other, "the new route is unique");
            }
        }
    }

    /// A program change the worker cannot take is refused to its caller, `Engine::program_change`
    /// itself (the window's program buttons call it), and nothing here changes: no wait for an
    /// edit buffer, the slot not noted. Seen failing with the command's result dropped: Ok came
    /// back.
    #[test]
    fn a_program_change_the_worker_cannot_take_is_refused() {
        let e = offline();
        let before = e.live_patch().metadata.program_slot;
        assert!(e.shutdown());
        let why = e.program_change(ProgramSlot::new(0, 3)).unwrap_err();
        assert!(why.contains("the MIDI worker has stopped"), "{why}");
        assert_eq!(e.program_change_pending(), None);
        assert_eq!(e.live_patch().metadata.program_slot, before);
    }

    /// A shutdown sends the last edit before the worker lets go: no tick follows to send it, and
    /// the process that takes the synth next (the GUI at a handover) reads the synth's edit buffer.
    /// Seen failing with the shutdown returning before the flush: the CUTOFF CC never went out.
    #[test]
    fn a_shutdown_sends_the_last_edit_first() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let t = Instant::now();
        for _ in 0..60 {
            w.send_tick(&e, t);
        }
        w.sent.clear();
        let cutoff = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let v = (cutoff + 40) % 128;
        e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, v));
        tx.send(Command::Shutdown).unwrap();
        assert!(!w.commands(&e, t), "the worker ends");
        assert!(w.sent.contains(&vec![0xB0, panel::DLPF_CUTOFF, v]), "the edit went out: {:?}", w.sent);
        e.shutdown();
    }

    /// Play the synth's side for a worker with no port, as the unit behaves: a CC the worker sent
    /// since `from` sets its field of `synth` at the CC's full-scale value (the mode probe's
    /// read-back rests on the unit doing this), a 41h it sent becomes `synth`, and each 11h is
    /// answered with `synth`. Multi-channel form only. Returns where the next call starts.
    fn play_synth(w: &mut Worker, synth: &mut ProgramImage, from: usize) -> usize {
        let global = w.config.layout.global_channel;
        let sent = w.sent[from..].to_vec();
        for m in &sent {
            if let &[status, cc, value] = m.as_slice() {
                if status & 0xF0 == 0xB0
                    && let Some(target) = HardwarePatch::route_incoming(status & 0x0F, cc)
                {
                    synth.set_cc(target, cc, value);
                }
            } else if let Some((None, image)) = sysex::dump_image(m) {
                *synth = image;
            } else if sysex::is_current_dump_request(m) {
                w.incoming_tx.send((Instant::now(), sysex::current_dump_image(global, synth))).unwrap();
            }
        }
        from + sent.len()
    }

    /// An edit buffer that answers a request sent before a program change (a PULL here,
    /// then the first change's own request when a second change follows before its reply) is the
    /// previous program's sound. It is not taken: not as the live patch, not as the copy, and
    /// WRITE still waits. The reply to the latest change's request ends the wait, becomes the live
    /// patch in that slot as one undo step, and the next dump is built on it (its 10-bit
    /// FINE). Seen failing with the epoch check in `edit_buffer_reply` switched off: the PULL's
    /// reply ended the wait and put Pad into slot 1-4 as the live patch.
    #[test]
    fn an_edit_buffer_asked_for_before_a_program_change_is_not_taken() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let pad = open_image(12, "Pad");
        e.write(|s| s.live_patch = pad.patch());
        w.last_dump = Some(pad.clone());
        link_silent(&mut w);
        let first = ProgramSlot::new(1, 4);
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::Program(first)).unwrap();
        w.commands(&e, Instant::now());
        w.settle();
        assert_eq!((e.program_change_pending(), w.dump_asks.len()), (Some(first), 2));

        // The synth answers the PULL first, with the sound it held before the change.
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &pad))).unwrap();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), Some(first), "the PULL's reply does not end the wait");
        assert!(w.last_dump.is_none() && e.last_edit_buffer_dump().is_none(), "nor becomes the copy");
        assert!(!e.read(|s| s.history.can_undo()), "nor the live patch: {:?}", e.live_patch().metadata);
        let refused = crate::slot_write::SlotWrite::start(&e, first, None).unwrap_err();
        assert!(refused.contains("PULL"), "{refused}");

        // A second change before the first one's reply: that reply is the first program's sound.
        let second = ProgramSlot::new(1, 5);
        tx.send(Command::Program(second)).unwrap();
        w.commands(&e, Instant::now());
        w.settle();
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &open_image(31, "Brass")))).unwrap();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), Some(second), "the first change's reply does not end the second's wait");
        assert!(w.last_dump.is_none());

        let mut choir = open_image(44, "Choir");
        choir.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, 777);
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &choir))).unwrap();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), None);
        let live = e.live_patch();
        assert_eq!((live.metadata.name.as_str(), live.metadata.program_slot), ("Choir", Some(second)));
        assert_eq!(e.write(|s| s.undo()).as_deref(), Some("Received from PS-3300: Choir"));
        assert_eq!(e.live_patch().metadata.name, "Pad", "one undo step back to the sound before the changes");
        e.write(|s| s.redo());

        let pots: [u16; 12] = std::array::from_fn(|k| 600 + 2 * k as u16);
        let t = Instant::now();
        w.sequence = Some(SequencePlayer::new(pot_move(pots), t));
        w.sent.clear();
        w.sequence_tick(&e, t);
        w.send_tick(&e, t);
        let dump = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move's dump").1;
        assert_eq!((dump.name(), dump.ten_bit(CcTarget::Panel(1), panel::SG_FINE)), ("Choir".to_string(), Some(777)));
        e.shutdown();
    }

    /// The reply to a PULL, or to a connect's mode probe, that the worker had stopped waiting for,
    /// comes after a program change: it carries the old program, and is not taken for the answer to
    /// the change's own request, which comes next and is. When the late reply was lost for good
    /// instead, the change's own is dropped in its place and asked for again, however many asks a
    /// silent synth had already used up, and the next one ends the wait. Two late replies cost two.
    /// A reply past `LATE_REPLY_WAIT` is no longer thought possible, so the change reads its own at
    /// once. Seen failing with `late_asks` never read in `edit_buffer_reply`: the old program became
    /// the live patch in the new slot; with the give-up dropping its requests: the same after a
    /// probe; with the dropped reply still held against the asks: nothing was asked again; and with
    /// the late requests left in their epoch at a program change from the synth: its reply was
    /// dropped.
    #[test]
    fn a_late_reply_is_never_taken_for_the_program_change_s_own() {
        let (pad, brass, slot) = (open_image(12, "Pad"), open_image(31, "Brass"), ProgramSlot::new(1, 4));
        let timeout = crate::mode_probe::REPLY_TIMEOUT;
        // The worker notes when each request left by its clock, and the times given to it here are
        // that clock's. With the Mac's clock beside a stepped time, 2 ms lost to other programs let
        // a request leave at once, 6 s behind the step, and it was asked once too often.
        let rig = |probe: bool, pulls: usize| {
            let e = offline();
            let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
            let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
            w.clock = Box::new(clock.clone());
            let t0 = clock.now();
            // A link that answers nothing by itself; the replies are played by hand.
            let silent = FakeSynth::new();
            silent.set_answer_reads(false);
            w.config.fake_synth = Some(silent);
            e.write(|s| s.live_patch = pad.patch());
            if probe {
                w.on_connected(&e, t0);
                clock.sleep_until(t0 + timeout);
                w.probe_tick(&e, clock.now());
                assert!(w.probe.is_none(), "the probe gave up");
            }
            for _ in 0..pulls {
                tx.send(Command::DumpRequest(None)).unwrap();
                w.commands(&e, clock.now());
                w.settle();
            }
            clock.sleep_until(clock.now() + timeout);
            w.expire_asks(clock.now());
            assert!(w.dump_asks.is_empty(), "nothing waits for the old requests any longer");
            tx.send(Command::Program(slot)).unwrap();
            w.commands(&e, clock.now());
            w.settle();
            assert_eq!(w.dump_asks.len(), 1, "the change's own request");
            (e, w, clock)
        };
        let reply = |e: &Engine, w: &mut Worker, at: Instant, image: &ProgramImage| {
            w.incoming_tx.send((at, sysex::current_dump_image(15, image))).unwrap();
            w.incoming(e);
        };
        let read = |e: &Engine| (e.program_change_pending(), e.live_patch().metadata.name);
        let (waits, ended) = ((Some(slot), "Pad".to_string()), (None, "Brass".to_string()));

        for (what, probe, late) in [("a PULL", false, 1), ("two PULLs", false, 2), ("the connect's probe", true, 0)] {
            let (e, mut w, clock) = rig(probe, late);
            for _ in 0..late.max(1) {
                reply(&e, &mut w, clock.now(), &pad);
                assert_eq!(read(&e), waits, "{what}: the late reply is the old program's");
                assert!(w.last_dump.is_none() && e.last_edit_buffer_dump().is_none(), "{what}");
            }
            reply(&e, &mut w, clock.now(), &brass);
            assert_eq!(read(&e), ended, "{what}: the change's own reply ends the wait");
            e.shutdown();
        }

        // The PULL's reply never comes. The worker has asked its three times before the synth
        // answers at all. It answers in the instant the third left, when the next request waits for
        // its spacing, or later, when the next leaves at once.
        for after in [Duration::ZERO, REQUEST_SPACING] {
            let (e, mut w, clock) = rig(false, 1);
            let asked = |w: &Worker| w.sent.iter().filter(|m| sysex::is_current_dump_request(m)).count();
            for _ in 0..3 {
                clock.sleep_until(clock.now() + timeout);
                w.ask_again_for_program(&e, clock.now());
                w.settle();
            }
            assert_eq!(asked(&w), 1 + usize::from(PROGRAM_CHANGE_ASKS), "the PULL and the change's three");
            assert!(w.program_asks.1, "and it stopped asking");
            clock.sleep_until(clock.now() + after);
            reply(&e, &mut w, clock.now(), &brass);
            assert_eq!(read(&e), waits, "it may be the PULL's, so it is not taken");
            w.ask_again_for_program(&e, clock.now());
            w.settle();
            assert_eq!(asked(&w), 2 + usize::from(PROGRAM_CHANGE_ASKS), "the synth answers, so it is asked again");
            reply(&e, &mut w, clock.now(), &brass);
            assert_eq!(read(&e), ended);
            e.shutdown();
        }

        let (e, mut w, clock) = rig(false, 1);
        w.dump_asks[0].left += LATE_REPLY_WAIT;
        w.dump_asks[0].since += LATE_REPLY_WAIT;
        reply(&e, &mut w, clock.now() + LATE_REPLY_WAIT, &brass);
        assert_eq!(read(&e), ended, "no reply is still to come from the PULL");
        e.shutdown();

        // A program picked on the synth: it sends in order, so whatever comes after its program
        // change is the new program's, the late reply too.
        let (e, mut w, clock) = rig(false, 1);
        w.incoming_tx.send((clock.now(), vec![0xCF, 7])).unwrap();
        reply(&e, &mut w, clock.now(), &brass);
        assert_eq!(read(&e), ended, "a reply after the synth's own program change is taken");
        e.shutdown();
    }

    /// Every edit-buffer request `w` has out, as if it had left `by` earlier.
    fn age_asks(w: &mut Worker, by: Duration) {
        for a in w.late_asks.iter_mut().chain(&mut w.dump_asks) {
            a.left -= by;
            a.since -= by;
        }
    }

    /// One PULL's reply is lost for good, or two are, and a program change follows every 3 s for
    /// 42 s, each request answered at once. While the lost reply is still thought possible a change
    /// is read with one more request for each, sent at once and not after another reply's wait;
    /// from `LATE_REPLY_WAIT` after the loss on, with its one. Seen failing with each request left
    /// at its own age in `next_ask`: every change to the last took two; and with `read_again` not
    /// asking: the first change was still waiting.
    #[test]
    fn one_lost_reply_slows_program_changes_only_until_it_is_given_up() {
        for lost in [1usize, 2] {
            let fake = FakeSynth::new();
            let e = offline();
            let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
            w.config.fake_synth = Some(fake.clone());
            fake.set_answer_reads(false);
            for _ in 0..lost {
                tx.send(Command::DumpRequest(None)).unwrap();
                w.commands(&e, Instant::now());
                w.settle();
            }
            fake.set_answer_reads(true);
            let mut requests = Vec::new();
            for k in 1..=14u8 {
                age_asks(&mut w, Duration::from_secs(3));
                let name = format!("Brass {k}");
                fake.set_edit_buffer(open_image(31 + u32::from(k), &name));
                let from = w.sent.len();
                tx.send(Command::Program(ProgramSlot::new(1, k))).unwrap();
                w.commands(&e, Instant::now());
                // Each pass sends what waits for its spacing and reads what it brought.
                for _ in 0..5 {
                    w.settle();
                    w.incoming(&e);
                }
                assert_eq!((e.program_change_pending(), e.live_patch().metadata.name), (None, name), "{lost} lost, change {k}");
                requests.push(w.sent[from..].iter().filter(|m| sysex::is_current_dump_request(m)).count());
            }
            let want: Vec<usize> = (1..=14).map(|k| if k < 10 { 1 + lost } else { 1 }).collect();
            assert_eq!(requests, want, "{lost} lost: requests per change, 3 s apart");
            e.shutdown();
        }
    }

    /// A PULL's reply comes after the worker stopped waiting for it. With an edit sent since, by CC
    /// or by dump, it is from before the edit: the live patch and the copy keep the edit, and the
    /// synth is asked again and that reply is taken. With none sent it is taken. A synth whose
    /// every reply comes after the wait, with an edit since, is asked three times more and no
    /// further. An edit a program picked on the synth has loaded over does not count. Seen failing
    /// with it counted; with the edits not counted: the live patch went back to the cutoff
    /// from before the CC; with dumps not counted: to the one from before the dump; with nothing
    /// asked at the drop; with `read_again` unbounded; and with a late reply always dropped.
    #[test]
    fn a_late_reply_never_undoes_an_edit_sent_since_its_request() {
        let pad = open_image(12, "Pad");
        let was = pad.patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let edit = (was + 40) % 128;
        let late = crate::mode_probe::REPLY_TIMEOUT + Duration::from_millis(200);
        let rig = || {
            let e = offline();
            let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
            let silent = FakeSynth::new();
            silent.set_answer_reads(false);
            w.config.fake_synth = Some(silent);
            w.last_dump = Some(pad.clone());
            e.write(|s| s.live_patch = pad.patch());
            // The whole patch goes out before anything is asked.
            for _ in 0..60 {
                w.send_tick(&e, Instant::now());
            }
            tx.send(Command::DumpRequest(None)).unwrap();
            w.commands(&e, Instant::now());
            w.settle();
            age_asks(&mut w, late);
            w.expire_asks(Instant::now());
            (e, tx, w)
        };
        let set = |e: &Engine, v: u8| e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, v));
        let reply = |e: &Engine, w: &mut Worker, image: &ProgramImage| {
            w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, image))).unwrap();
            w.incoming(e);
            w.settle();
        };
        let cutoffs = |e: &Engine, w: &Worker| {
            let of = |p: &HardwarePatch| p.get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
            (of(&e.live_patch()), of(&w.last_dump.as_ref().unwrap().patch()))
        };
        let asked = |w: &Worker| w.sent.iter().filter(|m| sysex::is_current_dump_request(m)).count();
        let mut edited = pad.clone();
        edited.set_cc(CcTarget::Panel(0), panel::DLPF_CUTOFF, edit);

        for by_dump in [false, true] {
            let (e, tx, mut w) = rig();
            if by_dump {
                tx.send(Command::Raw(vec![sysex::current_dump_image(15, &edited)])).unwrap();
                w.commands(&e, Instant::now());
            }
            set(&e, edit);
            if by_dump {
                // The dump took it: no CC carries it.
                w.scheduler.mark_sent(0, panel::DLPF_CUTOFF, edit, Instant::now());
            }
            w.send_tick(&e, Instant::now());
            assert_eq!(w.sent.contains(&vec![0xB0, panel::DLPF_CUTOFF, edit]), !by_dump, "the edit went by {}", if by_dump { "dump" } else { "CC" });
            reply(&e, &mut w, &pad);
            assert_eq!(cutoffs(&e, &w), (edit, edit), "by dump {by_dump}: the edit stands");
            assert_eq!(asked(&w), 2, "asked again");
            let mut now = edited.clone();
            now.set_cc(CcTarget::Panel(1), panel::DLPF_CUTOFF, 99);
            reply(&e, &mut w, &now);
            assert_eq!(e.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), 99, "that reply is taken");
            assert_eq!(cutoffs(&e, &w), (edit, edit));
            e.shutdown();
        }

        let (e, _tx, mut w) = rig();
        reply(&e, &mut w, &edited);
        assert_eq!((cutoffs(&e, &w), asked(&w)), ((edit, edit), 1), "late with no edit since: taken");
        e.shutdown();

        // A program picked on the synth after the edit loaded over it, so the late reply is that
        // program's sound and lacks nothing.
        let (e, _tx, mut w) = rig();
        set(&e, edit);
        w.send_tick(&e, Instant::now());
        w.incoming_tx.send((Instant::now(), vec![0xCF, 7])).unwrap();
        reply(&e, &mut w, &open_image(31, "Brass"));
        assert_eq!((e.program_change_pending(), e.live_patch().metadata.name.as_str()), (None, "Brass"));
        e.shutdown();

        let (e, _tx, mut w) = rig();
        for k in 0..8u8 {
            if w.late_asks.is_empty() {
                break;
            }
            set(&e, 10 + k);
            w.send_tick(&e, Instant::now());
            reply(&e, &mut w, &pad);
            assert_eq!(cutoffs(&e, &w).0, 10 + k);
            age_asks(&mut w, late);
            w.expire_asks(Instant::now());
        }
        assert_eq!(asked(&w), 1 + usize::from(PROGRAM_CHANGE_ASKS), "a synth always late is not asked without end");
        e.shutdown();
    }

    /// The same through a running engine and a synth that answers late: the PULL's reply is held
    /// until the worker has stopped waiting for it and the program has changed, then sent, then the
    /// change's own. Whoever sees the wait over sees the new program in the live patch. Seen
    /// failing with `late_asks` never read in `edit_buffer_reply`: the wait ended on Pad; and with
    /// the wait ended ahead of the load and a sleep put between them: the old program was read.
    #[test]
    fn a_synth_that_answers_a_pull_after_a_program_change_does_not_end_the_change_s_wait() {
        let fake = FakeSynth::new();
        let config = EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() };
        let e = Engine::start(config);
        fake.set_edit_buffer(open_image(12, "Pad"));
        fake.set_hold_replies(true);
        e.request_current_dump();
        assert!(wait_until(|| fake.replies_held() == 1, 10_000), "the PULL reached the synth");
        // Past the worker's wait and the 10 ms its tick's time can trail the clock by.
        std::thread::sleep(crate::mode_probe::REPLY_TIMEOUT + Duration::from_millis(100));
        fake.set_edit_buffer(open_image(31, "Brass"));
        let slot = ProgramSlot::new(1, 4);
        e.program_change(slot).unwrap();
        assert!(wait_until(|| fake.replies_held() >= 2, 10_000), "so did the change's own request");
        let read = e.status().messages_received;
        fake.release_reply(0);
        assert!(wait_until(|| e.status().messages_received > read, 10_000));
        fake.release_reply(0);
        assert!(wait_until(|| e.program_change_pending().is_none(), 10_000), "the change's own reply ends the wait");
        assert_eq!(e.live_patch().metadata.name, "Brass");
        e.write(|s| s.undo());
        assert_ne!(e.live_patch().metadata.name, "Pad", "the old program was never taken");
        e.shutdown();
    }

    /// A PULL goes out and an edit follows it in the same tick, by CC or, for pots under a table,
    /// by dump; the reply shows the synth from before the edit. It is taken with the edit laid
    /// over it: the live patch and the copy show what the synth holds, and nothing goes out again.
    /// A field no edit touched reads as the reply has it, and one a CC set before the PULL too. A
    /// knob turned on the synth after the edit was in time for the reply, which has it. Seen
    /// failing with the reply taken as it came: the live patch showed the old cutoff; with a dump
    /// sent since not counted: the copy had the old pots; with every CC sent laid over the reply,
    /// whenever it left: CENTER's resonator band went back to the CC's; and with the knob's CC not
    /// taking the edit's off: the cutoff went back to the edit's.
    #[test]
    fn an_edit_sent_after_a_pull_stands_when_the_reply_comes() {
        let pad = open_image(12, "Pad");
        let (cutoff, reso) = ((CcTarget::Panel(0), panel::DLPF_CUTOFF), (CcTarget::Panel(1), panel::RESO_1));
        let pots: [u16; 12] = std::array::from_fn(|k| 430 + 11 * k as u16);
        for law in [ps3300_core::pot_law::InUse::CURVE, synthetic_table()] {
            for knob in [false, true] {
                let (e, mut w, t0) = table_rig(&pad, law);
                assert!(e.shutdown());
                e.pot_writes().closed = None;
                let (tx, rx) = mpsc::channel();
                w.rx = rx;
                e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &pad), patch: pad.patch(), received_at: t0, received_ms: 0 });
                w.last_dump = Some(pad.clone());
                e.write(|s| s.set_cc_live(reso.0, reso.1, 30));
                w.send_tick(&e, t0);
                // The synth's own readings, one of them a knob whose message never came.
                let mut synth = pad.clone();
                synth.set_ten_bit(reso.0, reso.1, 333);

                tx.send(Command::DumpRequest(None)).unwrap();
                w.commands(&e, t0);
                let from = w.sent.len();
                e.write(|s| s.set_cc_live(cutoff.0, cutoff.1, 99));
                if law.table() {
                    ask_pots(&e, 0, pots);
                }
                w.send_tick(&e, at_tick(t0, 1));
                assert!(w.sent[from..].contains(&vec![0xB0, cutoff.1, 99]), "the edit left after the PULL: {:?}", w.sent);
                assert_eq!(w.sent[from..].iter().any(|m| is_dump(m)), law.table());
                if knob {
                    w.incoming_tx.send((Instant::now() + Duration::from_millis(100), vec![0xB0, cutoff.1, 44])).unwrap();
                    synth.set_ten_bit(cutoff.0, cutoff.1, 357);
                }
                w.incoming_tx.send((Instant::now(), sysex::current_dump_image(0, &synth))).unwrap();
                w.incoming(&e);

                let copy = w.last_dump.clone().unwrap();
                let want = if knob { 44 } else { 99 };
                let reads = (e.live_patch().get(cutoff.0, cutoff.1), copy.patch().get(cutoff.0, cutoff.1));
                assert_eq!(reads, (want, want), "table {}, knob {knob}", law.table());
                if law.table() {
                    assert_eq!(left_pots(&copy), pots, "the pots the dump set");
                    assert_eq!(e.read(|s| panel::TEMPERAMENT.map(|cc| s.live_patch.get(CcTarget::Panel(0), cc))), pots.map(sysex::tenbit_to_cc));
                } else {
                    assert_eq!(copy.ten_bit(reso.0, reso.1), Some(333), "a field no later edit touched is the synth's");
                    assert_eq!(copy.ten_bit(cutoff.0, cutoff.1) == Some(357), knob, "a knob in the reply keeps its 10 bits");
                }
                assert_eq!(e.live_patch().diff(&copy.patch()).count(), 0, "the live patch is the copy");
                let from = w.sent.len();
                w.send_tick(&e, at_tick(t0, 2));
                assert!(w.sent[from..].is_empty(), "nothing to send again: {:?}", &w.sent[from..]);
            }
        }
    }

    /// A CC sent after a program change's request and before its reply is an edit of the new
    /// program: the reply ends the wait as the new program with the edit laid over it. The worker
    /// holds no copy meanwhile, so the CC is kept on its own. Seen failing with the reply taken as
    /// it came: the live patch showed the program's stored cutoff.
    #[test]
    fn an_edit_sent_before_a_program_changes_reply_stands() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        e.write(|s| s.live_patch = open_image(12, "Pad").patch());
        for _ in 0..60 {
            w.send_tick(&e, Instant::now());
        }
        link_silent(&mut w);
        tx.send(Command::Program(ProgramSlot::new(1, 4))).unwrap();
        w.commands(&e, Instant::now());
        w.settle();
        assert!(w.last_dump.is_none());
        let brass = open_image(31, "Brass");
        let cutoff = |p: &HardwarePatch| p.get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let edit = (cutoff(&brass.patch()) + 40) % 128;
        e.write(|s| s.set_cc_live(CcTarget::Panel(0), panel::DLPF_CUTOFF, edit));
        w.send_tick(&e, Instant::now());
        assert!(w.sent.contains(&vec![0xB0, panel::DLPF_CUTOFF, edit]), "the edit left");
        w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &brass))).unwrap();
        w.incoming(&e);
        assert_eq!((e.program_change_pending(), e.live_patch().metadata.name.as_str()), (None, "Brass"));
        assert_eq!((cutoff(&e.live_patch()), cutoff(&w.last_dump.as_ref().unwrap().patch())), (edit, edit));
        assert_eq!(e.live_patch().diff(&brass.patch()).count(), 1, "the rest is the program's");
        e.shutdown();
    }

    /// The wait after a program change ends: with no reply the worker asks again each `REPLY_TIMEOUT`, three
    /// requests in all, then says once in the log that it stopped asking; the refusal names PULL,
    /// and a PULL's reply ends the wait. Seen failing with `ask_again_for_program` switched off:
    /// one request went out.
    #[test]
    fn a_program_change_with_no_reply_asks_again_and_a_pull_ends_the_wait() {
        let fake = FakeSynth::new();
        fake.set_edit_buffer(open_image(31, "Brass"));
        fake.set_answer_reads(false);
        let e = offline();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake.clone()), ..Default::default() });
        let slot = ProgramSlot::new(2, 7);
        tx.send(Command::Program(slot)).unwrap();
        let t0 = Instant::now();
        w.commands(&e, t0);
        let requests = || fake.received().iter().filter(|m| sysex::is_current_dump_request(m)).count();
        assert_eq!(requests(), 0, "the change's request waits for its spacing");
        w.ask_again_for_program(&e, t0);
        w.settle();
        assert_eq!(requests(), 1, "not while the first waits to leave or may still be answered");
        for n in 1..=4u32 {
            w.ask_again_for_program(&e, t0 + crate::mode_probe::REPLY_TIMEOUT * n);
            w.settle();
        }
        assert_eq!(requests(), usize::from(PROGRAM_CHANGE_ASKS), "asked again, then stopped");
        assert!(w.program_asks.1, "and said so in the log");
        let refused = crate::slot_write::SlotWrite::start(&e, slot, None).unwrap_err();
        assert!(refused.contains("PULL"), "{refused}");

        fake.set_answer_reads(true);
        tx.send(Command::DumpRequest(None)).unwrap();
        w.commands(&e, Instant::now());
        w.settle();
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), None, "the PULL's reply ends the wait");
        assert_eq!(e.live_patch().metadata.name, "Brass");
        e.shutdown();
    }

    /// Hold a file at a silent port's connect. The worker advances through the first two spans,
    /// so a 10 ms note already has both its attack and release waiting.
    fn file_during_probe(e: &Arc<Engine>, seq: NoteSequence) -> (Sender<Command>, Worker, Instant) {
        let (tx, mut w, clock) = clocked_worker(e);
        link_silent(&mut w);
        let t = clock.now();
        w.on_connected(e, t);
        let info = SequenceInfo {
            name: seq.name.clone(), duration_ms: seq.duration_ms(), lead_in_ms: 0,
            notes: seq.notes.len(), controls: 0, stopped_trajectory: None,
        };
        let generation = e.show_playback(&info, seq.panels_touched());
        tx.send(Command::Sequence(Box::new(SequencePlayer::new(seq, t)), generation)).unwrap();
        w.commands(e, t);
        for now in [t, at_tick(t, 1)] {
            clock.sleep_until(now);
            w.sequence_tick(e, now);
            w.send_tick(e, now);
        }
        assert!(notes_of(&w.sent, 0x90).is_empty());
        (tx, w, t)
    }

    #[test]
    fn stopping_a_file_before_the_probe_replies_keeps_only_the_other_holds() {
        for (hold, shared, reply) in [(5000, false, false), (5000, true, false), (10, false, true), (10, true, false)] {
            let e = offline();
            e.shutdown();
            let seq = NoteSequence { name: "file".into(), notes: vec![timed(0, hold, 60, None)], controls: vec![] };
            let (tx, mut w, t) = file_during_probe(&e, seq);
            let key = if shared { 60 } else { 67 };
            let notes = vec![(key, Some(1))];
            tx.send(Command::Sustain { notes: notes.clone(), velocity: 70, hold: Duration::from_secs(5) }).unwrap();
            assert_eq!(e.stop_midi_file().as_deref(), Some("file"), "even the final pair is still stoppable");
            tx.send(Command::StopSequence(e.playback_from.load(Ordering::SeqCst))).unwrap();
            w.commands(&e, at_tick(t, 2));
            let now = if reply { at_tick(t, 3) } else { t + crate::mode_probe::REPLY_TIMEOUT };
            if reply {
                reply_now(&e, &mut w, &open_image(12, "First"));
            } else {
                w.probe_tick(&e, now);
            }
            w.send_tick(&e, now);
            assert_eq!(notes_of(&w.sent, 0x90), [(1, key)], "hold={hold}, shared={shared}, reply={reply}");
            assert!(w.sent.iter().any(|m| m[..] == [0x91, key, 70]), "the sustain kept its velocity");
            assert!(notes_of(&w.sent, 0x80).is_empty());
            tx.send(Command::Release(notes)).unwrap();
            w.commands(&e, now);
            assert_eq!(notes_of(&w.sent, 0x80), [(1, key)]);
        }
    }

    #[test]
    fn stopping_after_a_probes_first_span_releases_only_the_keys_sent() {
        let e = offline();
        e.shutdown();
        let seq = NoteSequence {
            name: "dense".into(),
            notes: (48..78).map(|key| timed(0, 5000, key, Some(0))).collect(),
            controls: vec![],
        };
        let (tx, mut w, t) = file_during_probe(&e, seq);
        let now = t + crate::mode_probe::REPLY_TIMEOUT;
        w.probe_tick(&e, now);
        w.send_tick(&e, now);
        let played = notes_of(&w.sent, 0x90);
        assert_eq!(played.len(), MAX_NOTE_MESSAGES_PER_TICK);
        assert_eq!(e.stop_midi_file().as_deref(), Some("dense"));
        tx.send(Command::StopSequence(e.playback_from.load(Ordering::SeqCst))).unwrap();
        w.commands(&e, now);
        w.send_tick(&e, at_tick(now, 1));
        assert_eq!(notes_of(&w.sent, 0x90), played);
        assert_eq!(notes_of(&w.sent, 0x80), played);
    }

    #[test]
    fn a_lost_attack_does_not_release_the_same_key_on_a_new_port() {
        for sustain in [true, false] {
            let e = offline();
            e.shutdown();
            let seq = NoteSequence { name: "first".into(), notes: vec![timed(0, 5000, 60, Some(1))], controls: vec![] };
            let (tx, mut w, t) = file_during_probe(&e, seq);
            let next = at_tick(t, 2);
            w.on_connected(&e, next);
            let now = next + crate::mode_probe::REPLY_TIMEOUT;
            w.probe_tick(&e, now);
            w.send_tick(&e, now);
            assert!(notes_of(&w.sent, 0x90).is_empty());
            let keys = vec![(60, Some(1))];
            if sustain {
                tx.send(Command::Sustain { notes: keys.clone(), velocity: 70, hold: Duration::from_secs(8) }).unwrap();
                w.commands(&e, now);
            }
            let end = at_tick(t, 501);
            w.sequence_tick(&e, end);
            w.send_tick(&e, end);
            assert!(e.status().midi_playback.is_none());
            assert!(notes_of(&w.sent, 0x80).is_empty(), "no file attack reached either port");
            if sustain {
                tx.send(Command::Release(keys)).unwrap();
                w.commands(&e, end);
                assert_eq!(notes_of(&w.sent, 0x80), vec![(1, 60)]);
            }
        }
    }

    #[test]
    fn a_final_pair_waits_for_its_own_connect_only() {
        for reconnect in [false, true] {
            let e = offline();
            e.shutdown();
            let seq = NoteSequence { name: "file".into(), notes: vec![timed(0, 10, 60, Some(0))], controls: vec![] };
            let (_tx, mut w, t) = file_during_probe(&e, seq);
            assert!(e.status().midi_playback.is_some());
            let next = at_tick(t, 2);
            if reconnect {
                w.on_connected(&e, next);
            }
            let now = next + crate::mode_probe::REPLY_TIMEOUT;
            w.probe_tick(&e, now);
            w.send_tick(&e, now);
            let expected = if reconnect { vec![] } else { vec![(0, 60)] };
            assert_eq!(notes_of(&w.sent, 0x90), expected);
            assert_eq!(notes_of(&w.sent, 0x80), expected);
            assert!(e.status().midi_playback.is_none());
        }
    }

    #[test]
    fn delayed_trajectory_notes_keep_their_owner_until_they_leave_or_are_stopped() {
        for (finished, stop, share) in [(false, true, false), (false, true, true), (true, true, true), (true, false, false)] {
            let e = offline();
            e.shutdown();
            let (tx, mut w, clock) = clocked_worker(&e);
            link_silent(&mut w);
            let t = clock.now();
            w.on_connected(&e, t);
            let mut spec = holding("delayed", &[(60, None)]);
            spec.duration_ms = 100;
            tx.send(Command::Play(runner(&spec, t), e.playback_epoch(), None)).unwrap();
            w.commands(&e, t);
            w.trajectory(&e, t);
            w.send_tick(&e, t);
            if finished {
                w.trajectory(&e, at_tick(t, 10));
                w.send_tick(&e, at_tick(t, 10));
            }
            let key = vec![(60, Some(1))];
            if share {
                tx.send(Command::Sustain { notes: key.clone(), velocity: 70, hold: Duration::from_secs(5) }).unwrap();
            }
            if stop {
                assert_eq!(e.stop_trajectory().as_deref(), Some("delayed"));
                tx.send(Command::StopTrajectory(e.playback_epoch())).unwrap();
            }
            w.commands(&e, at_tick(t, 11));
            assert!(notes_of(&w.sent, 0x90).is_empty());
            let now = t + crate::mode_probe::REPLY_TIMEOUT;
            w.probe_tick(&e, now);
            w.send_tick(&e, now);
            assert!(e.status().trajectory.is_none());
            let ons = notes_of(&w.sent, 0x90);
            if share {
                assert_eq!(ons, [(1, 60)]);
                assert!(w.sent.iter().any(|m| m[..] == [0x91, 60, 70]));
                assert!(notes_of(&w.sent, 0x80).is_empty());
                tx.send(Command::Release(key)).unwrap();
                w.commands(&e, now);
            } else if stop {
                assert!(ons.is_empty());
            } else {
                assert_eq!(ons, [(0, 60), (1, 60), (2, 60)]);
            }
            assert_eq!(notes_of(&w.sent, 0x80), ons);
        }
    }

    #[test]
    fn a_trajectorys_connect_backlog_survives_a_file_stop_and_obeys_its_own_stop() {
        let e = offline();
        e.shutdown();
        let (tx, mut w, clock) = clocked_worker(&e);
        link_silent(&mut w);
        let t = clock.now();
        w.on_connected(&e, t);
        let keys: Vec<_> = (48..78).map(|n| (n, Some(1))).collect();
        tx.send(Command::Play(runner(&holding("dense", &keys), t), e.playback_epoch(), None)).unwrap();
        w.commands(&e, t);
        w.trajectory(&e, t);
        w.send_tick(&e, t);
        tx.send(Command::StopSequence(e.playback_generation() + 1)).unwrap();
        w.commands(&e, at_tick(t, 1));
        let now = t + crate::mode_probe::REPLY_TIMEOUT;
        w.probe_tick(&e, now);
        w.send_tick(&e, now);
        let played = notes_of(&w.sent, 0x90);
        assert_eq!(played.len(), MAX_NOTE_MESSAGES_PER_TICK);
        assert_eq!(e.stop_trajectory().as_deref(), Some("dense"));
        tx.send(Command::StopTrajectory(e.playback_epoch())).unwrap();
        w.commands(&e, now);
        w.send_tick(&e, at_tick(now, 1));
        assert_eq!(notes_of(&w.sent, 0x90), played);
        assert_eq!(notes_of(&w.sent, 0x80), played);
    }

    /// Notes held at a connect go out when the mode probe gives up with no edit buffer read (a
    /// synth that sends no SysEx), with a warning that a hold could not be checked. A PANIC while
    /// they are held drops them, so no key sounds after it. Seen failing with the give-up not
    /// releasing them (the key never went out), and with the PANIC not dropping them (the key went
    /// out after All Notes Off).
    #[test]
    fn notes_held_at_a_connect_go_out_when_the_probe_gives_up_and_never_after_a_panic() {
        let fake = FakeSynth::new();
        fake.set_answer_reads(false);
        let e = offline();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake.clone()), ..Default::default() });
        let give_up = |w: &mut Worker, t0: Instant| {
            let step = w.probe.as_mut().and_then(|p| p.on_tick(t0 + crate::mode_probe::REPLY_TIMEOUT)).expect("the probe gives up");
            w.probe_step(&e, step);
            assert!(w.probe.is_none());
        };
        let t0 = Instant::now();
        w.on_connected(&e, t0);
        tx.send(Command::Audition { notes: vec![60], velocity: 100, hold: Duration::from_secs(5), panel: Some(0), swoop: None }).unwrap();
        w.commands(&e, t0);
        assert!(!w.sent.iter().any(|m| is_key_on(m, 60)), "held while the edit buffer is asked for");
        give_up(&mut w, t0);
        assert!(w.sent.iter().any(|m| is_key_on(m, 60)), "the key goes out once the probe gives up");

        let t1 = Instant::now();
        w.on_connected(&e, t1);
        let from = w.sent.len();
        tx.send(Command::Audition { notes: vec![62], velocity: 100, hold: Duration::from_secs(5), panel: Some(0), swoop: None }).unwrap();
        tx.send(Command::Panic(None)).unwrap();
        w.commands(&e, t1);
        give_up(&mut w, t1);
        assert!(!w.sent[from..].iter().any(|m| is_key_on(m, 62)), "no key after the PANIC: {:?}", &w.sent[from..]);
        e.shutdown();
    }

    /// The synth's edit buffer read at a connect becomes the live patch as one undo step,
    /// so a sound dialled on the synth is not overwritten, and the program slot and the virtual
    /// cables, which the synth does not hold, stay. A hold a killed process left on panel 2 is not
    /// adopted: the copy, the synth and the next dump all carry it clear. The next dump
    /// carries the 10-bit FINE the synth held. Seen failing with the adoption switched off (the
    /// live patch stayed Init and the connect sent Init's CCs over the dialled sound), and with
    /// the scrub switched off (the next dump carried the hold).
    #[test]
    fn the_edit_buffer_read_at_connect_is_adopted_as_one_undo_step_without_a_hold() {
        let mut synth = open_image(12, "Hand").with_attack_hold(1, true);
        synth.set_ten_bit(CcTarget::Panel(1), panel::SG_FINE, 301);
        let by_hand = synth.patch();
        let e = offline();
        let slot = ProgramSlot::new(0, 5);
        let cable = ps3300_core::cables::VirtualCable::new(ps3300_core::cables::JackId::Mg1Out(1), ps3300_core::cables::JackId::ExtFreqControl(2), "vibrato");
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch.metadata.program_slot = Some(slot);
            s.live_patch.virtual_cables.push(cable);
        });
        let before = e.live_patch();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, adopt_edit_buffer: true, ..Default::default() });
        let t0 = Instant::now();
        w.on_connected(&e, t0);
        let mut from = 0;
        let mut k = 0;
        while w.probe.is_some() {
            from = play_synth(&mut w, &mut synth, from);
            w.incoming(&e);
            k += 1;
            assert!(k < 20, "the probe ends: {:?}", w.sent);
        }
        assert!(e.status().mode_detected, "the probe read the synth");
        for k in 1..60 {
            w.send_tick(&e, at_tick(t0, k));
        }
        play_synth(&mut w, &mut synth, from);
        let live = e.live_patch();
        assert_eq!(live.diff(&by_hand).count(), 0, "the dialled sound is the live patch");
        assert_eq!(synth.patch().diff(&by_hand).count(), 0, "and nothing went over it on the synth");
        assert_eq!(live.metadata.name, "Hand");
        assert_eq!((live.metadata.program_slot, live.virtual_cables.len()), (Some(slot), 1), "the slot and the cable stay");
        assert_eq!(e.write(|s| s.undo()).as_deref(), Some("Edit buffer read at connect"));
        assert_eq!(e.live_patch(), before, "one undo step back to the patch before the connect");
        e.write(|s| s.redo());

        assert!((0..3).all(|p| !synth.attack_hold(p)), "the synth's hold is cleared");
        assert!(w.last_dump.as_ref().is_some_and(|i| (0..3).all(|p| !i.attack_hold(p))), "the copy carries none");
        let pots: [u16; 12] = std::array::from_fn(|k| 600 + 2 * k as u16);
        let t = at_tick(t0, 60);
        w.sequence = Some(SequencePlayer::new(pot_move(pots), t));
        w.sent.clear();
        w.sequence_tick(&e, t);
        w.send_tick(&e, t);
        let next = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("the move's dump").1;
        assert!((0..3).all(|p| !next.attack_hold(p)), "the next dump carries no hold");
        assert_eq!(next.ten_bit(CcTarget::Panel(1), panel::SG_FINE), Some(301), "and the synth's 10-bit FINE");
        drop(tx);
        e.shutdown();
    }

    /// The edit buffer as read keeps a hold the connect cleared (it is the bytes the synth sent),
    /// so no dump the engine builds on it may carry one: with the worker's copy gone (a program
    /// change sent as raw bytes clears it), SEND builds on the read, and its dump goes out with the
    /// hold clear. Seen failing with `edit_buffer_image` returning the read as is: the dump set
    /// CENTER's hold again.
    #[test]
    fn a_dump_built_on_the_edit_buffer_as_read_carries_no_hold() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let held = open_image(12, "Pad").with_attack_hold(1, true);
        e.write(|s| s.live_patch = held.patch());
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(15, &held), patch: held.patch(), received_at: Instant::now(), received_ms: 0 });
        w.last_dump = Some(held.with_attack_hold(1, false));
        tx.send(Command::Raw(vec![vec![0xCF, 3]])).unwrap();
        w.commands(&e, Instant::now());
        assert!(w.last_dump.is_none(), "a program change sent as given drops the copy");
        w.sent.clear();
        // What `Engine::send_current_dump` hands its worker, here this test's worker.
        tx.send(Command::CurrentDump(Box::new(e.edit_buffer_image_for_send()))).unwrap();
        w.commands(&e, Instant::now());
        let sent = w.sent.iter().find_map(|m| sysex::dump_image(m)).expect("SEND's dump").1;
        assert!((0..3).all(|p| !sent.attack_hold(p)), "no hold in the dump");
        assert_eq!(sent.name(), "Pad", "built on the edit buffer as read");
        e.shutdown();
    }

    /// The window opening takes the synth from the stdio bridge's headless engine, and the
    /// sound the agent made there survives. The headless engine sends each edit to the synth as it
    /// goes (here CENTER CUTOFF). The window's engine connects while the headless one still runs,
    /// as the app starts its engine before the bridge sees the window, reads the synth's edit
    /// buffer and adopts it; the headless engine's shutdown (`StdioBridge::stop_local`) then sends
    /// nothing that undoes it. Seen failing with the adoption off: the window's live patch kept
    /// Init's cutoff, and its connect sent that over the agent's sound.
    #[test]
    fn the_headless_engines_sound_survives_the_window_taking_the_synth() {
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut synth = open_image(12, "Old");
        let headless = offline();
        headless.write(|s| s.limiter.speaker_saver = false);
        let (htx, mut hw) = worker(&headless, layout);
        let t0 = Instant::now();
        for k in 0..60 {
            hw.send_tick(&headless, at_tick(t0, k));
        }
        let init = headless.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF);
        let agent = (init + 40) % 128;
        headless.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::DLPF_CUTOFF, agent));
        hw.send_tick(&headless, at_tick(t0, 60));
        let from_h = play_synth(&mut hw, &mut synth, 0);
        assert_eq!(synth.patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), agent, "the agent's edit is on the synth");

        let window = offline();
        window.write(|s| s.limiter.speaker_saver = false);
        assert_eq!(window.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), init);
        let (_wtx, rx) = mpsc::channel();
        let mut ww = Worker::new(Arc::downgrade(&window), rx, EngineConfig { midi_enabled: false, layout, adopt_edit_buffer: true, ..Default::default() });
        ww.on_connected(&window, t0);
        let mut from_w = 0;
        let mut k = 0;
        while ww.probe.is_some() {
            from_w = play_synth(&mut ww, &mut synth, from_w);
            ww.incoming(&window);
            k += 1;
            assert!(k < 20, "the probe ends: {:?}", ww.sent);
        }
        for k in 1..60 {
            ww.send_tick(&window, at_tick(t0, k));
        }
        play_synth(&mut ww, &mut synth, from_w);
        htx.send(Command::Shutdown).unwrap();
        assert!(!hw.commands(&headless, at_tick(t0, 61)));
        play_synth(&mut hw, &mut synth, from_h);
        assert_eq!(window.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), agent, "the window holds the agent's sound");
        assert_eq!(synth.patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), agent, "and the synth still sounds it");
        headless.shutdown();
        window.shutdown();
    }

    /// Drive a connect's mode probe to its end against `synth`, as the unit answers, from `from`
    /// in `w.sent`; returns where the next `play_synth` starts.
    fn run_probe(w: &mut Worker, e: &Engine, synth: &mut ProgramImage, mut from: usize) -> usize {
        let mut k = 0;
        while w.probe.is_some() {
            from = play_synth(w, synth, from);
            w.incoming(e);
            k += 1;
            assert!(k < 20, "the probe ends: {:?}", w.sent);
        }
        from
    }

    /// The port open blocks (1.4 and 2.8 s on the unit), and the connect it leads to is
    /// timed from the worker's clock as the tick takes the open port, not from a clock read before
    /// it. Here the scan began, and its open returned, longer than the mode probe's whole reply
    /// wait before the tick took the port: the probe still waits for its reply at the scan's start
    /// and at the next tick, reads the synth, and the MIDI mode is detected. The scan runs with the
    /// port list and the open given, its clock readings set back by more than the reply wait, as an
    /// open that blocked that long (or a result that waited that long for a tick) leaves them. Seen
    /// failing with `open_port` passing the scan's clock to `on_connected`: the probe gave up at
    /// the next tick, before its reply was read. Seen failing again with the scan
    /// on its own thread and `open_port` passing the open's return, read on that thread.
    #[test]
    fn a_port_open_slower_than_the_reply_wait_leaves_the_probe_its_whole_wait() {
        let mut synth = open_image(12, "Pad");
        let e = offline();
        let (_tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, ..Default::default() });
        // The scan's start and its open's return both this far back, as a slow open leaves them.
        let open_took = crate::mode_probe::REPLY_TIMEOUT + Duration::from_millis(500);
        let scan_began = Instant::now().checked_sub(open_took).expect("the clock reaches back past one open");
        w.scan_with(&e, scan_began, Vec::new, || true);
        assert!(w.probe.is_some(), "the connect started the mode probe");
        assert_eq!(w.probe.as_mut().and_then(|p| p.on_tick(scan_began)), None, "the probe waits at the scan's tick");
        assert_eq!(w.probe.as_mut().and_then(|p| p.on_tick(Instant::now())), None, "and at the next tick, for its reply");
        run_probe(&mut w, &e, &mut synth, 0);
        assert!(e.status().mode_detected, "the probe read the synth's MIDI mode");
        assert!(w.last_dump.is_some(), "and its edit buffer, which the connect's scrub reads");
        e.shutdown();
    }

    /// The adoption at a connect takes the worker's one copy of the synth's edit
    /// buffer, which follows every CC since the probe's first read, not that first read. A knob
    /// turned on the synth while the probe runs (CENTER CUTOFF) is the live patch's after the
    /// connect and stays on the synth, and the program slot and the virtual cable, which the synth
    /// does not hold, stay, all in one undo step. Seen failing with the probe's first read adopted
    /// (the knob went back to its old value), and with the adoption reverted to its first
    /// form, `load_patch` of the probe's first read (the knob, the slot and the cable went).
    #[test]
    fn a_knob_turned_during_the_connect_read_is_adopted_with_the_slot_and_cables() {
        let mut synth = open_image(12, "Hand");
        let e = offline();
        let slot = ProgramSlot::new(0, 5);
        let cable = ps3300_core::cables::VirtualCable::new(ps3300_core::cables::JackId::Mg1Out(1), ps3300_core::cables::JackId::ExtFreqControl(2), "vibrato");
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch.metadata.program_slot = Some(slot);
            s.live_patch.virtual_cables.push(cable);
        });
        let before = e.live_patch();
        let (_tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, adopt_edit_buffer: true, ..Default::default() });
        let t0 = Instant::now();
        w.on_connected(&e, t0);
        let from = play_synth(&mut w, &mut synth, 0);
        w.incoming(&e);
        assert!(w.probe.is_some() && w.last_dump.is_some(), "the first read is in and the probe asks again");
        let knob = (synth.patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF) + 50) % 128;
        synth.set_cc(CcTarget::Panel(1), panel::DLPF_CUTOFF, knob);
        w.incoming_tx.send((Instant::now(), vec![0xB1, panel::DLPF_CUTOFF, knob])).unwrap();
        let from = run_probe(&mut w, &e, &mut synth, from);
        for k in 1..60 {
            w.send_tick(&e, at_tick(t0, k));
        }
        play_synth(&mut w, &mut synth, from);
        let live = e.live_patch();
        assert_eq!(live.get(CcTarget::Panel(1), panel::DLPF_CUTOFF), knob, "the knob turned during the read is the live patch's");
        assert_eq!(synth.patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF), knob, "and the synth keeps it");
        assert_eq!(live.diff(&synth.patch()).count(), 0, "the live patch is the synth's sound");
        assert_eq!((live.metadata.program_slot, live.virtual_cables.len()), (Some(slot), 1), "the slot and the cable stay");
        assert_eq!(e.write(|s| s.undo()).as_deref(), Some("Edit buffer read at connect"));
        let mut followed = before;
        followed.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, knob);
        assert_eq!(e.live_patch(), followed, "one undo step back to the patch before the connect, which took the knob as it came");
        e.shutdown();
    }

    #[test]
    fn changing_layout_mid_release_cancels_unsent_attacks_but_keeps_the_old_channels_releases() {
        for (multi_channel, next_mode, first_reply) in [(false, None, true), (false, None, false), (true, Some(false), true), (false, Some(true), false)] {
            let e = offline();
            e.shutdown();
            let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel });
            link_silent(&mut w);
            let t = Instant::now();
            w.on_connected(&e, t);
            let keys: Vec<_> = (48..78).collect();
            tx.send(Command::Audition { notes: keys.clone(), velocity: 100, hold: Duration::from_secs(5), panel: Some(1), swoop: None }).unwrap();
            w.commands(&e, t);
            let now = if first_reply { t } else { t + crate::mode_probe::REPLY_TIMEOUT };
            if first_reply {
                reply_now(&e, &mut w, &open_image(12, "First"));
            } else {
                w.probe_tick(&e, now);
            }
            assert_eq!(w.probe.is_some(), first_reply);
            let attack = |m: &[u8]| matches!(m, [s, _, v] if s & 0xf0 == 0x90 && *v > 0);
            let played: Vec<_> = w.sent.iter().filter(|m| attack(m)).map(|m| m[1]).collect();
            assert_eq!(played, keys[..MAX_NOTE_MESSAGES_PER_TICK]);
            assert_eq!(w.notes_released.len(), keys.len() - played.len());

            // A timed send joins the backlog. A zero-velocity Note On is also a release.
            let (sent, answer) = mpsc::channel();
            tx.send(Command::Timed { msgs: vec![vec![0x92, 81, 100], vec![0x92, 82, 0]], sent }).unwrap();
            w.commands(&e, now);
            assert!(answer.try_recv().is_err());
            let before = w.sent.len();
            if let Some(mode) = next_mode {
                w.set_multi_channel(&e, mode);
            } else {
                w.set_global_channel(&e, 7);
            }
            for tick in 1..=4 {
                w.send_tick(&e, at_tick(now, tick));
            }
            let after = &w.sent[before..];
            assert!(!after.iter().any(|m| attack(m)), "an unsent attack escaped the old route");
            let old_off = if multi_channel { 0x81 } else { 0x80 };
            for key in played {
                assert!(after.iter().any(|m| m[..] == [old_off, key, 0]), "key {key} was left on");
            }
            assert!(after.iter().any(|m| m[..] == [0x92, 82, 0]));
            assert!(w.notes_released.is_empty());
            assert!(answer.try_recv().unwrap().is_err(), "a partial send must not report success");
        }
    }

    #[test]
    fn changing_global_then_panicking_in_one_wake_releases_keys_outside_the_new_panic_channels() {
        let e = offline();
        e.shutdown();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: false });
        link_silent(&mut w);
        let t = Instant::now();
        w.on_connected(&e, t);
        tx.send(Command::Audition { notes: (40..70).collect(), velocity: 77, hold: Duration::from_secs(8), panel: Some(0), swoop: None }).unwrap();
        w.commands(&e, t);
        let now = t + crate::mode_probe::REPLY_TIMEOUT;
        w.probe_tick(&e, now);
        let played: Vec<_> = w.sent.iter().filter(|m| m[0] == 0x9f).map(|m| m[1]).collect();
        assert_eq!(played.len(), MAX_NOTE_MESSAGES_PER_TICK);
        let before = w.sent.len();
        // Repeated offs must not turn a layout change into an unbounded wire burst.
        tx.send(Command::Raw(vec![vec![0x8f, 40, 0]; 512])).unwrap();
        tx.send(Command::SetGlobalChannel(7)).unwrap();
        tx.send(Command::Panic(None)).unwrap();
        w.commands(&e, now);
        let after = &w.sent[before..];
        assert!(!after.iter().any(|m| m[0] == 0x9f));
        for key in played {
            assert_eq!(after.iter().filter(|m| m[..] == [0x8f, key, 0]).count(), 1, "release for key {key}");
        }
    }

    /// Notes held at a connect leave at most `MAX_NOTE_MESSAGES_PER_TICK` a tick once the
    /// hold ends, in the order they were asked for: one tick's budget at the release, none more from
    /// that tick's send, the rest at the next tick, and a key asked for meanwhile after them. Seen
    /// failing with `release_held_notes` wiring every held message at once: all 30 left at the
    /// release.
    #[test]
    fn notes_held_at_a_connect_leave_within_the_tick_note_budget_in_order() {
        let fake = FakeSynth::new();
        fake.set_answer_reads(false);
        let e = offline();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake), ..Default::default() });
        let ons = |w: &Worker| -> Vec<u8> { w.sent.iter().filter(|m| m.len() == 3 && m[0] == 0x90 && m[2] > 0).map(|m| m[1]).collect() };
        let t0 = Instant::now();
        w.on_connected(&e, t0);
        let keys: Vec<u8> = (40..70).collect();
        assert!(keys.len() > MAX_NOTE_MESSAGES_PER_TICK);
        tx.send(Command::Audition { notes: keys.clone(), velocity: 100, hold: Duration::from_secs(5), panel: Some(0), swoop: None }).unwrap();
        w.commands(&e, t0);
        assert!(ons(&w).is_empty(), "held while the edit buffer is asked for");
        let step = w.probe.as_mut().and_then(|p| p.on_tick(t0 + crate::mode_probe::REPLY_TIMEOUT)).expect("the probe gives up");
        w.probe_step(&e, step);
        assert_eq!(ons(&w), keys[..MAX_NOTE_MESSAGES_PER_TICK], "one tick's budget goes at the release, in order");
        w.send_tick(&e, t0);
        assert_eq!(ons(&w).len(), MAX_NOTE_MESSAGES_PER_TICK, "and the release's tick sends no more");
        let t1 = at_tick(t0, 1);
        tx.send(Command::Audition { notes: vec![80], velocity: 100, hold: Duration::from_secs(5), panel: Some(0), swoop: None }).unwrap();
        w.commands(&e, t1);
        w.send_tick(&e, t1);
        let mut want = keys;
        want.push(80);
        assert_eq!(ons(&w), want, "the rest at the next tick, and the key asked for since after them");
        e.shutdown();
    }

    /// The CCs of `after` that `before` does not hold, as the scheduler stages them.
    fn ccs_to_send(before: &HardwarePatch, after: &HardwarePatch) -> Vec<(u8, u8, u8)> {
        let had: std::collections::HashSet<(u8, u8, u8)> = before.implemented_ccs().collect();
        after.implemented_ccs().filter(|c| !had.contains(c)).collect()
    }

    /// Which of `want` the engine's flush log shows sent with their values.
    fn ccs_sent(e: &Engine, want: &[(u8, u8, u8)]) -> usize {
        let log = e.cc_sent.lock().unwrap_or_else(|p| p.into_inner());
        want.iter().filter(|&&(ch, cc, v)| log[usize::from(ch)][usize::from(cc)].is_some_and(|(sent, _)| sent == v)).count()
    }

    /// A shutdown sends every edit the synth does not have, a tick's budget at a time, not
    /// one tick's budget with the rest dropped: a whole program loaded just before the stop reaches
    /// the synth before the worker lets go. The bound fits a whole patch in single-channel mode,
    /// where a panel CC costs three messages, and leaves the release half of a stop's wait. Seen
    /// failing with the shutdown sending one flush: 35 of the 137 CCs went out.
    #[test]
    fn a_shutdown_sends_every_edit_across_ticks_within_its_bound() {
        let single = WireLayout { global_channel: 15, multi_channel: false };
        let (whole, budget) = (HardwarePatch::default().implemented_ccs().count(), crate::scheduler::tick_budget(&single));
        let ticks = u32::try_from(whole.div_ceil(budget)).unwrap();
        assert!(TICK * ticks < STOP_FLUSH_WAIT && STOP_FLUSH_WAIT * 2 <= WORKER_STOP_WAIT, "{whole} CCs at {budget} a tick");
        let fake = FakeSynth::new();
        let e = offline();
        e.write(|s| s.limiter.speaker_saver = false);
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake), ..Default::default() });
        let t = Instant::now();
        for _ in 0..60 {
            w.send_tick(&e, t);
        }
        let before = e.live_patch();
        e.write(|s| {
            s.load_patch("Loaded", open_image(12, "Loaded").patch());
        });
        let want = ccs_to_send(&before, &e.live_patch());
        assert!(want.len() > crate::scheduler::MAX_PER_TICK, "{} CCs differ", want.len());
        tx.send(Command::Shutdown).unwrap();
        let asked = Instant::now();
        assert!(!w.commands(&e, t), "the worker ends");
        let took = asked.elapsed();
        assert_eq!(ccs_sent(&e, &want), want.len(), "every edit went out before the worker ended ({} differed)", want.len());
        let flushes = u32::try_from(want.len().div_ceil(crate::scheduler::MAX_PER_TICK)).unwrap();
        assert!(took >= TICK * (flushes - 1), "a tick's budget at a time, {flushes} flushes: {took:?}");
        e.shutdown();
    }

    /// Stops that come while the shutdown's flush runs. A second shutdown and a
    /// signal's stop of every engine both wait for the one worker end, which comes with every edit
    /// out and the release after it (the held key's note-off and All Notes Off), inside the stop's
    /// wait. Single-channel mode, so the flush spans ticks long enough for the stops to land in it.
    /// Seen failing with the shutdown sending one flush: the stops returned with edits unsent.
    #[test]
    fn stops_that_come_during_the_shutdown_flush_wait_for_every_edit_and_the_release() {
        let fake = FakeSynth::new();
        let layout = WireLayout { global_channel: 15, multi_channel: false };
        let e = Engine::start(EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake.clone()), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        e.write(|s| s.limiter.speaker_saver = false);
        e.sustain(&[(60, Some(0))], 90, 10_000).unwrap();
        let key = |m: &[u8], status: u8| m.len() == 3 && m[0] & 0xF0 == status && m[1] == 60;
        assert!(wait_until(|| fake.received().iter().any(|m| key(m, 0x90)), 1000), "the note went out");
        // The worker waits in its commands, so no tick sends the program before the shutdown does.
        e.command(Command::Fault(TestFault::Block(Duration::from_millis(100)))).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let before = e.live_patch();
        e.write(|s| {
            s.load_patch("Loaded", open_image(12, "Loaded").patch());
        });
        let want = ccs_to_send(&before, &e.live_patch());
        let from = fake.received().len();
        let first = std::thread::spawn({
            let e = e.clone();
            move || e.shutdown()
        });
        let started = Instant::now();
        while ccs_sent(&e, &want) == 0 && started.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let at_stop = ccs_sent(&e, &want);
        assert!(at_stop > 0 && at_stop < want.len(), "the stops come mid-flush: {at_stop} of {} sent", want.len());
        let registered = [Registered { engine: Arc::downgrade(&e), life: e.life.clone() }];
        let sigterm = std::thread::spawn(move || stop_registered(&registered, WORKER_STOP_WAIT));
        let second = e.shutdown();
        assert_eq!(ccs_sent(&e, &want), want.len(), "every edit went out ({} differed)", want.len());
        assert_eq!(sigterm.join().unwrap(), (1, 1), "the signal's stop saw the worker end");
        assert!(second && first.join().unwrap(), "both shutdowns saw it end");
        let got = fake.received_since(from);
        assert!(got.iter().any(|m| key(m, 0x80)) && got.iter().any(|m| m[..] == [0xB0, 123, 0]), "the release came: {got:?}");
        let last_cc = e.cc_sent.lock().unwrap_or_else(|p| p.into_inner()).iter().flatten().flatten().map(|&(_, at)| at).max().unwrap();
        let all_off = fake.received_timed().into_iter().filter(|(_, m)| m[..] == [0xB0, 123, 0]).map(|(at, _)| at).max().unwrap();
        assert!(all_off >= last_cc, "All Notes Off after the last edit");
    }

    /// A MIDI lock path of the test's own, in a fresh folder named by `tag`, so the handover record
    /// beside it is never the real one.
    fn own_lock(tag: &str) -> std::path::PathBuf {
        let dir = ps3300_core::test_dir::fresh(&format!("handover-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("midi.lock")
    }

    /// The warn and error lines logged on this thread while the guard lives; with the flag set,
    /// the lines of every level.
    ///
    /// It holds a second dispatch registered beside its own. With one dispatch registered, tracing
    /// (tracing-core 0.1.36, `Rebuilder::JustOne`) takes a new callsite's interest from the default
    /// of whichever thread meets the callsite first, so the worker thread of a test running beside
    /// this one, which has no subscriber, would turn the callsite off for this thread too.
    #[derive(Clone)]
    pub(crate) struct WarnLines {
        lines: Arc<Mutex<Vec<String>>>,
        every_level: bool,
        /// The second dispatch, held only to stay registered.
        _beside: tracing::Dispatch,
    }

    impl WarnLines {
        pub(crate) fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
            Self::capture_at(false)
        }

        /// As `capture`, keeping the info and debug lines too.
        fn capture_every_level() -> (Self, tracing::subscriber::DefaultGuard) {
            Self::capture_at(true)
        }

        fn capture_at(every_level: bool) -> (Self, tracing::subscriber::DefaultGuard) {
            let _beside = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
            let lines = Self { lines: Arc::default(), every_level, _beside };
            let guard = tracing::subscriber::set_default(lines.clone());
            (lines, guard)
        }

        pub(crate) fn lines(&self) -> Vec<String> {
            self.lines.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }
    }

    impl tracing::Subscriber for WarnLines {
        fn enabled(&self, m: &tracing::Metadata<'_>) -> bool {
            self.every_level || matches!(*m.level(), tracing::Level::WARN | tracing::Level::ERROR)
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, e: &tracing::Event<'_>) {
            struct Message(String);
            impl tracing::field::Visit for Message {
                fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                    if f.name() == "message" {
                        self.0 = format!("{v:?}");
                    }
                }
            }
            let mut m = Message(String::new());
            e.record(&mut m);
            self.lines.lock().unwrap_or_else(|e| e.into_inner()).push(m.0);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// A handover record whose cord holds a key this build does not take (one a newer build
    /// wrote) is used with that key dropped, and one warn line names it by its JSON path; the
    /// record is still read once and removed. Seen failing with the strict read back in
    /// `take_handover`: the whole record was refused, so the connect kept its own name and cables.
    #[test]
    fn a_handover_record_with_a_cord_key_this_build_lacks_is_used_with_a_warn() {
        use ps3300_core::cables::{JackId, VirtualCable};
        let lock = own_lock("newer-cord");
        let mut patch = HardwarePatch::default();
        patch.metadata.name = "Agent".into();
        patch.virtual_cables.push(VirtualCable::new(JackId::Mg2Out(1), JackId::ExtPwmControl(2), "slow PWM"));
        let mut record = serde_json::to_value(&patch).unwrap();
        record["virtual_cables"][0]["length_cm"] = serde_json::json!(30);
        std::fs::write(handover_path(&lock), record.to_string()).unwrap();
        let e = offline();
        let (_tx, rx) = mpsc::channel();
        let w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: true, midi_lock: lock.clone(), ..Default::default() });
        let (lines, guard) = WarnLines::capture();
        let taken = w.take_handover();
        drop(guard);
        let taken = taken.expect("the record is used");
        assert_eq!((taken.metadata.name.as_str(), &taken.virtual_cables), ("Agent", &patch.virtual_cables), "the name and the cord, less the key");
        let warned: Vec<String> = lines.lines().into_iter().filter(|l| l.contains("virtual_cables[0].length_cm dropped")).collect();
        assert_eq!(warned.len(), 1, "{:?}", lines.lines());
        assert!(!handover_path(&lock).exists(), "read once and removed");
        e.shutdown();
        let _ = std::fs::remove_dir_all(lock.parent().unwrap());
    }

    /// A handover record whose bytes are not text (a name cut inside a character) is not used, as
    /// a JSON read of the bytes refuses it, and a warn line says why; it is not read with the bad
    /// bytes replaced, which would hand the next connect a name no process wrote. Seen failing with the
    /// record read through `String::from_utf8_lossy`: the record was used.
    #[test]
    fn a_handover_record_that_is_not_text_is_not_used() {
        let lock = own_lock("not-text");
        let mut patch = HardwarePatch::default();
        patch.metadata.name = "Agent".into();
        let mut bytes = serde_json::to_vec(&patch).unwrap();
        let at = bytes.windows(5).position(|w| w == b"Agent").unwrap();
        bytes[at] = 0xC3;
        std::fs::write(handover_path(&lock), &bytes).unwrap();
        let e = offline();
        let (_tx, rx) = mpsc::channel();
        let w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: true, midi_lock: lock.clone(), ..Default::default() });
        let (lines, guard) = WarnLines::capture();
        let taken = w.take_handover();
        drop(guard);
        assert!(taken.is_none(), "{:?}", taken.map(|p| p.metadata.name));
        assert!(lines.lines().iter().any(|l| l.contains("not used")), "{:?}", lines.lines());
        assert!(!handover_path(&lock).exists(), "read once and removed");
        e.shutdown();
        let _ = std::fs::remove_dir_all(lock.parent().unwrap());
    }

    /// Where the handover schema stops being whole (`handover_schema`): a patch takes a key it does
    /// not know in every object it writes, and only a cord refuses one. A patch that comes to hold
    /// another closed type fails here, and the schema must name that type too.
    #[test]
    fn a_handover_patch_is_open_but_for_its_cords() {
        use ps3300_core::cables::{JackId, VirtualCable};
        let mut patch = HardwarePatch::default();
        patch.metadata.program_slot = Some(ProgramSlot::new(2, 3));
        patch.virtual_cables.push(VirtualCable::new(JackId::Mg2Out(1), JackId::ExtPwmControl(2), "slow PWM"));
        let written = serde_json::to_value(&patch).unwrap();
        fn objects(v: &serde_json::Value, at: String, out: &mut Vec<String>) {
            match v {
                serde_json::Value::Object(m) => {
                    out.push(at.clone());
                    for (k, x) in m {
                        objects(x, format!("{at}/{k}"), out);
                    }
                }
                serde_json::Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| objects(x, format!("{at}/{i}"), out)),
                _ => {}
            }
        }
        let mut paths = Vec::new();
        objects(&written, String::new(), &mut paths);
        assert!(paths.len() >= 4, "the top, the metadata, the slot and the cord: {paths:?}");
        for at in paths {
            let mut v = written.clone();
            v.pointer_mut(&at).and_then(serde_json::Value::as_object_mut).unwrap().insert("zz_new".into(), serde_json::json!(1));
            let read = serde_json::from_value::<HardwarePatch>(v);
            assert_eq!(read.is_err(), at.starts_with("/virtual_cables/"), "{at:?}: {read:?}");
        }
    }

    /// The stdio bridge's headless engine as it drives the synth: MIDI asked for on `lock`, a synth
    /// linked (the test stand-in, so `leave_handover` sees one), its sound sent and played on
    /// `synth`, then named "Agent", with a cable, in slot 2-3. Returns the engine, its worker and
    /// its command sender. Global channel 1, where `play_synth` routes the mixer's CCs by number.
    fn agent_engine(lock: &std::path::Path, synth: &mut ProgramImage) -> (Arc<Engine>, Worker, Sender<Command>) {
        let headless = offline();
        headless.write(|s| s.limiter.speaker_saver = false);
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 0, multi_channel: true };
        let config = EngineConfig { midi_enabled: true, midi_lock: lock.to_path_buf(), layout, fake_synth: Some(FakeSynth::new()), ..Default::default() };
        let mut hw = Worker::new(Arc::downgrade(&headless), rx, config);
        let cutoff = (headless.live_patch().get(CcTarget::Panel(1), panel::DLPF_CUTOFF) + 40) % 128;
        let cable = ps3300_core::cables::VirtualCable::new(ps3300_core::cables::JackId::Mg1Out(1), ps3300_core::cables::JackId::ExtFreqControl(2), "vibrato");
        headless.write(|s| {
            s.set_cc_live(CcTarget::Panel(1), panel::DLPF_CUTOFF, cutoff);
            s.live_patch.metadata.name = "Agent".into();
            s.live_patch.metadata.program_slot = Some(ProgramSlot::new(2, 3));
            s.live_patch.virtual_cables.push(cable);
        });
        let t0 = Instant::now();
        for k in 0..60 {
            hw.send_tick(&headless, at_tick(t0, k));
        }
        play_synth(&mut hw, synth, 0);
        (headless, hw, tx)
    }

    /// Test ports for the scan's thread: the list runs `listing` on the engine `e` once, at the
    /// first scan, and lists no port; the open opens one with no port behind it.
    fn listing_ports(e: &Arc<Engine>, listing: impl FnOnce(&Engine) + Send + 'static) -> PortAccess {
        let (engine, hook) = (Arc::downgrade(e), Mutex::new(Some(listing)));
        PortAccess {
            list: Arc::new(move || {
                let f = hook.lock().unwrap().take();
                if let (Some(f), Some(e)) = (f, engine.upgrade()) {
                    f(&e);
                }
                Vec::new()
            }),
            open: Arc::new(|_, _| Some(Opened::Pretend)),
        }
    }

    /// Run the scan part of grid ticks at `now` until the scan asked for has been taken.
    fn take_the_scan(w: &mut Worker, e: &Engine, now: Instant) {
        assert!(w.scanning.is_some(), "a scan was asked for");
        assert!(
            wait_until(
                || {
                    w.take_scans(e, now);
                    w.scanning.is_none()
                },
                3000
            ),
            "the scan's thread answered"
        );
    }

    /// The window's engine connecting to `synth` through the scan's own path, the scan's thread
    /// included, with the port list and the open given: MIDI asked for on `lock`, adopting the
    /// edit buffer. `taking` runs as the tick takes the MIDI lock, `listing` while the scan's
    /// thread lists the ports, `during` while the probe reads the synth.
    fn window_connects(
        lock: &std::path::Path,
        synth: &mut ProgramImage,
        taking: impl FnOnce(&Engine),
        listing: impl FnOnce(&Engine) + Send + 'static,
        during: impl FnOnce(&Engine),
    ) -> (Arc<Engine>, Worker) {
        let window = offline();
        window.write(|s| s.limiter.speaker_saver = false);
        let (_tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 0, multi_channel: true };
        let ports = Some(listing_ports(&window, listing));
        let config = EngineConfig { midi_enabled: true, midi_lock: lock.to_path_buf(), layout, adopt_edit_buffer: true, ports, ..Default::default() };
        let mut ww = Worker::new(Arc::downgrade(&window), rx, config);
        let t0 = Instant::now();
        ww.scan_tick_with(&window, t0, |e, now| {
            taking(e);
            e.may_open_midi(now)
        });
        take_the_scan(&mut ww, &window, t0);
        let from = play_synth(&mut ww, synth, 0);
        ww.incoming(&window);
        during(&window);
        let from = run_probe(&mut ww, &window, synth, from);
        for k in 1..60 {
            ww.send_tick(&window, at_tick(t0, k));
        }
        play_synth(&mut ww, synth, from);
        (window, ww)
    }

    /// The handover: the bridge's headless engine stops (`StdioBridge::stop_local` shuts it
    /// down) and leaves its live patch beside the MIDI lock; the window, connecting after it took
    /// the lock, adopts the synth's sound with the headless engine's name, virtual cable and program
    /// slot, which the synth does not hold. The record serves that one connect. Seen failing with
    /// `leave_handover` returning at once: the headless engine left no record.
    #[test]
    fn the_window_takes_the_headless_engines_name_cables_and_slot_at_handover() {
        let lock = own_lock("taken");
        let mut synth = open_image(12, "Old");
        let (headless, mut hw, htx) = agent_engine(&lock, &mut synth);
        let agent = headless.live_patch();
        htx.send(Command::Shutdown).unwrap();
        assert!(!hw.commands(&headless, Instant::now()));
        assert!(handover_path(&lock).exists(), "the headless engine left its patch");

        let (window, _ww) = window_connects(&lock, &mut synth, |_| {}, |_| {}, |_| {});
        let live = window.live_patch();
        assert_eq!(live.metadata.name, "Agent", "the name comes with the sound");
        let jacks = |p: &HardwarePatch| p.virtual_cables.iter().map(|c| format!("{:?} {:?} {}", c.from, c.to, c.purpose)).collect::<Vec<_>>();
        assert_eq!((live.metadata.program_slot, jacks(&live)), (agent.metadata.program_slot, jacks(&agent)), "and the slot and the cable");
        assert!(live.same_sound(&agent) && synth.patch().same_sound(&agent), "the agent's sound, on the window and the synth");
        assert!(!handover_path(&lock).exists(), "the record served this connect only");
        headless.shutdown();
        window.shutdown();
    }

    /// A record whose sound the synth no longer holds (a knob turned on the synth after the
    /// headless engine stopped) is not used: the window adopts what the synth holds, with its own
    /// slot and cables and the synth's name. Seen failing with the sound check in
    /// `adopt_at_connect` switched off: the window took "Agent" and its cable over a sound that was
    /// not the agent's.
    #[test]
    fn a_handover_record_the_synth_no_longer_matches_is_not_used() {
        let lock = own_lock("stale");
        let mut synth = open_image(12, "Old");
        let (headless, mut hw, htx) = agent_engine(&lock, &mut synth);
        htx.send(Command::Shutdown).unwrap();
        assert!(!hw.commands(&headless, Instant::now()));
        let turned = (synth.patch().get(CcTarget::Panel(0), panel::DLPF_PEAK) + 30) % 128;
        synth.set_cc(CcTarget::Panel(0), panel::DLPF_PEAK, turned);

        let (window, _ww) = window_connects(&lock, &mut synth, |_| {}, |_| {}, |_| {});
        let live = window.live_patch();
        assert_eq!(live.get(CcTarget::Panel(0), panel::DLPF_PEAK), turned, "the synth's sound");
        assert_ne!(live.metadata.name, "Agent");
        assert!(live.virtual_cables.is_empty() && live.metadata.program_slot.is_none(), "the window's own cables and slot: {:?}", live.metadata);
        headless.shutdown();
        window.shutdown();
    }

    /// An edit that reaches the window while its connect reads the synth (a call the
    /// bridge forwarded the moment the window took the synth) is kept over the synth's value, goes
    /// to the synth, and the rest of the synth's sound is adopted. Seen failing with the edits since
    /// `connect_baseline` not put back: the adoption overwrote the edit and the synth never got it.
    #[test]
    fn an_edit_made_while_the_window_reads_the_synth_is_kept() {
        let lock = own_lock("during");
        let mut synth = open_image(12, "Old");
        let old_peak = synth.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK);
        let edit = (old_peak + 33) % 128;
        let (window, _ww) = window_connects(&lock, &mut synth, |_| {}, |_| {}, |w| {
            w.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::DLPF_PEAK, edit));
        });
        let live = window.live_patch();
        assert_eq!(live.get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "the edit is kept");
        assert_eq!(synth.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "and sent to the synth");
        let mut rest = synth.patch();
        rest.set(CcTarget::Panel(2), panel::DLPF_PEAK, edit);
        assert!(live.same_sound(&rest), "the rest is the synth's sound");
        window.shutdown();
    }

    /// The window's worker takes the MIDI lock in the tick that asks for its scan, and from
    /// then `/health` names no refusal, so the bridge forwards its calls. An edit that reaches the
    /// window while the scan's thread lists the ports (CoreMIDI's listing, before the port opens)
    /// comes after the connect began: it is kept over the synth's value and sent to the synth. Seen
    /// failing with the baseline noted after the listing (`let baseline` below `let ports = list()`
    /// in the old `scan_with`), and again with the scan on its own thread and the baseline noted as
    /// the tick takes the result (`ask_scan` given `None`): the adoption put the synth's value back
    /// over the edit.
    #[test]
    fn an_edit_made_while_the_scan_lists_the_ports_is_kept() {
        let lock = own_lock("listing");
        let mut synth = open_image(12, "Old");
        let edit = (synth.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK) + 33) % 128;
        let (window, _ww) = window_connects(
            &lock,
            &mut synth,
            |_| {},
            move |w| {
                w.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::DLPF_PEAK, edit));
            },
            |_| {},
        );
        assert_eq!(window.live_patch().get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "the edit is kept");
        assert_eq!(synth.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "and sent to the synth");
        window.shutdown();
    }

    /// The live patch is noted before the tick takes the MIDI lock. An edit that comes between the
    /// take and the port scan (a call the bridge forwards the moment `/health` names no refusal)
    /// therefore counts as newer: it is kept over the synth's value and sent to the synth. Seen
    /// failing with the note made after the take (`let baseline` below `may_open` in
    /// `scan_tick_with`): the connect put the synth's value back over the edit.
    #[test]
    fn an_edit_made_between_the_lock_take_and_the_scan_is_kept() {
        let lock = own_lock("taking");
        let mut synth = open_image(12, "Old");
        let edit = (synth.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK) + 33) % 128;
        let (window, _ww) = window_connects(
            &lock,
            &mut synth,
            |w| {
                w.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::DLPF_PEAK, edit));
            },
            |_| {},
            |_| {},
        );
        assert_eq!(window.live_patch().get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "the edit is kept");
        assert_eq!(synth.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "and sent to the synth");
        window.shutdown();
    }

    /// A handover record serves the next connect only, whether or not that connect reads
    /// the synth. Here the synth does not answer the first connect's probe, which gives up: the
    /// record is gone with it, and the next connect, which reads the agent's sound still on the
    /// synth, keeps the window's own name, cables and slot. Seen failing with the record taken when
    /// the probe reads the synth (`take_handover` in `probe_step`'s detected arm, not in
    /// `on_connected`): it stayed on disk after the probe gave up.
    #[test]
    fn a_handover_record_is_dropped_when_the_connects_probe_gives_up() {
        let lock = own_lock("gaveup");
        let mut synth = open_image(12, "Old");
        let (headless, mut hw, htx) = agent_engine(&lock, &mut synth);
        htx.send(Command::Shutdown).unwrap();
        assert!(!hw.commands(&headless, Instant::now()));
        assert!(handover_path(&lock).exists(), "the headless engine left its patch");

        let window = offline();
        window.write(|s| s.limiter.speaker_saver = false);
        let (_tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 0, multi_channel: true };
        let config = EngineConfig { midi_enabled: true, midi_lock: lock.clone(), layout, adopt_edit_buffer: true, ..Default::default() };
        let mut ww = Worker::new(Arc::downgrade(&window), rx, config);
        ww.scan_with(&window, Instant::now(), Vec::new, || true);
        let step = ww.probe.as_mut().and_then(|p| p.on_tick(Instant::now() + crate::mode_probe::REPLY_TIMEOUT)).expect("no reply: the probe gives up");
        ww.probe_step(&window, step);
        assert!(!handover_path(&lock).exists(), "the connect took the record and dropped it with its probe");

        let from = ww.sent.len();
        ww.scan_with(&window, Instant::now(), Vec::new, || true);
        run_probe(&mut ww, &window, &mut synth, from);
        let live = window.live_patch();
        assert!(window.status().mode_detected, "the second connect read the synth");
        assert_ne!(live.metadata.name, "Agent", "with no record, not the agent's name");
        assert!(live.virtual_cables.is_empty() && live.metadata.program_slot.is_none(), "the window's own cables and slot: {:?}", live.metadata);
        headless.shutdown();
        window.shutdown();
    }

    /// A field edited while the shutdown's flush runs (a call still running on
    /// the engine) goes out before the worker ends: each pass reads the live patch again.
    /// Single-channel mode, so the flush spans ticks long enough for the edit to land in it. Seen
    /// failing with the shutdown sending one flush (`flush_for_stop`'s loop cut to one
    /// `self.flush`): the edit never went out.
    #[test]
    fn an_edit_made_during_the_shutdown_flush_goes_out() {
        let fake = FakeSynth::new();
        let layout = WireLayout { global_channel: 15, multi_channel: false };
        let e = Engine::start(EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        e.write(|s| s.limiter.speaker_saver = false);
        let whole: Vec<(u8, u8, u8)> = e.live_patch().implemented_ccs().collect();
        assert!(wait_until(|| ccs_sent(&e, &whole) == whole.len(), 5000), "the first sound went out");
        // The worker waits in its commands, so no tick sends the program before the shutdown does.
        e.command(Command::Fault(TestFault::Block(Duration::from_millis(100)))).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        let before = e.live_patch();
        e.write(|s| {
            s.load_patch("Loaded", open_image(12, "Loaded").patch());
        });
        let want = ccs_to_send(&before, &e.live_patch());
        let stop = std::thread::spawn({
            let e = e.clone();
            move || e.shutdown()
        });
        let started = Instant::now();
        while ccs_sent(&e, &want) == 0 && started.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let at_edit = ccs_sent(&e, &want);
        assert!(at_edit > 0 && at_edit < want.len(), "the edit comes mid-flush: {at_edit} of {} sent", want.len());
        let edited = (e.live_patch().get(CcTarget::Panel(1), panel::DLPF_PEAK) + 50) % 128;
        e.write(|s| s.set_cc_live(CcTarget::Panel(1), panel::DLPF_PEAK, edited));
        assert!(stop.join().unwrap(), "the shutdown saw the worker end");
        assert_eq!(e.cc_last_sent(CcTarget::Panel(1), panel::DLPF_PEAK).map(|(v, _)| v), Some(edited), "the edit went out before the worker ended");
    }

    /// The 11h spacing waits only with a synth linked: with none, nothing answers, and a PULL, a
    /// program change and another PULL all leave at once (20 ms of spacing with a synth), with
    /// nothing left waiting. The clock is the test's. Seen failing with the `self.linked()` term
    /// taken out of `Worker::spaced`: the change and the second PULL waited, one request was sent.
    #[test]
    fn with_no_synth_linked_requests_and_program_changes_are_not_spaced() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 15, multi_channel: true });
        let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
        w.clock = Box::new(clock.clone());
        let started = clock.now();
        let from = w.sent.len();
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::Program(ProgramSlot::new(1, 4))).unwrap();
        tx.send(Command::DumpRequest(None)).unwrap();
        w.commands(&e, started);
        let sent = &w.sent[from..];
        let (requests, changes) = (sent.iter().filter(|m| sysex::is_current_dump_request(m)).count(), sent.iter().filter(|m| is_program_change(m)).count());
        assert_eq!((requests, changes), (2, 1), "both PULLs and the change were sent: {sent:?}");
        assert!(w.outbox.is_empty() && w.next_deadline().is_none(), "and nothing waits");
        assert_eq!(clock.now(), started);
        e.shutdown();
    }

    /// A test's clock: it moves only when the worker sleeps on it, and then at once.
    #[derive(Clone)]
    struct TestClock(Arc<Mutex<Instant>>);

    impl Clock for TestClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }

        fn sleep_until(&self, t: Instant) {
            let mut c = self.0.lock().unwrap();
            *c = (*c).max(t);
        }
    }

    /// The unit's replies to the 11h requests in `sent`, which left at `at`, as measured on
    /// 2026-12-13: a request 2 ms or more after the last, with no program change between, is
    /// answered on its own, in order; a request, a program change and a request each 10 ms or more
    /// apart get the old program then the new; sent in the same instant they get one reply, with
    /// what the synth holds at the later request. Gaps between those are not measured; here they
    /// count as the same instant. `old` is the sound before a program change, `new` after.
    fn unit_replies(sent: &[Vec<u8>], at: &[Instant], old: &ProgramImage, new: &ProgramImage) -> Vec<ProgramImage> {
        let (apart, around_change) = (Duration::from_millis(2), Duration::from_millis(10));
        let mut replies: Vec<ProgramImage> = Vec::new();
        let (mut last_request, mut last_change): (Option<Instant>, Option<Instant>) = (None, None);
        let mut holds = old;
        for (m, &t) in sent.iter().zip(at) {
            if is_program_change(m) {
                holds = new;
                last_change = Some(t);
            } else if sysex::is_current_dump_request(m) {
                let merged = last_request.is_some_and(|r| match last_change.filter(|&c| c >= r) {
                    Some(c) => c - r < around_change || t - c < around_change,
                    None => t - r < apart,
                });
                if merged {
                    replies.pop();
                }
                replies.push(holds.clone());
                last_request = Some(t);
            }
        }
        replies
    }

    /// A PULL and a program change asked for in the same instant: the worker spaces them by its
    /// clock, the program change 10 ms after the PULL's 11h and the change's own 11h 10 ms after
    /// it, so the unit answers both, the old sound then the new. The PULL's reply is refused as the
    /// old program's, and the reply to the change's own request ends the wait, with no request sent
    /// again. Two 11h in a row leave 2 ms apart. The clock is the test's, so no tick length is
    /// assumed, and the outbox is sent as its deadlines' wakes would send it
    /// ([`Worker::settle`]). A synth stand-in that answers nothing on its own is linked, as spacing
    /// waits only with a synth linked; the unit's replies are played by hand. Seen failing with
    /// `Worker::spacing_due` giving `None`: all three left in one instant, the unit's one reply
    /// was refused, and the change still waited.
    #[test]
    fn a_pull_and_a_program_change_at_once_are_spaced_so_the_change_reads_its_own_reply() {
        let e = offline();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        assert!(w.linked(), "a synth is linked");
        let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
        w.clock = Box::new(clock.clone());
        let (pad, brass) = (open_image(12, "Pad"), open_image(31, "Brass"));
        e.write(|s| s.live_patch = pad.patch());
        let slot = ProgramSlot::new(1, 4);
        let (from, from_at) = (w.sent.len(), w.sent_at.len());
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::Program(slot)).unwrap();
        w.commands(&e, clock.now());
        w.settle();
        let (sent, at) = (w.sent[from..].to_vec(), w.sent_at[from_at..].to_vec());
        for reply in unit_replies(&sent, &at, &pad, &brass) {
            w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &reply))).unwrap();
        }
        w.incoming(&e);
        assert_eq!(e.program_change_pending(), None, "the change's own request was answered and its reply ended the wait");
        assert_eq!(e.live_patch().metadata.name, "Brass");
        let left = |f: fn(&[u8]) -> bool| -> Vec<Instant> { sent.iter().zip(&at).filter(|(m, _)| f(m)).map(|(_, &t)| t).collect() };
        let (requests, changes) = (left(sysex::is_current_dump_request), left(is_program_change));
        assert_eq!((requests.len(), changes.len()), (2, 1), "no request sent again");
        assert!(changes[0] - requests[0] >= Duration::from_millis(10), "the change 10 ms after the PULL");
        assert!(requests[1] - changes[0] >= Duration::from_millis(10), "its request 10 ms after the change");

        let from_at = w.sent_at.len();
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::DumpRequest(None)).unwrap();
        w.commands(&e, clock.now());
        w.settle();
        let pulls = &w.sent_at[from_at..];
        assert_eq!(pulls.len(), 2);
        assert!(pulls[1] - pulls[0] >= Duration::from_millis(2), "two PULLs 2 ms apart: {:?}", pulls[1] - pulls[0]);
        e.shutdown();
    }

    /// A worker on a test's clock, which moves only as the worker sleeps.
    fn clocked_worker(e: &Arc<Engine>) -> (Sender<Command>, Worker, TestClock) {
        let (tx, mut w) = worker(e, WireLayout { global_channel: 0, multi_channel: true });
        let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
        w.clock = Box::new(clock.clone());
        (tx, w, clock)
    }

    /// A pot move held for the next grid tick dies with the playback that made it: after a PANIC
    /// no 41h dump carries the stopped playback's pots over an edit made since, and nothing stays
    /// held. Seen failing with the pot moves left in place by stop_sequence: at 10 ms a dump with
    /// the stopped playback's CENTER pots left after the PANIC.
    #[test]
    fn a_pot_move_waiting_for_its_dump_is_dropped_by_a_panic() {
        let base = crate::fake_synth::filled_image(12, "Pad");
        let e = offline();
        e.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch = base.patch();
        });
        let (tx, mut w, clock) = clocked_worker(&e);
        e.record_edit_buffer_dump(ReceivedEditBuffer { raw: sysex::current_dump_image(0, &base), patch: base.patch(), received_at: clock.now(), received_ms: 0 });
        let life = WorkerLife::new();
        loop {
            let before = w.sent.len();
            assert!(w.wake(&life).is_none());
            w.wait();
            if w.sent.len() == before {
                break;
            }
        }
        let t = clock.now();
        let left: [u16; 12] = std::array::from_fn(|k| 518 + 5 * k as u16);
        let center: [u16; 12] = std::array::from_fn(|k| 610 - 3 * k as u16);
        let controls = [(0u64, 0u8, left), (3, 1, center)]
            .iter()
            .map(|&(at_ms, p, pots)| {
                let mut c = pot_move_on(p, pots).controls.remove(0);
                c.at_ms = at_ms;
                c
            })
            .collect();
        let notes = vec![timed(0, 300, 57, Some(0)), timed(3, 300, 60, Some(1))];
        w.sequence = Some(SequencePlayer::new(NoteSequence { name: "retunes".into(), notes, controls }, t));
        while clock.now() < t + Duration::from_millis(5) {
            assert!(w.wake(&life).is_none());
            w.wait();
        }
        assert!(w.retune_waits, "CENTER's move waits for the next grid tick's dump");
        let edit: Vec<(CcTarget, u8, u8)> = panel::TEMPERAMENT.iter().map(|&cc| (CcTarget::Panel(1), cc, 20u8)).collect();
        e.write(|s| {
            s.set_ccs_live(&edit);
        });
        tx.send(Command::Panic(None)).unwrap();
        let from = w.sent.len();
        while clock.now() < t + Duration::from_millis(40) {
            assert!(w.wake(&life).is_none());
            w.wait();
        }
        let stale: Vec<u64> = w.sent[from..]
            .iter()
            .zip(&w.sent_at[from..])
            .filter(|(m, _)| is_dump(m) && pots_of(&sysex::dump_image(m).unwrap().1, 1) == center)
            .map(|(_, &at)| (at - t).as_millis() as u64)
            .collect();
        assert!(stale.is_empty(), "dumps with the stopped playback's CENTER pots left at {stale:?} ms");
        assert!(w.pot_dumps.is_empty() && !w.retune_waits, "nothing waits after the PANIC");
        let live: Vec<u8> = e.read(|s| panel::TEMPERAMENT.iter().map(|&cc| s.live_patch.get(CcTarget::Panel(1), cc)).collect());
        assert!(live.iter().all(|&v| v == 20), "the edit made since stays: {live:?}");
        e.shutdown();
    }

    /// One tick runs 25 ms (a step blocked by the worker's clock). The next wake comes
    /// 15 ms after its place on the grid, runs at the latest place it has reached (30 ms, skipping
    /// 20), and every tick after it lands on the first tick's 10 ms grid; the logical time each
    /// tick hands its stages is its place, and the late tick is counted in the 10 to 20 ms bucket
    /// with one place skipped. Seen failing with `grid_place` returning the clock and no skip, the
    /// old loop's rule (`next = after`): the ticks after the long one ran at 35, 45, 55 and 65 ms.
    #[test]
    fn a_tick_that_runs_long_keeps_the_ticks_after_it_on_the_grid() {
        let e = offline();
        let (tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t0 = clock.now();
        for k in 0..6 {
            if k == 1 {
                tx.send(Command::Fault(TestFault::Block(Duration::from_millis(25)))).unwrap();
            }
            assert!(w.wake(&life).is_none());
            w.wait();
        }
        let on_grid: Vec<Instant> = [0, 1, 3, 4, 5, 6].map(|k| t0 + TICK * k).to_vec();
        assert_eq!(w.ticks_seen, on_grid, "ms after the first: {:?}", w.ticks_seen.iter().map(|t| (*t - t0).as_millis()).collect::<Vec<_>>());
        let late = w.lateness.status();
        assert_eq!(late.bucket_edges_ms, LATENESS_EDGES_MS);
        assert_eq!(late.ticks, [5, 0, 0, 0, 1, 0, 0, 0], "five on time, one 15 ms late");
        assert_eq!((late.ticks_skipped, late.worst_tick_ms), (1, 15.0));
        assert_eq!((late.skipped_in_playback, late.skipped_before_wait), (0, 1));
        assert_eq!((late.skipped_during_wait, late.skipped_after_wait, late.skipped_without_wait), (0, 0, 0));
        let event = late.last_skip.unwrap();
        assert_eq!((event.places, event.before_wait, event.in_playback, event.late_ms), (1, 1, false, 15.0));
        assert_eq!(event.wait.unwrap().requested_ms, 0.);
        assert_eq!(late.total_tick_us, 15_000);
        assert_eq!(late.deadlines.iter().sum::<u64>(), 0, "no wake for a deadline");
        e.shutdown();
    }

    /// An armed audition's clears are due their entries after the moment the strike's
    /// notes left, and its release its hold after it: a strike 5 ms late moves them 5 ms. Seen
    /// failing with the clears timed from the strike's deadline (`armed.struck` set to it): LEFT
    /// cleared 5 ms early, at the strike's deadline plus its entry.
    #[test]
    fn a_late_strike_takes_its_clears_and_its_release_with_it() {
        let e = offline();
        let (tx, mut w) = worker(&e, WireLayout { global_channel: 0, multi_channel: true });
        let t0 = Instant::now();
        tx.send(armed_command([Some(500), None, None])).unwrap();
        w.commands(&e, t0);
        let ms = |m: u64| t0 + Duration::from_millis(m);
        let late = 5;
        w.armed_tick(&e, ms(ARM_LEAD_MS + late));
        assert_eq!(notes_of(&w.sent, 0x90).len(), 6, "the strike left late");
        let clear = ARM_LEAD_MS + 500 - ARM_ENTRY_LAG_MS;
        assert_eq!(w.next_deadline(), Some(ms(clear + late)), "the clear is due its entry after the notes left");
        w.armed_tick(&e, ms(clear));
        assert_eq!(holds_sent(&w.sent).len(), 1, "not at the strike's deadline plus the entry");
        w.armed_tick(&e, ms(clear + late));
        assert_eq!(holds_sent(&w.sent), vec![[true, false, false], [false, false, false]]);
        w.auditions(ms(ARM_LEAD_MS + 2000));
        assert!(notes_of(&w.sent, 0x80).is_empty(), "the release waits its hold after the notes left");
        w.auditions(ms(ARM_LEAD_MS + late + 2000));
        assert_eq!(notes_of(&w.sent, 0x80).len(), 6);
        e.shutdown();
    }

    /// The worker sleeps to the earliest deadline it holds. An armed audition's clear due
    /// at 725 ms, between grid ticks, goes out at 725 ms on the worker's clock, from a wake of its
    /// own counted as on time; the ticks go on every 10 ms the whole way, the audition's release
    /// (2 s after the strike) pending. Seen failing with `next_wake` returning the next grid tick
    /// alone: the clear went out at 730 ms.
    #[test]
    fn the_worker_wakes_for_a_clear_between_ticks_and_keeps_ticking() {
        let e = offline();
        let (tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t0 = clock.now();
        tx.send(armed_command([Some(505), None, None])).unwrap();
        let clear = t0 + Duration::from_millis(ARM_LEAD_MS + 505 - ARM_ENTRY_LAG_MS);
        assert_ne!((clear - t0).as_millis() % TICK.as_millis(), 0, "the clear falls between ticks");
        let mut wakes = 0;
        while clock.now() < t0 + Duration::from_millis(800) {
            assert!(w.wake(&life).is_none());
            w.wait();
            wakes += 1;
            assert!(wakes < 200, "the worker sleeps between wakes");
        }
        let dumps: Vec<Instant> = w.sent.iter().zip(&w.sent_at).filter(|(m, _)| sysex::dump_image(m).is_some()).map(|(_, &t)| t).collect();
        assert_eq!(dumps, [t0, clear], "the arming dump at the command, the clear at its deadline");
        assert_eq!(w.ticks_seen, (0..80).map(|k| t0 + TICK * k).collect::<Vec<_>>(), "a tick at every 10 ms");
        assert!(w.audition_offs.iter().any(|o| o.0 == t0 + Duration::from_millis(ARM_LEAD_MS + 2000)), "the release is still to come");
        let late = w.lateness.status();
        assert_eq!((late.deadlines[0], late.deadlines.iter().sum::<u64>()), (1, 1), "one wake for a deadline, on time");
        e.shutdown();
    }

    #[test]
    fn a_late_wait_short_of_a_grid_skip_is_available_for_comparison() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t = clock.now();
        assert!(w.wake(&life).is_none());
        let wake = t + Duration::from_millis(16);
        w.wait_started = Some((t, t + TICK, wake));
        clock.sleep_until(wake);
        assert!(w.wake(&life).is_none());
        let data = serde_json::to_value(w.lateness.status()).unwrap();
        assert_eq!(data["ticks_skipped"], 0);
        assert!(data["last_skip"].is_null());
        assert_eq!(data["last_late_wait"]["elapsed_ms"], 16.0);
        assert_eq!(data["last_late_wait"]["requested_ms"], 10.0);
        // The next late tick is late after a punctual return.
        w.wait_started = Some((wake, t + TICK * 2, t + TICK * 2));
        clock.sleep_until(t + Duration::from_millis(26));
        assert!(w.wake(&life).is_none());
        let data = serde_json::to_value(w.lateness.status()).unwrap();
        assert_eq!(data["last_late_wait"]["elapsed_ms"], 4.0);
        assert_eq!(data["last_late_wait"]["after_return_ms"], 6.0);
        e.shutdown();
    }

    #[test]
    fn a_missed_late_wait_publication_hides_the_previous_sample() {
        let stats = WakeLateness::default();
        let now = Instant::now();
        let first = WaitTiming { timer: None, requested_ms: 10., elapsed_ms: 11., after_return_ms: 0., audition: false };
        stats.tick(now, TRACE_LATE, 0, false, 0, Some(first));
        assert_eq!(stats.status().last_late_wait, Some(first));

        let reader = stats.last_late_wait.lock().unwrap();
        let next = WaitTiming { elapsed_ms: 12., ..first };
        stats.tick(now + TICK, TRACE_LATE * 2, 0, false, 0, Some(next));
        drop(reader);
        assert_eq!(stats.status().last_late_wait, None);

        stats.tick(now + TICK * 2, TRACE_LATE * 2, 0, false, 0, Some(next));
        assert_eq!(stats.status().last_late_wait, Some(next));
    }

    // Same requested wait and tick lateness as a playback skip seen on the synth.
    // These simulated delays leave the cause of that wake open.
    #[cfg(target_os = "macos")]
    #[test]
    fn playback_skip_separates_delay_before_entry_inside_the_call_and_after_return() {
        struct DelayedTimer(TestClock, Instant, TimerTrace, Instant);
        impl Clock for DelayedTimer {
            fn now(&self) -> Instant { self.0.now() }
            fn sleep_until(&self, due: Instant) { self.0.sleep_until(due.max(self.1)); }
            fn last_timer(&self) -> Option<TimerTrace> { Some(self.2) }
            fn single_timer_call(&self) -> Option<(Instant, Instant)> { Some((self.3, self.1)) }
        }

        let e = offline();
        let delay = Duration::from_nanos(72_491_625);
        let request = Duration::from_nanos(9_965_083);
        let zero = Duration::ZERO;
        for (before, inside, after) in [(delay, zero, zero), (zero, delay, zero), (zero, zero, delay)] {
            let (_tx, mut w, clock) = clocked_worker(&e);
            let life = WorkerLife::new();
            let start = clock.now();
            assert!(w.wake(&life).is_none());
            w.sequence = Some(SequencePlayer::new(NoteSequence {
                name: "timing".into(), notes: vec![timed(500, 40, 60, Some(0))], controls: vec![],
            }, start));
            let due = start + TICK;
            let calculated = due - request;
            clock.sleep_until(calculated);
            // The relative timeout still runs for the full request after a late entry.
            let entered = calculated + before;
            let returned = entered + request + inside;
            let trace = mac_timer::simulated_trace(calculated, entered, due, returned);
            w.clock = Box::new(DelayedTimer(clock.clone(), returned, trace, entered));
            w.wait();
            clock.sleep_until(returned + after);
            assert!(w.wake(&life).is_none());
            let counts = w.lateness.status();
            assert_eq!(counts.skipped_during_wait, if after == delay { 0 } else { 7 });
            // With a late arm, six boundaries passed before entry and the
            // original 9.965 ms request still carries us over the seventh.
            let in_call = if before == delay { 1 } else if inside == delay { 7 } else { 0 };
            assert_eq!(counts.skipped_in_timer_call, in_call);
            assert_eq!(counts.skipped_after_wait, if after == delay { 7 } else { 0 });

            let data = serde_json::to_value(w.lateness.status()).unwrap();
            let skip = &data["last_playback_skip"];
            let wait = &skip["wait"];
            let timer = &wait["timer"];
            let ns = |ms: &serde_json::Value| (ms.as_f64().unwrap() * 1_000_000.).round() as u128;
            assert_eq!(skip["places"], 7);
            assert_eq!(skip["before_wait"], 0);
            assert_eq!(ns(&skip["late_ms"]), delay.as_nanos());
            assert_eq!(ns(&wait["requested_ms"]), request.as_nanos());
            assert_eq!(ns(&wait["elapsed_ms"]), (request + before + inside).as_nanos());
            assert_eq!(ns(&wait["after_return_ms"]), after.as_nanos());
            assert_eq!(ns(&timer["kernel_ms"]), (request + inside).as_nanos());
            if after == delay {
                assert!(timer.get("host_wait").is_none(), "a punctual timer has no late stamp");
            } else {
                let stamp = &timer["host_wait"];
                assert_eq!(stamp["arm_delay_us"].as_u64(), Some(before.as_micros() as u64));
                assert_eq!(stamp["returned_us"].as_u64().unwrap() - stamp["due_us"].as_u64().unwrap(), 72_491);
                assert_eq!(stamp["entered_us"].as_u64().unwrap() > stamp["due_us"].as_u64().unwrap(), before == delay);
            }
        }
        e.shutdown();
    }

    #[test]
    fn skip_splits_the_sleep_from_the_delay_after_return() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t = clock.now();
        assert!(w.wake(&life).is_none());
        w.wait_started = Some((t, t + TICK, t + TICK * 2));
        clock.sleep_until(t + Duration::from_millis(23));
        assert!(w.wake(&life).is_none());
        let event = w.lateness.status().last_skip.unwrap();
        let wait = event.wait.unwrap();
        assert_eq!((wait.requested_ms, wait.elapsed_ms, wait.after_return_ms), (10., 20., 3.));
        assert_eq!(event.before_wait, 0);
        e.shutdown();
    }

    #[test]
    fn audition_skip_survives_an_idle_skip_and_the_note_still_releases() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t = clock.now();
        assert!(w.wake(&life).is_none());
        w.audition_offs.push((t + Duration::from_millis(5), 60, None));
        w.wait();
        clock.sleep_until(t + Duration::from_millis(31));
        assert!(w.wake(&life).is_none());
        assert!(notes_of(&w.sent, 0x80).contains(&(0, 60)));
        w.wait();
        clock.sleep_until(t + Duration::from_millis(51));
        assert!(w.wake(&life).is_none());
        let late = w.lateness.status();
        assert_eq!(late.ticks_skipped, 3);
        assert_eq!(late.skipped_in_playback, 0);
        assert_eq!(late.skipped_in_audition, 2);
        assert_eq!(late.last_audition_skip.unwrap().places, 2);
        assert_eq!(late.last_skip.unwrap().places, 1);
        e.shutdown();
    }

    #[test]
    fn late_release_crossing_the_grid_still_counts() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t0 = clock.now();
        assert!(w.wake(&life).is_none());
        w.audition_offs.push((t0 + Duration::from_millis(5), 60, None));
        clock.sleep_until(t0 + Duration::from_millis(14));
        assert!(w.wake(&life).is_none());
        assert!(notes_of(&w.sent, 0x80).contains(&(0, 60)));
        let late = w.lateness.status();
        assert_eq!(late.worst_deadline_ms, 9.0);
        assert_eq!(late.ticks_skipped, 0);
        e.shutdown();
    }

    /// The per-span budgets hold per 10 ms of logical time however many wakes come
    /// between. A wake 5 ms after a grid tick, for an audition's release, sends the release and
    /// none of the CCs or queued notes still waiting; the next grid tick sends the next tick's
    /// share of each. Seen failing with the wake between ticks running the whole tick: a second
    /// tick's CCs and notes went out 5 ms after the first.
    #[test]
    fn two_wakes_inside_one_tick_spend_one_tick_of_budget() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let t0 = clock.now();
        w.note_queue.extend((30..90).map(|note| NoteMsg::On { note, velocity: 100, panel: Some(0) }));
        w.audition_offs.push((t0 + Duration::from_millis(5), 100, None));
        let ccs = |w: &Worker| w.sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0).count();
        let ons = |w: &Worker| w.sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0).count();
        let budget = crate::scheduler::tick_budget(&w.config.layout);
        assert!(w.wake(&life).is_none());
        assert_eq!((ccs(&w), ons(&w)), (budget, MAX_NOTE_MESSAGES_PER_TICK), "one tick's budgets at the first tick");
        w.wait();
        assert_eq!(clock.now(), t0 + Duration::from_millis(5), "the worker woke for the release");
        assert!(w.wake(&life).is_none());
        assert!(notes_of(&w.sent, 0x80).contains(&(0, 100)), "the release went");
        assert_eq!((ccs(&w), ons(&w)), (budget, MAX_NOTE_MESSAGES_PER_TICK), "and nothing a tick's budget pays for");
        w.wait();
        assert_eq!(clock.now(), t0 + TICK);
        assert!(w.wake(&life).is_none());
        assert_eq!((ccs(&w), ons(&w)), (2 * budget, 2 * MAX_NOTE_MESSAGES_PER_TICK), "the next tick's share at the next tick");
        e.shutdown();
    }

    #[test]
    fn a_zero_wait_skip_does_not_hide_the_previous_playback_timer() {
        struct LateOnce(TestClock, Instant);
        impl Clock for LateOnce {
            fn now(&self) -> Instant { self.0.now() }
            fn sleep_until(&self, due: Instant) { self.0.sleep_until(due.max(self.1)); }
            fn last_timer(&self) -> Option<TimerTrace> {
                let first = self.now() == self.1;
                Some(TimerTrace {
                    events: u32::from(first),
                    host_wait: first.then_some(HostWait {
                        entered_us: 0, due_us: 10_000, returned_us: 21_000, uncertainty_us: 1, arm_delay_us: 0, refreshed_after_us: None,
                    }),
                    ..Default::default()
                })
            }
        }
        let e = offline();
        e.shutdown();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let start = clock.now();
        assert!(w.wake(&life).is_none());
        w.sequence = Some(SequencePlayer::new(NoteSequence {
            name: "timing".into(), notes: vec![timed(500, 40, 60, Some(0))], controls: vec![],
        }, start));
        w.clock = Box::new(LateOnce(clock.clone(), start + Duration::from_millis(21)));
        w.wait();
        assert!(w.wake(&life).is_none());
        // The following tick is already late when the worker next gets to its wait.
        clock.sleep_until(start + Duration::from_millis(42));
        w.wait();
        assert!(w.wake(&life).is_none());
        let timing = w.lateness.status();
        assert_eq!((timing.ticks_skipped, timing.skipped_in_playback, timing.skipped_before_wait), (2, 2, 1));
        let latest = timing.last_playback_skip.unwrap().wait.unwrap();
        assert_eq!(latest.requested_ms, 0.);
        assert!(latest.timer.unwrap().host_wait.is_none());
        assert!(serde_json::to_value(&timing).unwrap().get("recent_skips").is_none());
        let history = serde_json::to_value(w.lateness.recent_skips(timing.ticks_skipped)).unwrap();
        assert_eq!(history[0]["through"], 1);
        assert_eq!(history[0]["in_playback"], true);
        assert_eq!(history[0]["wait"]["timer"]["host_wait"]["returned_us"], 21_000);
        assert_eq!(history[1]["through"], 2);
        assert_eq!(history[1]["before_wait"], 1);
        assert!(history[1]["wait"]["timer"].get("host_wait").is_none());
    }

    #[test]
    fn recent_grid_skips_are_bounded_and_keep_their_place_across_contention() {
        let stats = WakeLateness::default();
        let now = Instant::now();
        let reader = stats.last_skip.lock().unwrap();
        stats.tick(now, TICK * 2, 2, false, 0, None);
        assert!(stats.recent_skips(2).is_empty());
        drop(reader);
        for _ in 0..10 {
            stats.tick(now, TICK * 3, 3, false, 0, None);
        }
        let total = stats.status().ticks_skipped;
        assert_eq!(total, 32);
        let history = stats.recent_skips(total);
        assert_eq!(history.iter().map(|s| s.through).collect::<Vec<_>>(), [11, 14, 17, 20, 23, 26, 29, 32]);
        assert_eq!(stats.recent_skips(30).last().unwrap().through, 29, "a newer skip cannot enter an older snapshot");
    }

    #[test]
    fn skip_detail_never_blocks_the_worker_or_reports_a_stale_event() {
        let stats = WakeLateness::default();
        let now = Instant::now();
        assert!(stats.status().last_skip.is_none());
        stats.tick(now, TICK, 1, false, 1, None);
        assert_eq!(stats.status().last_skip.unwrap().places, 1);
        let reader = stats.last_skip.lock().unwrap();
        stats.tick(now, TICK * 2, 2, true, 0, None);
        drop(reader);
        let missed = stats.status();
        assert_eq!(missed.ticks_skipped, 3);
        assert!(missed.last_skip.is_none());
        stats.tick(now, TICK * 3, 3, false, 2, None);
        stats.tick(now, Duration::ZERO, 0, false, 0, None);
        assert_eq!(stats.status().last_skip.unwrap().places, 3);
        assert_eq!(stats.status().last_playback_skip.unwrap().places, 2);
        let reader = stats.last_playback_skip.lock().unwrap();
        stats.tick(now, TICK, 1, true, 1, None);
        drop(reader);
        assert!(stats.status().last_playback_skip.is_none());
        assert_eq!(stats.status().skipped_in_playback, 3);
    }

    #[test]
    fn skip_during_live_policy_counts_only_until_restore() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let start = clock.now();
        assert!(w.wake(&life).is_none());
        let ticket = e.arm_restore();
        clock.sleep_until(start + Duration::from_millis(36));
        assert!(w.wake(&life).is_none());
        let during = w.lateness.status();
        assert!(e.finish_restore(ticket).is_some());
        clock.sleep_until(start + Duration::from_millis(66));
        assert!(w.wake(&life).is_none());
        let after = w.lateness.status();
        e.shutdown();
        assert_eq!(during.skipped_in_playback, 2);
        assert_eq!(after.skipped_in_playback, 2);
        assert_eq!(after.ticks_skipped, 4);
        assert!(!after.last_skip.unwrap().in_playback);
    }

    #[test]
    fn skipped_grid_boundaries_survive_later_wakes_without_a_timer_trace() {
        let stats = WakeLateness::default();
        let grid = Instant::now();
        let edge = grid + TICK * 2;
        let just_before = edge - Duration::from_nanos(1);
        let timing = Some((just_before, grid, edge));
        assert_eq!(stats.record_wait(grid, 3, timing, Some((just_before, edge))), 1);
        // A stale call ending before this wait is not evidence for any of its places.
        assert_eq!(stats.record_wait(grid, 3, timing, Some((grid, grid + TICK))), 1);
        assert_eq!(stats.record_wait(grid, 2, None, None), 0);
        let late = stats.status();
        assert_eq!((late.skipped_during_wait, late.skipped_in_timer_call), (2, 1));
        assert_eq!((late.skipped_after_wait, late.skipped_without_wait), (2, 2));
    }

    #[test]
    fn skip_during_sequence_after_wait_is_counted_separately() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let start = clock.now();
        assert!(w.wake(&life).is_none());
        w.sequence = Some(SequencePlayer::new(NoteSequence {
            name: "test".into(), notes: vec![timed(500, 40, 60, Some(0))], controls: vec![],
        }, start));
        w.wait();
        clock.sleep_until(start + Duration::from_millis(36));
        assert!(w.wake(&life).is_none());
        let late = w.lateness.status();
        assert_eq!((late.ticks_skipped, late.skipped_in_playback, late.skipped_before_wait), (2, 2, 0));
        assert_eq!((late.skipped_during_wait, late.skipped_after_wait, late.skipped_without_wait), (0, 2, 0));
        let event = late.last_skip.unwrap();
        assert_eq!((event.places, event.before_wait, event.in_playback), (2, 0, true));
        assert!((event.late_ms - 26.).abs() < 0.001);
        e.shutdown();
    }

    /// A trajectory's note events and a MIDI playback's steps leave at their own time, from a wake
    /// of their own between grid ticks: each note-on and note-off goes within 1 ms of when it is
    /// due, the one due 3 ms after the first grid tick included, and the grid ticks go on every
    /// 10 ms. Seen failing with the trajectory's and the playback's next steps left out of
    /// `Worker::next_deadline`: the note due at 3 ms went at the 10 ms tick, 7 ms late.
    #[test]
    fn trajectory_and_playback_events_leave_at_their_own_time() {
        let e = offline();
        for case in ["trajectory", "playback"] {
            let (_tx, mut w, clock) = clocked_worker(&e);
            let life = WorkerLife::new();
            let t0 = clock.now();
            // (key, ms after the start) of each note-on and each note-off.
            type Due = [(u8, f64); 2];
            let (ons, offs): (Due, Due) = if case == "trajectory" {
                let mut s = sweep(1000);
                s.keyframes[0].note_events.clear();
                s.audition_notes = [(0.003f32, 60u8), (0.5053, 62)]
                    .map(|(time_norm, n)| TrajectoryNoteEvent { time_norm, notes: vec![n], velocity: 90, action: NoteAction::Hold, panel: None })
                    .to_vec();
                w.runner = Some(*runner(&s, t0));
                ([(60, 3.0), (62, 505.3)], [(60, 1000.0), (62, 1000.0)])
            } else {
                let seq = NoteSequence { name: "steps".into(), notes: vec![timed(3, 40, 60, Some(0)), timed(17, 486, 62, Some(0))], controls: vec![] };
                w.sequence = Some(SequencePlayer::new(seq, t0));
                ([(60, 3.0), (62, 17.0)], [(60, 43.0), (62, 503.0)])
            };
            while clock.now() < t0 + Duration::from_millis(1100) {
                assert!(w.wake(&life).is_none());
                w.wait();
            }
            for (kind, expected) in [(0x90u8, ons), (0x80, offs)] {
                for (key, due_ms) in expected {
                    let due = t0 + Duration::from_secs_f64(due_ms / 1000.0);
                    let left: Vec<Instant> = w.sent.iter().zip(&w.sent_at).filter(|(m, _)| m.len() == 3 && m[0] & 0xF0 == kind && m[1] == key).map(|(_, &t)| t).collect();
                    let off_by: Vec<f64> = left.iter().map(|&t| (t.max(due) - t.min(due)).as_secs_f64() * 1000.0).collect();
                    assert!(!left.is_empty() && off_by.iter().all(|&ms| ms <= 1.0), "{case}: key {key} ({kind:#x}) due at {due_ms} ms left this many ms off it: {off_by:?}");
                }
            }
            assert_eq!(w.ticks_seen, (0..110).map(|k| t0 + TICK * k).collect::<Vec<_>>(), "{case}: a grid tick every 10 ms");
        }
        e.shutdown();
    }

    /// Two wakes inside one 10 ms span spend one span's CC and note budgets between them. A grid
    /// tick sends 30 control changes and 20 notes; a MIDI playback step 3 ms later, between ticks,
    /// wakes the worker with 20 more control changes and 10 more notes, and that wake sends what
    /// the span has left, 5 and 4; the next grid tick begins a span and sends the rest. Seen
    /// failing with each wake between ticks given a span of its own (the scheduler's span begun
    /// and the note count reset in `Worker::between`): the wake sent all 20 and 10, 50 control
    /// changes and 30 notes in one span.
    #[test]
    fn two_wakes_in_one_span_share_its_cc_and_note_budgets() {
        let e = offline();
        let (_tx, mut w, clock) = clocked_worker(&e);
        let life = WorkerLife::new();
        let budget = crate::scheduler::tick_budget(&w.config.layout);
        assert_eq!((budget, MAX_NOTE_MESSAGES_PER_TICK), (35, 24), "the counts below are for these budgets");
        // Send the patch the worker starts with, so the spans below hold only this test's sends.
        loop {
            let before = w.sent.len();
            assert!(w.wake(&life).is_none());
            w.wait();
            if w.sent.len() == before {
                break;
            }
        }
        let t = clock.now();
        assert_eq!(w.ticks_seen.last().map(|&k| k + TICK), Some(t), "the next wake is a grid tick");
        let ccs = [
            panel::DLPF_CUTOFF,
            panel::DLPF_PEAK,
            panel::DLPF_KBD_BALANCE,
            panel::DLPF_EXPAND,
            panel::DLPF_MOD_MG1,
            panel::DLPF_MOD_EXT,
            panel::EM_ATTACK,
            panel::EM_DECAY,
            panel::EM_SUSTAIN,
            panel::EM_RELEASE,
            panel::KBD_VOLUME_BALANCE,
            panel::RESO_INT,
            panel::RESO_1,
            panel::RESO_2,
            panel::RESO_3,
            panel::AMP_MOD,
            panel::MG1_FREQ,
        ];
        let fields: Vec<(CcTarget, u8)> = (0..3).flat_map(|p| ccs.map(|cc| (CcTarget::Panel(p), cc))).collect();
        // Each value one step down, which no clamp undoes.
        let moved = |f: &[(CcTarget, u8)]| -> Vec<(CcTarget, u8, u8)> {
            let live = e.live_patch();
            f.iter().map(|&(target, cc)| (target, cc, live.get(target, cc).checked_sub(1).unwrap_or(1))).collect()
        };
        let first = moved(&fields[..30]);
        e.write(|s| s.set_ccs_live(&first));
        w.note_queue.extend((40..60).map(|note| NoteMsg::On { note, velocity: 100, panel: Some(0) }));
        let step = ps3300_core::trajectory::TimedControl { at_ms: 3, patch: PartialSemanticPatch::default(), ccs: moved(&fields[30..50]), pot_dump: None };
        let seq = NoteSequence { name: "span".into(), notes: (60..70).map(|n| timed(3, 500, n, Some(0))).collect(), controls: vec![step] };
        w.sequence = Some(SequencePlayer::new(seq, t));
        let count = |w: &Worker| {
            let ccs = w.sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0).count();
            (ccs, w.sent.iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0).count())
        };
        let from = count(&w);
        let sent = |w: &Worker| (count(w).0 - from.0, count(w).1 - from.1);
        assert!(w.wake(&life).is_none());
        assert_eq!(sent(&w), (30, 20), "the grid tick");
        w.wait();
        assert_eq!(clock.now(), t + Duration::from_millis(3), "the worker woke for the playback step");
        assert!(w.wake(&life).is_none());
        assert_eq!(sent(&w), (budget, MAX_NOTE_MESSAGES_PER_TICK), "the wake sent what the span had left, no more");
        w.wait();
        assert_eq!(clock.now(), t + TICK);
        assert!(w.wake(&life).is_none());
        assert_eq!(sent(&w), (50, 30), "the next span sent the rest");
        e.shutdown();
    }

    /// An 11h request's spacing and a program change's end between grid ticks, and the worker
    /// wakes at each end to send what waited: a second PULL 2 ms after the first, the program
    /// change 10 ms after that, and the change's own request 10 ms after the change. The grid ticks
    /// keep their places at 0, 10, 20 and 30 ms, none late and none skipped. While the change
    /// waits no CC goes, and the wake that sends it drops the live patch's unsent CCs as the old
    /// program's; of the edits made right after it, the grid ticks at 20 and 30 ms each send a
    /// whole span's budget. Seen failing with the worker sleeping for each
    /// spacing inside the tick, as it did before (`Worker::settle` called at the end of
    /// `Worker::send_spaced`): the grid ticks ran at 0, 20 and 30 ms, the place at 10 ms skipped.
    /// And seen failing with the outbox left out of `Worker::next_deadline`: the requests went at
    /// 0, 10 and 30 ms, each at a grid tick.
    #[test]
    fn a_spacing_that_ends_between_ticks_wakes_the_worker_and_the_grid_keeps_its_budget() {
        let e = offline();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(FakeSynth::new()), ..Default::default() });
        assert!(w.linked(), "spacing waits only with a synth linked");
        let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
        w.clock = Box::new(clock.clone());
        let life = WorkerLife::new();
        let t0 = clock.now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::Program(ProgramSlot::new(1, 4))).unwrap();
        while clock.now() < ms(35) {
            assert!(w.wake(&life).is_none());
            if clock.now() == ms(12) {
                let edits: Vec<_> = e.live_patch().implemented_ccs().map(|(ch, cc, v)| (HardwarePatch::route_incoming(ch, cc).unwrap(), cc, v ^ 1)).collect();
                assert!(edits.len() > 2 * crate::scheduler::tick_budget(&layout));
                e.write(|s| s.set_ccs_live(&edits));
            }
            w.wait();
        }
        assert_eq!(w.ticks_seen, [0, 10, 20, 30].map(ms), "the grid ticks keep their places, ms: {:?}", w.ticks_seen.iter().map(|t| (*t - t0).as_millis()).collect::<Vec<_>>());
        let left = |f: fn(&[u8]) -> bool| -> Vec<Instant> { w.sent.iter().zip(&w.sent_at).filter(|(m, _)| f(m)).map(|(_, &t)| t).collect() };
        assert_eq!(left(sysex::is_current_dump_request), [0, 2, 22].map(ms), "each request at the end of its spacing");
        assert_eq!(left(is_program_change), [ms(12)], "the change 10 ms after the last request");
        let late = w.lateness.status();
        assert_eq!((late.ticks, late.ticks_skipped), (vec![4, 0, 0, 0, 0, 0, 0, 0], 0), "none late, none skipped");
        assert_eq!((late.deadlines[0], late.deadlines.iter().sum::<u64>()), (3, 3), "three wakes for a spacing, each on time");
        // The scheduler's CCs: every control change but the bank select that goes ahead of the
        // program change.
        let bank = [ps3300_core::cc::CC_BANK_SELECT_MSB, ps3300_core::cc::CC_BANK_SELECT_LSB];
        let ccs_at = |m: u64| w.sent.iter().zip(&w.sent_at).filter(|(c, t)| c.len() == 3 && c[0] & 0xF0 == 0xB0 && !bank.contains(&c[1]) && **t == ms(m)).count();
        let budget = crate::scheduler::tick_budget(&layout);
        assert_eq!([0, 10, 12, 20, 30].map(ccs_at), [0, 0, 0, budget, budget], "CCs at 0, 10, 12, 20 and 30 ms");
        e.shutdown();
    }

    /// When the connect's mode probe gives up, the line that drops the handover record says what
    /// was read, per reason: with no reply nothing was read; when the synth stopped answering
    /// mid-probe its edit buffer had been read once; when it applied neither form, three times.
    /// Seen failing with the line as it was after a read ("the synth's sound was not read to check
    /// it"): when the synth stopped answering after one read, it said the sound was not read.
    #[test]
    fn a_probe_give_up_says_what_it_read_before_dropping_the_handover() {
        let e = offline();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let image = open_image(5, "Held");
        for (replies, reason) in [
            (0, "no reply to the edit-buffer request"),
            (1, "the synth stopped answering edit-buffer requests mid-probe"),
            (3, "the synth applied neither the multi-channel CC nor the NRPN form"),
        ] {
            let (_tx, mut w) = worker(&e, layout);
            w.on_connected(&e, Instant::now());
            w.handover = Some(image.patch());
            for _ in 0..replies {
                w.incoming_tx.send((Instant::now(), sysex::current_dump_image(15, &image))).unwrap();
                w.incoming(&e);
            }
            w.probe_tick(&e, Instant::now() + crate::mode_probe::REPLY_TIMEOUT);
            assert!(w.probe.is_none(), "{reason}: the probe gave up");
            assert_eq!(w.probe_reads, replies, "{reason}: every reply read");
            let [line] = w.handovers_dropped.as_slice() else { panic!("{reason}: one line: {:?}", w.handovers_dropped) };
            assert!(line.contains(reason), "{line}");
            if replies == 0 {
                assert!(line.contains("no edit buffer read") && line.contains("not read"), "{line}");
            } else {
                let times = if replies == 1 { "1 time and" } else { "3 times and" };
                assert!(line.contains(times) && line.contains("was read but not compared") && !line.contains("not read"), "{line}");
            }
        }
        e.shutdown();
    }

    /// A worker linked to a synth stand-in, on a test's clock, that has taken a PULL and a program
    /// change: the PULL's 11h has left and the change waits its 10 ms spacing after it.
    fn a_program_change_waiting(e: &Arc<Engine>) -> (Sender<Command>, Worker, TestClock, FakeSynth) {
        let fake = FakeSynth::new();
        let (tx, rx) = mpsc::channel();
        let layout = WireLayout { global_channel: 15, multi_channel: true };
        let mut w = Worker::new(Arc::downgrade(e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake.clone()), ..Default::default() });
        let clock = TestClock(Arc::new(Mutex::new(Instant::now())));
        w.clock = Box::new(clock.clone());
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::Program(ProgramSlot::new(1, 4))).unwrap();
        w.commands(e, clock.now());
        assert_eq!(w.sent.iter().filter(|m| sysex::is_current_dump_request(m)).count(), 1, "the PULL left");
        assert!(w.change_waits(), "the change waits for its spacing");
        (tx, w, clock, fake)
    }

    /// FINE of LEFT set to `values` in turn, one at each of `at_ms`.
    fn fine_lane(steps: &[(u64, u8)]) -> NoteSequence {
        let controls = steps
            .iter()
            .map(|&(at_ms, v)| ps3300_core::trajectory::TimedControl {
                at_ms,
                patch: PartialSemanticPatch::default(),
                ccs: vec![(CcTarget::Panel(0), panel::SG_FINE, v)],
                pot_dump: None,
            })
            .collect();
        NoteSequence { name: "lane".into(), notes: vec![], controls }
    }

    /// The bytes the log holds as a receiver would have them: a SysEx by its length alone.
    fn as_received(log: &[send_log::Message]) -> Vec<(usize, Option<Vec<u8>>)> {
        log.iter().map(|m| (m.len as usize, m.bytes().map(<[u8]>::to_vec))).collect()
    }

    fn as_logged(sent: &[Vec<u8>]) -> Vec<(usize, Option<Vec<u8>>)> {
        sent.iter().map(|m| (m.len(), (m[0] != 0xF0).then(|| m.clone()))).collect()
    }

    /// A lane of FINE toggles 2 ms apart through the running engine: the log holds each message the
    /// synth stand-in received and no other, in order, each stamped before it arrived and its
    /// hand-off ended after. The moves the log does not show as sent are the ones it shows as
    /// merged, whatever the machine's load. Seen failing with `Worker::wire` logging no SysEx: the
    /// two lists differed ("assertion `left == right` failed" on `as_received` against
    /// `as_logged`), the stand-in having an edit buffer request the log did not.
    #[test]
    fn the_send_log_holds_exactly_what_the_synth_received() {
        let fake = FakeSynth::new();
        let layout = WireLayout { global_channel: 0, multi_channel: true };
        let e = Engine::start(EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake.clone()), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        let whole: Vec<(u8, u8, u8)> = e.live_patch().implemented_ccs().collect();
        assert!(wait_until(|| ccs_sent(&e, &whole) == whole.len(), 5000), "the first sound went out");
        e.command(Command::DumpRequest(None)).unwrap();
        let start = e.live_patch().get(CcTarget::Panel(0), panel::SG_FINE);
        let steps: Vec<(u64, u8)> = (0..200).map(|k| (20 + 2 * k, if k % 2 == 0 { start + 30 } else { start })).collect();
        e.play_sequence(fine_lane(&steps), 0).unwrap();
        assert!(wait_until(|| e.status().midi_playback.is_none(), 5000), "the lane ends");
        assert!(e.shutdown());

        let all = e.send_log().window(send_log::Since::Ago(Duration::from_secs(60))).unwrap();
        let received = fake.received_timed();
        let bytes: Vec<Vec<u8>> = received.iter().map(|(_, m)| m.clone()).collect();
        assert_eq!(as_received(&all.messages), as_logged(&bytes));
        assert!(received.iter().any(|(_, m)| sysex::is_current_dump_request(m)), "a SysEx is among them");
        for (m, (arrived, _)) in all.messages.iter().zip(&received) {
            let left = e.send_log().instant(m.at);
            assert!(left <= *arrived && *arrived <= left + m.took, "{m:?} arrived {:?} after it left", *arrived - left);
            assert_eq!(m.outcome, Outcome::Accepted);
        }
        let lane = e.send_log().window(send_log::Since::LastPlayback).unwrap();
        let sent = lane.messages.iter().filter(|m| m.bytes().is_some_and(|b| b[..2] == [0xB0, panel::SG_FINE])).count() as u32;
        let count = |f: fn(&Wake) -> u32| lane.wakes.iter().map(f).sum::<u32>();
        assert_eq!(count(|w| w.controls), 200);
        let merged = count(Wake::merged);
        assert_eq!(sent + merged, 200, "{sent} sent, {merged} merged");
        assert_eq!(lane.playback.unwrap().name, "lane");
    }

    /// A timed step at each of `at_ms`.
    fn song_of(steps: impl IntoIterator<Item = (u64, PartialSemanticPatch, Vec<(CcTarget, u8, u8)>, Option<PotDump>)>) -> NoteSequence {
        let controls = steps
            .into_iter()
            .map(|(at_ms, patch, ccs, pot_dump)| ps3300_core::trajectory::TimedControl { at_ms, patch, ccs, pot_dump })
            .collect();
        NoteSequence { name: "moves".into(), notes: vec![], controls }
    }

    /// Wake until ten wakes in a row send nothing.
    fn wake_until_quiet(w: &mut Worker, life: &WorkerLife) {
        let mut quiet = 0;
        while quiet < 10 {
            let before = w.sent.len();
            assert!(w.wake(life).is_none());
            w.wait();
            quiet = if w.sent.len() == before { quiet + 1 } else { 0 };
        }
    }

    /// Play `song` on a worker under `law`, waking `late` after each wake is due, from a synth that
    /// holds `base`, and give (moves planned, moves carried, moves counted as merged).
    /// `disturb` runs before each wake with its number.
    ///
    /// Planned is what each step changes, taken one by one on a patch of its own. Carried is what
    /// each CC and 41h that left changes, at 7 bits, on a copy of what the synth holds.
    fn moves_of(
        law: ps3300_core::pot_law::InUse,
        base: &ProgramImage,
        song: NoteSequence,
        late: Duration,
        mut disturb: impl FnMut(&Arc<Engine>, &Sender<Command>, &mut Worker, usize),
    ) -> (u32, u32, u32) {
        let e = Engine::start(EngineConfig { midi_enabled: false, pot_law: law, ..Default::default() });
        e.write(|s| s.live_patch = base.patch());
        let (tx, mut w, clock) = clocked_worker(&e);
        w.last_dump = Some(base.clone());
        let life = WorkerLife::new();
        let mut plain = SynthEngineState::default();
        plain.live_patch = base.patch();
        let start = plain.live_patch.clone();
        wake_until_quiet(&mut w, &life);
        assert_eq!(e.live_patch(), start, "the speaker saver leaves the start alone");
        let (writer, log) = send_log::send_log(4096, 4096);
        w.send_log = writer;
        w.sent.clear();

        let mut planned = 0;
        for c in &song.controls {
            let was = plain.live_patch.clone();
            // An empty patch is left out, as the player leaves it out: put in, it would still move
            // each switch CC to its position's own value.
            if !c.patch.is_empty() {
                let mut sem = plain.semantic();
                sem.apply(&c.patch);
                plain.set_sound_live(&sem);
            }
            plain.set_ccs_live(&c.ccs);
            planned += plain.live_patch.diff(&was).count() as u32;
        }
        w.sequence = Some(SequencePlayer::new(song, clock.now()));
        // Long enough after the last step for a mode probe to give up and for the pots a table
        // follows at its own pace.
        let mut left = 400;
        let mut k = 0;
        while left > 0 {
            disturb(&e, &tx, &mut w, k);
            k += 1;
            assert!(w.wake(&life).is_none());
            w.wait();
            if w.sequence.is_some() {
                clock.sleep_until(clock.now() + late);
            } else {
                left -= 1;
            }
        }
        let mut synth = start;
        let mut carried = 0;
        for m in &w.sent {
            let was = synth.clone();
            if let Some((_, image)) = sysex::dump_image(m) {
                synth = image.patch();
            } else if let &[status @ 0xB0..=0xBF, cc, v] = &m[..]
                && let Some(target) = HardwarePatch::route_incoming(status & 0x0F, cc)
            {
                synth.set(target, cc, v);
            }
            carried += synth.diff(&was).count() as u32;
        }
        let read = log.window(send_log::Since::Ago(Duration::from_secs(600))).unwrap();
        assert_eq!(read.wakes_lost.entries, 0);
        e.shutdown();
        (planned, carried, read.wakes.iter().map(Wake::merged).sum())
    }

    /// LEFT's `cc` toggling between `a` and `b`, and a third value now and then, 1 ms apart.
    fn toggles(target: CcTarget, cc: u8, a: u8, b: u8) -> NoteSequence {
        song_of((0..60u64).map(|k| {
            let v = if k % 7 == 6 { a.midpoint(b) } else if k % 2 == 0 { b } else { a };
            (3 + k, PartialSemanticPatch::default(), vec![(target, cc, v)], None)
        }))
    }

    fn quiet_base() -> ProgramImage {
        let mut base = crate::fake_synth::filled_image(12, "Pad");
        for p in 0..3 {
            base.set_cc(CcTarget::Panel(p), panel::DLPF_PEAK, 10);
        }
        base
    }

    /// Under the pot law table no pot leaves by CC, and the dump that follows a pot goes at its own
    /// pace, so most of a lane's steps never reach the synth. Each is counted. A retune with 10-bit
    /// pots, closer together than the one dump a 10 ms span sends, is counted the same way, under
    /// either law. Seen failing with `Worker::sequence_tick` counting within one wake alone (its
    /// moves given to a scheduler of their own): "pots by dump, the curve, 0ns late: 119 carried,
    /// left: 119, right: 359"; and with `Worker::dumped` carrying nothing: "pots by CC, a table,
    /// 0ns late: 2 carried, left: 62, right: 60".
    #[test]
    fn every_pot_move_is_carried_or_counted_under_either_pot_law() {
        let base = quiet_base();
        let pot = panel::TEMPERAMENT[3];
        let held = base.patch().get(CcTarget::Panel(0), pot);
        let laws = [("the curve", ps3300_core::pot_law::InUse::CURVE), ("a table", synthetic_table())];
        for (name, law) in laws {
            for late in [0, 4] {
                let late = Duration::from_millis(late);
                let (planned, carried, merged) = moves_of(law, &base, toggles(CcTarget::Panel(0), pot, held, held / 2), late, |_, _, _, _| {});
                assert_eq!(carried + merged, planned, "pots by CC, {name}, {late:?} late: {carried} carried");
                assert!(planned >= 50, "{planned} planned");
                let retunes = song_of((0..30u64).map(|k| {
                    let pots: [u16; 12] = std::array::from_fn(|i| 300 + 37 * i as u16 + 24 * (k as u16 % 5));
                    let mut patch = PartialSemanticPatch::default();
                    patch.panel_mut(1).temperament_cents = Some(pots.map(|x| ps3300_core::codec::ten_bit_to_bipolar(x, 100.0)));
                    (3 + 3 * k, patch, vec![], Some(PotDump { panel: 1, pots, fine: None }))
                }));
                let (planned, carried, merged) = moves_of(law, &base, retunes, late, |_, _, _, _| {});
                assert_eq!(carried + merged, planned, "pots by dump, {name}, {late:?} late: {carried} carried");
                assert!(carried > 12 && merged > 12, "{carried} carried, {merged} merged");
            }
        }
    }

    /// While a program change waits for its spacing, and while a connect's mode probe runs, no
    /// flush leaves: the steps taken meanwhile replace one another and are counted, across wakes
    /// and across the scheduler's reset at the connect. Seen failing with the moves of each wake
    /// given to a scheduler of their own: "a program change, 0ns late: 50 carried, left: 50, right:
    /// 60".
    #[test]
    fn moves_made_while_nothing_may_leave_are_counted() {
        let base = quiet_base();
        let held = base.patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        let song = || toggles(CcTarget::Panel(0), panel::DLPF_CUTOFF, held, held / 2);
        for late in [0, 3] {
            let late = Duration::from_millis(late);
            let mut waited = false;
            let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song(), late, |_, tx, w, k| {
                if k == 4 {
                    w.config.fake_synth = Some(FakeSynth::new());
                    tx.send(Command::DumpRequest(None)).unwrap();
                    tx.send(Command::Program(ProgramSlot::new(1, 4))).unwrap();
                }
                waited |= w.change_waits() && w.sequence.is_some();
            });
            assert!(waited, "the change waited while the lane played");
            assert_eq!(carried + merged, planned, "a program change, {late:?} late: {carried} carried");
            let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song(), late, |e, _, w, k| {
                if k == 5 {
                    let now = w.clock.now();
                    w.on_connected(e, now);
                }
            });
            assert_eq!(carried + merged, planned, "a mode probe, {late:?} late: {carried} carried");
            assert!(merged > 30, "{merged} merged");
        }
    }

    /// A fine stream that holds LEFT's FINE sends its own value in its dumps, so a lane's FINE
    /// waits behind it, and the stream's end lets go of the last value alone: here the one FINE
    /// began at, so nothing. Seen failing with the moves of each wake given to a scheduler of their
    /// own: "0ns late: 0 carried, left: 0, right: 60".
    #[test]
    fn moves_of_a_fine_a_stream_holds_are_counted() {
        let base = quiet_base();
        let held = base.patch().get(CcTarget::Panel(0), panel::SG_FINE);
        for late in [0, 3] {
            let late = Duration::from_millis(late);
            let song = toggles(CcTarget::Panel(0), panel::SG_FINE, held, held / 2);
            let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song, late, |_, tx, w, k| {
                if k == 0 {
                    let field = fine_stream::FineField { panel: 0, knob: fine_stream::FineKnob::Fine };
                    tx.send(Command::Trim(TrimCommand::Start(Box::new(FineStream::new(base.clone(), vec![field], 10.0))))).unwrap();
                }
                if k > 0 && w.sequence.is_none() && w.fine.is_some() {
                    tx.send(Command::Trim(TrimCommand::End)).unwrap();
                }
            });
            assert_eq!(carried + merged, planned, "{late:?} late: {carried} carried");
            assert!(merged > 40, "{merged} merged");
        }
    }

    /// Steps that carry a semantic patch are read CC by CC like raw ones, also when more CCs move
    /// than a 10 ms span sends and they wait in the queue. Seen failing with
    /// `sequencer::apply_controls` giving the moves of raw CCs alone: "0ns late: 357 carried, left:
    /// 357, right: 1679".
    #[test]
    fn moves_of_patch_steps_are_counted_cc_by_cc() {
        let base = quiet_base();
        for late in [0, 7] {
            let late = Duration::from_millis(late);
            let song = song_of((0..40u64).map(|k| {
                let mut patch = PartialSemanticPatch::default();
                for p in 0..3 {
                    let x = 0.1 + 0.2 * (k % 4) as f32;
                    let params = patch.panel_mut(p);
                    params.sg_mod_mg1 = Some(x);
                    params.cutoff = Some(1.0 - x);
                    params.temperament_cents = Some([100.0 * x; 12]);
                }
                (3 + 2 * k, patch, vec![], None)
            }));
            let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song, late, |_, _, _, _| {});
            assert_eq!(carried + merged, planned, "{late:?} late: {carried} carried");
            assert!(planned > 1000, "{planned} planned");
        }
    }

    /// The speaker saver holds a hot panel's volume down, so of the values a lane sets only what
    /// the live patch takes is a move. Seen failing with `sequencer::apply_controls` letting the
    /// saver judge the last step of a wake alone: "5ms late: 8 carried, left: 52, right: 32".
    #[test]
    fn moves_the_speaker_saver_holds_down_are_counted_at_what_it_lets_through() {
        let volume = ps3300_core::cc::mixer::CH1_VOLUME;
        let mut base = quiet_base();
        for (target, cc, v) in [
            (CcTarget::Mixer, ps3300_core::cc::mixer::CH_ON[0], 127),
            (CcTarget::Mixer, volume, 60),
            (CcTarget::Panel(0), panel::DLPF_PEAK, 120),
            (CcTarget::Panel(0), panel::RESO_INT, 120),
        ] {
            assert!(base.set_cc(target, cc, v));
        }
        for late in [0, 5] {
            let late = Duration::from_millis(late);
            let values = [127, 110, 60, 120, 100, 127, 80];
            let song = song_of((0..56u64).map(|k| (3 + k, PartialSemanticPatch::default(), vec![(CcTarget::Mixer, volume, values[k as usize % 7])], None)));
            let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song, late, |_, _, _, _| {});
            assert_eq!(carried + merged, planned, "{late:?} late: {carried} carried");
            assert!(planned > 20, "{planned} planned");
        }
    }

    /// LEFT with its resonators up and its volume at `volume`; it is hot while its PEAK is up too.
    fn nearly_hot_base(volume: u8, peak: u8) -> ProgramImage {
        let mut base = quiet_base();
        for (target, cc, v) in [
            (CcTarget::Mixer, ps3300_core::cc::mixer::CH_ON[0], 127),
            (CcTarget::Mixer, ps3300_core::cc::mixer::CH1_VOLUME, volume),
            (CcTarget::Panel(0), panel::DLPF_PEAK, peak),
            (CcTarget::Panel(0), panel::RESO_INT, 120),
        ] {
            assert!(base.set_cc(target, cc, v));
        }
        base
    }

    /// A panel that turns hot, or cools down, between two steps of a lane: each step meets the
    /// ceiling as it stands after that step, whether a wake takes the steps one by one or all at
    /// once. So the counts balance and the lane ends at the same volume, however late the wakes.
    /// Seen failing with one ceiling, the wake's last, for all its steps: "heats, 4ms late: 1
    /// carried, left: (3, 1), right: (3, 3)"; and with the saver judging the last step alone:
    /// "cools, 4ms late: the volume the lane ends at, left: 120, right: 100".
    #[test]
    fn a_ceiling_that_changes_between_two_steps_is_met_step_by_step() {
        let volume = ps3300_core::cc::mixer::CH1_VOLUME;
        let step = |at_ms, target, cc, v| (at_ms, PartialSemanticPatch::default(), vec![(target, cc, v)], None);
        let (level, peak) = (|at, v| step(at, CcTarget::Mixer, volume, v), |at, v| step(at, CcTarget::Panel(0), panel::DLPF_PEAK, v));
        // Volume up, then the panel turns hot and the saver pulls it back: three moves.
        let heats = (nearly_hot_base(100, 20), vec![level(3, 120), peak(5, 120)], 3);
        // The volume asked for over the ceiling stays at it once the panel has cooled down: two.
        let cools = (nearly_hot_base(60, 120), vec![level(3, 120), peak(5, 20)], 2);
        for (name, (base, steps, moves)) in [("heats", heats), ("cools", cools)] {
            for late in [0, 4] {
                let late = Duration::from_millis(late);
                let mut end = 0;
                let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song_of(steps.clone()), late, |e, _, _, _| {
                    end = e.live_patch().get(CcTarget::Mixer, volume);
                });
                assert_eq!((planned, carried + merged), (moves, moves), "{name}, {late:?} late: {carried} carried");
                assert_eq!(end, 100, "{name}, {late:?} late: the volume the lane ends at");
            }
        }
    }

    /// A late wake takes a raw CC and then a semantic patch that sets the same control: the later
    /// one stands, as it does on time. Seen failing with a wake's patches all set before its raw
    /// CCs: "4 ms late, left: 101, right: 32".
    #[test]
    fn a_late_wake_leaves_a_control_at_its_last_step_s_value() {
        let base = quiet_base();
        for late in [0, 4] {
            let mut patch = PartialSemanticPatch::default();
            patch.panel_mut(0).cutoff = Some(0.25);
            let mut want = SemanticPatch::from_hardware(&base.patch());
            want.apply(&patch);
            let want = want.to_hardware(Default::default()).get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
            let song = song_of([
                (3, PartialSemanticPatch::default(), vec![(CcTarget::Panel(0), panel::DLPF_CUTOFF, 101)], None),
                (5, patch, vec![], None),
            ]);
            let mut end = 0;
            let (planned, carried, merged) = moves_of(ps3300_core::pot_law::InUse::CURVE, &base, song, Duration::from_millis(late), |e, _, _, _| {
                end = e.live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
            });
            assert_eq!(end, want, "{late} ms late");
            assert_eq!(carried + merged, planned, "{late} ms late: {carried} carried");
        }
    }

    /// Lanes made from a seed: `steps` steps 0 to 4 ms apart, each setting up to `most` of `ccs`
    /// once. A switch gets its positions' own values, the ones a dump reads back, so that
    /// [`moves_of`] sees a dump change nothing no step moved.
    fn dense_lane(seed: u64, steps: u64, most: u64, ccs: &[(CcTarget, u8)]) -> NoteSequence {
        let mut image = quiet_base();
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut below = move |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) % n
        };
        let mut at = 3;
        song_of((0..steps).map(|_| {
            at += below(5);
            let mut set: Vec<(CcTarget, u8, u8)> = Vec::new();
            for _ in 0..=below(most) {
                let (target, cc) = ccs[below(ccs.len() as u64) as usize];
                if set.iter().all(|s| (s.0, s.1) != (target, cc)) {
                    assert!(image.set_cc(target, cc, below(128) as u8));
                    set.push((target, cc, image.patch().get(target, cc)));
                }
            }
            (at, PartialSemanticPatch::default(), set, None)
        }))
    }

    /// Lanes that set more CCs than a 10 ms span sends balance under either pot law, on time and
    /// late. Under the table a pot's dump carries values that still wait in the queue; with the
    /// speaker saver's own controls in the lane, panels turn hot and cool down all through it. Seen
    /// failing with `OutputScheduler::dump_leaves` passing the queue over: "a table, panel CCs, seed
    /// 117, 0ns late: planned 862, carried 610, merged 266"; with it leaving `last_sent` alone, for
    /// 254 merged there; and with the saver judging the last step of a wake alone: "the curve, the
    /// saver's, seed 2, 2.5ms late: planned 251, carried 207, merged 45".
    #[test]
    fn dense_lanes_balance_under_either_pot_law() {
        let panels: Vec<(CcTarget, u8)> = (0..3).flat_map(|p| panel::ALL.iter().map(move |&cc| (CcTarget::Panel(p), cc))).collect();
        let saver: Vec<(CcTarget, u8)> = (0..3u8)
            .flat_map(|p| [(CcTarget::Panel(p), panel::DLPF_PEAK), (CcTarget::Panel(p), panel::RESO_INT)])
            .chain(ps3300_core::cc::mixer::CH_VOLUME.into_iter().chain(ps3300_core::cc::mixer::CH_ON).map(|cc| (CcTarget::Mixer, cc)))
            .collect();
        let laws = [("the curve", ps3300_core::pot_law::InUse::CURVE), ("a table", synthetic_table())];
        let mut off = Vec::new();
        for (law_name, law) in laws {
            for (ccs_name, ccs) in [("panel CCs", &panels), ("the saver's", &saver)] {
                // The last three put a control back while a dump has already carried it away.
                for seed in (0..10).chain([15, 117, 137]) {
                    let late = Duration::from_micros([0, 6800, 2500][seed as usize % 3]);
                    let (planned, carried, merged) = moves_of(law, &quiet_base(), dense_lane(seed, 80, 6 + seed % 20, ccs), late, |_, _, _, _| {});
                    assert!(planned > 100, "{planned} planned");
                    if carried + merged != planned {
                        off.push(format!("{law_name}, {ccs_name}, seed {seed}, {late:?} late: planned {planned}, carried {carried}, merged {merged}"));
                    }
                }
            }
        }
        assert!(off.is_empty(), "{} of 52 lanes do not balance:\n{}", off.len(), off.join("\n"));
    }

    /// A song that starts while a preset load still drains supersedes values of the preset, not
    /// moves of its own: those count apart, and all four FINE moves leave with nothing merged. Seen
    /// failing with `OutputScheduler::stage` counting every value it replaces as a step's: "left:
    /// 33, right: 0".
    #[test]
    fn values_a_preset_left_in_the_queue_are_not_counted_as_merged_moves() {
        let base = quiet_base();
        let e = Engine::start(EngineConfig { midi_enabled: false, pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() });
        e.write(|s| s.live_patch = base.patch());
        let (_tx, mut w, clock) = clocked_worker(&e);
        w.last_dump = Some(base.clone());
        let life = WorkerLife::new();
        wake_until_quiet(&mut w, &life);
        let (writer, log) = send_log::send_log(4096, 4096);
        w.send_log = writer;
        w.sent.clear();

        let other = |target, cc, by: u8| (base.patch().get(target, cc) + by) % 128;
        e.write(|s| {
            for p in 0..3 {
                for &cc in panel::ALL.iter().filter(|&&cc| cc != panel::DLPF_PEAK) {
                    s.live_patch.set(CcTarget::Panel(p), cc, other(CcTarget::Panel(p), cc, 40));
                }
            }
        });
        // One grid tick sends the first 35 of them; the rest wait when the song starts.
        while w.sent.is_empty() {
            assert!(w.wake(&life).is_none());
            w.wait();
        }
        let right = CcTarget::Panel(2);
        let first: Vec<(CcTarget, u8, u8)> =
            panel::ALL.iter().filter(|&&cc| cc != panel::DLPF_PEAK).map(|&cc| (right, cc, if cc == panel::SG_FINE { 3 } else { other(right, cc, 80) })).collect();
        let steps = [(1, first)].into_iter().chain([(41, 27), (81, 28), (121, 29)].map(|(at, v)| (at, vec![(right, panel::SG_FINE, v)])));
        w.sequence = Some(SequencePlayer::new(song_of(steps.map(|(at, ccs)| (at, PartialSemanticPatch::default(), ccs, None))), clock.now()));
        wake_until_quiet(&mut w, &life);
        while w.sequence.is_some() {
            wake_until_quiet(&mut w, &life);
        }
        let channel = right.channel();
        let fine: Vec<u8> = w.sent.iter().filter(|m| m[..2] == [0xB0 | channel, panel::SG_FINE]).map(|m| m[2]).collect();
        assert_eq!(fine, [3, 27, 28, 29], "every FINE move left");
        let read = log.window(send_log::Since::Ago(Duration::from_secs(600))).unwrap();
        assert_eq!(read.wakes.iter().map(Wake::merged).sum::<u32>(), 0, "{:?}", read.wakes);
        assert!(read.wakes.iter().map(|w| w.staged_untimed).sum::<u32>() > 20, "the preset's own: {:?}", read.wakes);
        e.shutdown();
    }

    /// What the app's demo synth takes is logged as taken by the demo, not as accepted by a port:
    /// nothing left the app. Seen failing with `Worker::hand_off` giving `Accepted` for any
    /// stand-in: "left: Accepted, right: Demo".
    #[test]
    fn what_the_demo_synth_takes_is_logged_as_the_demo_s() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let (writer, log) = send_log::send_log(4096, 8);
        w.send_log = writer;
        let now = Instant::now();
        w.demo(&e, Some(FakeSynth::demo(ProgramImage::from_patch(&e.live_patch()))), now).unwrap();
        w.send_raw(&[0xB0, 34, 1]);
        let read = log.window(send_log::Since::Ago(Duration::from_secs(60))).unwrap();
        assert_eq!(read.messages.last().unwrap().outcome, Outcome::Demo);
        assert!(read.messages.iter().all(|m| m.outcome != Outcome::Accepted), "no port took anything");
        e.shutdown();
    }

    /// From the call that starts a playback until the worker takes it up, the send log says one
    /// waits, so its last playback is not read as this one. Seen failing with
    /// `Engine::playback_command` counting nothing: "left: None, right: Some("first")".
    #[test]
    fn a_playback_just_started_waits_in_the_send_log_until_it_is_taken_up() {
        let e = offline();
        let song = |name: &str| NoteSequence { name: name.into(), ..fine_lane(&[(3, 90)]) };
        e.play_sequence(song("first"), 0).unwrap();
        assert!(wait_until(|| !e.send_log().playback_waits(), 2000));
        let last = || e.send_log().window(send_log::Since::LastPlayback).and_then(|r| r.playback).map(|p| p.name);
        assert_eq!(last().as_deref(), Some("first"));
        e.play_sequence(song("second"), 0).unwrap();
        assert!(e.send_log().playback_waits() || last().as_deref() == Some("second"), "never the first as this one");
        assert!(wait_until(|| !e.send_log().playback_waits(), 2000));
        assert_eq!(last().as_deref(), Some("second"));
        e.shutdown();
        assert!(e.play_sequence(song("third"), 0).is_err());
        assert!(!e.send_log().playback_waits(), "a refused playback never comes");
    }

    /// One wake that comes 2 ms late takes two toggles, 1 ms apart, of a CC that then holds what it
    /// held: nothing leaves, and the log shows the wake with two controls, one value replaced and
    /// one CC cancelled, and no message. The same two served by a wake each both leave and show as
    /// not merged. Seen failing with `Worker::log_wake` writing nothing: "left: [], right: [Wake {
    /// at: 64.998833ms, late: 2ms, grid: false, controls: 2, ccs: 2, replaced: 1, cancelled: 1, ..";
    /// and with the due time of the first control given for the last: "last_due: Some(62.999292ms)"
    /// for "last_due: Some(63.999292ms)".
    #[test]
    fn two_toggles_in_one_late_wake_are_logged_as_merged_and_not_as_sent() {
        let e = offline();
        let fake = FakeSynth::new();
        let (_tx, mut w, clock) = clocked_worker(&e);
        w.config.fake_synth = Some(fake.clone());
        let (writer, log) = send_log::send_log(64, 64);
        w.send_log = writer;
        let life = WorkerLife::new();
        loop {
            let before = w.sent.len();
            assert!(w.wake(&life).is_none());
            w.wait();
            if w.sent.len() == before {
                break;
            }
        }
        let held = e.live_patch().get(CcTarget::Panel(0), panel::SG_FINE);
        let run = |w: &mut Worker, late: Duration| {
            assert!(w.wake(&life).is_none(), "a grid tick, so the next is 10 ms away");
            let t = clock.now();
            let song = fine_lane(&[(3, held + 30), (4, held)]);
            w.send_log.playback(PlaybackKind::MidiFile, "lane", t, Duration::from_millis(4));
            w.sequence = Some(SequencePlayer::new(song, t));
            let from = fake.received().len();
            while w.sequence.is_some() {
                w.wait();
                clock.sleep_until(clock.now() + late);
                assert!(w.wake(&life).is_none());
            }
            let read = log.window(send_log::Since::LastPlayback).unwrap();
            assert_eq!(as_received(&read.messages), as_logged(&fake.received_since(from)));
            w.wait();
            while clock.now() < t + TICK {
                assert!(w.wake(&life).is_none());
                w.wait();
            }
            (log.instant(Duration::ZERO), t, read)
        };
        let (zero, t, late) = run(&mut w, Duration::from_millis(2));
        assert!(late.messages.is_empty(), "{:?}", late.messages);
        let after = |ms| t + Duration::from_millis(ms) - zero;
        let merged = Wake { at: after(5), late: Duration::from_millis(2), last_due: Some(after(4)), controls: 2, ccs: 2, replaced: 1, cancelled: 1, ..Default::default() };
        assert_eq!(late.wakes, [merged]);

        let (zero, t, on_time) = run(&mut w, Duration::ZERO);
        let sent: Vec<(Duration, u8)> = on_time.messages.iter().map(|m| (zero + m.at - t, m.bytes().unwrap()[2])).collect();
        assert_eq!(sent, [(Duration::from_millis(3), held + 30), (Duration::from_millis(4), held)]);
        assert!(on_time.wakes.iter().all(|w| (w.controls, w.replaced + w.cancelled) == (1, 0)), "{:?}", on_time.wakes);
        e.shutdown();
    }

    /// A message the port refuses is logged as refused, and one with no port at all as going
    /// nowhere: neither reads as sent. Seen failing with `Worker::wire` logging `Accepted` whatever
    /// `Worker::hand_off` said: "left: [Accepted, Accepted], right: [NoPort, Refused]".
    #[test]
    fn a_refused_send_is_marked_in_the_log() {
        let e = offline();
        let (_tx, mut w) = worker(&e, WireLayout::default());
        let (writer, log) = send_log::send_log(8, 8);
        w.send_log = writer;
        w.send_raw(&[0xB0, 34, 1]);
        w.port_takes = Some(0);
        w.send_raw(&[0xB0, 34, 2]);
        let read = log.window(send_log::Since::Ago(Duration::from_secs(60))).unwrap();
        assert_eq!(read.messages.iter().map(|m| m.outcome).collect::<Vec<_>>(), [Outcome::NoPort, Outcome::Refused]);
        e.shutdown();
    }

    /// Messages that wait in the outbox are logged when they leave and not before: a PULL's 11h at
    /// once, the program change 10 ms after it and the note asked meanwhile behind it. A 41h dump
    /// sent as given is there too, by kind and length. Seen failing with the log written in
    /// `Worker::send_raw`, where a message is handed over to wait: "the change and the note still
    /// wait, left: [.., ("program_change", 0ns), ("sysex_11h", 0ns), ("note_on", 0ns)]".
    #[test]
    fn a_message_from_the_outbox_and_a_sysex_are_logged_when_they_leave() {
        let e = offline();
        let (tx, mut w, clock) = clocked_worker(&e);
        w.config.fake_synth = Some(FakeSynth::new());
        let (writer, log) = send_log::send_log(256, 8);
        w.send_log = writer;
        clock.sleep_until(log.instant(Duration::ZERO));
        let t = clock.now();
        tx.send(Command::DumpRequest(None)).unwrap();
        tx.send(Command::Program(ProgramSlot::new(1, 4))).unwrap();
        w.commands(&e, t);
        w.note_on_to(60, 90, Some(0));
        let kinds = || {
            let read = log.window(send_log::Since::Ago(Duration::from_secs(60))).unwrap();
            read.messages.iter().map(|m| (m.kind(), log.instant(m.at) - t)).collect::<Vec<_>>()
        };
        // The change's two bank select CCs go ahead of it at once; they are not spaced.
        let at_once = [("sysex_11h", Duration::ZERO), ("cc", Duration::ZERO), ("cc", Duration::ZERO)];
        assert_eq!(kinds(), at_once.map(|(k, at)| (k.to_string(), at)), "the change and the note still wait");
        w.settle();
        let dump = sysex::current_dump_image(0, &open_image(12, "Pad"));
        w.send_as_given(&dump);
        let after = Duration::from_millis(10);
        let later = [("program_change", after), ("note_on", after), ("sysex_11h", after * 2), ("sysex_41h", after * 2)];
        assert_eq!(kinds()[at_once.len()..], later.map(|(k, at)| (k.to_string(), at)));
        let last = *log.window(send_log::Since::Ago(Duration::from_secs(60))).unwrap().messages.last().unwrap();
        assert_eq!((last.len as usize, last.bytes()), (dump.len(), None));
        e.shutdown();
    }

    /// The worker ending while a program change waits for its spacing sends the change at once,
    /// with what waited behind it, and the release after them: no wake comes after the drop guard
    /// to send what waits. Seen failing with `Worker::send_all_waiting` left out of
    /// `Worker::release_on_exit`: the release waited behind the change, and neither the change nor
    /// the key's release nor All Notes Off reached the synth.
    #[test]
    fn the_way_out_sends_a_waiting_program_change_ahead_of_the_release() {
        let e = offline();
        let (_tx, mut w, clock, fake) = a_program_change_waiting(&e);
        w.note_on_to(60, 90, Some(0));
        w.audition_offs.push((clock.now() + Duration::from_secs(2), 60, Some(0)));
        let from = fake.received().len();
        drop(WorkerExit { worker: w, life: Arc::new(WorkerLife::new()), why: Some((WorkerState::Stopped, "shut down".into())) });
        let after = fake.received_since(from);
        let first = |f: &dyn Fn(&[u8]) -> bool| after.iter().position(|m| f(m));
        let change = first(&|m| is_program_change(m));
        let key = first(&|m| m[..] == messages::note_on(0, 60, 90)[..]);
        let release = first(&|m| m[..] == messages::note_off(0, 60)[..]);
        let all_off = first(&|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == 123);
        assert!(
            matches!((change, key, release, all_off), (Some(c), Some(k), Some(r), Some(a)) if c < k && k < r && r < a),
            "the change, the key behind it, its release and All Notes Off, in that order: {after:?}"
        );
        e.shutdown();
    }

    /// A connect drops what waited for its spacing on the last connection (a port swapped for
    /// another in one scan), so its own All Notes Off and All Sound Off go out first and the old
    /// connection's program change never reaches the new port. Seen failing with the outbox kept
    /// at the connect (the clear in `Worker::on_connected` left out): the connect's silence waited
    /// behind the old change, and the change then went out on the new connection.
    #[test]
    fn a_connect_drops_what_waited_for_the_last_connection() {
        let e = offline();
        let (_tx, mut w, _clock, _fake) = a_program_change_waiting(&e);
        let from = w.sent.len();
        w.on_connected(&e, w.clock.now());
        let silence: Vec<Vec<u8>> = w.config.layout.panic_messages().iter().map(|m| m.to_vec()).collect();
        assert!(w.sent[from..].starts_with(&silence), "the connect's silence first: {:?}", &w.sent[from..]);
        w.settle();
        assert!(!w.sent[from..].iter().any(|m| is_program_change(m)), "no change on the new connection: {:?}", &w.sent[from..]);
        e.shutdown();
    }

    /// The link going while a program change waits for its spacing ends the wait: with no synth
    /// nothing answers, so there is nothing to space from, and the next wake sends the change at
    /// once. Seen failing with `Worker::outbox_due` reading the spacing whatever the link: the
    /// change left 10 ms after the PULL, at the next grid tick.
    #[test]
    fn the_link_going_ends_a_spacing_wait() {
        let e = offline();
        let (_tx, mut w, clock, _fake) = a_program_change_waiting(&e);
        let life = WorkerLife::new();
        let t0 = clock.now();
        assert!(w.wake(&life).is_none(), "the grid tick at the start");
        assert!(w.change_waits());
        w.config.fake_synth = None;
        assert!(!w.linked(), "the link is gone");
        w.wait();
        assert!(w.wake(&life).is_none());
        let changes: Vec<Instant> = w.sent.iter().zip(&w.sent_at).filter(|(m, _)| is_program_change(m)).map(|(_, &t)| t).collect();
        assert_eq!(changes, [t0], "the change at the wake after the link went, ms after the start: {:?}", changes.iter().map(|t| (*t - t0).as_millis()).collect::<Vec<_>>());
        assert!(w.outbox.is_empty());
        e.shutdown();
    }

    /// CoreMIDI's open blocks (1.4 and 2.8 s on the unit), and it runs on the scan's own
    /// thread: through a 700 ms open the worker keeps ticking. Seen failing with the tick waiting
    /// for the scan's result: the time since the last tick rose every reading, to 487 ms.
    #[test]
    fn a_slow_port_open_does_not_hold_up_the_ticks() {
        let (entered_tx, entered) = mpsc::channel();
        let entered_tx = Mutex::new(entered_tx);
        let ports = PortAccess {
            list: Arc::new(Vec::<String>::new),
            open: Arc::new(move |_, _| {
                let _ = entered_tx.lock().unwrap().send(std::thread::current().name().map(str::to_string));
                std::thread::sleep(Duration::from_millis(700));
                None
            }),
        };
        let config = EngineConfig { midi_enabled: true, midi_lock: own_lock("slowopen"), ports: Some(ports), pot_law: ps3300_core::pot_law::InUse::CURVE, ..Default::default() };
        let e = Engine::start(config);
        let thread = entered.recv_timeout(Duration::from_secs(3)).expect("the scan opened");
        assert_eq!(thread.as_deref(), Some("ps3300-midi-scan"));
        let began = Instant::now();
        let mut quiet = Vec::new();
        while began.elapsed() < Duration::from_millis(500) {
            quiet.push(e.worker_status().last_tick_ms_ago.unwrap_or(u64::MAX));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(quiet.iter().all(|&ms| ms < 300), "the worker ticked through the open, ms since a tick: {quiet:?}");
        e.shutdown();
    }

    /// The scan's thread ends with its worker, for each way the worker ends, with
    /// a scan's open under way: a shutdown, a panic in a tick, the engine dropped. The open finishes
    /// and the thread ends, dropping its ports (the open's `Arc` comes back to the test's one).
    /// Seen failing with the thread holding a sender of its own asks and ignoring a failed result
    /// send: for the shutdown the thread was still running 3 s on.
    #[test]
    fn the_scan_s_thread_ends_with_its_worker_mid_scan() {
        for end in ["shutdown", "panic", "dropped"] {
            let (entered_tx, entered) = mpsc::channel::<()>();
            let (go, gate) = mpsc::channel::<()>();
            let (entered_tx, gate) = (Mutex::new(entered_tx), Mutex::new(gate));
            let open: PortOpener = Arc::new(move |_, _| {
                let _ = entered_tx.lock().unwrap().send(());
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(5));
                Some(Opened::Pretend)
            });
            let ports = PortAccess { list: Arc::new(Vec::<String>::new), open: open.clone() };
            let e = Engine::start(EngineConfig { midi_enabled: true, midi_lock: own_lock(&format!("scanend-{end}")), ports: Some(ports), ..Default::default() });
            entered.recv_timeout(Duration::from_secs(3)).expect("the scan's open began");
            match end {
                "shutdown" => assert!(e.shutdown(), "the shutdown does not wait for the open"),
                "panic" => {
                    e.command(Command::Fault(TestFault::Panic)).unwrap();
                    assert!(wait_until(|| e.worker_status().state == WorkerState::Panicked, 2000), "{:?}", e.worker_status());
                }
                _ => drop(e),
            }
            go.send(()).unwrap();
            assert!(wait_until(|| Arc::strong_count(&open) == 1, 3000), "{end}: the scan's thread ended ({} holders of its ports)", Arc::strong_count(&open));
        }
    }

    /// A panic in CoreMIDI's list or open is caught on the scan's thread and handed back as
    /// a failed scan, and the same thread serves the next scan. Seen failing with the scan run
    /// outside `catch_unwind`: the thread died, and no result came.
    #[test]
    fn the_scan_s_thread_survives_a_panic_in_the_list() {
        let (calls, threads) = (Arc::new(AtomicU64::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (c, t) = (calls.clone(), threads.clone());
        let ports = PortAccess {
            list: Arc::new(move || {
                t.lock().unwrap().push(std::thread::current().id());
                assert!(c.fetch_add(1, Ordering::Relaxed) > 0, "a test asked the list to panic");
                vec!["PS-3300".to_string()]
            }),
            open: Arc::new(|_, _| Some(Opened::Pretend)),
        };
        let scanner = ScanThread::spawn(ports).unwrap();
        let (incoming, _arrived) = mpsc::channel();
        let ask = |id| ScanAsk { id, current: None, wanted: None, incoming: incoming.clone() };
        scanner.asks.send(ask(1)).unwrap();
        let first = scanner.done.recv_timeout(Duration::from_secs(3)).expect("the failed scan's result");
        assert!(first.failed.as_deref().is_some_and(|f| f.contains("a test asked the list to panic")), "{:?}", first.failed);
        let _ = scanner.asks.send(ask(2));
        let second = scanner.done.recv_timeout(Duration::from_secs(3)).expect("the next scan's result");
        assert_eq!((second.id, second.ports, second.opened.is_some(), second.failed), (2, vec!["PS-3300".to_string()], true, None));
        let t = threads.lock().unwrap();
        assert!(t.len() == 2 && t[0] == t[1], "one thread served both");
    }

    /// A connect's mode probe gives up with its edit-buffer request unanswered, an
    /// edit goes on, and the probe's reply comes late with the synth's sound from before the edit:
    /// 1.8 s after the connect, and 2 ms after the give-up, when the request, sent 5 ms after the
    /// probe's wait began, has not waited its own 1500 ms. The edit survives both; a PULL after
    /// still takes the synth's reply. Seen failing with
    /// `probe_reply_overdue` never set (the 1.8 s reply was loaded over the edit), and with the
    /// give-up's move of `dump_asks` to the late ones taken out (the reply 2 ms after the give-up
    /// paired with the probe's request and was loaded).
    #[test]
    fn an_edit_after_the_probe_gave_up_survives_the_probe_s_late_reply() {
        for after_give_up in [Duration::from_millis(300), Duration::from_millis(2)] {
            let fake = FakeSynth::new();
            fake.set_answer_reads(false);
            let e = offline();
            let (tx, rx) = mpsc::channel();
            let layout = WireLayout { global_channel: 15, multi_channel: true };
            let mut w = Worker::new(Arc::downgrade(&e), rx, EngineConfig { midi_enabled: false, layout, fake_synth: Some(fake), ..Default::default() });
            let before = open_image(12, "Before");
            // Drive the spacing queue and the injected replies on one clock.
            // An immediate wall-clock PULL could still be in the outbox when
            // the test injected what it called that request's answer.
            let t0 = Instant::now();
            let clock = TestClock(Arc::new(Mutex::new(t0 + Duration::from_millis(5))));
            w.clock = Box::new(clock.clone());
            w.on_connected(&e, t0);
            let gave_up = t0 + crate::mode_probe::REPLY_TIMEOUT;
            clock.sleep_until(gave_up);
            w.probe_tick(&e, gave_up);
            assert!(w.probe.is_none(), "the probe gave up");
            let edit = (before.patch().get(CcTarget::Panel(2), panel::DLPF_PEAK) + 33) % 128;
            e.write(|s| s.set_cc_live(CcTarget::Panel(2), panel::DLPF_PEAK, edit));
            w.send_tick(&e, gave_up);
            clock.sleep_until(gave_up + after_give_up);
            w.incoming_tx.send((clock.now(), sysex::current_dump_image(15, &before))).unwrap();
            w.incoming(&e);
            assert_eq!(e.live_patch().get(CcTarget::Panel(2), panel::DLPF_PEAK), edit, "the edit survives a reply {after_give_up:?} after the give-up");
            tx.send(Command::DumpRequest(None)).unwrap();
            w.commands(&e, clock.now());
            assert_eq!(w.sent.last(), Some(&sysex::current_dump_request(15)));
            assert_eq!(w.dump_asks.len(), 1);
            let pulled = open_image(31, "Pulled");
            w.incoming_tx.send((clock.now(), sysex::current_dump_image(15, &pulled))).unwrap();
            w.incoming(&e);
            assert_eq!(e.live_patch().metadata.name, "Pulled", "a PULL's reply is taken");
            e.shutdown();
        }
    }

    /// A panic in a tick ends the engine's claim on the MIDI lock
    /// as the worker's thread unwinds, with the engine still held, so another process can drive the
    /// synth. Seen failing with the thread's end of the claim forgotten (`std::mem::forget` of
    /// `ends_claim`): the lock stayed held after the worker read as panicked.
    #[test]
    fn a_panic_in_a_tick_ends_the_midi_lock_claim() {
        let lock = own_lock("tickpanic");
        let ports = PortAccess { list: Arc::new(Vec::<String>::new), open: Arc::new(|_, _| None) };
        let e = Engine::start(EngineConfig { midi_enabled: true, midi_lock: lock.clone(), ports: Some(ports), ..Default::default() });
        assert!(e.midi_refusal().is_none(), "this engine holds the lock");
        assert!(crate::authority::check(&lock).is_err(), "so another take is refused");
        e.command(Command::Fault(TestFault::Panic)).unwrap();
        assert!(wait_until(|| e.worker_status().state == WorkerState::Panicked, 2000), "{:?}", e.worker_status());
        assert!(wait_until(|| crate::authority::check(&lock).is_ok(), 2000), "the lock is free once the worker's thread ended");
    }
}
