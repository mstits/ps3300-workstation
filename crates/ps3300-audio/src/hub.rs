//! The always-on audio hub: up to two live inputs, the synth and a
//! microphone, each feeding a rewind ring from its audio callback.
//!
//! The callback does three things and nothing else: it stores the chosen
//! channel into the ring (`ring`, no lock, no allocation), checks the
//! stream's own timestamps for audio that never arrived, and publishes which
//! sample index it reached at which `Instant`. That `Instant` comes from the
//! stream's capture clock, not from when the callback ran (`StreamClock`); when
//! the callback ran is kept apart, for liveness. Everything else (takes, the
//! level guard, `capture_last`, the soak check) reads the ring from ordinary
//! threads.
//!
//! The overrun counter adds up everything that lost audio: callbacks the
//! stream skipped (a gap in its timestamps), stream errors, and readers that
//! fell more than the ring's length behind.
//!
//! An input stops delivering when its device is unplugged or when coreaudiod
//! restarts, which every device loses at once (each PS-3300 Call driver install
//! and uninstall restarts it). The stream is not ended by either: it waits to be
//! stopped, and [`HubInput::is_live`] turns false after [`STALL_AFTER`]. The
//! settings home (`settings_tools::inputs` in ps3300-mcp) owns which input each
//! role should have. It looks every few seconds while one is missing, and opens
//! it through [`AudioHub::switch`] once its device is listed.
//!
//! Listing and opening can hang with CoreAudio, so both go through
//! [`crate::door`]. An input for a role is opened under [`AudioHub::opening`], so
//! a take and the settings home never open one device twice.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use serde::{Deserialize, Serialize};

use crate::call::{DEFAULT_DEVICE, same_device};
use crate::door::Door;
use crate::guard::Trip;
use crate::ring::{self, Lost, Producer, Ring};

/// Input device tried first when no name is given.
pub const PREFERRED_INPUT: &str = "microAUDIO";
/// Seconds of audio each input keeps for `capture_last`.
pub const REWIND_SECONDS: u32 = 60;
/// Ring room past the rewind, so reading the full rewind is not overtaken by
/// the next callback while it copies.
const SLACK_SECONDS: u32 = 2;
/// How long an input may take to deliver its first buffer.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(3);
/// How long closing a stream waits for macOS to let go of it. One that takes longer is left to its
/// own thread, so a hung audio system holds up no caller, the program's end included.
pub const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// Levels are floored here, so silence reads as a number.
pub const FLOOR_DBFS: f32 = -120.0;
/// An open input whose newest buffer is older than this has stalled: unplugged, a stream error,
/// or a device that stopped calling back. Its ring holds the past, not now.
pub const STALL_AFTER: Duration = Duration::from_millis(500);

/// What an input is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The synth's audio output, patched into the interface.
    Synth,
    /// A microphone, for the voice.
    Mic,
}

impl Role {
    pub const ALL: [Role; 2] = [Role::Synth, Role::Mic];

    pub fn name(self) -> &'static str {
        match self {
            Role::Synth => "synth",
            Role::Mic => "mic",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        Role::ALL.into_iter().find(|r| r.name().eq_ignore_ascii_case(s.trim()))
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Default)]
struct Counters {
    callbacks: AtomicU64,
    dropped_callbacks: AtomicU64,
    dropped_frames: AtomicU64,
    stream_errors: AtomicU64,
    reader_overruns: AtomicU64,
}

/// An input's counters, read at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct HubStats {
    pub callbacks: u64,
    pub samples_written: u64,
    /// Gaps in the stream's timestamps: callbacks whose audio never arrived.
    pub dropped_callbacks: u64,
    /// Frames missing across those gaps.
    pub dropped_frames: u64,
    pub stream_errors: u64,
    /// Readers (a take's copy thread) that fell behind the ring and lost samples.
    pub reader_overruns: u64,
    /// Everything above that lost audio: dropped callbacks, stream errors and reader overruns.
    pub overruns: u64,
}

/// Which sample index the callback reached, the moment that sample was taken
/// (`nanos`, from the capture clock) and when the callback ran (`arrived`), each
/// as nanoseconds since the input's epoch. One writer (the callback), which never
/// waits. It fills the copy readers are not sent to and then moves the count on,
/// so a callback the OS pauses part way leaves the last stamp readable. With one
/// copy behind a sequence count, readers gave up on a paused callback and the
/// input read as one that had never delivered: a Stage run ended on it
/// (2026-12-18).
#[derive(Debug, Default)]
pub(crate) struct Anchor {
    /// Stamps published. Stamp `n` is in `copies[n % 2]`.
    count: AtomicU64,
    /// Two stamps, each index, nanos, arrived.
    copies: [[AtomicU64; 3]; 2],
}

impl Anchor {
    pub(crate) fn store(&self, index: u64, nanos: u64, arrived: u64) {
        let n = self.fill(index, nanos, arrived);
        self.publish(n);
    }

    /// Writes the next stamp into the copy nobody is sent to, and gives its count.
    fn fill(&self, index: u64, nanos: u64, arrived: u64) -> u64 {
        let n = self.count.load(Ordering::Relaxed) + 1;
        // A reader that sees any number written below also sees the count before it, published by
        // the last store, and so knows its copy is being written over.
        fence(Ordering::Release);
        for (slot, v) in self.copies[(n % 2) as usize].iter().zip([index, nanos, arrived]) {
            slot.store(v, Ordering::Relaxed);
        }
        n
    }

    /// Sends readers to stamp `n`.
    fn publish(&self, n: u64) {
        self.count.store(n, Ordering::Release);
    }

    /// (index, nanos, arrived) as last stored; None only before the first. It goes round again
    /// only when a whole stamp was published while it read.
    pub(crate) fn load(&self) -> Option<(u64, u64, u64)> {
        loop {
            let n = self.count.load(Ordering::Acquire);
            if n == 0 {
                return None;
            }
            let [index, nanos, arrived] = self.copies[(n % 2) as usize].each_ref().map(|s| s.load(Ordering::Relaxed));
            fence(Ordering::Acquire);
            if self.count.load(Ordering::Relaxed) == n {
                return Some((index, nanos, arrived));
            }
        }
    }
}

/// How long `StreamClock` keeps a callback's delay as a candidate for the least.
const CLOCK_WINDOW: Duration = Duration::from_secs(2);

/// Puts a stream's capture clock onto `Instant`s. The stream says when each buffer's first
/// sample was taken on its own clock (`InputStreamTimestamp::capture`); the callback runs some
/// time after the buffer's last sample, later by however long the OS took to schedule it, which
/// varies from one callback to the next. Stamping a buffer when its callback ran carries that
/// delay into every time read from the ring: an onset reads late by it. The clock offset is
/// taken from the callback that ran soonest after its buffer ended among those of the last 2 to
/// 4 s (`CLOCK_WINDOW`, so a stream clock drifting against `Instant` is followed), and every
/// buffer is stamped at its own capture time plus that offset. This removes the scheduling
/// delay's spread and its mean over its least. What it cannot remove is the delay every callback
/// shares: the input's own latency (converter, driver buffer, safety offset) and the least
/// scheduling delay, since cpal 0.16 gives no device latency and only a callback's arrival ties
/// the stream clock to `Instant`. A stamp is never later than its own callback's arrival.
#[derive(Debug, Default)]
struct StreamClock {
    /// The current window: its first capture-clock end and the least offset in it, ns.
    current: Option<(Duration, i128)>,
    /// The least offset of the window before, ns.
    previous: Option<i128>,
}

impl StreamClock {
    /// `end` is the capture-clock time just after the buffer's last sample (its first sample's
    /// capture time plus its length); `arrived` is when its callback ran, ns since the epoch.
    /// Returns the moment to stamp `end` at, ns since the epoch.
    fn stamp(&mut self, end: Duration, arrived: u64) -> u64 {
        let end_ns = end.as_nanos() as i128;
        let offset = i128::from(arrived) - end_ns;
        match &mut self.current {
            Some((start, least)) if end.saturating_sub(*start) < CLOCK_WINDOW => *least = (*least).min(offset),
            _ => {
                self.previous = self.current.map(|(_, least)| least);
                self.current = Some((end, offset));
            }
        }
        let least = self.current.map(|(_, l)| l).into_iter().chain(self.previous).min().unwrap_or(offset);
        (end_ns + least).clamp(0, i128::from(arrived)) as u64
    }
}

struct Shared {
    vocoder_wake: atomic_waker::AtomicWaker,
    ring: Arc<Ring>,
    counters: Counters,
    anchor: Anchor,
    /// Each stamp's index by the clock every stream on this computer shares ([`stream_time`]).
    streamed: Anchor,
    epoch: Instant,
    sample_rate: u32,
}

/// `t` on the one clock all of this computer's streams stamp their buffers by (CoreAudio's host
/// time), from a zero of this process's own. An input's callback time is when its first sample
/// came in, and an output's is when its first sample goes out, each before the device's own delay:
/// measured on 2026-12-19 on a MacBook's microphone and speakers, where cpal's own `capture` and
/// `playback` stand a buffer further off, and a click came back 45.5 to 45.7 ms after these.
pub(crate) fn stream_time(t: cpal::StreamInstant) -> Option<Duration> {
    static ZERO: OnceLock<cpal::StreamInstant> = OnceLock::new();
    t.duration_since(ZERO.get_or_init(|| t.sub(Duration::from_secs(1)).unwrap_or(t)))
}

/// Finds audio a stream never delivered from the stream's own clock: each
/// callback's timestamp should follow the last one by the last buffer's length.
pub struct GapDetector {
    sample_rate: f64,
    last: Option<(Duration, usize)>,
}

impl GapDetector {
    pub fn new(sample_rate: u32) -> Self {
        Self { sample_rate: f64::from(sample_rate.max(1)), last: None }
    }

    /// `t` is the stream time of a buffer of `frames` frames. Returns the frames
    /// missing before it when the gap is more than half a buffer and at least 1 ms.
    pub fn check(&mut self, t: Duration, frames: usize) -> Option<u64> {
        let missing = self.last.and_then(|(prev, prev_frames)| {
            let expected = prev_frames as f64 / self.sample_rate;
            let gap = t.checked_sub(prev)?.as_secs_f64() - expected;
            (gap > (0.5 * expected).max(0.001)).then(|| (gap * self.sample_rate).round() as u64)
        });
        self.last = Some((t, frames));
        missing
    }
}

/// The producer side of one input: owned by the audio callback (or by a test
/// that feeds synthetic audio). Not `Clone`.
pub struct Writer {
    producer: Producer,
    shared: Arc<Shared>,
    gaps: GapDetector,
    clock: StreamClock,
}

impl Writer {
    /// Push one callback's samples. `capture` is when the buffer's first sample
    /// was taken, on the stream's own clock, when the backend gives one; `now` is
    /// when the callback ran. The newest index is stamped from `capture` through
    /// `StreamClock`, or at `now` without one. No lock, no allocation.
    pub fn push_block<I: ExactSizeIterator<Item = f32>>(&mut self, samples: I, capture: Option<Duration>, now: Instant) {
        let c = &self.shared.counters;
        let frames = samples.len();
        if let Some(t) = capture
            && let Some(missing) = self.gaps.check(t, frames)
        {
            c.dropped_callbacks.fetch_add(1, Ordering::Relaxed);
            c.dropped_frames.fetch_add(missing, Ordering::Relaxed);
        }
        self.producer.push(samples);
        c.callbacks.fetch_add(1, Ordering::Relaxed);
        let arrived = now.saturating_duration_since(self.shared.epoch).as_nanos() as u64;
        let nanos = match capture {
            Some(t) => {
                let length = Duration::from_nanos(frames as u64 * 1_000_000_000 / u64::from(self.shared.sample_rate.max(1)));
                self.clock.stamp(t + length, arrived)
            }
            None => arrived,
        };
        self.shared.anchor.store(self.producer.ring().written(), nanos, arrived);
        self.shared.vocoder_wake.wake();
    }

    /// Say where the last block stands on the streams' shared clock: its first sample came in at
    /// `first` ([`stream_time`]).
    fn streamed(&mut self, first: Duration, frames: usize) {
        let length = frames as u64 * 1_000_000_000 / u64::from(self.shared.sample_rate.max(1));
        self.shared.streamed.store(self.producer.ring().written(), first.as_nanos() as u64 + length, 0);
    }

    /// Push synthetic samples as one callback, now, with no stream clock.
    pub fn push(&mut self, samples: &[f32]) {
        self.push_block(samples.iter().copied(), None, Instant::now());
    }

    /// Push synthetic samples as one callback, now, whose first sample was taken at
    /// `stream_time` on the stream's clock.
    pub fn push_timed(&mut self, samples: &[f32], stream_time: Duration) {
        self.push_block(samples.iter().copied(), Some(stream_time), Instant::now());
    }

    #[cfg(test)]
    pub(crate) fn push_on_clock(&mut self, samples: &[f32], first: Duration) {
        self.push_timed(samples, first);
        self.streamed(first, samples.len());
    }

    pub fn stream_error(&self) {
        self.shared.counters.stream_errors.fetch_add(1, Ordering::Relaxed);
    }
}

/// One live input: its ring, its counters and the thread that owns its stream.
pub struct HubInput {
    shared: Arc<Shared>,
    /// A saved controller temporarily occupying Mic. Names alone cannot
    /// distinguish these from physical inputs or synthesized effects.
    pub(crate) replay: bool,
    // The rewind can contain private samples even after a microphone switch.
    pub(crate) was_mic: Arc<AtomicBool>,
    pub device: String,
    /// 0-based channel of the device.
    pub channel: u16,
    pub sample_rate: u32,
    stop: Mutex<Option<mpsc::Sender<()>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    closed: AtomicBool,
    /// A clone is held by each take that reads this input ([`HubInput::taking`]).
    takes: Arc<()>,
}

fn ring_samples(sample_rate: u32) -> usize {
    sample_rate as usize * (REWIND_SECONDS + SLACK_SECONDS) as usize
}

fn new_shared(sample_rate: u32, samples: usize) -> (Arc<Shared>, Writer) {
    let (ring, producer) = ring::ring(samples);
    let shared = Arc::new(Shared {
        vocoder_wake: atomic_waker::AtomicWaker::new(),
        ring,
        counters: Counters::default(),
        anchor: Anchor::default(),
        streamed: Anchor::default(),
        epoch: Instant::now(),
        sample_rate,
    });
    let writer = Writer { producer, shared: shared.clone(), gaps: GapDetector::new(sample_rate), clock: StreamClock::default() };
    (shared, writer)
}

/// Whether the stream in `thread` has ended, waiting at most [`CLOSE_WAIT`]. One still at it keeps
/// its place there, so a later look can see it end, and is logged when `say` asks for it.
pub(crate) fn ended_within(thread: &Mutex<Option<JoinHandle<()>>>, device: &str, say: bool) -> bool {
    let until = Instant::now() + CLOSE_WAIT;
    loop {
        let mut held = lock(thread);
        if held.as_ref().is_none_or(JoinHandle::is_finished) {
            if let Some(h) = held.take() {
                let _ = h.join();
            }
            return true;
        }
        drop(held);
        if Instant::now() >= until {
            if say {
                tracing::warn!("{device}: macOS has not closed the stream within {} s; going on without it", CLOSE_WAIT.as_secs());
            }
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Names of the input devices this machine offers. Empty too when macOS does not answer in time.
pub fn input_devices() -> Vec<String> {
    Door::system().ask("listing the inputs", input_names).unwrap_or_default()
}

/// [`input_devices`] for a call that has its turn already.
fn input_names() -> Vec<String> {
    cpal::default_host().input_devices().map(|it| it.filter_map(|d| d.name().ok()).collect()).unwrap_or_default()
}

/// One input device this machine offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InputDevice {
    pub name: String,
    /// Input channels in its default configuration; 0 when it would not say.
    pub channels: u16,
}

/// The input devices this machine offers, each with its channel count. It lists them and opens
/// none. Empty too when macOS does not answer in time ([`Door::stuck`] then says so).
pub fn input_device_list() -> Vec<InputDevice> {
    let list = || {
        let Ok(devices) = cpal::default_host().input_devices() else { return Vec::new() };
        devices
            .filter_map(|d| {
                let name = d.name().ok()?;
                let channels = d.default_input_config().map(|c| c.channels()).unwrap_or(0);
                Some(InputDevice { name, channels })
            })
            .collect()
    };
    Door::system().ask("listing the inputs", list).unwrap_or_default()
}

/// The name in `names` that `hint` stands for: the device of that very name, else the first whose
/// name holds it.
pub fn named<'a>(hint: &str, names: impl Iterator<Item = &'a str> + Clone) -> Option<&'a str> {
    names.clone().find(|n| *n == hint).or_else(|| names.clone().find(|n| name_matches(n, hint)))
}

/// The device a microphone with no name opens: the first input in `list` that is not the synth's
/// interface, whose first channel carries the synth ([`HubInput::open`] with no name prefers that
/// interface). With no other input it is an error, since the channel a voice is on is a guess.
///
/// PS-3300 Call and the call output's devices in `outputs` are left out: macOS may list one of
/// them first, and as the microphone it would hear the call output.
pub fn voice_input(list: &[InputDevice], outputs: &[String]) -> Result<String, String> {
    let played = |name: &str| outputs.iter().map(String::as_str).chain([DEFAULT_DEVICE]).any(|o| same_device(o, name));
    list.iter()
        .find(|d| d.channels > 0 && !is_synth_interface(&d.name) && !played(&d.name))
        .map(|d| d.name.clone())
        .ok_or_else(|| "no microphone found besides the synth's interface; if yours is plugged into that, choose it and its channel".into())
}

/// What opens an input for [`AudioHub::switch`]: a device name hint and a 0-based channel, as
/// [`HubInput::open`] takes them. Tests give one that makes a synthetic input.
pub type Opener = dyn Fn(Option<&str>, u16) -> Result<Arc<HubInput>, String> + Send + Sync;

/// An [`Opener`] that stays on its caller's thread and may borrow from it.
pub type OpenerHere<'a> = dyn Fn(Option<&str>, u16) -> Result<Arc<HubInput>, String> + 'a;

/// Whether an input on this device and 0-based channel is what the synth input should be.
pub type WishedSynth = dyn Fn(&str, u16) -> bool + Send + Sync;

/// What [`AudioHub::switch`] did.
#[derive(Clone)]
pub enum Switched {
    /// The input there already was that device and channel, and live: it stays.
    Kept(Arc<HubInput>),
    /// A new input opened and took the role.
    Opened(Arc<HubInput>),
    /// The role was emptied.
    Closed,
}

fn name_matches(name: &str, hint: &str) -> bool {
    // A blank names no device, though every name holds one.
    !hint.trim().is_empty() && name.to_lowercase().contains(&hint.to_lowercase())
}

/// Whether a device is the synth's interface by name, so a take may keep it as the hub's synth
/// input. Another device (a microphone) becomes the synth input only when named at launch or
/// chosen in Settings.
pub fn is_synth_interface(device: &str) -> bool {
    name_matches(device, PREFERRED_INPUT)
}

/// `found` moved to the highest sample rate the device offers with the same channels and format.
/// The synth's interface is opened so: a take can never hold more than the input was opened at,
/// and macOS leaves the interface at whatever rate the last program set (44.1 kHz on 2026-12-18,
/// of the microAUDIO 722's 192). cpal sets the device's own rate to the one asked for, so another
/// program using the interface sees it move. A microphone elsewhere keeps the rate it is at.
fn at_the_highest_rate(found: &cpal::SupportedStreamConfig, offered: impl Iterator<Item = cpal::SupportedStreamConfigRange>) -> cpal::SupportedStreamConfig {
    offered
        .filter(|c| c.channels() == found.channels() && c.sample_format() == found.sample_format())
        .map(|c| c.with_max_sample_rate())
        .max_by_key(|c| c.sample_rate())
        .filter(|c| c.sample_rate() > found.sample_rate())
        .unwrap_or_else(|| found.clone())
}

/// The input of `names` to open for `hint`: the one it names, or with no name the synth's interface
/// alone. The system's own input is never opened in its place: that is a microphone, and nobody
/// asked for one.
fn meant<'a>(hint: Option<&str>, names: &'a [String]) -> Result<&'a str, String> {
    named(hint.unwrap_or(PREFERRED_INPUT), names.iter().map(String::as_str)).ok_or_else(|| match hint {
        Some(h) => format!("no audio input matching {h:?}; inputs: {names:?}"),
        None => format!("no {PREFERRED_INPUT} is plugged in, and no other input was named; inputs: {names:?}"),
    })
}

fn pick_device(hint: Option<&str>) -> Result<cpal::Device, String> {
    let names = input_names();
    let name = meant(hint, &names)?;
    let mut there = cpal::default_host().input_devices().map_err(|e| format!("the audio inputs were not listed: {e}"))?;
    there.find(|d| d.name().is_ok_and(|n| n == name)).ok_or_else(|| format!("{name} is no longer there"))
}

fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, channel: usize, mut writer: Writer, shared: Arc<Shared>) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels).max(1);
    let mut base: Option<cpal::StreamInstant> = None;
    device
        .build_input_stream(
            config,
            move |data: &[T], info: &cpal::InputCallbackInfo| {
                let now = Instant::now();
                // When the buffer's first sample was taken, on the stream's clock. On CoreAudio
                // cpal 0.16 sets it one buffer before the callback timestamp.
                let t = info.timestamp().capture;
                let b = *base.get_or_insert(t);
                writer.push_block(data.chunks_exact(channels).map(|f| f[channel].to_sample::<f32>()), t.duration_since(&b), now);
                if let Some(first) = stream_time(info.timestamp().callback) {
                    writer.streamed(first, data.len() / channels);
                }
            },
            move |e| {
                shared.counters.stream_errors.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(error = %e, "audio input stream error");
            },
            None,
        )
        .map_err(|e| format!("cannot open the audio input: {e}"))
}

/// The inputs a take was started on, those opened for it alone included, each with what its takes hold.
static TAKEN: Mutex<Vec<(Weak<()>, Weak<HubInput>)>> = Mutex::new(Vec::new());

/// Asked before an input is held, so that nobody who looks here is the last to let go of its stream.
fn still_taken((takes, _): &(Weak<()>, Weak<HubInput>)) -> bool {
    takes.strong_count() > 1
}

/// Every input in this process that a recorder reads now, whichever way it was opened. The rewind of
/// a hub input and the looper's layers are no recorders and are not among them.
pub fn being_recorded() -> Vec<Arc<HubInput>> {
    lock(&TAKEN).iter().filter(|t| still_taken(t)).filter_map(|(_, input)| input.upgrade()).collect()
}

/// What the stream thread hands back once its stream is playing.
type Opened = Result<(Arc<Shared>, String, u32), String>;

impl HubInput {
    /// An input fed by hand, for tests and offline tools: push audio through the `Writer`.
    pub fn synthetic(device: &str, channel: u16, sample_rate: u32) -> (Arc<Self>, Writer) {
        Self::made(device, channel, sample_rate, ring_samples(sample_rate), false)
    }

    /// A recorded voice fed in real time in place of the microphone. The
    /// policy reads it normally while a private Call keeps its own stream.
    pub fn replay_voice(name: &str, sample_rate: u32) -> (Arc<Self>, Writer) {
        Self::made(&format!("replay of {name}"), 0, sample_rate, ring_samples(sample_rate), true)
    }

    /// As [`HubInput::synthetic`], keeping only the last `seconds`: for a sound read as it comes.
    pub(crate) fn synthetic_for(device: &str, sample_rate: u32, seconds: u32) -> (Arc<Self>, Writer) {
        Self::made(device, 0, sample_rate, (sample_rate * seconds) as usize, false)
    }

    fn made(device: &str, channel: u16, sample_rate: u32, samples: usize, replay: bool) -> (Arc<Self>, Writer) {
        let (shared, writer) = new_shared(sample_rate, samples);
        let input = Arc::new(Self {
            shared,
            replay,
            was_mic: Arc::default(),
            device: device.to_string(),
            channel,
            sample_rate,
            stop: Mutex::new(None),
            thread: Mutex::new(None),
            closed: AtomicBool::new(false),
            takes: Arc::default(),
        });
        (input, writer)
    }

    /// Open `channel` (0-based) of the input whose name contains `device_hint`
    /// (default: the microAUDIO, and no other). Returns once the first
    /// buffer has arrived, or with why not when macOS does not answer in time; an
    /// input that opens after that closes at once.
    pub fn open(device_hint: Option<&str>, channel: u16) -> Result<Arc<Self>, String> {
        let hint = device_hint.map(str::to_owned);
        let door = Door::system();
        let turn = door.enter("opening an input")?;
        let (ready_tx, ready_rx) = mpsc::channel::<Opened>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let handle = std::thread::Builder::new()
            .name("ps3300-audio-input".into())
            .spawn(move || {
                let setup = || -> Result<(cpal::Stream, Arc<Shared>, String, u32), String> {
                    let device = pick_device(hint.as_deref())?;
                    let name = device.name().unwrap_or_else(|_| "unknown".into());
                    let found = device.default_input_config().map_err(|e| format!("{name}: {e}"))?;
                    let supported = if is_synth_interface(&name) {
                        let offered = device.supported_input_configs().map_err(|e| format!("{name}: {e}"))?;
                        let best = at_the_highest_rate(&found, offered);
                        if best.sample_rate() != found.sample_rate() {
                            tracing::info!("{name}: was at {} Hz, opening at its highest, {} Hz", found.sample_rate().0, best.sample_rate().0);
                        }
                        best
                    } else {
                        found
                    };
                    if channel >= supported.channels() {
                        return Err(format!("{name} has {} input channels; channel {} asked", supported.channels(), channel + 1));
                    }
                    let sr = supported.sample_rate().0;
                    let (shared, writer) = new_shared(sr, ring_samples(sr));
                    let config: cpal::StreamConfig = supported.clone().into();
                    let ch = usize::from(channel);
                    let s = shared.clone();
                    let stream = match supported.sample_format() {
                        cpal::SampleFormat::F32 => build::<f32>(&device, &config, ch, writer, s),
                        cpal::SampleFormat::I16 => build::<i16>(&device, &config, ch, writer, s),
                        cpal::SampleFormat::I32 => build::<i32>(&device, &config, ch, writer, s),
                        cpal::SampleFormat::U16 => build::<u16>(&device, &config, ch, writer, s),
                        other => Err(format!("{name}: unsupported sample format {other:?}")),
                    }?;
                    stream.play().map_err(|e| format!("{name}: {e}"))?;
                    Ok((stream, shared, name, sr))
                };
                let done = setup();
                drop(turn);
                match done {
                    Ok((stream, shared, name, sr)) => {
                        let _ = ready_tx.send(Ok((shared, name, sr)));
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| format!("cannot start the audio input thread: {e}"))?;
        let (shared, device, sample_rate) = match ready_rx.recv_timeout(door.patience()) {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                let _ = handle.join();
                return Err(e);
            }
            // Left behind: with `stop_tx` gone it closes what it may still open.
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(format!("the audio input did not open within {} s", door.patience().as_secs())),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                return Err("the audio input thread ended before the stream opened".into());
            }
        };
        let input = Arc::new(Self {
            shared,
            replay: false,
            was_mic: Arc::default(),
            device,
            channel,
            sample_rate,
            stop: Mutex::new(Some(stop_tx)),
            thread: Mutex::new(Some(handle)),
            closed: AtomicBool::new(false),
            takes: Arc::default(),
        });
        if !input.wait_for_audio(0, OPEN_TIMEOUT) {
            input.close();
            return Err(format!("{} delivered no audio within {} s", input.device, OPEN_TIMEOUT.as_secs()));
        }
        Ok(input)
    }

    /// Stop the stream. Readers keep what the ring holds. False when macOS has not let go of it
    /// within [`CLOSE_WAIT`]; the stream then ends when it does.
    pub fn close(&self) -> bool {
        self.closed.store(true, Ordering::SeqCst);
        let first = lock(&self.stop).take().is_some();
        ended_within(&self.thread, &self.device, first)
    }

    /// Held by a take for as long as it reads this input, so [`AudioHub::switch`] does not close
    /// the stream under it.
    /// Every recorder comes through here, so the input is noted for [`being_recorded`] too.
    pub(crate) fn taking(self: &Arc<Self>) -> Arc<()> {
        let hold = self.takes.clone();
        let mut taken = lock(&TAKEN);
        let this = Arc::downgrade(self);
        taken.retain(|t| still_taken(t) && !t.1.ptr_eq(&this));
        taken.push((Arc::downgrade(&hold), this));
        hold
    }

    fn is_taken(&self) -> bool {
        Arc::strong_count(&self.takes) > 1
    }

    /// Not closed, and its stream thread (if it has one) still running.
    pub fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst) && self.thread.lock().map(|h| h.as_ref().is_none_or(|h| !h.is_finished())).unwrap_or(false)
    }

    pub fn is_replay(&self) -> bool {
        self.replay
    }

    /// Mark a stream before feeding any microphone-derived samples to its ring.
    /// The flag lives as long as the input's rewind and outstanding takes.
    pub fn mark_private(&self) {
        self.was_mic.store(true, Ordering::Release);
    }

    pub fn was_microphone(&self) -> bool {
        self.was_mic.load(Ordering::Acquire)
    }

    /// Explicit producer shutdown. Unlike is_open, this never locks from an audio callback.
    pub(crate) fn closed_explicitly(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Time since the newest buffer's callback ran (not its capture time). `None` before the first.
    pub fn since_last_buffer(&self) -> Option<Duration> {
        let (_, _, arrived) = self.shared.anchor.load()?;
        Some(Instant::now().saturating_duration_since(self.shared.epoch + Duration::from_nanos(arrived)))
    }

    /// Open and delivering: a buffer arrived within `STALL_AFTER`. `is_open` alone stays true
    /// through an unplug or a stalled stream, since the stream thread only waits to be stopped.
    pub fn is_live(&self) -> bool {
        self.is_open() && self.since_last_buffer().is_some_and(|d| d <= STALL_AFTER)
    }

    /// Why the input is not live, for a result or a banner. `None` when it is.
    pub fn not_live_reason(&self) -> Option<String> {
        if !self.is_open() {
            return Some(format!("{} is closed", self.device));
        }
        match self.since_last_buffer() {
            None => Some(format!("{} has delivered no audio yet", self.device)),
            Some(d) if d > STALL_AFTER => Some(format!("{} has delivered no audio for {} ms", self.device, d.as_millis())),
            Some(_) => None,
        }
    }

    /// Samples written since the input opened.
    pub fn written(&self) -> u64 {
        self.shared.ring.written()
    }

    /// One worker follows this synth input. Register before rechecking so a
    /// callback racing registration cannot leave a ready worker asleep.
    pub(crate) fn wait_for_vocoder(&self, needed: u64, wake: &std::task::Waker) {
        self.shared.vocoder_wake.register(wake);
        if self.written() < needed && self.is_open() {
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }

    /// Wait until more than `after` samples have been written. False on timeout.
    pub fn wait_for_audio(&self, after: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.written() > after {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// When sample `index` was taken, extrapolated at the nominal rate from the
    /// latest buffer's capture time (`StreamClock`), or from when its callback ran
    /// when the stream gives no capture time. `None` before the first callback.
    pub fn instant_of(&self, index: u64) -> Option<Instant> {
        let (at, nanos, _) = self.shared.anchor.load()?;
        let t = self.shared.epoch + Duration::from_nanos(nanos);
        let sr = f64::from(self.sample_rate.max(1));
        if index >= at {
            Some(t + Duration::from_secs_f64((index - at) as f64 / sr))
        } else {
            t.checked_sub(Duration::from_secs_f64((at - index) as f64 / sr))
        }
    }

    /// The sample taken at `at`, the other way round from `instant_of`: the same moment on two
    /// inputs, so takes of both begin together. It may be one not written yet. `None` before the
    /// first callback.
    pub fn index_at(&self, at: Instant) -> Option<u64> {
        let newest = self.written();
        let t = self.instant_of(newest)?;
        let samples = |d: Duration| (d.as_secs_f64() * f64::from(self.sample_rate)).round() as u64;
        Some(if at >= t { newest + samples(at - t) } else { newest.saturating_sub(samples(t - at)) })
    }

    /// The sample that came in at `t` on the streams' shared clock ([`stream_time`]), which may be
    /// one not written yet. `None` for an input with no stream behind it.
    pub(crate) fn stream_index_at(&self, t: Duration) -> Option<i64> {
        let (at, nanos, _) = self.shared.streamed.load()?;
        let off = t.as_nanos() as i64 - nanos as i64;
        Some(at as i64 + (off as f64 * 1e-9 * f64::from(self.sample_rate)).round() as i64)
    }

    /// When sample `index` came in, the other way round from [`HubInput::stream_index_at`].
    pub(crate) fn stream_time_of(&self, index: u64) -> Option<Duration> {
        let (at, nanos, _) = self.shared.streamed.load()?;
        let off = (index as i64 - at as i64) as f64 / f64::from(self.sample_rate.max(1)) * 1e9;
        u64::try_from(nanos as i64 + off.round() as i64).ok().map(Duration::from_nanos)
    }

    /// Append samples `from..to` (absolute indexes) to `out`; see `Ring::read_into`.
    pub fn read_into(&self, from: u64, to: u64, out: &mut Vec<f32>) -> Result<(), Lost> {
        self.shared.ring.read_into(from, to, out)
    }

    /// The `n` samples from index `from`, which may be before the first: silent where the ring holds
    /// none, because they were never written or are already written over.
    pub(crate) fn padded(&self, from: i64, n: u64) -> Vec<f32> {
        let to = from.saturating_add_unsigned(n).clamp(0, self.written() as i64) as u64;
        let mut first = (from.max(0) as u64).min(to);
        let mut held = Vec::new();
        for _ in 0..16 {
            match self.read_into(first, to, &mut held) {
                Ok(()) => break,
                Err(lost) => first = lost.oldest.min(to),
            }
        }
        let before = if held.is_empty() { 0 } else { (first as i64 - from) as usize };
        let mut out = vec![0.0; before];
        out.extend(held);
        out.resize(n as usize, 0.0);
        out
    }

    /// The newest `seconds` of audio, at most the rewind length.
    pub fn last_seconds(&self, seconds: f32) -> Vec<f32> {
        let n = (seconds.clamp(0.0, REWIND_SECONDS as f32) * self.sample_rate as f32).round() as usize;
        self.shared.ring.latest(n)
    }

    /// Seconds of audio the rewind holds now.
    pub fn seconds_buffered(&self) -> f32 {
        self.written().min(u64::from(REWIND_SECONDS) * u64::from(self.sample_rate)) as f32 / self.sample_rate.max(1) as f32
    }

    /// Peak level of the newest `window_s` seconds, dBFS, floored at `FLOOR_DBFS`. A meter's
    /// reading: with no audio to read it is the floor. What acts on the level reads
    /// [`HubInput::level_reading`].
    pub fn level_dbfs(&self, window_s: f32) -> f32 {
        self.level_reading(window_s).unwrap_or(FLOOR_DBFS)
    }

    /// A valid peak only. Missing or corrupted input cannot establish quiet.
    pub fn level_reading(&self, window_s: f32) -> Option<f32> {
        self.checked_level(window_s).ok().flatten()
    }

    /// Distinguish a window that was unavailable from one containing invalid samples.
    /// The latter means the level guard cannot trust even an apparently quiet input.
    pub fn checked_level(&self, window_s: f32) -> Result<Option<f32>, &'static str> {
        let n = ((window_s * self.sample_rate as f32) as usize).max(1);
        match self.shared.ring.latest_peak(n) {
            Some(peak) if !peak.is_finite() => Err("Invalid audio samples. Check the input device."),
            peak => Ok(peak.map(amplitude_dbfs)),
        }
    }

    /// A corrupt sample makes the entire guard window unusable. Never let
    /// max() discard a NaN or report a non-finite peak in a trip.
    pub(crate) fn guard_peak(&self, seconds: f32) -> Result<Option<f32>, &'static str> {
        let n = ((seconds * self.sample_rate as f32) as usize).max(1);
        let window = self.shared.ring.latest(n);
        if !window.iter().all(|x| x.abs() <= MOST_SAMPLE) {
            return Err("invalid sample in the synth input");
        }
        Ok((!window.is_empty()).then(|| peak_dbfs(&window)))
    }

    /// A reader lost samples the ring had already overwritten.
    pub fn note_reader_overrun(&self) {
        self.shared.counters.reader_overruns.fetch_add(1, Ordering::Relaxed);
    }

    pub fn stats(&self) -> HubStats {
        let c = &self.shared.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let (dropped, errors, readers) = (get(&c.dropped_callbacks), get(&c.stream_errors), get(&c.reader_overruns));
        HubStats {
            callbacks: get(&c.callbacks),
            samples_written: self.written(),
            dropped_callbacks: dropped,
            dropped_frames: get(&c.dropped_frames),
            stream_errors: errors,
            reader_overruns: readers,
            overruns: dropped + errors + readers,
        }
    }

    fn status(&self, role: Role) -> InputStatus {
        InputStatus {
            role,
            device: self.device.clone(),
            input_channel: self.channel + 1,
            sample_rate: self.shared.sample_rate,
            open: self.is_open(),
            live: self.is_live(),
            seconds_buffered: (self.seconds_buffered() * 10.0).round() / 10.0,
            level_dbfs: (self.level_dbfs(0.05) * 10.0).round() / 10.0,
            stats: self.stats(),
        }
    }
}

/// Peak of `x` in dBFS, floored at `FLOOR_DBFS`.
pub fn peak_dbfs(x: &[f32]) -> f32 {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    amplitude_dbfs(peak)
}

pub(crate) fn amplitude_dbfs(peak: f32) -> f32 {
    (20.0 * peak.max(1e-9).log10()).max(FLOOR_DBFS)
}

/// The largest sample a filter takes in, of full scale (+40 dBFS). No input gives one: past it, or
/// not a number, is a fault in the stream, and squared and smoothed it would stay in a filter for
/// the rest of its run.
const MOST_SAMPLE: f32 = 100.0;

/// `x`, or silence for a sample no input gives ([`MOST_SAMPLE`]).
pub(crate) fn plausible(x: f32) -> f32 {
    // Written so that a sample that is not a number fails it.
    if x.abs() <= MOST_SAMPLE { x } else { 0.0 }
}

/// `x` with each sample no input gives as silence, and whether there was one. The ring, the
/// rewind and the level guard keep the stream as it came; what learns from it reads this.
pub(crate) fn plausible_samples(x: &[f32]) -> (Cow<'_, [f32]>, bool) {
    let faulty = !x.iter().all(|v| v.abs() <= MOST_SAMPLE);
    (if faulty { Cow::Owned(x.iter().map(|v| plausible(*v)).collect()) } else { Cow::Borrowed(x) }, faulty)
}

/// The newest `seconds` of two inputs, cut to end at one moment: the earlier of the two newest
/// samples by the capture clock (`HubInput::instant_of`), so an event lies at the same time from
/// the end of both. Each input's own `last_seconds` ends at its own newest sample when it is
/// called, so two calls are not on one clock: on 2026-12-11 the mic and synth of a voice take,
/// saved by two capture_last calls about 149 ms apart, read as 149 ms of extra voice to synth lag
/// (reference/measured-response.md). How closely the callback clocks of two streams on one
/// device agree is not measured. An input with nothing written gives an empty span. When a ring
/// writes over a whole span before it is copied, both are cut again at the newest moment then.
pub fn last_seconds_together(a: &HubInput, b: &HubInput, seconds: f32) -> (Vec<f32>, Vec<f32>) {
    together_after(a, b, seconds, || {})
}

/// `last_seconds_together`, with `before_copy` run between choosing the moment and copying.
fn together_after(a: &HubInput, b: &HubInput, seconds: f32, mut before_copy: impl FnMut()) -> (Vec<f32>, Vec<f32>) {
    let mut spans = (None, None);
    for _ in 0..crate::ring::TRIES {
        spans = cut_together(a, b, seconds, &mut before_copy);
        if spans.0.is_some() && spans.1.is_some() {
            break;
        }
    }
    (spans.0.unwrap_or_default(), spans.1.unwrap_or_default())
}

/// One try at both spans; `None` for one the ring had written over before it was copied.
fn cut_together(a: &HubInput, b: &HubInput, seconds: f32, before_copy: &mut impl FnMut()) -> (Option<Vec<f32>>, Option<Vec<f32>>) {
    let (to_a, to_b) = ends_together(a, b);
    before_copy();
    let span = |i: &HubInput, to: u64| -> Option<Vec<f32>> {
        let n = (seconds.clamp(0.0, REWIND_SECONDS as f32) * i.sample_rate as f32).round() as u64;
        let mut from = to.saturating_sub(n);
        let mut out = Vec::new();
        for _ in 0..crate::ring::TRIES {
            match i.read_into(from, to, &mut out) {
                Ok(()) => return Some(out),
                Err(lost) if lost.oldest < to => from = lost.oldest,
                Err(_) => return None,
            }
        }
        None
    };
    (span(a, to_a), span(b, to_b))
}

/// The sample of each input just past the last moment both have: the earlier of their two newest
/// samples, by the capture clock.
fn ends_together(a: &HubInput, b: &HubInput) -> (u64, u64) {
    let newest = |i: &HubInput| {
        let w = i.written();
        (w, w.checked_sub(1).and_then(|n| i.instant_of(n)))
    };
    let (na, nb) = (newest(a), newest(b));
    let end = na.1.zip(nb.1).map(|(x, y)| x.min(y));
    let to = |i: &HubInput, (w, e): (u64, Option<Instant>)| {
        let past = e.zip(end).map_or(Duration::ZERO, |(e, end)| e.saturating_duration_since(end));
        w.saturating_sub((past.as_secs_f64() * f64::from(i.sample_rate)).round() as u64)
    };
    (to(a, na), to(b, nb))
}

/// What the synth's input and a voice's held over one stretch of time, equally long.
pub struct Stretch {
    pub synth: Vec<f32>,
    pub voice: Vec<f32>,
    /// The synth input's sample just past the stretch, which `VocoderRun::beside` cuts the
    /// vocoder's sound by.
    pub(crate) synth_to: u64,
}

/// The stretch from sample `from` of `voice` to the last moment both inputs have. The two are laid
/// together by the capture clock, as [`last_seconds_together`] lays them. An input that holds
/// nothing for part of it is silent there, so both stay as long as the stretch.
pub fn stretch_from(synth: &HubInput, voice: &HubInput, from: u64) -> Stretch {
    let (synth_to, voice_to) = ends_together(synth, voice);
    let long = voice_to.saturating_sub(from);
    let same = (long as f64 * f64::from(synth.sample_rate) / f64::from(voice.sample_rate.max(1))).round() as u64;
    Stretch { synth: synth.padded(synth_to as i64 - same as i64, same), voice: voice.padded(from as i64, long), synth_to }
}

/// One input as `AudioHub::status` reports it.
#[derive(Debug, Clone, Serialize)]
pub struct InputStatus {
    pub role: Role,
    pub device: String,
    /// 1-based.
    pub input_channel: u16,
    pub sample_rate: u32,
    pub open: bool,
    /// Open and a buffer arrived within `STALL_AFTER`.
    pub live: bool,
    pub seconds_buffered: f32,
    /// Peak of the newest 50 ms.
    pub level_dbfs: f32,
    pub stats: HubStats,
}

#[derive(Debug, Clone, Serialize)]
pub struct HubStatus {
    pub rewind_seconds: u32,
    pub inputs: Vec<InputStatus>,
    pub last_guard_trip: Option<Trip>,
}

/// The guard of a lock of the hub's, poisoned or not: each guards whole values put in and taken
/// out, so a thread that panicked while it held one left nothing half changed.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Track both roles through a temporary change and back to the same device.
/// Every mutation passes through replace. Revoking a reviewed stream only
/// touches its atomics, never the output lock or an audio device.
#[derive(Default)]
struct Inputs {
    slots: [Option<Arc<HubInput>>; 2],
    // A controller can borrow Mic without changing the physical mic channel.
    mic_channel: Option<(String, u16)>,
    // A recorder may still use a previous synth stream. Track its privacy
    // marker without holding a device alive or closing one under this lock.
    retired_synths: Vec<(String, u16, std::sync::Weak<AtomicBool>)>,
    versions: [u64; 2],
    approved: std::sync::Weak<crate::call::Counters>,
    stop_timing: std::sync::Weak<AtomicBool>,
}

impl Inputs {
    fn on_mic_channel(&self, input: &HubInput) -> bool {
        self.mic_channel.as_ref().is_some_and(|(device, ch)| *device == input.device && *ch == input.channel)
    }

    fn replace(&mut self, role: Role, next: Option<Arc<HubInput>>) -> Option<Arc<HubInput>> {
        let i = role.index();
        let changed = match (&self.slots[i], &next) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        };
        if changed {
            if let Some(counters) = std::mem::take(&mut self.approved).upgrade() {
                counters.revoke_review();
            }
            if let Some(stop) = std::mem::take(&mut self.stop_timing).upgrade() {
                stop.store(true, Ordering::SeqCst);
            }
            self.versions[i] = self.versions[i].wrapping_add(1);
            if role == Role::Synth && let Some(old) = &self.slots[i] && !old.was_microphone() {
                let flag = Arc::downgrade(&old.was_mic);
                if !self.retired_synths.iter().any(|(_, _, prior)| prior.ptr_eq(&flag)) {
                    self.retired_synths.push((old.device.clone(), old.channel, flag));
                }
            }
        }
        if role == Role::Mic && next.as_ref().is_none_or(|input| !input.replay) {
            self.mic_channel = next.as_ref().map(|mic| {
                mic.mark_private();
                (mic.device.clone(), mic.channel)
            });
        }
        let old = std::mem::replace(&mut self.slots[i], next);
        if changed {
            self.retired_synths.retain(|(device, channel, flag)| {
                let Some(flag) = flag.upgrade() else { return false };
                if self.mic_channel.as_ref().is_some_and(|(d, c)| d == device && c == channel) {
                    flag.store(true, Ordering::Release);
                    return false;
                }
                !flag.load(Ordering::Acquire)
            });
        }
        if let Some(synth) = &self.slots[Role::Synth.index()] && self.on_mic_channel(synth) {
            synth.mark_private();
        }
        old
    }
}

#[derive(Default)]
struct InputApproval {
    generation: u64,
    folder: Option<std::path::PathBuf>,
}

/// The inputs the process keeps open. One per role; opening a role again
/// replaces its input (a take still reading the old one keeps it alive).
#[derive(Default)]
pub struct AudioHub {
    pub agent_record_mic: crate::consent::Permission,
    pub agent_read_mic: crate::consent::Permission,
    /// Whether a program that is not the window may overwrite the synth's stored programs
    /// (write_program_slot). Only the person sets it, in Settings. It is off in a new process and saved
    /// nowhere, so the process ends it, and the person can sooner. Nothing else has to: it names no
    /// device, folder or client, each write is backed up and asks for control of the synth again, and a
    /// new connection to the synth ends the write that was running. Turned off during a write, it stops
    /// the next one: the write that runs is read back first, since half of one cannot be trusted.
    pub agent_write_programs: crate::consent::Permission,
    // A separate, read-only grant. Never infer this from an output folder.
    agent_input: Mutex<InputApproval>,
    inputs: Mutex<Inputs>,
    /// Held by whoever opens an input for a role ([`AudioHub::opening`]).
    opening: Mutex<()>,
    /// What the synth input should be ([`AudioHub::set_wished_synth`]).
    wished_synth: Mutex<Option<Arc<WishedSynth>>>,
    last_trip: Mutex<Option<Trip>>,
    /// The call output (`crate::call`), which plays the inputs out and never into one of them.
    pub(crate) call: crate::call::CallSlot,
    /// The vocoder (`crate::vocoder`), while a mode that uses one runs.
    pub(crate) vocoder: crate::vocoder::VocoderSlot,
    /// The looper (`crate::looper`), from its first press on.
    pub(crate) looper: crate::looper::LooperSlot,
}

impl AudioHub {
    fn resolve_input_folder(dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
        let folder = dir.canonicalize().map_err(|_| "Choose an existing input folder.")?;
        if !dir.is_absolute() || !folder.is_dir() || folder.parent().is_none() {
            return Err("Choose a specific folder using its full path.".into());
        }
        Ok(folder)
    }

    /// Return a different destination for review without approving it. When the
    /// destination matches the displayed path, store that exact resolution.
    pub fn allow_reviewed_input_folder(
        &self, path: &std::path::Path, reviewed: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, String> {
        let folder = Self::resolve_input_folder(path)?;
        if folder.as_os_str() != reviewed.as_os_str() {
            if folder.to_str().is_none() {
                return Err("Choose a folder whose name can be displayed.".into());
            }
            return Ok(Some(folder));
        }
        self.replace_agent_input(Some(folder));
        Ok(None)
    }

    /// Approval lasts for this launch. The window is the only caller that can change it.
    pub fn set_agent_input_from_window(&self, path: Option<&std::path::Path>) -> Result<(), String> {
        let approved = path.map(Self::resolve_input_folder).transpose()?;
        self.replace_agent_input(approved);
        Ok(())
    }

    fn replace_agent_input(&self, folder: Option<std::path::PathBuf>) {
        let mut approval = lock(&self.agent_input);
        approval.generation = approval.generation.wrapping_add(1);
        approval.folder = folder;
    }

    /// Snapshot before resolving an agent input. Removing and approving the
    /// same folder again must never revive a pending request.
    pub fn agent_input_generation(&self) -> u64 {
        lock(&self.agent_input).generation
    }

    pub fn agent_input_folder(&self) -> Option<std::path::PathBuf> {
        lock(&self.agent_input).folder.clone()
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// The process-wide hub.
    pub fn global() -> Arc<AudioHub> {
        static HUB: OnceLock<Arc<AudioHub>> = OnceLock::new();
        HUB.get_or_init(|| Arc::new(AudioHub::new())).clone()
    }

    /// Hold this from the look at a role to the input put there, so two who find it empty do not
    /// both open its device. It can be held for as long as an input takes to open, so never on a
    /// thread that must not wait.
    pub fn opening(&self) -> std::sync::MutexGuard<'_, ()> {
        lock(&self.opening)
    }

    /// Ask `wished` whether a take's own input may become the synth input
    /// ([`AudioHub::found_or_opened`]). It is called while [`AudioHub::opening`] is held.
    pub fn set_wished_synth(&self, wished: Arc<WishedSynth>) {
        *lock(&self.wished_synth) = Some(wished);
    }

    /// The live input that [`AudioHub::find`] gives a take, or one opened with `open`; true when
    /// it is the take's own to close. A new input becomes the hub's synth input only when it is the
    /// synth's interface, that role is empty or not live, and the settings home, where there is
    /// one, wishes for that device and channel: the level guard and later takes read what is there.
    pub fn found_or_opened(
        &self,
        device_hint: Option<&str>,
        channel: u16,
        open: impl FnOnce(Option<&str>, u16) -> Result<Arc<HubInput>, String>,
    ) -> Result<(Arc<HubInput>, bool), String> {
        let _one = self.opening();
        if let Some(input) = self.find(device_hint, channel).filter(|i| i.is_live()) {
            return Ok((input, false));
        }
        let input = open(device_hint, channel)?;
        let wished = lock(&self.wished_synth).clone().is_none_or(|w| w(&input.device, input.channel));
        let synths = is_synth_interface(&input.device);
        let kept = wished && synths && self.adopt(Role::Synth, &input);
        if synths && !wished {
            tracing::info!("audio hub: a take reads {} channel {} by itself: it is not the synth input the settings name", input.device, input.channel + 1);
        }
        Ok((input, !kept))
    }

    /// Open a device input for `role`, replacing the one there.
    pub fn open(&self, role: Role, device_hint: Option<&str>, channel: u16) -> Result<Arc<HubInput>, String> {
        let _one = self.opening();
        let input = HubInput::open(device_hint, channel)?;
        self.insert(role, input.clone());
        Ok(input)
    }

    /// Put `input` in `role`, replacing the one there.
    pub fn insert(&self, role: Role, input: Arc<HubInput>) {
        let old = lock(&self.inputs).replace(role, Some(input));
        drop(old);
    }

    /// Put `input` in `role` only when the role is empty or its input has
    /// stopped or stalled (`HubInput::is_live`). True when it was taken.
    pub fn adopt(&self, role: Role, input: &Arc<HubInput>) -> bool {
        let mut s = lock(&self.inputs);
        if s.slots[role.index()].as_ref().is_some_and(|i| i.is_live()) {
            return false;
        }
        let old = s.replace(role, Some(input.clone()));
        drop(s);
        drop(old);
        self.warn_synth_input();
        true
    }

    /// Why the synth input looks like a microphone, if it does: its name says so, or the mic input
    /// reads the same channel of the same device. The level guard and every take then hear the room.
    /// A name is no proof, and an interface the synth is plugged into may have any, so a device
    /// that was named is used, with this said.
    pub fn synth_input_note(&self) -> Option<String> {
        let (synth, mic) = (self.input(Role::Synth)?, self.input(Role::Mic));
        let what = format!("the synth input {} channel {}", synth.device, synth.channel + 1);
        let heard = "The level guard and the takes hear what it hears: choose the input the synth is plugged into";
        if mic.is_some_and(|m| m.device == synth.device && m.channel == synth.channel) {
            return Some(format!("{what} is the mic input too. {heard}"));
        }
        let words: Vec<String> = synth.device.split(|c: char| !c.is_alphanumeric()).map(str::to_lowercase).collect();
        words.iter().any(|w| ["mic", "microphone"].contains(&w.as_str())).then(|| format!("{what} looks like a microphone by its name. {heard}"))
    }

    fn warn_synth_input(&self) {
        if let Some(note) = self.synth_input_note() {
            tracing::warn!("audio hub: {note}");
        }
    }

    pub fn input(&self, role: Role) -> Option<Arc<HubInput>> {
        lock(&self.inputs).slots[role.index()].clone()
    }

    pub(crate) fn microphone_source(&self, input: &HubInput) -> bool {
        let slots = lock(&self.inputs);
        slots.on_mic_channel(input) || input.was_microphone()
    }

    /// The current stream and its role's revision under one lock. An
    /// intervening switch matters even when the original Arc is restored.
    pub fn versioned_input(&self, role: Role) -> Option<(Arc<HubInput>, u64)> {
        let inputs = lock(&self.inputs);
        Some((inputs.slots[role.index()].clone()?, inputs.versions[role.index()]))
    }

    /// Mute queued clicks even if an input switches away and back
    /// while the timing worker is waiting for the output to open.
    pub(crate) fn bind_timing(&self, versions: [u64; 2], stop: &Arc<AtomicBool>) -> bool {
        let mut inputs = lock(&self.inputs);
        if inputs.versions != versions {
            return false;
        }
        inputs.stop_timing = Arc::downgrade(stop);
        true
    }

    pub(crate) fn input_versions(&self) -> [u64; 2] {
        lock(&self.inputs).versions
    }

    /// The output and private instrument locks are already held. Make the
    /// last revision check and permission indivisible with every switch.
    pub(crate) fn approve_call_inputs(&self, versions: [u64; 2], counters: &Arc<crate::call::Counters>) -> bool {
        let mut inputs = lock(&self.inputs);
        if inputs.versions != versions {
            return false;
        }
        inputs.approved = Arc::downgrade(counters);
        counters.allow_review();
        true
    }

    /// With the instrument lock held, claim Mic and return the input displaced at that instant.
    pub(crate) fn install_replay_input(&self, replay: Arc<HubInput>) -> Result<Option<Arc<HubInput>>, String> {
        debug_assert!(replay.replay);
        let mut slots = lock(&self.inputs);
        let mic = &slots.slots[Role::Mic.index()];
        if mic.as_ref().is_some_and(|i| i.replay) {
            return Err("A saved voice is already playing. Wait for playback to finish.".into());
        }
        Ok(slots.replace(Role::Mic, Some(replay)))
    }

    /// True while the mic slot belongs to saved voice playback.
    pub fn replaying_voice(&self) -> bool {
        lock(&self.inputs).slots[Role::Mic.index()].as_ref().is_some_and(|i| i.replay)
    }

    /// Restore the previous mic or empty slot only while this replay still owns Mic.
    pub fn restore_replay_mic(&self, replay: &Arc<HubInput>, original: Option<Arc<HubInput>>) -> bool {
        if !replay.replay || original.as_ref().is_some_and(|i| i.replay) {
            tracing::warn!("audio hub: mic restore requires a replay and a non-replay original or empty slot");
            return false;
        }
        let displaced = {
            let mut slots = lock(&self.inputs);
            let mic = &slots.slots[Role::Mic.index()];
            if !mic.as_ref().is_some_and(|i| Arc::ptr_eq(i, replay)) {
                return false;
            }
            slots.replace(Role::Mic, original)
        };
        if let Some(input) = displaced {
            input.close();
        }
        true
    }

    /// Check both roles together so a switch cannot split the comparison.
    pub(crate) fn same_instrument_inputs(&self, synth: &Arc<HubInput>, mic: &Arc<HubInput>, versions: [u64; 2]) -> bool {
        let slots = lock(&self.inputs);
        slots.versions == versions
            && slots.slots[Role::Synth.index()].as_ref().is_some_and(|i| Arc::ptr_eq(i, synth))
            && slots.slots[Role::Mic.index()].as_ref().is_some_and(|i| Arc::ptr_eq(i, mic))
    }

    /// Point `role` at another input while the program runs: `want` is a device's full name, which
    /// the caller finds in the device list with [`named`], and a 0-based channel, or `None` to empty
    /// the role. The input there stays when it already is that device and channel and is live: one
    /// whose name only holds the wanted one is another device. Otherwise the new one opens first,
    /// through `open` (it can take up to [`OPEN_TIMEOUT`], so call this off the window's thread),
    /// and only then takes the role; a failure leaves the role as it was and says why. The caller
    /// holds [`AudioHub::opening`].
    ///
    /// An input there that has stopped is closed before the same device opens again, so a stream
    /// that macOS brings back by itself does not run beside the new one. One a take still reads is
    /// let go like any other: the take goes on if macOS brings its stream back, and closing it
    /// would end a recording over a stall of under a second.
    ///
    /// The input it replaces is let go, not closed: a take, a level guard or a Stage run still
    /// reading it keeps it until it ends, and the device closes with the last of them (dropping a
    /// [`HubInput`] stops its stream). Every reader that starts after the switch gets the new one.
    pub fn switch(
        &self,
        role: Role,
        want: Option<(Option<&str>, u16)>,
        open: &OpenerHere<'_>,
    ) -> Result<Switched, String> {
        let Some((hint, channel)) = want else {
            let gone = lock(&self.inputs).replace(role, None);
            if let Some(old) = gone {
                tracing::info!("audio hub: {} input {} let go", role.name(), old.device);
            }
            return Ok(Switched::Closed);
        };
        let previous = self.input(role);
        if let Some(now) = previous.clone()
            && now.channel == channel
            && now.is_live()
            && hint.is_none_or(|h| now.device == h)
        {
            return Ok(Switched::Kept(now));
        }
        if let Some(gone) = previous.as_ref().filter(|i| !i.is_live() && !i.is_taken() && hint.is_none_or(|h| i.device == h))
            && !gone.close()
        {
            return Err(format!("the {} input stays as it was: macOS has not closed the stream {} had", role.name(), gone.device));
        }
        let input = open(hint, channel).map_err(|e| format!("the {} input stays as it was: {e}", role.name()))?;
        if let Some(why) = self.call_feedback(&input.device) {
            input.close();
            tracing::warn!("audio hub: {} input switch refused: {why}", role.name());
            return Err(format!("the {} input stays as it was: {why}", role.name()));
        }
        // A replay may claim the mic without taking the slow device-open lock.
        // Compare and install under one lock. Drop a rejected candidate outside it.
        let old = {
            let mut slots = lock(&self.inputs);
            let slot = &slots.slots[role.index()];
            if role == Role::Mic {
                if hint.is_some_and(|h| h != input.device) || input.channel != channel {
                    return Err("The mic input stays as it was. The device or channel changed during open.".into());
                }
                let same = match (slot, &previous) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                };
                if !same {
                    return Err("The mic input changed while opening. Kept the newer choice.".into());
                }
            }
            slots.replace(role, Some(input.clone()))
        };
        tracing::info!(
            "audio hub: {} input now {} channel {} at {} Hz{}",
            role.name(),
            input.device,
            channel + 1,
            input.sample_rate,
            old.map(|o| format!(", in place of {} channel {}", o.device, o.channel + 1)).unwrap_or_default()
        );
        self.warn_synth_input();
        self.warn_unseen_loop();
        Ok(Switched::Opened(input))
    }

    /// Close and forget the input in `role`.
    pub fn close(&self, role: Role) {
        let taken = lock(&self.inputs).replace(role, None);
        if let Some(i) = taken {
            i.close();
        }
    }

    /// An open input a take can reuse: the synth input when no device is named,
    /// else any input whose device name contains `device_hint`; same channel.
    pub fn find(&self, device_hint: Option<&str>, channel: u16) -> Option<Arc<HubInput>> {
        let s = lock(&self.inputs);
        Role::ALL
            .into_iter()
            .filter_map(|r| s.slots[r.index()].clone().map(|i| (r, i)))
            .find(|(r, i)| {
                i.channel == channel
                    && i.is_open()
                    && match device_hint {
                        None => *r == Role::Synth,
                        Some(h) => name_matches(&i.device, h),
                    }
            })
            .map(|(_, i)| i)
    }

    pub fn record_trip(&self, trip: Trip) {
        *lock(&self.last_trip) = Some(trip);
    }

    pub fn last_trip(&self) -> Option<Trip> {
        lock(&self.last_trip).clone()
    }

    pub fn status(&self) -> HubStatus {
        let inputs = Role::ALL.into_iter().filter_map(|r| self.input(r).map(|i| i.status(r))).collect();
        HubStatus { rewind_seconds: REWIND_SECONDS, inputs, last_guard_trip: self.last_trip() }
    }
}

/// What a soak run saw.
#[derive(Debug, Clone, Serialize)]
pub struct SoakReport {
    pub device: String,
    pub input_channel: u16,
    pub sample_rate: u32,
    pub seconds: f64,
    /// Samples the nominal rate predicts over the run.
    pub expected_samples: u64,
    /// Samples the input wrote over the run.
    pub samples: u64,
    /// Counters accrued over the run.
    pub stats: HubStats,
    /// No overruns, the stream still open, and the sample count within
    /// `SOAK_RATE_TOLERANCE` plus `SOAK_SLACK_S` of the nominal rate.
    pub clean: bool,
}

/// How far the samples written may stray from the nominal rate in a soak
/// before it is called unclean, as a fraction: room for the audio clock
/// against the system clock (a few hundred ppm at worst), 3.6 s over an hour.
pub const SOAK_RATE_TOLERANCE: f64 = 0.001;
/// And in seconds, for the buffer still in flight when the soak ends.
pub const SOAK_SLACK_S: f64 = 0.05;

/// Watch `input` for `duration`, calling `progress` every `tick` with the time
/// so far and the counters accrued. The exit test for the hub is a 60 minute
/// soak with zero overruns on the real device.
pub fn soak(input: &HubInput, duration: Duration, tick: Duration, mut progress: impl FnMut(Duration, &HubStats)) -> SoakReport {
    let base = input.stats();
    let start = Instant::now();
    let since = |s: HubStats| HubStats {
        callbacks: s.callbacks - base.callbacks,
        samples_written: s.samples_written - base.samples_written,
        dropped_callbacks: s.dropped_callbacks - base.dropped_callbacks,
        dropped_frames: s.dropped_frames - base.dropped_frames,
        stream_errors: s.stream_errors - base.stream_errors,
        reader_overruns: s.reader_overruns - base.reader_overruns,
        overruns: s.overruns - base.overruns,
    };
    loop {
        let left = duration.saturating_sub(start.elapsed());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(tick));
        progress(start.elapsed(), &since(input.stats()));
    }
    let seconds = start.elapsed().as_secs_f64();
    let stats = since(input.stats());
    let expected = (seconds * f64::from(input.sample_rate)).round() as u64;
    let allowed = expected as f64 * SOAK_RATE_TOLERANCE + SOAK_SLACK_S * f64::from(input.sample_rate);
    let off = (stats.samples_written as f64 - expected as f64).abs();
    SoakReport {
        device: input.device.clone(),
        input_channel: input.channel + 1,
        sample_rate: input.sample_rate,
        seconds,
        expected_samples: expected,
        samples: stats.samples_written,
        stats,
        clean: stats.overruns == 0 && input.is_open() && off <= allowed,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const SR: u32 = 1000;

    #[test]
    fn reapproving_the_same_input_folder_retires_pending_requests() {
        let hub = AudioHub::new();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).canonicalize().unwrap();
        let initial = hub.agent_input_generation();
        assert_eq!(hub.allow_reviewed_input_folder(&dir, &dir.join("src")).unwrap(), Some(dir.clone()));
        assert_eq!(hub.agent_input_generation(), initial, "review alone must not grant access");
        assert!(hub.agent_input_folder().is_none());

        assert_eq!(hub.allow_reviewed_input_folder(&dir, &dir).unwrap(), None);
        let first = hub.agent_input_generation();
        assert_ne!(first, initial);
        assert!(hub.set_agent_input_from_window(Some(&dir.join("Cargo.toml"))).is_err());
        assert_eq!(hub.agent_input_generation(), first, "failed selection must preserve the grant");
        assert_eq!(hub.agent_input_folder().as_ref(), Some(&dir));

        hub.set_agent_input_from_window(None).unwrap();
        let removed = hub.agent_input_generation();
        assert_ne!(removed, first);
        assert!(hub.agent_input_folder().is_none());
        hub.set_agent_input_from_window(Some(&dir)).unwrap();
        assert_eq!(hub.agent_input_folder(), Some(dir));
        assert_ne!(hub.agent_input_generation(), removed);
        assert_ne!(hub.agent_input_generation(), first);
    }

    /// The synth's interface opens at the highest rate it offers in the format it runs in, the
    /// microAUDIO 722's six among them, and stays where it is when nothing higher is offered.
    #[test]
    fn the_interface_opens_at_the_highest_rate_it_offers() {
        use cpal::{SampleFormat, SampleRate, SupportedBufferSize, SupportedStreamConfigRange};
        let range = |ch, hz, f| SupportedStreamConfigRange::new(ch, SampleRate(hz), SampleRate(hz), SupportedBufferSize::Unknown, f);
        let found = range(4, 44_100, SampleFormat::F32).with_max_sample_rate();
        let offered = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000].map(|hz| range(4, hz, SampleFormat::F32));
        assert_eq!(at_the_highest_rate(&found, offered.into_iter()).sample_rate().0, 192_000);
        let other = [range(2, 384_000, SampleFormat::F32), range(4, 384_000, SampleFormat::I16)];
        assert_eq!(at_the_highest_rate(&found, other.into_iter()).sample_rate().0, 44_100, "not at the cost of a channel or the format");
    }

    /// An audio callback the OS pauses part way through a stamp leaves the stamp before it
    /// readable: the input does not read as one that never delivered, which ended a Stage run.
    /// Seen failing with one copy of the stamp behind a sequence count, whose readers gave up after
    /// 1000 tries: `load` gave None.
    #[test]
    fn a_callback_paused_part_way_through_a_stamp_leaves_the_last_one_readable() {
        let a = Anchor::default();
        assert_eq!(a.load(), None, "nothing before the first");
        let first = a.fill(1, 10, 100);
        assert_eq!(a.load(), None, "the first is not there until it is whole");
        a.publish(first);
        for k in 2..6u64 {
            let next = a.fill(k, 10 * k, 100 * k);
            assert_eq!(a.load(), Some((k - 1, 10 * (k - 1), 100 * (k - 1))), "paused in stamp {k}");
            a.publish(next);
            assert_eq!(a.load(), Some((k, 10 * k, 100 * k)));
        }
    }

    /// A reader running against a writer that never rests gets three numbers of one stamp, and
    /// never an older stamp than the one it read last.
    #[test]
    fn a_stamp_read_while_the_callback_writes_is_whole_and_never_goes_back() {
        let a = Arc::new(Anchor::default());
        a.store(1, 3, 7);
        let stop = Arc::new(AtomicBool::new(false));
        let (w, flag) = (a.clone(), stop.clone());
        let writer = std::thread::spawn(move || {
            let mut k = 1u64;
            while !flag.load(Ordering::Relaxed) {
                k += 1;
                w.store(k, 3 * k, 7 * k);
            }
            k
        });
        let mut last = 0;
        for _ in 0..1_000_000 {
            let (i, n, t) = a.load().expect("a stamp is always there");
            assert!(n == 3 * i && t == 7 * i && i >= last, "{i} {n} {t} after {last}");
            last = i;
        }
        stop.store(true, Ordering::Relaxed);
        assert!(writer.join().unwrap() > 1);
    }

    /// Feed `input` at the nominal rate from a thread until `stop` is set,
    /// pushing whatever the clock says is due, 1 ms blocks at most.
    pub(crate) fn feed(mut w: Writer, sr: u32, level: f32, stop: Arc<AtomicBool>) -> JoinHandle<Writer> {
        std::thread::spawn(move || {
            let start = Instant::now();
            let mut pushed = 0u64;
            let block = vec![level; (sr / 1000).max(1) as usize * 4];
            while !stop.load(Ordering::Relaxed) {
                let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as u64;
                while pushed < due {
                    let n = ((due - pushed) as usize).min(block.len());
                    w.push(&block[..n]);
                    pushed += n as u64;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            w
        })
    }

    #[test]
    fn the_rewind_holds_sixty_seconds_and_no_more() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let tone: Vec<f32> = (0..70 * SR).map(|i| i as f32).collect();
        for chunk in tone.chunks(256) {
            w.push(chunk);
        }
        assert_eq!(input.written(), u64::from(70 * SR));
        let last = input.last_seconds(60.0);
        assert_eq!(last.len(), (60 * SR) as usize);
        assert_eq!(last[0], (10 * SR) as f32, "the oldest sample kept is 60 s back");
        assert_eq!(*last.last().unwrap(), (70 * SR - 1) as f32);
        assert_eq!(input.last_seconds(500.0).len(), (60 * SR) as usize, "capped at the rewind");
        assert_eq!(input.seconds_buffered(), 60.0);
        assert_eq!(input.stats().samples_written, u64::from(70 * SR));
        assert_eq!(input.stats().callbacks, tone.chunks(256).count() as u64);
    }

    /// Two inputs hear one click at the same moment, and the synth's newest callback is 50 ms
    /// older than the mic's: cut together, the click sits at the same index in both spans. Seen
    /// failing with each span ending at its own newest sample, as two capture_last calls did:
    /// the click read 50 samples (50 ms) apart.
    #[test]
    fn two_inputs_cut_together_put_one_moment_at_one_index() {
        let (synth, mut ws) = HubInput::synthetic("synthetic", 0, SR);
        let (mic, mut wm) = HubInput::synthetic("synthetic", 1, SR);
        let t0 = Instant::now();
        let take = |n: usize| -> Vec<f32> { (0..n).map(|i| if i == 2 * SR as usize { 1.0 } else { 0.0 }).collect() };
        ws.push_block(take(2950).into_iter(), None, t0 + Duration::from_millis(2950));
        wm.push_block(take(3000).into_iter(), None, t0 + Duration::from_millis(3000));
        let (a, b) = last_seconds_together(&synth, &mic, 2.0);
        let click = |x: &[f32]| x.iter().position(|&v| v == 1.0);
        assert_eq!((a.len(), b.len()), (2000, 2000));
        assert_eq!(click(&a), click(&b), "the click from the start of each span");
        assert_eq!(click(&a), Some(1050), "the spans end at the synth's newest sample");
        let (empty, b) = last_seconds_together(&HubInput::synthetic("synthetic", 2, SR).0, &mic, 2.0);
        assert!(empty.is_empty() && b.len() == 2000, "an input with nothing written");
    }

    /// A stretch from a sample of the voice, which runs at twice the synth's rate and 50 ms past
    /// it: both sides last as long, one click sits at one time in both, and a synth input that came
    /// 900 ms in is silent until then.
    #[test]
    fn a_stretch_is_as_long_on_both_inputs() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let click = |n: usize, k: usize| (0..n).map(|i| if i == k { 1.0 } else { 0.1 }).collect::<Vec<f32>>();
        let (voice, mut wv) = HubInput::synthetic("synthetic", 1, 2 * SR);
        // From 1.5 s to 3.05 s, the click at 2 s, and the stretch from 1.6 s.
        wv.push_block(click(3100, 1000).into_iter(), None, at(3050));
        let peak = |x: &[f32]| x.iter().position(|&v| v == 1.0).unwrap() as i64;
        for (held, silent) in [(3000, 0), (500, 900)] {
            let (synth, mut ws) = HubInput::synthetic("synthetic", 0, SR);
            ws.push_block(click(held, held.saturating_sub(1000)).into_iter(), None, at(3000));
            let s = stretch_from(&synth, &voice, 200);
            assert!((s.synth.len() as i64 - 1400).abs() <= 1 && (s.voice.len() as i64 - 2800).abs() <= 2, "{} and {}", s.synth.len(), s.voice.len());
            assert!((peak(&s.voice) - 800).abs() <= 1);
            assert!(silent > 0 || (peak(&s.synth) - 400).abs() <= 1, "{}", peak(&s.synth));
            let quiet = s.synth.iter().take_while(|v| **v == 0.0).count() as i64;
            assert!((quiet - silent).abs() <= 1, "{quiet} samples before the synth's input came");
        }
    }

    /// A caller held up for more than the ring holds, after it chose the moment to cut at, gets
    /// both spans cut at the newest moment then. Seen failing with one try: both spans empty.
    #[test]
    fn two_inputs_lapped_before_their_copy_are_cut_again() {
        const SLOW: u32 = 100;
        let (synth, mut ws) = HubInput::synthetic("synthetic", 0, SLOW);
        let (mic, mut wm) = HubInput::synthetic("synthetic", 1, SLOW);
        let t0 = Instant::now();
        let mut push = |from: u32, to: u32| {
            for w in [&mut ws, &mut wm] {
                w.push_block((from..to).map(|i| i as f32).collect::<Vec<_>>().into_iter(), None, t0 + Duration::from_millis(u64::from(to) * 10));
            }
        };
        push(0, 1000);
        let mut held_up = false;
        let (a, b) = together_after(&synth, &mic, 2.0, || {
            if !std::mem::replace(&mut held_up, true) {
                push(1000, 9000);
            }
        });
        assert_eq!((a.len(), b.len()), (200, 200));
        assert_eq!((a.last(), &a), (Some(&8999.0), &b));
    }

    /// No audio to read is no reading, and a meter shows it as the floor. Seen failing with the
    /// peak of an empty window given as a reading: the floor.
    #[test]
    fn a_level_with_nothing_to_read_is_no_reading() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        assert_eq!((input.level_reading(0.05), input.level_dbfs(0.05)), (None, FLOOR_DBFS));
        w.push(&[0.0; 80]);
        assert_eq!(input.level_reading(0.05), Some(FLOOR_DBFS), "silence is a reading");
    }

    #[test]
    fn invalid_samples_cannot_confirm_quiet_and_clean_windows_recover() {
        let (input, mut writer) = HubInput::synthetic("synthetic", 0, 1000);
        assert_eq!(input.checked_level(0.01), Ok(None));
        for invalid in [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            writer.push(&[0., invalid, 0.]);
            assert!(input.checked_level(0.01).is_err());
            assert_eq!(input.level_reading(0.01), None);
            writer.push(&[0.; 10]);
            assert_eq!(input.checked_level(0.01), Ok(Some(FLOOR_DBFS)));
        }
    }

    /// A thread that panicked while it held the hub's inputs leaves the hub in use: an input put
    /// in is there to find and to let go. Seen failing with a poisoned lock read as an empty role:
    /// the input put in was gone.
    #[test]
    fn a_poisoned_hub_still_holds_its_inputs() {
        let hub = AudioHub::new();
        std::thread::scope(|s| {
            let held = s.spawn(|| {
                let _held = hub.inputs.lock().unwrap();
                panic!("while it held the inputs");
            });
            assert!(held.join().is_err());
        });
        assert!(hub.inputs.is_poisoned());
        let (input, _w) = HubInput::synthetic("synthetic", 0, SR);
        hub.insert(Role::Synth, input);
        assert!(hub.input(Role::Synth).is_some(), "the input put in is there");
        assert!(hub.find(None, 0).is_some());
        hub.close(Role::Synth);
        assert!(hub.input(Role::Synth).is_none());
    }

    #[test]
    fn a_gap_in_the_stream_clock_counts_as_a_dropped_callback() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, 48_000);
        let block = [0.0f32; 480];
        let ten_ms = Duration::from_millis(10);
        for k in 0..5u32 {
            w.push_timed(&block, ten_ms * k);
        }
        // Timing jitter of 2 ms is not a drop.
        w.push_timed(&block, ten_ms * 5 + Duration::from_millis(2));
        assert_eq!(input.stats().dropped_callbacks, 0, "{:?}", input.stats());
        // Two buffers missing.
        w.push_timed(&block, ten_ms * 8 + Duration::from_millis(2));
        let s = input.stats();
        assert_eq!((s.dropped_callbacks, s.dropped_frames, s.overruns), (1, 960, 1), "{s:?}");
        w.stream_error();
        assert_eq!(input.stats().overruns, 2);
    }

    #[test]
    fn instants_follow_the_latest_callback() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        assert!(input.instant_of(0).is_none(), "no anchor before the first callback");
        let before = Instant::now();
        w.push(&[0.0; 500]);
        let after = Instant::now();
        let t500 = input.instant_of(500).unwrap();
        assert!(t500 >= before && t500 <= after, "the newest index is stamped when the callback ran");
        let t0 = input.instant_of(0).unwrap();
        assert_eq!(t500.duration_since(t0), Duration::from_millis(500));
        assert_eq!(input.instant_of(1500).unwrap().duration_since(t500), Duration::from_secs(1));
    }

    /// Buffers of 10 ms captured back to back, whose callbacks run 1 to 9 ms after each buffer
    /// ends: every sample is stamped at its capture time plus the least delay (1 ms), whatever
    /// its own callback's delay. Stamped when each callback ran, as before, a buffer's first
    /// sample reads late by its own delay, 1 to 9 ms, and two buffers' onsets differ by the
    /// difference in their delays.
    #[test]
    fn vocoder_wake_observes_the_published_block_and_is_one_shot() {
        struct Seen(Arc<HubInput>, AtomicU64);
        impl std::task::Wake for Seen {
            fn wake(self: Arc<Self>) {
                self.1.store(self.0.written(), Ordering::Relaxed);
            }
        }
        let (input, mut writer) = HubInput::synthetic("test", 0, 48000);
        let seen = Arc::new(Seen(input.clone(), AtomicU64::new(0)));
        let wake = std::task::Waker::from(seen.clone());
        input.wait_for_vocoder(0, &wake);
        writer.push(&[0.; 64]);
        writer.push(&[0.; 64]);
        assert_eq!(seen.1.load(Ordering::Relaxed), 64);
        input.wait_for_vocoder(128, &wake);
        writer.push(&[0.; 64]);
        assert_eq!(seen.1.load(Ordering::Relaxed), 192);
    }

    #[test]
    fn samples_are_stamped_from_the_capture_clock_not_the_callback() {
        const RATE: u32 = 48_000;
        let (input, mut w) = HubInput::synthetic("synthetic", 0, RATE);
        let block = [0.0f32; 480];
        let ten_ms = Duration::from_millis(10);
        let t0 = Instant::now() + Duration::from_secs(1);
        let delays_ms = [5u64, 1, 9, 3, 7, 2, 8, 4, 6, 9];
        for (k, d) in delays_ms.iter().enumerate() {
            let capture = ten_ms * k as u32;
            let arrived = t0 + capture + ten_ms + Duration::from_millis(*d);
            w.push_block(block.iter().copied(), Some(capture), arrived);
            if k >= 1 {
                // The least delay so far is 1 ms, from buffer 1.
                let first = input.instant_of(480 * k as u64).unwrap();
                assert_eq!(first, t0 + capture + Duration::from_millis(1), "buffer {k}, its own delay {d} ms");
            }
        }
        // When the callback ran is kept apart: the last buffer ends at t0 + 100 ms, its callback
        // runs 9 ms later, and its stamp keeps the least delay, 1 ms.
        let (_, nanos, arrived) = input.shared.anchor.load().unwrap();
        assert_eq!(arrived - nanos, 8_000_000, "the last callback ran 8 ms after its stamp");
    }

    /// A buffer whose callback runs long after it was captured still counts as just arrived: an
    /// input is live by when its callbacks run, and a slow callback is not a stall.
    #[test]
    fn a_late_callback_is_still_a_fresh_buffer() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let start = Instant::now();
        w.push_block([0.0f32; 10].into_iter(), Some(Duration::ZERO), start);
        std::thread::sleep(Duration::from_millis(300));
        // Captured right after the first, run 300 ms later.
        w.push_block([0.0f32; 10].into_iter(), Some(Duration::from_millis(10)), Instant::now());
        let since = input.since_last_buffer().unwrap();
        assert!(since < Duration::from_millis(100), "{since:?} since the newest callback ran");
        let stamped = input.instant_of(20).unwrap();
        assert!(stamped <= start + Duration::from_millis(30), "stamped by capture: {:?} after the first", stamped - start);
    }

    #[test]
    fn the_hub_keeps_a_synth_and_a_mic_input_and_finds_by_name_and_channel() {
        let hub = AudioHub::new();
        let (synth, mut ws) = HubInput::synthetic("microAUDIO 722", 0, SR);
        let (mic, _wm) = HubInput::synthetic("MacBook Pro Microphone", 1, SR);
        hub.insert(Role::Synth, synth.clone());
        hub.insert(Role::Mic, mic.clone());
        assert!(Arc::ptr_eq(&hub.find(None, 0).unwrap(), &synth));
        assert!(hub.find(None, 1).is_none(), "no name means the synth input, whose channel is 1");
        assert!(Arc::ptr_eq(&hub.find(Some("microphone"), 1).unwrap(), &mic));
        assert!(hub.find(Some("microphone"), 0).is_none(), "channel must match");
        assert!(Arc::ptr_eq(&hub.find(Some("MICROaudio"), 0).unwrap(), &synth));
        let status = hub.status();
        assert_eq!(status.inputs.len(), 2);
        assert_eq!((status.inputs[1].role, status.inputs[1].input_channel), (Role::Mic, 2));

        let (other, _wo) = HubInput::synthetic("other", 0, SR);
        ws.push(&[0.0; 10]);
        assert!(!hub.adopt(Role::Synth, &other), "a live synth input is not replaced");
        synth.close();
        assert!(hub.find(None, 0).is_none(), "a closed input is not reused");
        assert!(hub.adopt(Role::Synth, &other));
        assert!(Arc::ptr_eq(&hub.input(Role::Synth).unwrap(), &other));
        hub.close(Role::Mic);
        assert!(hub.input(Role::Mic).is_none() && !mic.is_open());
        assert_eq!(Role::parse(" Mic "), Some(Role::Mic));
        assert_eq!(Role::parse("left"), None);
    }

    /// A synth input that is a microphone by its name, or the mic input's own channel, is said so
    /// and used; the interface the synth is on, another channel of it, or any other name is not.
    /// Seen failing with the name matched on "mic" anywhere: the microAUDIO was called a microphone.
    #[test]
    fn a_synth_input_that_looks_like_a_microphone_is_said() {
        let hub = AudioHub::new();
        assert_eq!(hub.synth_input_note(), None);
        let note = |synth: (&str, u16), mic: Option<(&str, u16)>| {
            hub.close(Role::Mic);
            hub.insert(Role::Synth, HubInput::synthetic(synth.0, synth.1, SR).0);
            if let Some((device, channel)) = mic {
                hub.insert(Role::Mic, HubInput::synthetic(device, channel, SR).0);
            }
            hub.synth_input_note()
        };
        for fine in ["microAUDIO 722", "Scarlett 2i2", "Semicolon Audio"] {
            assert_eq!(note((fine, 0), Some(("MacBook Pro Microphone", 0))), None, "{fine}");
        }
        assert_eq!(note(("microAUDIO 722", 0), Some(("microAUDIO 722", 1))), None, "the voice on another channel of it");
        for mic in ["MacBook Pro Microphone", "USB Mic"] {
            assert!(note((mic, 0), None).unwrap().contains("looks like a microphone"), "{mic}");
        }
        assert!(note(("microAUDIO 722", 1), Some(("microAUDIO 722", 1))).unwrap().contains("channel 2 is the mic input too"));
    }

    /// A switch while the program runs: the new input opens and takes the role, a reader holding
    /// the old one (a take mid-run) keeps reading it, the same device and channel is kept rather
    /// than opened twice, a device that fails to open leaves the role as it was, and `None` empties
    /// it. Seen failing with the old input closed at the switch: the take's reader stopped there.
    #[test]
    fn a_slow_mic_open_cannot_replace_a_replay_or_adopt_a_similar_name() {
        let hub = AudioHub::new();
        let (synth, _writer) = HubInput::synthetic("Interface", 0, SR);
        hub.insert(Role::Synth, synth.clone());
        let (replay, _writer) = HubInput::synthetic("Replay", 0, SR);
        let open = |_: Option<&str>, channel| {
            hub.insert(Role::Mic, replay.clone());
            Ok(HubInput::synthetic("Voice", channel, SR).0)
        };
        let choice = Some((Some("Voice"), 1));
        assert!(hub.switch(Role::Mic, choice, &open).is_err());
        for (name, channel) in [("Voice USB", 1), ("Voice", 0)] {
            assert!(hub.switch(Role::Mic, choice, &|_, _| Ok(HubInput::synthetic(name, channel, SR).0)).is_err());
        }
        assert!(Arc::ptr_eq(&replay, &hub.input(Role::Mic).unwrap()));
        assert!(Arc::ptr_eq(&synth, &hub.input(Role::Synth).unwrap()));
    }

    #[test]
    fn a_switch_opens_the_new_input_and_leaves_a_take_on_the_old_one() {
        let hub = AudioHub::new();
        let (old, mut w_old) = HubInput::synthetic("Old Interface", 0, SR);
        w_old.push(&[0.1; 10]);
        hub.insert(Role::Mic, old.clone());
        let take = hub.input(Role::Mic).unwrap();
        let opened = Arc::new(Mutex::new(Vec::<(Option<String>, u16)>::new()));
        let log = opened.clone();
        let open = move |hint: Option<&str>, channel: u16| -> Result<Arc<HubInput>, String> {
            log.lock().unwrap().push((hint.map(str::to_string), channel));
            match hint {
                Some("Missing") => Err("no audio input matching \"Missing\"".into()),
                _ => {
                    let (i, mut w) = HubInput::synthetic(hint.unwrap_or("Default"), channel, SR);
                    w.push(&[0.2; 10]);
                    Ok(i)
                }
            }
        };
        let Switched::Opened(new) = hub.switch(Role::Mic, Some((Some("USB Mic"), 1)), &open).unwrap() else { panic!("a new device opens") };
        assert!(Arc::ptr_eq(&hub.input(Role::Mic).unwrap(), &new) && new.channel == 1);
        w_old.push(&[0.3; 10]);
        assert!(take.is_open() && take.written() == 20, "the take still reads the old input: {:?}", take.stats());
        assert!(matches!(hub.switch(Role::Mic, Some((Some("USB Mic"), 1)), &open).unwrap(), Switched::Kept(_)), "the same device and channel stays");
        let refused = hub.switch(Role::Mic, Some((Some("Missing"), 0)), &open).err().unwrap();
        assert!(refused.contains("stays as it was") && refused.contains("Missing"), "{refused}");
        assert!(Arc::ptr_eq(&hub.input(Role::Mic).unwrap(), &new), "a failed open keeps the role");
        assert_eq!(opened.lock().unwrap().len(), 2, "kept means not opened again");
        assert!(matches!(hub.switch(Role::Mic, None, &open).unwrap(), Switched::Closed));
        assert!(hub.input(Role::Mic).is_none());
    }

    /// A dead stream that macOS does not let go of holds up its closing for [`CLOSE_WAIT`] and no
    /// longer, and the same device is not opened beside it until it has ended. Another device may
    /// be. Seen failing with the close waiting for the thread without end (the test's own limit
    /// passed), and with the switch not asking whether the old stream closed (it opened a second).
    #[test]
    fn a_stream_that_does_not_close_holds_up_nobody_and_gets_no_second_beside_it() {
        let hub = Arc::new(AudioHub::new());
        let (dead, _w) = HubInput::synthetic("microAUDIO 722", 0, SR);
        let (release, held) = std::sync::mpsc::channel::<()>();
        *lock(&dead.thread) = Some(std::thread::spawn(move || held.recv().unwrap_or_default()));
        hub.insert(Role::Synth, dead.clone());
        let opened = Arc::new(Mutex::new(0));
        let (on, n) = (hub.clone(), opened.clone());
        let switch = move |device: &'static str| {
            let (hub, n) = (on.clone(), n.clone());
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let open = |hint: Option<&str>, channel: u16| {
                    *n.lock().unwrap() += 1;
                    let (i, mut w) = HubInput::synthetic(hint.unwrap(), channel, SR);
                    w.push(&[0.2; 10]);
                    Ok(i)
                };
                tx.send(hub.switch(Role::Synth, Some((Some(device), 0)), &open).map(|_| ())).unwrap();
            });
            rx.recv_timeout(Duration::from_secs(20)).expect("the switch does not wait for macOS without end")
        };
        let why = switch("microAUDIO 722").unwrap_err();
        assert!(why.contains("has not closed the stream"), "{why}");
        assert_eq!(*opened.lock().unwrap(), 0);
        release.send(()).unwrap();
        switch("microAUDIO 722").unwrap();
        assert_eq!(*opened.lock().unwrap(), 1, "once it has ended the device opens again");
    }

    /// A name that is another device's beginning finds its own device wherever that is listed. Seen
    /// failing with the first match taken: the "USB Mic Pro".
    #[test]
    fn a_device_of_the_very_name_comes_before_one_that_holds_it() {
        let list = ["USB Mic Pro", "USB Mic", "microAUDIO 722"];
        assert_eq!(named("USB Mic", list.into_iter()), Some("USB Mic"));
        assert_eq!(named("microaudio", list.into_iter()), Some("microAUDIO 722"));
        assert_eq!(named("Scarlett", list.into_iter()), None);
    }

    /// With no name only the synth's interface is opened, and with none plugged in nothing is: the
    /// Mac's own input is a microphone. A blank name is no name either, for an input to open and for
    /// one the hub has open. Seen failing with the system's input taken when the interface is not
    /// there, as it was, and with a blank let match every name.
    #[test]
    fn an_input_nobody_named_is_never_the_macs_own() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let (with, without) = (names(&["MacBook Pro Microphone", "microAUDIO 722"]), names(&["MacBook Pro Microphone", "USB Mic"]));
        assert_eq!(meant(None, &with), Ok("microAUDIO 722"));
        assert_eq!(meant(Some("usb"), &without), Ok("USB Mic"));
        for hint in [None, Some(""), Some("  ")] {
            let why = meant(hint, &without).unwrap_err();
            assert!(why.contains("MacBook Pro Microphone"), "it lists what there is to name: {why}");
        }
        let hub = AudioHub::new();
        hub.insert(Role::Mic, HubInput::synthetic("MacBook Pro Microphone", 0, SR).0);
        assert!(hub.find(Some(""), 0).is_none() && hub.find(Some("macbook"), 0).is_some());
        let of_the_system = concat!("default_input", "_device");
        assert!(!include_str!("hub.rs").contains(of_the_system), "nothing asks the system for its input");
    }

    /// An unplugged or stalled device keeps its stream thread, so `is_open` stays true; only the
    /// age of the newest buffer shows it, and a stalled synth input gives up its slot.
    #[test]
    fn an_input_that_stops_delivering_is_not_live_and_gives_up_its_slot() {
        let hub = AudioHub::new();
        let (synth, mut w) = HubInput::synthetic("microAUDIO 722", 0, SR);
        assert!(!synth.is_live() && synth.not_live_reason().unwrap().contains("no audio yet"));
        w.push(&[0.9; 100]);
        hub.insert(Role::Synth, synth.clone());
        assert!(synth.is_live() && synth.not_live_reason().is_none());
        std::thread::sleep(STALL_AFTER + Duration::from_millis(100));
        assert!(synth.is_open(), "nothing closed it");
        assert!(!synth.is_live(), "but nothing arrived for {:?}", synth.since_last_buffer());
        assert!(synth.not_live_reason().unwrap().contains("no audio for"), "{:?}", synth.not_live_reason());
        assert!(!hub.status().inputs[0].live);
        let (fresh, mut wf) = HubInput::synthetic("microAUDIO 722", 0, SR);
        wf.push(&[0.0; 10]);
        assert!(hub.adopt(Role::Synth, &fresh), "a stalled input is replaced");
        assert!(Arc::ptr_eq(&hub.input(Role::Synth).unwrap(), &fresh));
        fresh.close();
        assert!(fresh.not_live_reason().unwrap().contains("closed"));
    }

    #[test]
    fn level_reads_the_newest_window() {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        assert_eq!(input.level_dbfs(0.05), FLOOR_DBFS);
        w.push(&[0.5; 200]);
        w.push(&[0.01; 100]);
        assert!((input.level_dbfs(0.05) - (-40.0)).abs() < 0.01, "{}", input.level_dbfs(0.05));
        assert!((input.level_dbfs(0.3) - 20.0 * 0.5f32.log10()).abs() < 0.01);
    }

    #[test]
    fn a_soak_is_clean_only_without_overruns() {
        let sr = 8000;
        let (input, w) = HubInput::synthetic("synthetic", 0, sr);
        let stop = Arc::new(AtomicBool::new(false));
        let feeder = feed(w, sr, 0.1, stop.clone());
        let mut ticks = 0;
        let report = soak(&input, Duration::from_millis(1000), Duration::from_millis(100), |_, _| ticks += 1);
        stop.store(true, Ordering::Relaxed);
        let mut w = feeder.join().unwrap();
        assert!(ticks >= 9, "{ticks}");
        assert!(report.clean, "{report:?}");
        assert!(report.samples > 0);

        // The same rate, but the stream clock jumps a buffer every fifth
        // callback: only the timestamps show the drop, so only the overrun
        // count can make this run unclean.
        let stop = Arc::new(AtomicBool::new(false));
        let feeder = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let start = Instant::now();
                let (mut pushed, mut k, mut t) = (0u64, 0u64, Duration::ZERO);
                let block = [0.0f32; 80];
                while !stop.load(Ordering::Relaxed) {
                    let due = (start.elapsed().as_secs_f64() * f64::from(sr)) as u64;
                    while pushed + 80 <= due {
                        w.push_timed(&block, t);
                        pushed += 80;
                        k += 1;
                        t += Duration::from_millis(if k % 5 == 0 { 20 } else { 10 });
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            })
        };
        let report = soak(&input, Duration::from_millis(1000), Duration::from_millis(100), |_, _| {});
        stop.store(true, Ordering::Relaxed);
        feeder.join().unwrap();
        assert!(report.stats.dropped_callbacks > 0, "{report:?}");
        assert!(!report.clean, "{report:?}");
    }
}
