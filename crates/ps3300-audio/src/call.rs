//! The call output: the synth input, and the microphone under it at a level of the person's
//! choosing, played out to an audio output, so a video call that picks a virtual device as its
//! microphone hears the synth. The default device is "PS-3300 Call", this repository's own
//! loopback driver (`driver/`): what is played to its output comes back on its input, which the
//! call app reads. [`driver_state`] says whether it is installed and loaded, and
//! [`driver_commands`] gives the commands that install and remove a bundled driver. Installation takes
//! the person's password, so this program never runs them.
//!
//! Nothing is added to the sound: each output sample is `level * (synth + voice_mix * voice)`,
//! read from the hub's rings ([`crate::ring`]), the same mono signal on every output channel. A
//! sum over [`CEILING`] is turned down by a peak limiter ([`limit`]) and counted
//! ([`CallStatus::limited`]); under it the samples go out untouched. The
//! output callback reads each ring at a fixed lag behind its newest sample ([`Feed`]): the input
//! and the output run on two clocks, so when the lag drifts past its band the feed skips or
//! repeats one sample, and when the input falls silent (unplugged, stalled) it plays zeros and
//! waits with a longer lag. The callback takes no lock and allocates nothing in steady state.
//!
//! Feedback guard: the output never plays to a device the hub reads as an input. The check runs
//! when the output starts ([`AudioHub::start_call`]), when an input is switched while it plays
//! ([`AudioHub::switch`] refuses the input), and on every look of the watcher, which stops the
//! output when an input put in place some other way is the output's device. Devices are compared
//! by their full names; the devices inside an aggregate or a multi-output device are not seen,
//! since cpal does not list them. One whose name says it is such a group is warned about, not
//! refused ([`unseen_loop`]): most hold no loop. It is in the start's answer, in
//! [`CallStatus::loop_note`] while it lasts, and in the log, also when an input is switched to one.
//! A group under a name of the person's own choosing cannot be told from a device.
//!
//! The output outlives the call that starts it. The events that end it or that it survives:
//! - the setting turned off, or another device chosen: [`AudioHub::stop_call`], or a start in its
//!   place, which stops the one before;
//! - the synth input or the microphone switched or let go (Settings, a voice mode, a replay that
//!   holds the microphone): the watcher opens the output again on the new inputs, same device and
//!   levels; with no synth input it plays the last one's silence until one opens;
//! - a saved voice temporarily in the Mic role while Call is private: keep
//!   the muted stream if the synth source still matches. The controller
//!   returns the mic on completion, refusal or cancellation. A new mic,
//!   a change of synth source or a device failure still takes precedence;
//! - a reviewed private stream loses its permission under the input lock on every
//!   change of mic or synth. A callback that already read its gate can finish.
//!   A new approval waits for any active live vocoder to read the chosen pair.
//!   The ordinary always-on output has no one-time approval to revoke.
//! - while analog speech reserves Call, only a dedicated stream reading
//!   the bound synth input can be approved. The shared gate stays shut.
//!   A new performance, an output replacement or a return to the ordinary
//!   bus requires a new review. The loop and direct mic never join this stream.
//! - the vocoder starting or stopping ([`crate::vocoder`]): the watcher opens the output again on
//!   the vocoder's sound, which has the voice in it, or on the synth and the microphone;
//! - the looper's first press ([`crate::looper`]): the watcher opens the output again on the synth, or
//!   the vocoder, with the loop on top, and leaves it so;
//! - an input that is the output's device: the watcher stops it and says why ([`CallStatus::problem`]);
//! - the output stops asking for audio (a stream error, or no callback for [`STALL_AFTER`]), as when
//!   coreaudiod restarts or the device goes away: the watcher logs it and opens the output again
//!   as soon as the device is listed, same inputs and levels; when it is not listed again within
//!   [`RESTART_LOOKS`] looks (10 s), as when the driver was removed, it stops and says why;
//! - the device running at another rate than the synth input, as PS-3300 Call does (44.1 or 48 kHz
//!   against an interface opened at 192): it plays, CoreAudio converts the rate, and
//!   [`CallStatus::rate_note`] says so. A microphone at another rate is converted here
//!   ([`RateFeed`]);
//! - the driver not installed, or installed and not loaded: the start is refused and says which;
//! - an input that runs dry (its device stopped, or a block came late): the output plays silence
//!   until that input is a full, grown lag ahead again ([`Feed::pull`]), counted once in
//!   [`CallStatus::underruns`]; the hub's own watcher opens a stopped input again;
//! - a level change: taken by the callback on its next buffer, with no restart;
//! - the process ending: the stream thread ends when its last handle drops; there is no file.
//!
//! Every refusal and every stop is logged with `tracing::warn!`, and kept for the status until the
//! next start.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use serde::Serialize;

use crate::door::Door;
use crate::hub::{Anchor, AudioHub, HubInput, OPEN_TIMEOUT, Role, STALL_AFTER, ended_within, plausible, stream_time};

/// The output device tried when none is named: the device the driver in `driver/` makes.
pub const DEFAULT_DEVICE: &str = "PS-3300 Call";

/// The driver's bundle, as installed in [`HAL_DIR`].
pub const DRIVER_BUNDLE: &str = "PS3300Call.driver";

/// Where coreaudiod loads audio drivers from.
pub const HAL_DIR: &str = "/Library/Audio/Plug-Ins/HAL";

/// How often the watcher looks at the hub's inputs and the output's callbacks.
pub const WATCH_EVERY: Duration = Duration::from_millis(250);

/// Looks the watcher waits for a lost device to be listed again (10 s at [`WATCH_EVERY`]):
/// coreaudiod takes a few seconds to restart.
pub const RESTART_LOOKS: u32 = 40;

/// The buffer asked of an output, device frames: 3 ms at 44.1 kHz. macOS gives 512 unasked, 12 ms,
/// and a voice heard late is hard to speak over. One that does not offer it plays with its own.
const BUFFER_FRAMES: u32 = 128;

/// The longest lag a feed grows to after underruns, in seconds.
const MAX_LAG_S: f64 = 0.1;

/// The highest sample the output plays, of full scale: -1 dBFS. The synth plus the voice can sum
/// past full scale, and a sample over it is cut flat by the device or by the call app's encoder.
pub const CEILING: f32 = 0.891;

/// How long the limiter takes to let go after a peak, seconds (its gain's time constant).
const LIMIT_RELEASE_S: f64 = 0.2;

/// A peak limiter with no look-ahead, in place: the gain drops at once to what keeps a sample at
/// [`CEILING`] and returns toward 1 by `release` of the way each sample. Under the ceiling the
/// gain is 1 and the samples are untouched. True when any sample was turned down. A sample no
/// input gives plays as silence.
fn limit(buf: &mut [f32], gain: &mut f32, release: f32) -> bool {
    let mut held = false;
    for x in buf {
        *x = plausible(*x);
        let peak = x.abs();
        // The last of the way is less than an f32 step near 1 (from 0.0003 short of it at 48 kHz),
        // where the sum stops moving: that is let go of whole.
        let next = *gain + (1.0 - *gain) * release;
        *gain = if next == *gain { 1.0 } else { next };
        if peak * *gain > CEILING {
            *gain = CEILING / peak;
        }
        if *gain < 1.0 {
            *x *= *gain;
            held = true;
        }
    }
    held
}

/// Room for one callback's samples, so the callback does not allocate for any buffer up to this.
const SCRATCH_FRAMES: usize = 16_384;

/// What the call output plays and where.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallConfig {
    /// Output device name or part of it; `None` is the first whose name holds [`DEFAULT_DEVICE`].
    pub device: Option<String>,
    /// How much of the microphone goes under the synth, 0 to 1.
    pub voice_mix: f32,
    /// The gain on the whole output, 0 to 1.
    pub level: f32,
}

/// A gain the callback reads on every buffer: NaN or out of range reads as the nearest of 0 and 1.
fn unit(x: f32) -> f32 {
    if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) }
}

/// Only the timing stream has this additional lock-free check.
struct TimingAuthority(Box<dyn Fn() -> bool + Send + Sync>);

impl std::fmt::Debug for TimingAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TimingAuthority")
    }
}

/// The two gains, shared with the callback.
#[derive(Debug)]
pub struct Levels {
    privacy: Arc<AtomicBool>,
    timing: Option<TimingAuthority>,
    // Immutable from the first callback. This stream never carries the ordinary mix.
    instrument: Option<Arc<InstrumentSend>>,
    // One callback must never combine one approval's mix with another's level.
    pair: AtomicU64,
}

impl Levels {
    pub fn new(voice_mix: f32, level: f32) -> Arc<Self> {
        Self::with_gate(voice_mix, level, Arc::default())
    }

    pub(crate) fn for_timing(stop: Arc<AtomicBool>, live: impl Fn() -> bool + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            privacy: stop, instrument: None, timing: Some(TimingAuthority(Box::new(live))),
            pair: AtomicU64::new(Self::pack(0., 1.)),
        })
    }

    fn with_gate(voice_mix: f32, level: f32, privacy: Arc<AtomicBool>) -> Arc<Self> {
        Self::for_route(voice_mix, level, privacy, None)
    }

    fn for_route(voice_mix: f32, level: f32, privacy: Arc<AtomicBool>, instrument: Option<Arc<InstrumentSend>>) -> Arc<Self> {
        Arc::new(Self { privacy, instrument, timing: None, pair: AtomicU64::new(Self::pack(voice_mix, level)) })
    }

    fn same_route(&self, instrument: &Option<Arc<InstrumentSend>>) -> bool {
        self.instrument.as_ref().map(Arc::as_ptr) == instrument.as_ref().map(Arc::as_ptr)
    }

    fn pack(voice_mix: f32, level: f32) -> u64 {
        (u64::from(unit(voice_mix).to_bits()) << 32) | u64::from(unit(level).to_bits())
    }

    pub fn set(&self, voice_mix: f32, level: f32) {
        self.pair.store(Self::pack(voice_mix, level), Ordering::Release);
    }

    /// (voice_mix, level).
    pub fn get(&self) -> (f32, f32) {
        let pair = self.pair.load(Ordering::Acquire);
        (f32::from_bits((pair >> 32) as u32), f32::from_bits(pair as u32))
    }
}

/// What the output's callback counted.
#[derive(Debug, Default)]
pub struct Counters {
    // Shared with callbacks. A late approval can never revive a closed stream.
    closed: AtomicBool,
    // A stalled callback can return before the device watcher notices.
    // Only a review made after that gap can authorize more samples.
    instrument_gap: AtomicU64,
    approved_gap: AtomicU64,
    approved_mic_gain: AtomicU32,
    // Per stream, never inherited by a replacement with a different source.
    stream_allowed: AtomicBool,
    // Latch mute requests even if privacy is lifted before the next callback.
    flush_requested: AtomicBool,
    mic_waiting: AtomicBool,
    muted_buffers: AtomicU64,
    last_buffer_muted: AtomicBool,
    mix_peak: AtomicU32,
    callbacks: AtomicU64,
    /// Buffers in which a feed had fewer samples than asked and played zeros for the rest.
    underruns: AtomicU64,
    oldest_starved_us: AtomicU64,
    drained_buffers: AtomicU64,
    /// One-sample skips or repeats that kept a feed's lag in its band.
    nudges: AtomicU64,
    /// Jumps back to the target lag: a feed far behind, or a read the ring had overwritten.
    resyncs: AtomicU64,
    /// Buffers in which the limiter turned a sample down.
    limited: AtomicU64,
    stream_errors: AtomicU64,
    /// The synth feed's smoothed lag behind its newest sample, frames.
    lag_frames: AtomicU64,
    /// When the last callback ran, nanoseconds after the output opened.
    last_nanos: AtomicU64,
    /// The synth feed's first sample in the last callback that played any, when it goes out on the
    /// streams' shared clock (0 without one), and when the callback ran, as `last_nanos`.
    played: Anchor,
}

impl Counters {
    pub(crate) fn allow_review(&self) {
        self.stream_allowed.store(true, Ordering::SeqCst);
    }

    pub(crate) fn revoke_review(&self) {
        if self.stream_allowed.swap(false, Ordering::SeqCst) {
            self.flush_requested.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn feed_counts(&self) -> (u64, u64) {
        (self.underruns.load(Ordering::Relaxed), self.resyncs.load(Ordering::Relaxed))
    }

    fn private(&self, levels: &Levels) -> bool {
        if let Some(live) = &levels.timing {
            return levels.privacy.load(Ordering::SeqCst) || self.closed.load(Ordering::SeqCst)
                || self.stream_errors.load(Ordering::SeqCst) != 0 || !(live.0)();
        }
        if let Some(link) = &levels.instrument {
            return self.closed.load(Ordering::SeqCst) || !self.stream_allowed.load(Ordering::SeqCst)
                || !levels.privacy.load(Ordering::SeqCst)
                || self.instrument_gap.load(Ordering::SeqCst) != self.approved_gap.load(Ordering::SeqCst)
                || self.stream_errors.load(Ordering::SeqCst) != 0
                || !link.current();
        }
        levels.privacy.load(Ordering::SeqCst)
            && (self.closed.load(Ordering::SeqCst) || !self.stream_allowed.load(Ordering::SeqCst))
    }

    fn check_instrument_gap(&self, now: Duration) {
        if self.callbacks.load(Ordering::Relaxed) > 0
            && now.saturating_sub(Duration::from_nanos(self.last_nanos.load(Ordering::Relaxed))) > STALL_AFTER
        {
            self.instrument_gap.fetch_add(1, Ordering::SeqCst);
            self.revoke_review();
        }
    }

    pub fn stream_error(&self) {
        self.stream_errors.fetch_add(1, Ordering::Relaxed);
    }
}

/// One hub input read at a fixed lag behind its newest sample.
pub struct Feed {
    input: Arc<HubInput>,
    /// The next index to play; `None` until the first pull places it.
    pos: Option<u64>,
    /// First permissible source sample after the last private interval.
    read_floor: u64,
    target: u64,
    slack: u64,
    max_target: u64,
    ema: f64,
    /// Playing zeros, holding the read position, until the input is `target` ahead again: after an
    /// underrun, and before the first read.
    refilling: bool,
    scratch: Vec<f32>,
}

impl Feed {
    pub fn new(input: Arc<HubInput>) -> Self {
        let max_target = (MAX_LAG_S * f64::from(input.sample_rate)) as u64;
        Self { input, pos: None, read_floor: 0, target: 0, slack: 0, max_target, ema: 0.0, refilling: false, scratch: Vec::with_capacity(SCRATCH_FRAMES) }
    }

    pub fn input(&self) -> &Arc<HubInput> {
        &self.input
    }

    /// The lag the feed holds, frames.
    pub fn target(&self) -> u64 {
        self.target
    }

    /// Start again at the target lag on the next pull.
    pub fn reset(&mut self) {
        self.pos = None;
    }

    /// Fill `out` with the next `out.len()` samples. The first pull sets the lag from the input's
    /// mean block and this buffer: one of each and a millisecond.
    ///
    /// An underrun plays what is there and zeros for the rest, then holds the read position and
    /// plays zeros until the input is a full (grown) target ahead again, so the next read starts
    /// with the lag rebuilt. Resuming at once with no lag in hand would run dry again on the next
    /// short block, and nudging one sample a buffer cannot rebuild a lag of thousands.
    pub fn pull(&mut self, out: &mut [f32], counters: &Counters) {
        self.read_block(out, counters, true);
    }

    fn read_block(&mut self, out: &mut [f32], counters: &Counters, allow_nudge: bool) {
        let n = out.len() as u64;
        let w = self.input.written();
        let pos = match self.pos {
            Some(p) => p,
            None => {
                let s = self.input.stats();
                let block = s.samples_written.checked_div(s.callbacks).unwrap_or(n).max(1);
                // A worker produces Vocoder audio in bursts. Preserve learned headroom
                // through the stale-audio flush on unmute, without increasing dry input latency.
                let rate = u64::from(self.input.sample_rate);
                let floor = if self.input.device == crate::vocoder::OUTPUT_NAME { rate * 16 / 1000 } else { 0 };
                self.target = self.target.max(floor).max(n + block + rate / 1000).min(self.max_target.max(n + 1));
                self.slack = self.slack.max(block).max(n / 2).max(16);
                self.ema = self.target as f64;
                self.refilling = true;
                w.saturating_sub(self.target)
            }
        };
        let pos = pos.max(self.read_floor);
        let lag = w.saturating_sub(pos);
        // Finish a deliberately stopped vocoder without treating it as late.
        // The route watcher may take up to WATCH_EVERY to replace this stream.
        if self.input.device == crate::vocoder::OUTPUT_NAME && self.input.closed_explicitly() {
            let end = self.input.written();
            let to = (pos + n).min(end);
            self.scratch.clear();
            out.fill(0.);
            if self.input.read_into(pos, to, &mut self.scratch).is_ok() {
                let fade = u64::from(self.input.sample_rate / 500).max(1);
                for (i, (dst, x)) in out.iter_mut().zip(&self.scratch).enumerate() {
                    let left = end.saturating_sub(pos + i as u64 + 1);
                    *dst = x * (left.min(fade) as f32 / fade as f32);
                }
            }
            self.pos = Some(to);
            self.refilling = to == end;
            if self.scratch.len() < out.len() {
                counters.drained_buffers.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        // A host may increase its block size during a refill. Wait for a
        // full new block and headroom before consuming any recovered audio.
        if self.refilling && self.target <= n {
            self.target = (n + self.slack).min(self.max_target.max(n + 1));
        }
        // An independent input clock can miss a whole packet at a deadline.
        // Reserve a callback plus one packet before the next short read. The
        // normal slack can exceed all spare frames on large output buffers.
        // Leave half a millisecond of deadband at the target and preserve the
        // wider deadband on feeds that already have extra latency in hand.
        let margin = u64::from(self.input.sample_rate) / 2000;
        let reserve = (n + self.slack + margin).min(self.target.saturating_sub(margin));
        let low = self.target.saturating_sub(self.slack).max(reserve);
        let mut pos = pos;
        if self.refilling && lag <= self.target + 4 * self.slack + n {
            if lag < self.target {
                out.fill(0.0);
                self.pos = Some(pos);
                return;
            }
            self.refilling = false;
            self.ema = lag as f64;
        }
        self.ema += 0.02 * (lag as f64 - self.ema);
        if lag > self.target + 4 * self.slack + n {
            // The host can request a larger block after a stall. Jumping to
            // the old, shorter lag would read beyond the producer's cursor.
            if self.target <= n {
                self.target = (n + self.slack).min(self.max_target.max(n + 1));
            }
            pos = w.saturating_sub(self.target).max(self.read_floor);
            self.ema = self.target as f64;
            self.refilling = false;
            counters.resyncs.fetch_add(1, Ordering::Relaxed);
        } else if lag < n {
            self.scratch.clear();
            let got = match self.input.read_into(pos, w, &mut self.scratch) {
                Ok(()) => self.scratch.len(),
                Err(_) => 0,
            };
            out[..got].copy_from_slice(&self.scratch[..got]);
            out[got..].fill(0.0);
            self.pos = Some(w);
            self.target = (self.target + self.slack).min(self.max_target.max(n + 1));
            self.ema = self.target as f64;
            self.refilling = true;
            if let Some(age) = self.input.since_last_buffer() {
                counters.oldest_starved_us.fetch_max(age.as_micros() as u64, Ordering::Relaxed);
            }
            counters.underruns.fetch_add(1, Ordering::Relaxed);
            return;
        } else if allow_nudge && lag > n && self.ema > (self.target + self.slack) as f64 {
            // A high average lag does not guarantee a spare frame right now.
            pos += 1;
            self.ema -= 1.0;
            counters.nudges.fetch_add(1, Ordering::Relaxed);
        } else if allow_nudge && self.ema < low as f64 && pos > self.read_floor {
            pos -= 1;
            self.ema += 1.0;
            counters.nudges.fetch_add(1, Ordering::Relaxed);
        }
        self.scratch.clear();
        match self.input.read_into(pos, pos + n, &mut self.scratch) {
            Ok(()) if self.scratch.len() as u64 == n => {
                out.copy_from_slice(&self.scratch);
                self.pos = Some(pos + n);
            }
            _ => {
                out.fill(0.0);
                self.pos = Some(w.saturating_sub(self.target));
                counters.resyncs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// A feed played at another rate than its input's, by a cubic through the four samples around each
/// moment. It is for the microphone under the synth on a call, whose level it keeps to within
/// 0.2 dB up to 8 kHz and 0.8 dB up to 12 from 44.1 or 48 kHz (its gain, worked out). From a
/// faster input to a slower output it does not filter first, so what the microphone hears above
/// half the output's rate folds down. At one rate the samples pass untouched.
pub(crate) struct RateFeed {
    feed: Feed,
    /// Input samples per output sample.
    step: f64,
    /// How far past `around[1]` the next output sample is, 0 to 1.
    at: f64,
    around: [f32; 4],
    buf: Vec<f32>,
}

// Above this skew the feed can still resync. 600 ppm is about one cent.
const MAX_RATE_TRIM: f64 = 0.0006;

impl RateFeed {
    pub(crate) fn new(input: Arc<HubInput>, out_rate: u32) -> Self {
        let step = f64::from(input.sample_rate) / f64::from(out_rate.max(1));
        let room = (SCRATCH_FRAMES as f64 * (step * (1. + MAX_RATE_TRIM)).max(1.0)).ceil() as usize + 1;
        let mut feed = Feed::new(input);
        feed.scratch.reserve_exact(room);
        Self { feed, step, at: 0.0, around: [0.0; 4], buf: Vec::with_capacity(room) }
    }

    /// A separately scheduled voice feeder can deliver several short blocks at once.
    pub(crate) fn for_vocoder(input: Arc<HubInput>, out_rate: u32) -> Self {
        let rate = u64::from(input.sample_rate);
        let mut reader = Self::new(input, out_rate);
        reader.feed.target = rate * 24 / 1000;
        reader.feed.slack = rate * 6 / 1000;
        reader
    }

    fn reset(&mut self) {
        self.feed.reset();
        (self.at, self.around) = (0.0, [0.0; 4]);
    }

    pub(crate) fn pull(&mut self, out: &mut [f32], counters: &Counters) {
        if self.step == 1.0 {
            return self.feed.pull(out, counters);
        }
        // At 192 -> 48 kHz, 1024 output frames consume 4096 input
        // frames. A 500 ppm mismatch moves two frames per callback, too
        // much for one integer nudge. Spread the correction over the block
        // with the existing interpolator and retain phase across callbacks.
        let nominal = self.step * out.len() as f64;
        let trim_rate = nominal * MAX_RATE_TRIM > 1.;
        let mut step = self.step;
        if trim_rate && !self.feed.refilling && let Some(pos) = self.feed.pos {
            let lag = self.feed.input.written().saturating_sub(pos.max(self.feed.read_floor));
            let error = lag as f64 - self.feed.target as f64;
            // Close the gap over 32 blocks. Ignore sub-frame rounding and
            // leave hard stalls to the feed's normal resync and refill.
            if error.abs() > 1. && lag as f64 >= nominal && lag <= self.feed.target + 4 * self.feed.slack {
                step *= 1. + (error / (32. * nominal)).clamp(-MAX_RATE_TRIM, MAX_RATE_TRIM);
            }
        }
        // How many input samples this buffer moves past, by the same sums that read them below.
        let (mut at, mut need) = (self.at, 0);
        for _ in 0..out.len() {
            at += step;
            while at >= 1.0 {
                at -= 1.0;
                need += 1;
            }
        }
        self.buf.resize(need, 0.0);
        if need > 0 {
            self.feed.read_block(&mut self.buf, counters, !trim_rate);
        }
        let mut next = self.buf.iter();
        for o in out {
            let [a, b, c, d] = self.around;
            let t = self.at as f32;
            *o = b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)));
            self.at += step;
            while self.at >= 1.0 {
                self.at -= 1.0;
                self.around.rotate_left(1);
                self.around[3] = next.next().copied().unwrap_or(0.0);
            }
        }
    }
}

/// The two feeds and their buffers: what the output callback owns.
pub struct Mixer {
    // Keep reading during rehearsal so the ring cannot backlog. On return
    // discard the resampler history and wait for fresh input on both feeds.
    was_private: bool,
    fresh_synth: Option<u64>,
    fresh_voice: Option<u64>,
    synth: Feed,
    voice: Option<RateFeed>,
    levels: Arc<Levels>,
    counters: Arc<Counters>,
    mono: Vec<f32>,
    voice_buf: Vec<f32>,
    /// The limiter's gain now, and how far it returns toward 1 each sample.
    gain: f32,
    release: f32,
}

impl Mixer {
    /// `voice` is mixed at the synth's sample rate, converted when its own is another.
    pub fn new(synth: Arc<HubInput>, voice: Option<Arc<HubInput>>, levels: Arc<Levels>, counters: Arc<Counters>) -> Self {
        let release = (1.0 - (-1.0 / (LIMIT_RELEASE_S * f64::from(synth.sample_rate.max(1)))).exp()) as f32;
        let voice = voice.map(|v| RateFeed::new(v, synth.sample_rate));
        Self {
            was_private: false,
            fresh_synth: None,
            fresh_voice: None,
            gain: 1.0,
            release,
            synth: Feed::new(synth),
            voice,
            levels,
            counters,
            mono: Vec::with_capacity(SCRATCH_FRAMES),
            voice_buf: Vec::with_capacity(SCRATCH_FRAMES),
        }
    }

    /// The synth sample the last `frames` began with; `None` when they were silence.
    fn first(&self, frames: usize) -> Option<u64> {
        self.synth.pos.filter(|_| !self.synth.refilling)?.checked_sub(frames as u64)
    }

    /// Note which sample went out, and when.
    fn played(&self, frames: usize, on_stream: Option<Duration>, opened: Instant) {
        if let Some(first) = self.first(frames) {
            let goes_out = on_stream.map_or(0, |t| t.as_nanos() as u64);
            self.counters.played.store(first, goes_out, opened.elapsed().as_nanos() as u64);
        }
    }

    /// Only the virtual call route can afford this extra scheduling margin.
    /// Keep the local monitor and direct microphone on their original targets.
    fn for_output(mut self, name: &str) -> Self {
        if name == DEFAULT_DEVICE && self.synth.input.device == crate::vocoder::OUTPUT_NAME {
            self.synth.target = u64::from(self.synth.input.sample_rate) * 40 / 1000;
        }
        self
    }

    /// The next `frames` mono samples: `level * (synth + voice_mix * voice)`, held to [`CEILING`].
    pub fn next(&mut self, frames: usize) -> &[f32] {
        let (voice_mix, level) = self.levels.get();
        let waiting = self.fresh_voice.is_some() && voice_mix > 0.;
        self.mix(frames, if waiting { 0. } else { voice_mix }, level);
        if limit(&mut self.mono, &mut self.gain, self.release) {
            self.counters.limited.fetch_add(1, Ordering::Relaxed);
        }
        // Measure the actual mix after level and limiting. The privacy gate below
        // still zeroes the entire buffer, including on the last refill callback.
        let peak = self.mono.iter().fold(0_f32, |p, x| p.max(x.abs()));
        self.counters.mix_peak.store(peak.to_bits(), Ordering::Relaxed);
        // Protect a callback that sampled the old pair during a new review.
        let above_review = self.levels.privacy.load(Ordering::SeqCst) && self.levels.instrument.is_none()
            && self.levels.timing.is_none() && voice_mix * level > f32::from_bits(self.counters.approved_mic_gain.load(Ordering::SeqCst));
        let private = self.counters.private(&self.levels) || above_review;
        if private {
            self.fresh_voice = None;
            self.fresh_synth = None;
        } else {
            let flush = self.counters.flush_requested.load(Ordering::SeqCst)
                && self.counters.flush_requested.swap(false, Ordering::SeqCst);
            if self.was_private || flush {
                let threshold = |f: &mut Feed| {
                    f.read_floor = f.input.written();
                    f.read_floor.saturating_add(u64::from(f.input.sample_rate) / 4)
                };
                self.fresh_synth = Some(threshold(&mut self.synth));
                self.fresh_voice = self.voice.as_mut().map(|v| threshold(&mut v.feed));
            }
        }
        self.was_private = private;
        let muted = private || self.fresh_synth.is_some();
        self.counters.last_buffer_muted.store(muted, Ordering::Relaxed);
        self.counters.mic_waiting.store(self.fresh_voice.is_some() && voice_mix > 0., Ordering::Relaxed);
        if muted {
            self.mono.fill(0.);
            self.counters.muted_buffers.fetch_add(1, Ordering::Relaxed);
        }
        // A stalled mic at zero gain need not delay the synth. Keep its
        // independent boundary if its gain comes back before it has refilled.
        if let (Some(end), Some(v)) = (self.fresh_voice, &mut self.voice)
            && v.feed.input.written() >= end
        {
            v.reset();
            self.fresh_voice = None;
        }
        if let Some(end) = self.fresh_synth
            && self.synth.input.written() >= end
            && (voice_mix == 0. || self.fresh_voice.is_none())
        {
            self.synth.reset();
            // The mic may have refilled first, well before the synth recovered.
            if let Some(v) = &mut self.voice { v.reset(); }
            self.fresh_synth = None;
        }
        &self.mono
    }

    fn mix(&mut self, frames: usize, voice_mix: f32, level: f32) {
        self.mono.resize(frames, 0.0);
        self.synth.pull(&mut self.mono, &self.counters);
        self.counters.lag_frames.store(self.synth.ema.max(0.0) as u64, Ordering::Relaxed);
        match self.voice.as_mut() {
            Some(v) if voice_mix > 0.0 => {
                self.voice_buf.resize(frames, 0.0);
                v.pull(&mut self.voice_buf, &self.counters);
                for (m, x) in self.mono.iter_mut().zip(&self.voice_buf) {
                    *m = level * (*m + voice_mix * x);
                }
            }
            other => {
                if let Some(v) = other {
                    v.reset();
                }
                for m in &mut self.mono {
                    *m *= level;
                }
            }
        }
    }
}

/// Whether two device names are one device: the same name, case and outer spaces aside.
pub fn same_device(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// Why playing to `output` would feed it back into an input the hub reads, if it would.
pub fn feedback(output: &str, inputs: &[(Role, String)]) -> Option<String> {
    inputs.iter().find(|(_, d)| same_device(output, d)).map(|(r, d)| {
        format!("{d} is the hub's {} input: playing the call output there would feed it back into itself. Pick another output, or another {} input", r.name(), r.name())
    })
}

/// Whether a device's name says it is several devices in one, by the names macOS gives them.
fn names_a_group(device: &str) -> bool {
    let name = device.to_lowercase();
    ["aggregate", "multi-output"].iter().any(|g| name.contains(g))
}

/// The devices among the call output and the hub's inputs that may hold others inside them, as a
/// warning: [`feedback`] cannot see whether one of those is on the other side too.
pub fn unseen_loop(output: &str, inputs: &[(Role, String)]) -> Option<String> {
    let mut groups: Vec<String> = Vec::new();
    if names_a_group(output) {
        groups.push(format!("the call output {output}"));
    }
    groups.extend(inputs.iter().filter(|(_, d)| names_a_group(d)).map(|(r, d)| format!("the {} input {d}", r.name())));
    (!groups.is_empty()).then(|| {
        format!(
            "{} may hold other devices inside, which this program cannot see. If a device is both in what the call plays to and in what an \
             input reads, the sound feeds back: check it in Audio MIDI Setup, or pick single devices",
            groups.join(" and ")
        )
    })
}

/// One output device this machine offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutputDevice {
    pub name: String,
    /// Output channels in its default configuration; 0 when it would not say.
    pub channels: u16,
}

/// The output devices this machine offers. It lists them and opens none. Empty too when macOS does
/// not answer in time ([`Door::stuck`] then says so).
pub fn output_device_list() -> Vec<OutputDevice> {
    let list = || {
        let Ok(devices) = cpal::default_host().output_devices() else { return Vec::new() };
        devices
            .filter_map(|d| {
                let name = d.name().ok()?;
                let channels = d.default_output_config().map(|c| c.channels()).unwrap_or(0);
                Some(OutputDevice { name, channels })
            })
            .collect()
    };
    Door::system().ask("listing the outputs", list).unwrap_or_default()
}

/// The full name of the output device whose name holds `hint` (default [`DEFAULT_DEVICE`]).
pub fn resolve_output(hint: Option<&str>, list: &[OutputDevice]) -> Result<String, String> {
    let want = hint.map(str::trim).filter(|h| !h.is_empty()).unwrap_or(DEFAULT_DEVICE);
    list.iter().find(|d| d.name.to_lowercase().contains(&want.to_lowercase())).map(|d| d.name.clone()).ok_or_else(|| {
        let names: Vec<&str> = list.iter().map(|d| d.name.as_str()).collect();
        if same_device(want, DEFAULT_DEVICE) {
            let why = match driver_state(driver_installed(), list) {
                DriverState::NotLoaded => "the driver path exists but the device is unavailable. Restart the Mac and check Audio settings. See docs/video-calls.md for repair and upgrades",
                _ => "its driver is not installed: build and install it as docs/video-calls.md says, or play the synth from your interface instead",
            };
            format!("no audio output named {DEFAULT_DEVICE:?}: {why}. Outputs: {names:?}")
        } else {
            format!("no audio output matching {want:?}; outputs: {names:?}")
        }
    })
}

/// Whether the PS-3300 Call driver can be played to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverState {
    /// The device is listed: installed and loaded.
    Ready,
    /// The bundle is in [`HAL_DIR`] and the device is not listed: coreaudiod has not been
    /// restarted since, or it refused to load the bundle.
    NotLoaded,
    /// No bundle and no device.
    Missing,
}

/// The driver's state from whether its bundle is installed and the output devices listed now.
/// A listed device counts as ready wherever it was installed from.
pub fn driver_state(installed: bool, outputs: &[OutputDevice]) -> DriverState {
    if outputs.iter().any(|d| same_device(&d.name, DEFAULT_DEVICE)) {
        DriverState::Ready
    } else if installed {
        DriverState::NotLoaded
    } else {
        DriverState::Missing
    }
}

/// Treat even a dangling link as occupied, just like the first-install command.
pub fn driver_installed() -> bool {
    std::path::Path::new(HAL_DIR).join(DRIVER_BUNDLE).symlink_metadata().is_ok()
}

/// The commands that build, install and remove the driver. Each `sudo` asks for the person's
/// password; this program shows them and never runs them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DriverCommands {
    /// Copies the bundle into [`HAL_DIR`] and restarts coreaudiod (all sound stops for a moment):
    /// the one the app carries. Empty when the driver is absent from this build.
    pub install: String,
    /// Removes the bundle and restarts coreaudiod.
    pub uninstall: String,
}

/// Only offer installation from a driver carried by the running app.
pub fn driver_commands(carried: Option<&std::path::Path>) -> DriverCommands {
    let installed = format!("{HAL_DIR}/{DRIVER_BUNDLE}");
    // Pass the source as data, outside the privileged shell script. Either path can
    // contain spaces, apostrophes or shell syntax chosen by the person installing it.
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    DriverCommands {
        install: carried.filter(|p| p.is_absolute()).and_then(|p| p.to_str()).map(|bundle| format!(
            "sudo /bin/sh -c {} sh {}",
            quote(include_str!("../../../driver/install-first.sh").trim_end()), quote(bundle)
        )).unwrap_or_default(),
        uninstall: format!("sudo sh -c 'rm -rf {installed} && killall coreaudiod'"),
    }
}

/// What to say of `name` running at another rate than `sr`, the synth input's. It is no fault:
/// CoreAudio's output unit converts from whatever rate the stream is given, one the device does
/// not offer included (cpal 0.16 passes the rate on unchecked and leaves the device's own alone).
pub fn rate_note(name: &str, sr: u32, running: Option<u32>) -> Option<String> {
    running.filter(|&r| r != sr).map(|r| format!("{name} runs at {r} Hz; macOS converts from the synth input's {sr} Hz"))
}

/// Opens an output on a device by its full name, playing `synth` and `voice` at `levels`.
pub type CallOpener = dyn Fn(&str, Arc<HubInput>, Option<Arc<HubInput>>, Arc<Levels>) -> Result<Arc<CallOutput>, String> + Send + Sync;

/// What the hub uses to find and open output devices: this machine's ([`CallDevices::system`]),
/// or a test's.
pub struct CallDevices {
    pub list: Box<dyn Fn() -> Vec<OutputDevice> + Send + Sync>,
    pub open: Box<CallOpener>,
    /// Whether a started output gets a watcher thread. A test leaves it off and calls
    /// [`AudioHub::check_call`] itself, so no look races its own.
    pub watch: bool,
    /// Whether the driver's bundle is installed ([`driver_installed`] on this machine).
    pub installed: fn() -> bool,
    /// The output macOS plays to now ([`default_output`] on this machine).
    pub default: fn() -> Option<String>,
}

/// The full name of the output macOS plays to now. `None` too when it does not answer in time.
pub fn default_output() -> Option<String> {
    Door::system().ask("finding the output in use", || cpal::default_host().default_output_device()?.name().ok()).ok().flatten()
}

impl CallDevices {
    pub fn system() -> Arc<Self> {
        Arc::new(Self {
            list: Box::new(output_device_list),
            open: Box::new(CallOutput::open),
            watch: true,
            installed: driver_installed,
            default: default_output,
        })
    }
}

/// A playing call output.
pub struct CallOutput {
    stream_id: u64,
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    synth: Arc<HubInput>,
    voice: Option<Arc<HubInput>>,
    levels: Arc<Levels>,
    counters: Arc<Counters>,
    /// Why the microphone is not mixed in, when it is not.
    voice_note: Option<String>,
    /// The device's rate when it runs at another than the synth input's.
    rate_note: Option<String>,
    opened: Instant,
    stop: Mutex<Option<mpsc::Sender<()>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn voice_note(synth: &HubInput, voice: Option<&Arc<HubInput>>) -> Option<String> {
    let why = match synth.device.as_str() {
        crate::vocoder::OUTPUT_NAME => "the vocoder has it in its own sound",
        crate::looper::MIX_NAME => "no microphone is open, or the vocoder has it in its own sound",
        _ => "no microphone is open",
    };
    voice.is_none().then(|| why.into())
}

fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, mut mixer: Mixer, counters: Arc<Counters>, opened: Instant) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let errors = counters.clone();
    device
        .build_output_stream(
            config,
            move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                if mixer.levels.instrument.is_some() {
                    counters.check_instrument_gap(opened.elapsed());
                }
                let mono = mixer.next(frames);
                for (frame, &x) in data.chunks_exact_mut(channels).zip(mono) {
                    frame.fill(T::from_sample(x));
                }
                mixer.played(frames, stream_time(info.timestamp().callback), opened);
                counters.callbacks.fetch_add(1, Ordering::Relaxed);
                counters.last_nanos.store(opened.elapsed().as_nanos() as u64, Ordering::Relaxed);
            },
            move |e| {
                errors.stream_error();
                tracing::warn!(error = %e, "call output stream error");
            },
            None,
        )
        .map_err(|e| format!("cannot open the call output: {e}"))
}

type Ready = Result<(u16, Option<String>), String>;

impl CallOutput {
    fn new(device: &str, sample_rate: u32, channels: u16, synth: Arc<HubInput>, voice: Option<Arc<HubInput>>, levels: Arc<Levels>) -> Self {
        static NEXT_STREAM: AtomicU64 = AtomicU64::new(1);
        Self {
            stream_id: NEXT_STREAM.fetch_add(1, Ordering::Relaxed),
            device: device.to_string(),
            sample_rate,
            channels,
            voice_note: if levels.instrument.is_some() {
                Some("Instrument only. The mic controls the synth and stays out of Call.".into())
            } else {
                voice_note(&synth, voice.as_ref())
            },
            rate_note: None,
            synth,
            voice,
            levels,
            counters: Arc::new(Counters::default()),
            opened: Instant::now(),
            stop: Mutex::new(None),
            thread: Mutex::new(None),
        }
    }

    /// An output with no device, for tests: [`CallOutput::mixer`] renders what it would play, and
    /// [`CallOutput::mark_callback`] stands for its callback.
    pub fn synthetic(device: &str, synth: Arc<HubInput>, voice: Option<Arc<HubInput>>, levels: Arc<Levels>) -> Arc<Self> {
        let sr = synth.sample_rate;
        Arc::new(Self::new(device, sr, 2, synth, voice, levels))
    }

    /// Open the output device named `device` (its full name) at the synth input's sample rate and
    /// play. Returns once the first buffer has gone out, or with why not when macOS does not answer
    /// in time; an output that opens after that closes at once.
    pub fn open(device: &str, synth: Arc<HubInput>, voice: Option<Arc<HubInput>>, levels: Arc<Levels>) -> Result<Arc<Self>, String> {
        let sr = synth.sample_rate;
        let mut out = Self::new(device, sr, 0, synth.clone(), voice.clone(), levels.clone());
        let counters = out.counters.clone();
        let opened = out.opened;
        let name = device.to_string();
        let (ready_tx, ready_rx) = mpsc::channel::<Ready>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let door = Door::system();
        let turn = door.enter("opening the call output")?;
        let handle = std::thread::Builder::new()
            .name("ps3300-call-output".into())
            .spawn(move || {
                let setup = || -> Result<(cpal::Stream, u16, Option<String>), String> {
                    let host = cpal::default_host();
                    let dev = host
                        .output_devices()
                        .map_err(|e| format!("cannot list the audio outputs: {e}"))?
                        .find(|d| d.name().is_ok_and(|n| n == name))
                        .ok_or_else(|| format!("the output {name:?} is gone"))?;
                    let ranges: Vec<_> = dev.supported_output_configs().map_err(|e| format!("{name}: {e}"))?.collect();
                    let rank = |f: cpal::SampleFormat| match f {
                        cpal::SampleFormat::F32 => 0,
                        cpal::SampleFormat::I32 => 1,
                        cpal::SampleFormat::I16 => 2,
                        cpal::SampleFormat::U16 => 3,
                        _ => 9,
                    };
                    let ranges: Vec<_> = ranges.into_iter().filter(|r| rank(r.sample_format()) < 9).collect();
                    // cpal reads the device's stream format here: the rate it runs at now.
                    let running = dev.default_output_config().ok().map(|c| c.sample_rate().0);
                    let rate_note = rate_note(&name, sr, running);
                    let format = ranges.into_iter().min_by_key(|r| rank(r.sample_format())).ok_or_else(|| format!("{name} offers no format to play in"))?;
                    // The synth input's rate whether or not the device offers it (`rate_note`).
                    let open = |buffer_size| {
                        let config = cpal::StreamConfig { channels: format.channels(), sample_rate: cpal::SampleRate(sr), buffer_size };
                        let (mixer, counters) = (Mixer::new(synth.clone(), voice.clone(), levels.clone(), counters.clone()).for_output(&name), counters.clone());
                        match format.sample_format() {
                            cpal::SampleFormat::F32 => build::<f32>(&dev, &config, mixer, counters, opened),
                            cpal::SampleFormat::I32 => build::<i32>(&dev, &config, mixer, counters, opened),
                            cpal::SampleFormat::I16 => build::<i16>(&dev, &config, mixer, counters, opened),
                            cpal::SampleFormat::U16 => build::<u16>(&dev, &config, mixer, counters, opened),
                            other => Err(format!("{name}: unsupported sample format {other:?}")),
                        }
                    };
                    let stream = open(cpal::BufferSize::Fixed(BUFFER_FRAMES)).or_else(|e| {
                        tracing::info!("{name}: no {BUFFER_FRAMES}-frame buffer ({e}); its own size instead");
                        open(cpal::BufferSize::Default)
                    })?;
                    let channels = format.channels();
                    stream.play().map_err(|e| format!("{name}: {e}"))?;
                    Ok((stream, channels, rate_note))
                };
                let done = setup();
                drop(turn);
                match done {
                    Ok((stream, channels, rate_note)) => {
                        let _ = ready_tx.send(Ok((channels, rate_note)));
                        let _ = stop_rx.recv();
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| format!("cannot start the call output thread: {e}"))?;
        (out.channels, out.rate_note) = match ready_rx.recv_timeout(door.patience()) {
            Ok(Ok(opened)) => opened,
            Ok(Err(e)) => {
                let _ = handle.join();
                return Err(e);
            }
            // Left behind: with `stop_tx` gone it closes what it may still open.
            Err(mpsc::RecvTimeoutError::Timeout) => return Err(format!("{device} did not open within {} s", door.patience().as_secs())),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = handle.join();
                return Err("the call output thread ended before the stream opened".into());
            }
        };
        out.stop = Mutex::new(Some(stop_tx));
        out.thread = Mutex::new(Some(handle));
        let out = Arc::new(out);
        let deadline = Instant::now() + OPEN_TIMEOUT;
        while out.counters.callbacks.load(Ordering::Relaxed) == 0 {
            if Instant::now() >= deadline {
                out.close();
                return Err(format!("{device} asked for no audio within {} s", OPEN_TIMEOUT.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(out)
    }

    /// Stop the stream, waiting at most [`crate::hub::CLOSE_WAIT`] for macOS to let go of it.
    pub fn close(&self) {
        self.counters.closed.store(true, Ordering::SeqCst);
        self.counters.stream_allowed.store(false, Ordering::SeqCst);
        let first = lock(&self.stop).take().is_some();
        ended_within(&self.thread, &self.device, first);
    }

    /// A mixer over this output's inputs, levels and counters: what its callback runs.
    pub fn mixer(&self) -> Mixer {
        Mixer::new(self.synth.clone(), self.voice.clone(), self.levels.clone(), self.counters.clone()).for_output(&self.device)
    }

    /// Count a callback now, as the stream's callback does.
    pub fn mark_callback(&self) {
        self.counters.callbacks.fetch_add(1, Ordering::Relaxed);
        self.counters.last_nanos.store(self.opened.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    /// As [`CallOutput::mark_callback`], for a callback that played the last `frames` of `mixer`.
    pub fn mark_played(&self, mixer: &Mixer, frames: usize) {
        mixer.played(frames, None, self.opened);
        self.mark_callback();
    }

    /// The sample of the synth feed last sent out, when it goes out on the streams' shared clock
    /// ([`stream_time`]) when there is one, and when the callback that sent it ran.
    pub(crate) fn played(&self) -> Option<(u64, Option<Duration>, Instant)> {
        let (first, goes_out, ran) = self.counters.played.load()?;
        Some((first, (goes_out > 0).then(|| Duration::from_nanos(goes_out)), self.opened + Duration::from_nanos(ran)))
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    pub fn levels(&self) -> &Arc<Levels> {
        &self.levels
    }

    fn can_send_instrument(&self, link: &InstrumentSend) -> bool {
        self.device == DEFAULT_DEVICE && self.is_live() && self.levels.get().1 > 0.
            && !names_a_group(&self.synth.device) && !names_a_group(&link.inputs.mic.device)
            && self.levels.privacy.load(Ordering::SeqCst)
            && !self.counters.stream_allowed.load(Ordering::SeqCst)
            && self.counters.stream_errors.load(Ordering::SeqCst) == 0
            && self.voice.is_none() && Arc::ptr_eq(&self.synth, &link.inputs.synth) && link.current()
    }

    /// Whether this output plays exactly these inputs.
    pub(crate) fn plays(&self, synth: Option<&Arc<HubInput>>, voice: Option<&Arc<HubInput>>) -> bool {
        synth.is_none_or(|s| Arc::ptr_eq(s, &self.synth))
            && match (voice, &self.voice) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    /// A private controller replay need not tear down the virtual output
    /// twice. Never suppress a synth, loop or vocoder source change.
    fn keep_during_mic_swap(&self, synth: Option<&Arc<HubInput>>, voice: Option<&Arc<HubInput>>) -> bool {
        self.counters.private(&self.levels)
            && synth.is_some_and(|s| Arc::ptr_eq(s, &self.synth))
            && voice.is_some_and(|m| m.replay)
    }

    /// Time since the last callback; `None` before the first.
    pub fn since_last_callback(&self) -> Option<Duration> {
        (self.counters.callbacks.load(Ordering::Relaxed) > 0)
            .then(|| self.opened.elapsed().saturating_sub(Duration::from_nanos(self.counters.last_nanos.load(Ordering::Relaxed))))
    }

    /// Not closed, and a callback ran within [`STALL_AFTER`].
    pub fn is_live(&self) -> bool {
        !self.counters.closed.load(Ordering::SeqCst) && self.since_last_callback().is_some_and(|d| d <= STALL_AFTER)
    }

    pub(crate) fn timing_fault(&self) -> bool {
        self.counters.closed.load(Ordering::SeqCst) || self.counters.stream_errors.load(Ordering::SeqCst) != 0
    }

    pub fn status(&self, problem: Option<String>) -> CallStatus {
        let c = &self.counters;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let (voice_mix, level) = self.levels.get();
        CallStatus {
            stream_id: self.stream_id,
            private: self.counters.private(&self.levels),
            muted_buffers: get(&c.muted_buffers),
            last_buffer_muted: c.last_buffer_muted.load(Ordering::Relaxed),
            mic_waiting: c.mic_waiting.load(Ordering::Relaxed),
            mix_peak_dbfs: crate::hub::amplitude_dbfs(f32::from_bits(c.mix_peak.load(Ordering::Relaxed))),
            on: true,
            device: Some(self.device.clone()),
            sample_rate: self.sample_rate,
            channels: self.channels,
            live: self.is_live(),
            synth_input: Some(self.synth.device.clone()),
            voice_input: self.voice.as_ref().map(|v| v.device.clone()),
            voice_mix,
            level,
            buffered_ms: (get(&c.lag_frames) as f64 * 1000.0 / f64::from(self.sample_rate.max(1)) * 10.0).round() / 10.0,
            callbacks: get(&c.callbacks),
            underruns: get(&c.underruns),
            oldest_starved_us: get(&c.oldest_starved_us),
            drained_buffers: get(&c.drained_buffers),
            vocoder_timing: None,
            vocoder_mix: None,
            vocoder_review: None,
            loop_mix: false,
            direct_mic_gain: self.voice.as_ref().map(|_| voice_mix),
            inputs_changed: false,
            private_replay: false,
            private_instrument: false,
            instrument_only: self.levels.instrument.is_some(),
            instrument_ready: false,
            instrument_gap: c.instrument_gap.load(Ordering::SeqCst),
            instrument_epoch: 0,
            input_versions: [0; 2],
            nudges: get(&c.nudges),
            resyncs: get(&c.resyncs),
            limited: get(&c.limited),
            stream_errors: get(&c.stream_errors),
            voice_note: self.voice_note.clone(),
            rate_note: self.rate_note.clone(),
            loop_note: None,
            problem,
        }
    }
}

impl Drop for CallOutput {
    fn drop(&mut self) {
        self.close();
    }
}

/// The call output as get_settings and the window report it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct CallStatus {
    /// Process-local output identity. Even a reopen on the same device gets a new ID.
    pub stream_id: u64,
    pub private: bool,
    pub muted_buffers: u64,
    /// The most recent callback was silenced by privacy or the fresh-input wait.
    pub last_buffer_muted: bool,
    /// The direct mic is waiting for fresh samples after a private check.
    pub mic_waiting: bool,
    /// Peak of the last buffer after limiting, before the privacy gate. Only meaningful while live.
    pub mix_peak_dbfs: f32,
    pub on: bool,
    pub device: Option<String>,
    pub sample_rate: u32,
    pub channels: u16,
    /// A buffer went out within the last half second.
    pub live: bool,
    pub synth_input: Option<String>,
    pub voice_input: Option<String>,
    pub voice_mix: f32,
    pub level: f32,
    /// How far behind the synth input's newest sample the output reads, smoothed, ms: the delay
    /// this program adds, besides the two devices' own buffers.
    pub buffered_ms: f64,
    pub callbacks: u64,
    pub underruns: u64,
    /// Maximum age of the source at a short read, in microseconds.
    pub oldest_starved_us: u64,
    pub drained_buffers: u64,
    /// Processing counters only when this stream reads Vocoder directly.
    pub vocoder_timing: Option<crate::vocoder::VocoderTiming>,
    /// Live Vocoder settings feeding the attached source, directly or through
    /// the loop bus. These describe the live feed, excluding recorded layers.
    pub vocoder_mix: Option<crate::vocoder::VocoderMix>,
    /// Internal consent belongs to one run, including behind the loop bus.
    #[serde(skip)]
    pub vocoder_review: Option<u64>,
    /// AudioHub reports the attached loop bus here, even after Clear empties the deck.
    pub loop_mix: bool,
    /// Separate mic gain before output level and privacy. None means no such feed.
    pub direct_mic_gain: Option<f32>,
    /// The currently selected inputs no longer match this stream, or the source is gone.
    pub inputs_changed: bool,
    /// A saved voice occupies Mic or feeds the vocoder on a private Call.
    /// Wait for playback to end before checking or unmuting.
    pub private_replay: bool,
    /// Analog speech owns the microphone. Ordinary Call cannot open.
    pub private_instrument: bool,
    /// The attached stream is dedicated to the reserved synth input.
    pub instrument_only: bool,
    /// Ready for explicit approval in the window. Rechecked on click.
    pub instrument_ready: bool,
    #[serde(skip)]
    pub instrument_gap: u64,
    /// A press on Unmute must not survive a complete private performance.
    #[serde(skip)]
    pub instrument_epoch: u64,
    /// Keep a press bound to the input selection through release, even
    /// if a saved voice has already returned the original microphone.
    #[serde(skip)]
    pub input_versions: [u64; 2],
    pub nudges: u64,
    pub resyncs: u64,
    /// Buffers the limiter turned down to keep the sum under the ceiling: when this climbs, the
    /// synth plus the voice is over full scale, and `level` or `voice_mix` is too high.
    pub limited: u64,
    pub stream_errors: u64,
    /// Why the voice is not mixed in, when it is not.
    pub voice_note: Option<String>,
    /// The device runs at another rate than the synth input and CoreAudio converts, when it does.
    pub rate_note: Option<String>,
    /// The output or an input may hold devices the feedback guard cannot see ([`unseen_loop`]).
    /// [`AudioHub::call_status`] fills it in, from the hub's inputs now.
    pub loop_note: Option<String>,
    /// Why the output stopped or did not start, until the next start.
    pub problem: Option<String>,
}

/// The hub's call output, its devices, and why it last stopped.
#[derive(Default)]
pub(crate) struct CallSlot {
    privacy: Arc<AtomicBool>,
    output: Mutex<Option<Arc<CallOutput>>>,
    instrument: Mutex<InstrumentCheck>,
    devices: Mutex<Option<Arc<CallDevices>>>,
    problem: Mutex<Option<String>>,
    /// Raised by every start and stop, so a watcher of an older output ends.
    generation: AtomicU64,
    /// Watcher looks since the output stopped asking for audio; 0 while it plays.
    lost_looks: AtomicU32,
}

#[derive(Default)]
struct InstrumentCheck {
    epoch: u64,
    inputs: Option<InstrumentInputs>,
    link: Option<Arc<InstrumentSend>>,
}

/// Bind stream faults to this performance. A fresh callback restores
/// liveness, but cannot undo a device error reported during the check.
#[derive(Clone)]
struct InstrumentInputs {
    versions: [u64; 2],
    synth: Arc<HubInput>,
    mic: Arc<HubInput>,
    synth_errors: u64,
    mic_errors: u64,
    vocoder_generation: u64,
}

struct InstrumentSend {
    inputs: InstrumentInputs,
    vocoder: Arc<AtomicU64>,
    ended: AtomicBool,
    running: Box<dyn Fn() -> bool + Send + Sync>,
}

impl std::fmt::Debug for InstrumentSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstrumentSend").finish_non_exhaustive()
    }
}

impl InstrumentSend {
    // Called at the output buffer boundary. No hub or device locks.
    fn current(&self) -> bool {
        let live = |i: &HubInput, errors| !i.closed_explicitly()
            && i.stats().stream_errors == errors
            && i.since_last_buffer().is_some_and(|d| d <= STALL_AFTER);
        if self.ended.load(Ordering::SeqCst) {
            return false;
        }
        let i = &self.inputs;
        if self.vocoder.load(Ordering::SeqCst) != i.vocoder_generation
            || !live(&i.mic, i.mic_errors) || !live(&i.synth, i.synth_errors) || !(self.running)()
        {
            self.ended.store(true, Ordering::SeqCst);
            return false;
        }
        true
    }
}

/// The worker drops this before restoring the patch, including on unwind.
#[must_use]
pub struct InstrumentPerformance(Arc<InstrumentSend>);

impl Drop for InstrumentPerformance {
    fn drop(&mut self) {
        self.0.ended.store(true, Ordering::SeqCst);
    }
}

/// Held by the policy's cleanup owner through restoration, even if the window leaves Stage.
#[must_use]
pub struct PrivateInstrument(Arc<AudioHub>);

impl PrivateInstrument {
    /// Bind once after the live job starts. The predicate runs on the audio
    /// callback and must use only atomics. Binding alone never unmutes Call.
    pub fn bind_performance(&self, running: impl Fn() -> bool + Send + Sync + 'static) -> Option<InstrumentPerformance> {
        let mut check = lock(&self.0.call.instrument);
        if check.link.is_some() {
            return None;
        }
        let link = Arc::new(InstrumentSend {
            inputs: check.inputs.clone()?,
            vocoder: self.0.vocoder.generation.clone(),
            ended: AtomicBool::new(false),
            running: Box::new(running),
        });
        check.link = Some(link.clone());
        Some(InstrumentPerformance(link))
    }
}

impl Drop for PrivateInstrument {
    fn drop(&mut self) {
        let mut check = lock(&self.0.call.instrument);
        check.epoch = check.epoch.wrapping_add(1);
        let inputs = check.inputs.take();
        let performance = check.link.take().map(InstrumentPerformance);
        drop(check);
        drop(performance);
        drop(inputs);
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Keep replay provenance even when the vocoder replaces the direct voice.
struct CallInputs {
    instrument: Option<Arc<InstrumentSend>>,
    versions: [u64; 2],
    old_vocoder_inputs: bool,
    synth: Option<Arc<HubInput>>,
    voice: Option<Arc<HubInput>>,
    run: Option<Arc<crate::vocoder::VocoderRun>>,
    replay: bool,
}

impl AudioHub {
    /// Keep the reservation check and microphone swap together so a private
    /// performance cannot claim the live mic between them.
    pub fn try_swap_replay_mic(&self, replay: Arc<HubInput>) -> Result<Option<Arc<HubInput>>, String> {
        if !replay.replay {
            tracing::warn!("saved voice playback refused a non-replay input");
            return Err("Saved voice playback requires a replay input.".into());
        }
        let check = lock(&self.call.instrument);
        if check.inputs.is_some() {
            tracing::warn!("saved voice playback refused during analog speech");
            return Err("Stop analog speech before starting saved voice playback.".into());
        }
        self.install_replay_input(replay)
    }

    /// Reserve a muted Call for the entire performance. Never take an open Call
    /// away from the player. Serialize with both ways to open it, output first.
    pub fn private_instrument(self: &Arc<Self>, mic: &Arc<HubInput>) -> Result<PrivateInstrument, String> {
        let vocoder_generation = self.vocoder.generation.load(Ordering::SeqCst);
        let versions = self.input_versions();
        let synth = self.input(Role::Synth).filter(|s| s.is_live() && !s.replay)
            .ok_or("Choose the Synth audio input in Settings.")?;
        let synth_errors = synth.stats().stream_errors;
        let mic_errors = mic.stats().stream_errors;
        if let Some(note) = self.synth_input_note() {
            return Err(note);
        }
        if mic.replay || !mic.is_live() || !self.input(Role::Mic).is_some_and(|m| Arc::ptr_eq(&m, mic)) {
            return Err("Check the live microphone before starting analog speech.".into());
        }
        // The Call bus can stay on the loop mix even after Clear. Bind only
        // the separate raw input. The loop transport never supplies the meter.
        if self.is_loop_mix(&synth) {
            return Err("Choose the synth itself as the Synth audio input in Settings, not the loop mix.".into());
        }
        if self.vocoder_run().is_some() {
            return Err("Stop Vocoder before starting analog speech.".into());
        }
        let slot = lock(&self.call.output);
        if !self.call.privacy.load(Ordering::SeqCst) || slot.as_ref().is_some_and(|o| !o.counters.private(&o.levels)) {
            return Err("Mute Call before starting analog speech.".into());
        }
        let mut check = lock(&self.call.instrument);
        if check.inputs.is_some() {
            return Err("Wait for the previous analog performance to finish.".into());
        }
        if !self.same_instrument_inputs(&synth, mic, versions) {
            tracing::warn!("analog speech refused because the synth or microphone changed");
            return Err("The synth or microphone changed. Check both inputs and try again.".into());
        }
        check.epoch = check.epoch.wrapping_add(1);
        check.inputs = Some(InstrumentInputs { versions, synth, mic: mic.clone(), synth_errors, mic_errors, vocoder_generation });
        Ok(PrivateInstrument(self.clone()))
    }

    /// The bound synth input only. The ordinary pre-mute mix can contain
    /// a direct mic or a loop, so it cannot serve as this meter's source.
    pub fn instrument_return(&self) -> Option<Arc<HubInput>> {
        self.checked_instrument_return().ok()
    }

    /// Same decision for the private meter and the player. Only the player
    /// needs a reason so it can stop, restore and tell the musician why.
    pub fn checked_instrument_return(&self) -> Result<Arc<HubInput>, &'static str> {
        let changed = "Check the microphone and the synth input, then start again.";
        let InstrumentInputs { versions, synth, mic, synth_errors, mic_errors, .. } =
            lock(&self.call.instrument).inputs.clone().ok_or(changed)?;
        if !self.same_instrument_inputs(&synth, &mic, versions) || self.vocoder_run().is_some() {
            return Err(changed);
        }
        if synth.stats().stream_errors != synth_errors {
            return Err("The synth input reported a stream error. Check it before restarting.");
        }
        if mic.stats().stream_errors != mic_errors {
            return Err("The microphone reported a stream error. Check the input before restarting.");
        }
        (synth.is_live() && mic.is_live()).then_some(synth).ok_or(changed)
    }

    /// All outputs share this gate, including a replacement still being opened.
    pub fn set_call_private(&self, private: bool) {
        let slot = lock(&self.call.output);
        let mut check = lock(&self.call.instrument);
        if check.inputs.is_some() {
            if !private {
                tracing::warn!("Ordinary Call stays muted during analog speech");
                return;
            }
            check.epoch = check.epoch.wrapping_add(1);
        }
        self.call.privacy.store(private, Ordering::SeqCst);
        if let Some(out) = slot.as_ref() {
            out.counters.stream_allowed.store(false, Ordering::SeqCst);
            if private {
                out.counters.flush_requested.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Open one reviewed synth input as it comes in. The ordinary Call gate stays shut.
    pub fn send_instrument_only(&self, reviewed: &CallStatus) -> Result<(), String> {
        let changed = "The instrument or Call changed. Check the synth input again.";
        let slot = lock(&self.call.output);
        let mut check = lock(&self.call.instrument);
        let link = check.link.as_ref().ok_or(changed)?;
        let out = slot.as_ref().ok_or(changed)?;
        if !reviewed.instrument_ready || !reviewed.private || !reviewed.private_instrument
            || reviewed.stream_id != out.stream_id || reviewed.instrument_epoch != check.epoch
            || reviewed.input_versions != link.inputs.versions || reviewed.level != out.levels.get().1
            || !out.levels.same_route(&check.link) || !out.can_send_instrument(link)
            || reviewed.instrument_gap != out.counters.instrument_gap.load(Ordering::SeqCst)
            || lock(&self.call.problem).is_some()
        {
            return Err(changed.into());
        }
        // Even if the muted callback hasn't run yet, discard the private tail.
        out.counters.approved_gap.store(reviewed.instrument_gap, Ordering::SeqCst);
        out.counters.flush_requested.store(true, Ordering::SeqCst);
        if !self.approve_call_inputs(link.inputs.versions, &out.counters) || out.counters.private(&out.levels) {
            out.counters.revoke_review();
            return Err(changed.into());
        }
        check.epoch = check.epoch.wrapping_add(1);
        Ok(())
    }

    /// Permit only the stream shown in Private call check. The shared gate stays
    /// closed through a device restart, a new microphone or an effect handoff.
    pub fn unmute_reviewed_call(&self, reviewed: &CallStatus) -> Result<(), String> {
        self.unmute_from_inputs(reviewed, self.call_inputs())
    }

    fn unmute_from_inputs(&self, reviewed: &CallStatus, inputs: CallInputs) -> Result<(), String> {
        let changed = "Call mix changed. Review the current inputs and try again.";
        let CallInputs { versions, old_vocoder_inputs, synth, voice, run, replay, .. } = inputs;
        if old_vocoder_inputs {
            tracing::warn!("Call stays muted. Vocoder still has the previous inputs.");
            return Err("Wait for Vocoder to switch inputs, then review the mix again.".into());
        }
        let synth = synth.ok_or(changed)?;
        let loop_mix = self.is_loop_mix(&synth);
        // Preparing the mix can race a replay claiming Mic. Check once
        // more under the same lock that protects replay installation.
        let slot = lock(&self.call.output);
        let check = lock(&self.call.instrument);
        if reviewed.private_replay || replay || self.replaying_voice() {
            return Err("Call is muted during saved voice playback. Review the microphone after playback ends.".into());
        }
        if check.inputs.is_some() || reviewed.private_instrument || check.epoch != reviewed.instrument_epoch {
            return Err("Call stays muted during analog speech. Review the mix after stopping.".into());
        }
        if reviewed.loop_mix != loop_mix {
            tracing::warn!("Call stays muted. The reviewed loop routing differs from the current mix.");
            return Err(changed.into());
        }
        let out = slot.as_ref().filter(|o| {
            o.stream_id == reviewed.stream_id && o.device == DEFAULT_DEVICE && o.is_live()
                && reviewed.private && reviewed.live && !reviewed.inputs_changed && reviewed.problem.is_none()
                && reviewed.level > 0. && o.levels.get() == (reviewed.voice_mix, reviewed.level)
                && o.levels.instrument.is_none() && o.plays(Some(&synth), voice.as_ref())
                && self.call.privacy.load(Ordering::SeqCst)
        }).ok_or(changed)?;
        // The loop mixes live Vocoder audio even after Clear. Bind the approval
        // to this run. Lock order is output, instrument, Vocoder, then inputs.
        self.with_call_vocoder(|current| {
            if current.map(Arc::as_ptr) != run.as_ref().map(Arc::as_ptr)
                || current.map(|r| r.review_id) != reviewed.vocoder_review
                || current.is_some_and(|r| !loop_mix && !Arc::ptr_eq(r.output(), &synth))
                || current.map(|r| r.mix()) != reviewed.vocoder_mix
            {
                tracing::warn!("Call stays muted. The reviewed Vocoder mix changed.");
                return Err(changed.into());
            }
            out.counters.approved_mic_gain.store((reviewed.level * reviewed.voice_mix).to_bits(), Ordering::SeqCst);
            if versions != reviewed.input_versions || !self.approve_call_inputs(versions, &out.counters) {
                tracing::warn!("Call stays muted. An input changed during review.");
                return Err(changed.into());
            }
            Ok(())
        })
    }

    pub fn sending_instrument(&self) -> bool {
        lock(&self.call.output).as_ref().is_some_and(|o| o.levels.instrument.is_some() && !o.counters.private(&o.levels))
    }

    pub fn call_private(&self) -> bool {
        let slot = lock(&self.call.output);
        slot.as_ref().map_or_else(|| self.call.privacy.load(Ordering::SeqCst), |o| o.counters.private(&o.levels))
    }

    /// The call output playing now.
    pub fn call_output(&self) -> Option<Arc<CallOutput>> {
        lock(&self.call.output).clone()
    }

    /// The call output's device, while one plays.
    pub fn call_device(&self) -> Option<String> {
        self.call_output().map(|o| o.device.clone())
    }

    fn is_loop_mix(&self, input: &Arc<HubInput>) -> bool {
        self.looper().is_some_and(|l| Arc::ptr_eq(l.with_synth(), input))
    }

    /// What a call hears: the vocoder while one runs, which has the voice in it, else the synth
    /// with the microphone under it, and the loop on top of either. The inputs that are open.
    fn call_inputs(&self) -> CallInputs {
        self.call_inputs_for(DEFAULT_DEVICE)
    }

    fn call_inputs_for(&self, device: &str) -> CallInputs {
        let versions = self.input_versions();
        // Never attach a mic, loop bus or software processor to this stream.
        // A loop may remain on the ordinary bus indefinitely, even after Clear.
        if device == DEFAULT_DEVICE
            && let Some(link) = lock(&self.call.instrument).link.clone()
            && link.inputs.versions == versions && link.current()
        {
            return CallInputs {
                versions, old_vocoder_inputs: false, synth: Some(link.inputs.synth.clone()),
                voice: None, run: None, replay: false, instrument: Some(link),
            };
        }
        let looped = self.looped();
        let run = self.vocoder_run();
        let mic = self.input(Role::Mic).filter(|i| i.is_open());
        let replay = mic.as_ref().is_some_and(|m| m.replay) || run.as_ref().is_some_and(|r| r.replays_voice());
        // The output can still match the vocoder before its watcher has
        // switched the actual input pair. Saved controllers have a separate gate.
        let old_vocoder_inputs = !replay && run.as_ref().is_some_and(|r| {
            !self.input(Role::Synth).filter(|s| s.is_open()).zip(mic.as_ref())
                .is_some_and(|(s, m)| r.reads(&s, m))
        });
        let (synth, voice) = match &run {
            Some(r) => (Some(looped.unwrap_or_else(|| r.output().clone())), None),
            None => (looped.or_else(|| self.input(Role::Synth)).filter(|i| i.is_open()), mic),
        };
        CallInputs { versions, old_vocoder_inputs, synth, voice, run, replay, instrument: None }
    }

    /// The hub's inputs by device name.
    fn input_names(&self) -> Vec<(Role, String)> {
        Role::ALL.into_iter().filter_map(|r| self.input(r).map(|i| (r, i.device.clone()))).collect()
    }

    // A replacement starts with the shared gate, never the old stream's
    // one-time permission. Don't connect the saved controller to a muted
    // output even if another device really does have to be reopened.
    fn voice_for_open(&self, voice: Option<Arc<HubInput>>) -> Option<Arc<HubInput>> {
        voice.filter(|m| !m.replay || !self.call.privacy.load(Ordering::SeqCst))
    }

    /// Why an input on `device` would hear the call output, if it would: [`AudioHub::switch`]
    /// refuses such an input.
    pub fn call_feedback(&self, device: &str) -> Option<String> {
        let out = self.call_device()?;
        same_device(&out, device).then(|| {
            format!("{device} is the call output's device: as an input it would hear the call output and feed it back. Turn the call output off or pick another device")
        })
    }

    /// Warn in the log when the call output plays and [`unseen_loop`] has something to say of the
    /// hub's inputs now: [`AudioHub::switch`] asks after it has put a new one in.
    pub(crate) fn warn_unseen_loop(&self) {
        if let Some(note) = self.call_device().and_then(|out| unseen_loop(&out, &self.input_names())) {
            tracing::warn!("call output: {note}");
        }
    }

    /// Start the call output on `config`, or keep the one playing when it already plays that
    /// device and the hub's inputs, with the new levels. Refused, and logged, with no synth input
    /// open, no device matching, or a device the hub reads as an input. Opening a device can take
    /// seconds, so call it off the window's thread.
    pub fn start_call(self: &Arc<Self>, config: &CallConfig, devices: Arc<CallDevices>) -> Result<String, String> {
        let refuse = |why: String| {
            tracing::warn!("call output refused: {why}");
            *lock(&self.call.problem) = Some(why.clone());
            Err(why)
        };
        let device = match resolve_output(config.device.as_deref(), &(devices.list)()) {
            Ok(d) => d,
            Err(e) => return refuse(e),
        };
        let CallInputs { synth: Some(synth), voice, instrument, .. } = self.call_inputs_for(&device) else {
            return refuse("no synth input is open, and the call output plays the synth input".into());
        };
        if let Some(why) = feedback(&device, &self.input_names()) {
            return refuse(why);
        }
        // Serialize a change on the retained stream with review of that same stream.
        let slot = lock(&self.call.output);
        if let Some(now) = slot.as_ref().filter(|o| o.device == device && o.is_live() && o.levels.same_route(&instrument)
            && (o.plays(Some(&synth), voice.as_ref()) || o.keep_during_mic_swap(Some(&synth), voice.as_ref()))) {
            if instrument.is_none() && now.levels.privacy.load(Ordering::SeqCst)
                && unit(config.voice_mix) * unit(config.level) > f32::from_bits(now.counters.approved_mic_gain.load(Ordering::SeqCst)) {
                now.counters.revoke_review();
            }
            now.levels.set(config.voice_mix, config.level);
            drop(slot);
            *lock(&self.call.problem) = None;
            let loops = unseen_loop(&device, &self.input_names()).map(|n| format!(" (warning: {n})")).unwrap_or_default();
            return Ok(format!("{device}, voice mix {:.2}, level {:.2}{loops}", unit(config.voice_mix), unit(config.level)));
        }
        drop(slot);
        self.stop_call_quietly();
        let levels = Levels::for_route(config.voice_mix, config.level, self.call.privacy.clone(), instrument);
        let out = match (devices.open)(&device, synth, self.voice_for_open(voice), levels) {
            Ok(o) => o,
            Err(e) => return refuse(e),
        };
        let generation = self.call.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let watch = devices.watch;
        *lock(&self.call.output) = Some(out.clone());
        *lock(&self.call.devices) = Some(devices);
        *lock(&self.call.problem) = None;
        self.call.lost_looks.store(0, Ordering::SeqCst);
        let what = format!(
            "{} at {} Hz, {} channels, voice mix {:.2}, level {:.2}{}",
            out.device,
            out.sample_rate,
            out.channels,
            unit(config.voice_mix),
            unit(config.level),
            out.voice_note.as_ref().map(|n| format!(" (voice not mixed: {n})")).unwrap_or_default()
        ) + &out.rate_note.as_ref().map(|n| format!(" ({n})")).unwrap_or_default();
        tracing::info!("call output on: {what}");
        self.warn_unseen_loop();
        if watch {
            self.watch_call(generation);
        }
        Ok(what + &unseen_loop(&device, &self.input_names()).map(|n| format!(" (warning: {n})")).unwrap_or_default())
    }

    /// Stop the call output, saying why in the log. Nothing playing is fine.
    pub fn stop_call(&self, why: &str) {
        if let Some(out) = self.stop_call_quietly() {
            tracing::info!("call output off ({why}): {}", out.device);
        }
        *lock(&self.call.problem) = None;
    }

    fn stop_call_quietly(&self) -> Option<Arc<CallOutput>> {
        self.call.generation.fetch_add(1, Ordering::SeqCst);
        let out = lock(&self.call.output).take();
        if let Some(o) = &out {
            o.close();
        }
        out
    }

    /// Stop the call output because something went wrong: logged and kept for the status.
    fn fail_call(&self, observed: &Arc<CallOutput>, why: String) -> Option<String> {
        {
            let mut slot = lock(&self.call.output);
            if !slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, observed)) {
                return None;
            }
            self.call.generation.fetch_add(1, Ordering::SeqCst);
            *slot = None;
            *lock(&self.call.problem) = Some(why.clone());
        }
        observed.close();
        tracing::warn!("call output stopped: {why}");
        Some(why)
    }

    /// The call output's status, or why it is off.
    pub fn call_status(&self) -> CallStatus {
        let problem = lock(&self.call.problem).clone();
        let mut status = match self.call_output() {
            Some(o) => {
                let CallInputs { versions, old_vocoder_inputs, synth, voice, run, replay, instrument } = self.call_inputs_for(&o.device);
                let loop_mix = self.is_loop_mix(&o.synth);
                let direct = run.as_ref().filter(|r| Arc::ptr_eq(r.output(), &o.synth));
                let feeding = if loop_mix { run.as_ref() } else { direct };
                let status = o.status(problem);
                CallStatus {
                    input_versions: versions,
                    instrument_ready: status.problem.is_none() && o.levels.same_route(&instrument)
                        && instrument.as_ref().is_some_and(|link| o.can_send_instrument(link)),
                    inputs_changed: old_vocoder_inputs || synth.is_none() || !o.levels.same_route(&instrument)
                        || !o.plays(synth.as_ref(), voice.as_ref()),
                    private_replay: status.private && replay,
                    loop_mix,
                    vocoder_mix: feeding.map(|r| r.mix()),
                    vocoder_review: feeding.map(|r| r.review_id),
                    vocoder_timing: direct.map(|r| r.timing()),
                    loop_note: unseen_loop(&o.device, &self.input_names()),
                    ..status
                }
            }
            None => CallStatus { private: self.call_private(), problem, ..CallStatus::default() },
        };
        let check = lock(&self.call.instrument);
        status.private_instrument = check.inputs.is_some();
        status.instrument_epoch = check.epoch;
        status
    }

    /// One look of the watcher at the playing output: stop it on feedback, open it again when it
    /// stopped asking for audio or when the hub's inputs changed. Returns what it did, if anything.
    pub fn check_call(&self) -> Option<String> {
        let out = self.call_output()?;
        if let Some(why) = feedback(&out.device, &self.input_names()) {
            return self.fail_call(&out, why);
        }
        // A real output has had a callback before it is put in the slot, so one with none since
        // STALL_AFTER, or with a stream error and none since, has stopped.
        let stopped = !out.is_live() && (out.since_last_callback().is_some() || out.counters.stream_errors.load(Ordering::Relaxed) > 0);
        if stopped {
            return self.recover_call(&out);
        }
        self.call.lost_looks.store(0, Ordering::SeqCst);
        let CallInputs { synth, voice, instrument, .. } = self.call_inputs_for(&out.device);
        if out.levels.same_route(&instrument)
            && (out.plays(synth.as_ref(), voice.as_ref()) || out.keep_during_mic_swap(synth.as_ref(), voice.as_ref())) {
            return None;
        }
        match self.reopen_call(&out)? {
            Ok(new) => {
                let what = format!("call output follows the inputs now: synth {}, voice {}", new.synth.device, new.voice.as_ref().map_or("none", |v| v.device.as_str()));
                tracing::info!("{what}");
                Some(what)
            }
            Err(e) => {
                let why = format!("the hub's inputs changed and {} did not open again: {e}", out.device);
                self.fail_call(&out, why)
            }
        }
    }

    /// Close `out` and open its device again on the hub's inputs now (the old synth input when
    /// none is open), same levels. `None` when there is nothing to open with, or a stop or start
    /// came while it opened, which wins.
    fn reopen_call(&self, out: &Arc<CallOutput>) -> Option<Result<Arc<CallOutput>, String>> {
        // A watcher can wake on an old stream just before Settings replaces
        // it. A new generation read afterwards cannot identify that stream.
        let generation = self.call.generation.load(Ordering::SeqCst);
        if !Arc::ptr_eq(&self.call_output()?, out) {
            return None;
        }
        let devices = lock(&self.call.devices).clone()?;
        let CallInputs { synth, voice, instrument, .. } = self.call_inputs_for(&out.device);
        let synth = synth.unwrap_or_else(|| out.synth.clone());
        let levels = if out.levels.same_route(&instrument) {
            out.levels.clone()
        } else {
            let (mix, level) = out.levels.get();
            Levels::for_route(mix, level, self.call.privacy.clone(), instrument)
        };
        out.close();
        let result = (devices.open)(&out.device, synth, self.voice_for_open(voice), levels);
        let mut slot = lock(&self.call.output);
        if self.call.generation.load(Ordering::SeqCst) != generation
            || !slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, out))
        {
            drop(slot);
            if let Ok(new) = result {
                new.close();
            }
            return None;
        }
        match result {
            Ok(new) => {
                *slot = Some(new.clone());
                Some(Ok(new))
            }
            Err(e) => Some(Err(e)),
        }
    }

    /// The output stopped asking for audio: coreaudiod restarted, or the device went away. Open
    /// it again once the device is listed; stop after [`RESTART_LOOKS`] looks without it.
    fn recover_call(&self, out: &Arc<CallOutput>) -> Option<String> {
        let looks = self.call.lost_looks.fetch_add(1, Ordering::SeqCst) + 1;
        if looks == 1 {
            tracing::warn!(
                "call output lost: {} stopped asking for audio (coreaudiod restarted, or the device went away); opening it again once it is listed",
                out.device
            );
        }
        let devices = lock(&self.call.devices).clone()?;
        let listed = (devices.list)().iter().any(|d| d.name == out.device);
        let mut tried = None;
        if listed {
            match self.reopen_call(out)? {
                Ok(new) => {
                    self.call.lost_looks.store(0, Ordering::SeqCst);
                    let what = format!("call output back on {} after it stopped asking for audio", new.device);
                    tracing::warn!("{what}");
                    return Some(what);
                }
                Err(e) => tried = Some(e),
            }
        }
        if looks >= RESTART_LOOKS {
            let secs = (WATCH_EVERY * RESTART_LOOKS).as_secs();
            let why = match tried {
                Some(e) => format!("{} stopped asking for audio and did not open again within {secs} s: {e}", out.device),
                None => format!(
                    "{} stopped asking for audio and was not listed again within {secs} s: the driver was removed or coreaudiod did not come back; turn the call output on again once it is back",
                    out.device
                ),
            };
            self.call.lost_looks.store(0, Ordering::SeqCst);
            return self.fail_call(out, why);
        }
        Some(format!("waiting for {} to come back ({looks} of {RESTART_LOOKS} looks)", out.device))
    }

    /// Look at the output every [`WATCH_EVERY`] until a start or stop replaces `generation`, on a
    /// thread that ends with the hub.
    fn watch_call(self: &Arc<Self>, generation: u64) {
        let hub = Arc::downgrade(self);
        let spawned = std::thread::Builder::new().name("ps3300-call-watch".into()).spawn(move || {
            loop {
                std::thread::sleep(WATCH_EVERY);
                let Some(hub) = hub.upgrade() else { return };
                if hub.call.generation.load(Ordering::SeqCst) != generation {
                    return;
                }
                hub.check_call();
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("call output unwatched: no thread to watch it ({e}); an input switched later is not followed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 1000;

    /// An input holding `samples`, pushed in callbacks of 10, and its writer.
    fn fed_w(device: &str, samples: &[f32]) -> (Arc<HubInput>, crate::hub::Writer) {
        let (input, mut w) = HubInput::synthetic(device, 0, SR);
        for c in samples.chunks(10) {
            w.push(c);
        }
        (input, w)
    }

    fn fed(device: &str, samples: &[f32]) -> Arc<HubInput> {
        fed_w(device, samples).0
    }

    fn named(names: &[&str]) -> Vec<OutputDevice> {
        names.iter().map(|n| OutputDevice { name: n.to_string(), channels: 2 }).collect()
    }

    /// Devices with fixed names; opening one makes a synthetic output. No watcher thread.
    fn devices(names: &[&str]) -> Arc<CallDevices> {
        devices_in(Arc::new(Mutex::new(named(names))))
    }

    /// Devices listed from `list`, which a test changes as a restart or an unplug would.
    fn devices_in(list: Arc<Mutex<Vec<OutputDevice>>>) -> Arc<CallDevices> {
        Arc::new(CallDevices {
            list: Box::new(move || lock(&list).clone()),
            open: Box::new(|name, synth, voice, levels| {
                let o = CallOutput::synthetic(name, synth, voice, levels);
                o.mark_callback();
                Ok(o)
            }),
            watch: false,
            installed: || false,
            default: || None,
        })
    }

    /// While the vocoder runs a call hears it alone, the voice being in it; when it stops, the
    /// synth and the microphone again.
    #[test]
    fn a_call_hears_the_vocoder_while_it_runs() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("microAUDIO 722", &[0.0; 480]));
        hub.insert(Role::Mic, fed("mic", &[0.0; 480]));
        let devs = devices(&["PS-3300 Call"]);
        hub.start_call(&CallConfig { device: None, voice_mix: 0.3, level: 1.0 }, devs.clone()).unwrap();
        let plays = || hub.call_status();
        assert_eq!((plays().synth_input.as_deref(), plays().voice_input.as_deref()), (Some("microAUDIO 722"), Some("mic")));
        let on = hub.start_vocoder(crate::vocoder::Hear::plain(devs.clone(), true)).unwrap();
        use crate::vocoder::VoiceBlend;
        let blend = hub.voice_blend().unwrap();
        assert_eq!(blend.get(), VoiceBlend::SynthOnly);
        blend.set(VoiceBlend::Consonants);
        assert_eq!(blend.get(), VoiceBlend::Consonants);
        blend.set(VoiceBlend::Speech);
        let before = plays();
        assert!(before.inputs_changed);
        assert_eq!(before.direct_mic_gain, Some(0.3));
        assert_eq!(before.vocoder_mix, None);
        hub.check_call();
        let processed = plays();
        assert!(!processed.inputs_changed);
        assert_eq!(processed.voice_mix, 0.3);
        assert_eq!(processed.direct_mic_gain, None);
        assert_eq!(processed.vocoder_mix.unwrap().blend, VoiceBlend::Speech);
        blend.set(VoiceBlend::SynthOnly);
        hub.vocoder_detail().unwrap().store(true, Ordering::Relaxed);
        let new_mix = plays().vocoder_mix.unwrap();
        assert!(new_mix.fine_articulation);
        assert_eq!(new_mix.blend, VoiceBlend::SynthOnly);
        assert_eq!((plays().synth_input.as_deref(), plays().voice_input), (Some("Vocoder"), None));
        drop(on);
        assert!(plays().inputs_changed);
        assert_eq!(plays().vocoder_mix, None);
        hub.check_call();
        assert!(!plays().inputs_changed);
        assert_eq!(plays().direct_mic_gain, Some(0.3));
        assert_eq!((plays().synth_input.as_deref(), plays().voice_input.as_deref()), (Some("microAUDIO 722"), Some("mic")));
        assert!(hub.voice_blend().is_none());
        let _next = hub.start_vocoder(crate::vocoder::Hear::plain(devs, true)).unwrap();
        assert_eq!(hub.voice_blend().unwrap().get(), VoiceBlend::SynthOnly);
    }

    fn config(device: &str) -> CallConfig {
        CallConfig { device: Some(device.into()), voice_mix: 0.0, level: 1.0 }
    }

    /// A sine at 1.4 of full scale, as a synth at 0.8 with a voice at 0.6 under it sums to, comes
    /// out at the ceiling with its shape kept (a device would cut it flat), a sine under the
    /// ceiling is untouched, and the gain is back within a second of the loud part ending.
    #[test]
    fn the_limiter_turns_a_sum_over_full_scale_down_and_lets_go() {
        let sr = 48_000.0_f32;
        let wave = |amp: f32, n: usize| (0..n).map(|i| amp * (std::f32::consts::TAU * 440.0 * i as f32 / sr).sin()).collect::<Vec<_>>();
        let release = (1.0 - (-1.0 / (LIMIT_RELEASE_S * 48_000.0)).exp()) as f32;
        let mut gain = 1.0;
        let mut quiet = wave(0.5, 4800);
        assert!(!limit(&mut quiet, &mut gain, release));
        assert_eq!(quiet, wave(0.5, 4800), "under the ceiling nothing changes");
        let mut loud = wave(1.4, 48_000);
        assert!(limit(&mut loud, &mut gain, release));
        let peak = loud.iter().fold(0.0_f32, |a, x| a.max(x.abs()));
        assert!(peak <= CEILING + 1e-6 && peak > CEILING - 0.01, "peak {peak}");
        let flat = loud[4800..].windows(3).filter(|w| w[0] == w[1] && w[1] == w[2]).count();
        assert_eq!(flat, 0, "samples cut flat");
        let mut after = wave(0.3, 48_000);
        limit(&mut after, &mut gain, release);
        assert!(gain > 0.99, "gain {gain} a second after the loud part");
        let tail = after[40_000..].iter().fold(0.0_f32, |a, x| a.max(x.abs()));
        assert!((tail - 0.3).abs() < 0.005, "the quiet part is back at its level: {tail}");
    }

    /// One peak is turned down once: within four seconds (20 releases) the gain is 1 again, the
    /// samples are untouched and the limiter says it holds nothing, at each rate an output runs at.
    /// Seen failing with the gain left where its f32 sum stops: 0.99974 at 44.1 kHz for good, every
    /// buffer counted as limited.
    #[test]
    fn the_limiter_lets_go_all_the_way() {
        for sr in [44_100u32, 48_000, 192_000] {
            let release = (1.0 - (-1.0 / (LIMIT_RELEASE_S * f64::from(sr))).exp()) as f32;
            let mut gain = 1.0;
            assert!(limit(&mut [1.4], &mut gain, release));
            let mut quiet = vec![0.3; 4 * sr as usize];
            limit(&mut quiet, &mut gain, release);
            assert_eq!(gain, 1.0, "{sr} Hz: the gain four seconds after one peak");
            let mut after = [0.3, -0.5];
            assert!(!limit(&mut after, &mut gain, release), "{sr} Hz: still says it turns samples down");
            assert_eq!(after, [0.3, -0.5]);
        }
        // A fault in the stream plays as silence and does not shut the gain.
        let mut gain = 1.0;
        let mut x = [f32::INFINITY, f32::NAN, 1e30, 0.3];
        assert!(!limit(&mut x, &mut gain, 1e-4));
        assert_eq!((x, gain), ([0.0, 0.0, 0.0, 0.3], 1.0));
    }

    /// The output itself is limited and says so: a synth at 0.8 with a voice at 0.6 under it sums
    /// to 1.4, goes out at the ceiling, and the status counts the buffer. Seen failing with the
    /// limiter out of `Mixer::next`.
    #[test]
    fn the_call_output_never_plays_a_sample_over_the_ceiling() {
        let (synth, _ws) = fed_w("synth", &[0.8; 400]);
        let (mic, _wm) = fed_w("mic", &[0.6; 400]);
        let out = CallOutput::synthetic("out", synth.clone(), Some(mic.clone()), Levels::new(1.0, 1.0));
        let mut m = out.mixer();
        assert_eq!(out.status(None).limited, 0);
        let a = m.next(20).to_vec();
        assert!(a.iter().all(|x| (x - CEILING).abs() < 1e-6), "{a:?}");
        assert_eq!(out.status(None).limited, 1);
    }

    /// The output is `level * (synth + voice_mix * voice)`, read the lag behind the newest sample,
    /// with no other change.
    #[test]
    fn private_call_mutes_both_sources_even_after_reopen_and_level_changes() {
        let hub = AudioHub::new();
        let (s, mut sw) = fed_w("s", &[0.25; 400]);
        let (v, mut vw) = fed_w("v", &[0.25; 400]);
        let make = || CallOutput::synthetic("out", s.clone(), Some(v.clone()), Levels::with_gate(1., 1., hub.call.privacy.clone()));
        let out = make();
        let mut mixer = out.mixer();
        assert!(mixer.next(20).iter().any(|x| *x > 0.));
        hub.set_call_private(true);
        sw.push(&[0.25; 20]);
        vw.push(&[0.25; 20]);
        out.levels.set(1., 1.);
        assert_eq!(mixer.next(20), &[0.; 20]);
        assert_eq!(make().mixer().next(20), &[0.; 20]);
        assert_eq!(out.status(None).muted_buffers, 1);
        let status = out.status(None);
        assert!(status.private && status.last_buffer_muted);
        assert!((status.mix_peak_dbfs + 6.02).abs() < 0.01);
        hub.set_call_private(false);
        assert_eq!(mixer.next(20), &[0.; 20]);
        let status = out.status(None);
        assert!(!status.private && status.last_buffer_muted);
        let fresh = vec![0.125; s.sample_rate as usize / 3 + 400];
        sw.push(&fresh);
        vw.push(&fresh);
        assert_eq!(mixer.next(20), &[0.; 20]);
        assert!(out.status(None).last_buffer_muted);
        assert!(mixer.next(20).iter().all(|x| (*x - 0.25).abs() < 0.001));
        let status = out.status(None);
        assert!(!status.last_buffer_muted);
        assert!((status.mix_peak_dbfs + 12.04).abs() < 0.01);
    }

    #[test]
    fn timing_revoked_between_producer_and_callback_silences_queued_audio() {
        let (input, mut writer) = fed_w("Timing", &[0.15; 400]);
        let alive = Arc::new(AtomicBool::new(true));
        let check = alive.clone();
        let levels = Levels::for_timing(Arc::default(), move || check.load(Ordering::SeqCst));
        let out = CallOutput::synthetic("Phones", input, None, levels);
        let mut mixer = out.mixer();
        assert!(mixer.next(20).iter().all(|v| *v > 0.1));
        writer.push(&[0.15; 20]);
        alive.store(false, Ordering::SeqCst);
        assert!(mixer.next(20).iter().all(|v| *v == 0.));
    }

    #[test]
    fn the_mix_is_the_synth_plus_the_voice_times_the_levels() {
        let ramp = |from: usize, to: usize| (from..to).map(|i| i as f32 / 1000.0).collect::<Vec<_>>();
        let (synth, mut ws) = fed_w("synth", &ramp(0, 400));
        let (mic, mut wm) = fed_w("mic", &[0.5; 400]);
        let levels = Levels::new(0.0, 1.0);
        let out = CallOutput::synthetic("out", synth.clone(), Some(mic.clone()), levels.clone());
        let mut m = out.mixer();
        let a = m.next(20).to_vec();
        let start = (a[0] * 1000.0).round() as u64;
        assert_eq!(400 - start, m.synth.target(), "the first read sits the target lag behind the newest sample");
        assert!(a.windows(2).all(|w| ((w[1] - w[0]) - 0.001).abs() < 1e-6), "consecutive samples, untouched: {a:?}");
        ws.push(&ramp(400, 420));
        wm.push(&[0.5; 20]);
        levels.set(0.5, 0.8);
        let b = m.next(20).to_vec();
        let synth_b = (start + 20) as f32 / 1000.0;
        assert!((b[0] - 0.8 * (synth_b + 0.5 * 0.5)).abs() < 1e-6, "{} against {}", b[0], 0.8 * (synth_b + 0.25));
        levels.set(2.0, f32::NAN);
        assert_eq!(levels.get(), (1.0, 0.0), "out of range reads as the nearest end, NaN as 0");
    }

    /// A microphone at another rate than the synth input is mixed in at its own pitch and level:
    /// a 1 kHz tone at 48 and 44.1 kHz under a synth input at 192 kHz, against the same tone
    /// computed at 192 kHz, with no step where one buffer meets the next.
    #[test]
    fn a_microphone_at_another_rate_keeps_its_pitch_and_level() {
        const OUT: u32 = 192_000;
        for sr in [48_000u32, 44_100] {
            let tone = |rate: u32, i: usize| (std::f64::consts::TAU * 1000.0 * i as f64 / f64::from(rate)).sin() as f32;
            let (synth, mut ws) = HubInput::synthetic("synth", 0, OUT);
            let (mic, mut wm) = HubInput::synthetic("mic", 0, sr);
            let (mut at_synth, mut at_mic) = (0usize, 0usize);
            let mut feed = |ms: usize| {
                let (s, m) = (OUT as usize * ms / 1000, sr as usize * ms / 1000);
                ws.push(&vec![0.0; s]);
                wm.push(&(at_mic..at_mic + m).map(|i| tone(sr, i)).collect::<Vec<_>>());
                (at_synth, at_mic) = (at_synth + s, at_mic + m);
            };
            (0..5).for_each(|_| feed(10));
            // At half, so the tone stays under the limiter's ceiling.
            let out = CallOutput::synthetic("out", synth, Some(mic), Levels::new(0.5, 1.0));
            assert_eq!(out.status(None).voice_note, None);
            let mut m = out.mixer();
            let mut got = Vec::new();
            for _ in 0..20 {
                got.extend_from_slice(m.next(OUT as usize / 100));
                feed(10);
            }
            // The level and the pitch, from the tone's own two parts over the last 100 ms.
            let x = &got[got.len() - OUT as usize / 10..];
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (i, &v) in x.iter().enumerate() {
                let a = std::f64::consts::TAU * 1000.0 * i as f64 / f64::from(OUT);
                re += f64::from(v) * a.cos();
                im += f64::from(v) * a.sin();
            }
            let (re, im) = (2.0 * re / x.len() as f64, 2.0 * im / x.len() as f64);
            assert!((re.hypot(im) - 0.5).abs() < 0.005, "{sr}: level {}", re.hypot(im));
            assert_eq!(out.status(None).limited, 0);
            let worst = x
                .iter()
                .enumerate()
                .map(|(i, &v)| {
                    let a = std::f64::consts::TAU * 1000.0 * i as f64 / f64::from(OUT);
                    (f64::from(v) - re * a.cos() - im * a.sin()).abs()
                })
                .fold(0.0, f64::max);
            assert!(worst < 0.01, "{sr}: off the tone by {worst}");
        }
    }

    #[test]
    fn a_brief_private_interval_between_callbacks_discards_buffered_audio() {
        let hub = Arc::new(AudioHub::new());
        let (synth, mut writer) = fed_w("synth", &[0.25; 400]);
        hub.insert(Role::Synth, synth);
        hub.start_call(&config(DEFAULT_DEVICE), devices(&[DEFAULT_DEVICE])).unwrap();
        let mut mixer = hub.call_output().unwrap().mixer();
        assert_eq!(mixer.next(10), &[0.25; 10]);
        // A late callback misses the entire private interval.
        hub.set_call_private(true);
        writer.push(&[0.75; 60]);
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
        assert_eq!(mixer.next(10), &[0.; 10]);
        writer.push(&[0.125; 250]);
        assert_eq!(mixer.next(10), &[0.; 10]);
        assert_eq!(mixer.next(10), &[0.125; 10]);
    }

    #[test]
    fn a_large_first_buffer_cannot_reach_behind_the_privacy_boundary() {
        let hub = AudioHub::new();
        let (synth, mut sw) = fed_w("synth", &[0.75; 400]);
        let output = CallOutput::synthetic(DEFAULT_DEVICE, synth, None, Levels::with_gate(0., 1., hub.call.privacy.clone()));
        let mut mixer = output.mixer();
        hub.set_call_private(true);
        assert_eq!(mixer.next(10), &[0.; 10]);
        hub.set_call_private(false);
        assert_eq!(mixer.next(10), &[0.; 10]);
        sw.push(&[0.125; 250]);
        assert_eq!(mixer.next(10), &[0.; 10]);
        // The next buffer is longer than the 250 ms of fresh samples.
        assert!(mixer.next(300).iter().all(|x| *x == 0.));
        sw.push(&[0.125; 60]);
        assert!(mixer.next(300).iter().all(|x| *x == 0.125));
    }

    #[test]
    fn stalled_zero_gain_mic_cannot_silence_synth_or_replay_private_voice_when_raised() {
        let hub = AudioHub::new();
        let (synth, mut sw) = fed_w("synth", &[0.25; 400]);
        // The mic clock runs twice as fast and then stops during the check.
        let (mic, mut mw) = HubInput::synthetic("mic", 0, 2 * SR);
        for _ in 0..40 { mw.push(&[0.5; 20]); }
        let levels = Levels::with_gate(0., 1., hub.call.privacy.clone());
        let output = CallOutput::synthetic(DEFAULT_DEVICE, synth, Some(mic), levels.clone());
        let mut mixer = output.mixer();
        hub.set_call_private(true);
        assert_eq!(mixer.next(10), &[0.; 10]);
        hub.set_call_private(false);
        assert_eq!(mixer.next(10), &[0.; 10]);
        sw.push(&[0.125; 250]);
        assert_eq!(mixer.next(10), &[0.; 10]);
        assert_eq!(mixer.next(10), &[0.125; 10]);
        levels.set(1., 1.);
        for _ in 0..10 {
            sw.push(&[0.125; 10]);
            assert_eq!(mixer.next(10), &[0.125; 10]);
        }
        assert!(output.status(None).mic_waiting);
        assert!(!output.status(None).last_buffer_muted);
        for _ in 0..25 {
            sw.push(&[0.125; 10]);
            mw.push(&[0.25; 20]);
            assert_eq!(mixer.next(10), &[0.125; 10]);
        }
        sw.push(&[0.125; 10]);
        mw.push(&[0.25; 20]);
        let recovered = mixer.next(10);
        assert!(!output.status(None).mic_waiting);
        assert!(recovered[3..].iter().all(|x| (*x - 0.375).abs() < 0.001));
    }

    #[test]
    fn a_live_input_swap_during_approval_cannot_open_the_previous_stream() {
        for role in Role::ALL {
            let hub = Arc::new(AudioHub::new());
            hub.set_call_private(true);
            hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
            hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
            let cfg = CallConfig { voice_mix: 1., ..config(DEFAULT_DEVICE) };
            hub.start_call(&cfg, devices(&[DEFAULT_DEVICE])).unwrap();
            let reviewed = hub.call_status();
            let prepared = hub.call_inputs();
            let original = hub.input(role).unwrap();
            hub.insert(role, fed(&original.device, &[0.6; 400]));
            assert!(hub.unmute_from_inputs(&reviewed, prepared).is_err(), "{role:?} changed during approval");
            assert_eq!(hub.call_output().unwrap().mixer().next(20), &[0.; 20]);
            hub.insert(role, original);
            assert!(hub.unmute_reviewed_call(&reviewed).is_err(), "switching back revived consent");
            assert!(hub.call_private());
            hub.unmute_reviewed_call(&hub.call_status()).unwrap();
            assert!(hub.call_output().unwrap().mixer().next(20).iter().all(|s| *s > 0.4));
        }
    }

    #[test]
    fn switching_either_input_silences_the_reviewed_mix_before_the_watcher_runs() {
        for role in Role::ALL {
            let hub = Arc::new(AudioHub::new());
            hub.set_call_private(true);
            hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
            hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
            let cfg = CallConfig { voice_mix: 1., ..config(DEFAULT_DEVICE) };
            hub.start_call(&cfg, devices(&[DEFAULT_DEVICE])).unwrap();
            let before = hub.call_status();
            hub.unmute_reviewed_call(&before).unwrap();
            let mut mixer = hub.call_output().unwrap().mixer();
            hub.insert(role, hub.input(role).unwrap());
            hub.switch(role, Some((Some(role.name()), 0)), &|_, _| panic!("already open")).unwrap();
            assert!(hub.switch(role, Some((Some("other"), 0)), &|_, _| Err("gone".into())).is_err());
            assert!(mixer.next(20).iter().all(|s| *s > 0.4));
            hub.switch(role, Some((Some("other"), 0)), &|_, _| Ok(fed("other", &[0.1; 400]))).unwrap();
            assert_eq!(mixer.next(20), &[0.; 20], "old stream leaked after {role:?} switch");
            assert!(hub.call_private());
            hub.check_call().unwrap();
            let after = hub.call_status();
            assert_ne!(before.stream_id, after.stream_id);
            assert!(after.private && !after.inputs_changed);
            assert!(hub.unmute_reviewed_call(&before).is_err());
            hub.unmute_reviewed_call(&after).unwrap();
            assert!(hub.call_output().unwrap().mixer().next(20).iter().all(|s| *s > 0.2));
        }
    }

    #[test]
    fn replay_between_review_and_release_requires_a_fresh_press() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
        hub.set_call_private(true);
        hub.start_call(&config(DEFAULT_DEVICE), devices(&[DEFAULT_DEVICE])).unwrap();
        let before = hub.call_status();
        let (file, _w) = HubInput::replay_voice("clip", SR);
        let old = hub.try_swap_replay_mic(file.clone()).unwrap();
        assert!(hub.restore_replay_mic(&file, old));
        assert!(hub.unmute_reviewed_call(&before).is_err(), "pre-replay approval opened live mic");
        assert!(hub.call_private());
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
    }

    #[test]
    fn private_speech_requires_restart_after_either_input_changes_between_ticks() {
        for role in Role::ALL {
            let hub = Arc::new(AudioHub::new());
            let mic = fed("mic", &[0.3; 400]);
            hub.insert(Role::Mic, mic.clone());
            hub.insert(Role::Synth, fed("synth", &[0.2; 400]));
            hub.set_call_private(true);
            let check = hub.private_instrument(&mic).unwrap();
            let original = hub.input(role).unwrap();
            hub.switch(role, None, &|_, _| unreachable!()).unwrap();
            assert!(hub.adopt(role, &original));
            assert!(hub.instrument_return().is_none(), "hidden {role:?} change");
            drop(check);
            assert!(hub.call_private());
            let _fresh = hub.private_instrument(&mic).unwrap();
            assert!(hub.instrument_return().is_some());
        }
    }

    #[test]
    fn a_replay_starting_during_approval_cannot_open_the_old_mic() {
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
        let cfg = CallConfig { voice_mix: 1., ..config(DEFAULT_DEVICE) };
        hub.start_call(&cfg, devices(&[DEFAULT_DEVICE])).unwrap();
        let reviewed = hub.call_status();
        let inputs = hub.call_inputs();
        let (file, mut w) = HubInput::replay_voice("clip", SR);
        w.push(&[0.4; 400]);
        let previous = hub.try_swap_replay_mic(file.clone()).unwrap();
        assert!(hub.unmute_from_inputs(&reviewed, inputs).is_err());
        assert!(hub.call_private());
        assert_eq!(hub.call_output().unwrap().mixer().next(20), &[0.; 20]);
        assert!(hub.restore_replay_mic(&file, previous));
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
    }

    #[test]
    fn private_replay_never_attaches_a_saved_controller_on_a_real_route_change() {
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let devs = devices(&[DEFAULT_DEVICE]);
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
        let cfg = CallConfig { voice_mix: 1., ..config(DEFAULT_DEVICE) };
        hub.start_call(&cfg, devs.clone()).unwrap();
        let out = hub.call_output().unwrap();
        let (file, mut w) = HubInput::replay_voice("clip", SR);
        w.push(&[0.4; 400]);
        hub.insert(Role::Mic, file.clone());
        assert!(hub.check_call().is_none());
        assert!(out.mixer().next(20).iter().all(|s| *s == 0.));
        hub.insert(Role::Synth, fed("new synth", &[0.2; 400]));
        hub.check_call();
        let changed = hub.call_status();
        assert_ne!(changed.stream_id, out.stream_id);
        assert_eq!(changed.synth_input.as_deref(), Some("new synth"));
        assert_eq!(changed.voice_input, None);
        assert!(changed.private_replay && changed.private && changed.inputs_changed);
        assert!(hub.unmute_reviewed_call(&changed).is_err());
        assert!(hub.check_call().is_none());
        hub.stop_call("test");
        hub.start_call(&cfg, devs).unwrap();
        assert_eq!(hub.call_status().voice_input, None);
        // A real mic with exactly the controller's name still gets connected.
        hub.insert(Role::Mic, fed(&file.device, &[0.2; 400]));
        hub.check_call();
        let after = hub.call_status();
        assert_eq!(after.voice_input.as_deref(), Some(file.device.as_str()));
        assert!(after.private && !after.private_replay && !after.inputs_changed);
        hub.unmute_reviewed_call(&after).unwrap();
    }

    #[test]
    fn public_call_keeps_following_the_selected_source() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
        hub.start_call(&config(DEFAULT_DEVICE), devices(&[DEFAULT_DEVICE])).unwrap();
        let (file, mut w) = HubInput::replay_voice("clip", SR);
        w.push(&[0.4; 400]);
        hub.insert(Role::Mic, file.clone());
        hub.check_call();
        let changed = hub.call_status();
        assert_eq!(changed.voice_input.as_deref(), Some(file.device.as_str()));
        assert!(!changed.private && !changed.private_replay && !changed.inputs_changed);
    }

    #[test]
    fn stale_call_watcher_cannot_reopen_over_a_newer_output() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.set_call_private(true);
        let devs = devices(&["old", "new"]);
        hub.start_call(&config("old"), devs.clone()).unwrap();
        let stale = hub.call_output().unwrap();
        // A watcher paused between deciding to reopen and entering reopen_call.
        hub.start_call(&config("new"), devs).unwrap();
        let fresh = hub.call_output().unwrap();
        assert!(hub.reopen_call(&stale).is_none());
        assert!(Arc::ptr_eq(&fresh, &hub.call_output().unwrap()));
        assert!(hub.call_private());
    }

    #[test]
    fn stale_call_error_during_open_cannot_stop_the_replacement() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.set_call_private(true);
        let owner = Arc::downgrade(&hub);
        let first = AtomicBool::new(true);
        let devs = Arc::new(CallDevices {
            list: Box::new(|| named(&["old"])),
            open: Box::new(move |name, synth, voice, levels| {
                if first.swap(false, Ordering::SeqCst) {
                    let o = CallOutput::synthetic(name, synth, voice, levels);
                    o.mark_callback();
                    return Ok(o);
                }
                // A different device was chosen while this watcher was opening.
                owner.upgrade().unwrap().start_call(&config("new"), devices(&["new"])).unwrap();
                Err("old device failed to respond".into())
            }),
            watch: false,
            installed: || false,
            default: || None,
        });
        hub.start_call(&config("old"), devs).unwrap();
        hub.insert(Role::Mic, fed("mic", &[0.2; 400]));
        let notice = hub.check_call();
        let status = hub.call_status();
        assert_eq!(status.device.as_deref(), Some("new"), "{notice:?}");
        assert!(status.private && status.live && status.problem.is_none());
        assert!(notice.is_none());
    }

    #[test]
    fn a_stream_error_during_private_speech_requires_a_new_check_even_if_audio_continues() {
        for role in [Role::Mic, Role::Synth] {
            let hub = Arc::new(AudioHub::new());
            let (mic, mut mic_writer) = fed_w("mic", &[0.3; 400]);
            let (synth, mut synth_writer) = fed_w("synth", &[0.2; 400]);
            hub.insert(Role::Mic, mic.clone());
            hub.insert(Role::Synth, synth.clone());
            hub.set_call_private(true);
            let writer = if role == Role::Mic { &mut mic_writer } else { &mut synth_writer };
            writer.stream_error();
            writer.push(&[0.2; 10]);
            let guard = hub.private_instrument(&mic).unwrap();
            synth.note_reader_overrun();
            assert!(hub.instrument_return().is_some(), "another reader and old errors are independent");
            writer.stream_error();
            writer.push(&[0.2; 10]);
            assert!(mic.is_live() && synth.is_live());
            assert!(hub.instrument_return().is_none(), "{role:?} fault hidden by the next callback");
            hub.set_call_private(false);
            assert!(hub.call_private() && hub.call_status().private_instrument);
            drop(guard);
            assert!(hub.call_private());
            let _next = hub.private_instrument(&mic).unwrap();
            assert!(hub.instrument_return().is_some_and(|i| Arc::ptr_eq(&i, &synth)));
        }
    }

    #[test]
    fn unmute_requires_review_of_the_attached_loop_mix_even_after_clear() {
        use crate::{looper::{LoopHear, MIX_NAME}, vocoder::Hear};
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed(MIX_NAME, &[0.25; 400]));
        hub.set_call_private(true);
        let devs = devices(&[DEFAULT_DEVICE]);
        hub.start_call(&config(DEFAULT_DEVICE), devs.clone()).unwrap();
        let looper = hub.start_looper(LoopHear {
            hear: Hear::plain(devs, false),
            level_db: Box::new(|| 0.),
            delay_ms: Box::new(|_| 0.),
        }).unwrap();
        let direct = hub.call_status();
        assert!(!direct.loop_mix);
        let mislabeled = CallStatus { loop_mix: true, ..direct.clone() };
        assert!(hub.unmute_reviewed_call(&mislabeled).is_err());
        assert!(hub.call_private());
        hub.unmute_reviewed_call(&direct).unwrap();
        assert!(!hub.call_private());
        hub.set_call_private(true);

        looper.press(Instant::now()).unwrap();
        let pending = hub.call_status();
        assert!(pending.inputs_changed && !pending.loop_mix);
        hub.check_call().unwrap();
        assert!(hub.call_status().loop_mix);
        looper.clear();
        let mixed = hub.call_status();
        assert_eq!(mixed.synth_input, direct.synth_input);
        assert!(mixed.loop_mix && mixed.private && !mixed.inputs_changed);
        let disguised = CallStatus { loop_mix: false, ..mixed.clone() };
        assert!(hub.unmute_reviewed_call(&disguised).is_err());
        assert!(hub.call_private());
        hub.unmute_reviewed_call(&mixed).unwrap();
        assert!(!hub.call_private());
    }

    #[test]
    fn reviewed_loop_checks_the_live_vocoder_even_after_clear() {
        use crate::{looper::LoopHear, vocoder::{Hear, VoiceBlend, VoiceColor}};
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.2; 480]));
        hub.insert(Role::Mic, fed("mic", &[0.3; 480]));
        let devs = devices(&[DEFAULT_DEVICE]);
        let on = hub.start_vocoder(Hear::plain(devs.clone(), true)).unwrap();
        hub.set_call_private(true);
        hub.start_call(&config(DEFAULT_DEVICE), devs.clone()).unwrap();
        let looper = hub.start_looper(LoopHear {
            hear: Hear::plain(devs.clone(), false),
            level_db: Box::new(|| 0.),
            delay_ms: Box::new(|_| 0.),
        }).unwrap();
        looper.press(Instant::now()).unwrap();
        let pending = hub.call_status();
        assert!(pending.inputs_changed && !pending.loop_mix && pending.vocoder_timing.is_some());
        hub.check_call().unwrap();
        let mixed = hub.call_status();
        assert!(mixed.loop_mix && !mixed.inputs_changed && mixed.vocoder_timing.is_none());
        let blend = hub.voice_blend().unwrap();
        blend.set(VoiceBlend::Speech);
        assert!(hub.unmute_reviewed_call(&mixed).is_err(), "unreviewed speech passed through the loop");
        assert!(hub.call_private());
        assert_eq!(mixed.vocoder_mix.unwrap().blend, VoiceBlend::SynthOnly);
        assert_eq!(hub.call_status().vocoder_mix.unwrap().blend, VoiceBlend::Speech);

        looper.clear();
        blend.set(VoiceBlend::SynthOnly);
        let plain = hub.call_status();
        hub.vocoder_detail().unwrap().store(true, Ordering::Relaxed);
        assert!(hub.unmute_reviewed_call(&plain).is_err());
        let fine = hub.call_status();
        assert!(fine.vocoder_mix.unwrap().fine_articulation);
        let color = VoiceColor { bass_db: 3, treble_db: -2, character: 40 };
        blend.set_color(color);
        assert!(hub.unmute_reviewed_call(&fine).is_err());
        let colored = hub.call_status();
        assert_eq!(colored.vocoder_mix.unwrap().color, color);
        assert!(colored.private && colored.loop_mix && colored.vocoder_timing.is_none());
        assert_eq!(colored.stream_id, mixed.stream_id);
        hub.unmute_reviewed_call(&colored).unwrap();
        assert!(!hub.call_private());

        // The looper keeps the same output even if Vocoder restarts during approval.
        hub.set_call_private(true);
        hub.vocoder_detail().unwrap().store(false, Ordering::Relaxed);
        blend.set(VoiceBlend::Speech);
        let last_review = hub.call_status();
        let prepared = hub.call_inputs();
        drop(on);
        let _next = hub.start_vocoder(Hear::plain(devs, true)).unwrap();
        hub.voice_blend().unwrap().set(VoiceBlend::Speech);
        let same_mix = hub.call_status();
        assert_eq!(same_mix.stream_id, last_review.stream_id);
        assert_eq!(same_mix.vocoder_mix, last_review.vocoder_mix);
        assert_eq!(same_mix.input_versions, last_review.input_versions);
        assert!(hub.unmute_reviewed_call(&last_review).is_err(), "approval followed an identical Vocoder restart");
        assert!(hub.unmute_from_inputs(&colored, prepared).is_err());
        assert!(hub.call_private());
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
        assert!(!hub.call_private());
    }

    #[test]
    fn instrument_only_bypasses_a_playing_loop_and_full_dry_mic() {
        use crate::{looper::LoopHear, vocoder::Hear};
        let hub = Arc::new(AudioHub::new());
        let (mic, mut mw) = fed_w("mic", &[0.625; 400]);
        let (synth, mut sw) = fed_w("synth", &[0.375; 400]);
        hub.insert(Role::Mic, mic.clone());
        hub.insert(Role::Synth, synth.clone());
        hub.set_call_private(true);
        let devs = devices(&[DEFAULT_DEVICE]);
        let looper = hub.start_looper(LoopHear {
            hear: Hear::plain(devs.clone(), false),
            level_db: Box::new(|| 0.),
            delay_ms: Box::new(|_| 0.),
        }).unwrap();
        let from = synth.instant_of(synth.written()).unwrap();
        looper.press(from).unwrap();
        looper.press(from + Duration::from_millis(400)).unwrap();
        for _ in 0..20 { sw.push(&[0.375; 20]); }
        for _ in 0..24 { sw.push(&[0.125; 20]); }
        let until = Instant::now() + Duration::from_secs(2);
        while !looper.track().last_seconds(0.48).iter().any(|s| *s > 0.3) {
            assert!(Instant::now() < until, "no audible layer on the ordinary bus");
            std::thread::sleep(Duration::from_millis(2));
        }
        let cfg = CallConfig { voice_mix: 1., ..config(DEFAULT_DEVICE) };
        hub.start_call(&cfg, devs).unwrap();
        let old = hub.call_output().unwrap();
        assert!(hub.call_status().loop_mix);
        let reservation = hub.private_instrument(&mic).unwrap();
        assert!(!hub.call_status().instrument_ready);
        let performance = reservation.bind_performance(|| true).unwrap();
        assert!(hub.send_instrument_only(&hub.call_status()).is_err());
        hub.check_call().unwrap();
        let review = hub.call_status();
        assert!(review.private && review.instrument_ready && review.instrument_only && !review.loop_mix);
        assert_eq!(review.direct_mic_gain, None);
        assert!(hub.unmute_reviewed_call(&review).is_err());
        let out = hub.call_output().unwrap();
        let mut mixer = out.mixer();
        assert_eq!(mixer.next(20), &[0.; 20]);
        hub.send_instrument_only(&review).unwrap();
        assert_eq!(old.mixer().next(20), &[0.; 20]);
        assert!(hub.sending_instrument());
        assert_eq!(mixer.next(20), &[0.; 20]);
        for n in 0..22 {
            mw.push(&[0.625; 20]);
            sw.push(&[0.125; 20]);
            let actual = mixer.next(20);
            assert_eq!(actual, if n < 13 { &[0.; 20] } else { &[0.125; 20] }, "block {n}");
        }
        hub.set_call_private(true);
        assert_eq!(mixer.next(20), &[0.; 20]);
        assert!(hub.send_instrument_only(&review).is_err(), "press survived a mute");
        hub.send_instrument_only(&hub.call_status()).unwrap();
        assert_eq!(mixer.next(20), &[0.; 20]);
        drop(performance);
        assert!(hub.call_private());
        assert!(hub.send_instrument_only(&review).is_err());
        drop(reservation);
        hub.check_call().unwrap();
        let ordinary = hub.call_status();
        assert!(ordinary.private && ordinary.loop_mix);
        assert_eq!(ordinary.direct_mic_gain, Some(1.));
        hub.unmute_reviewed_call(&ordinary).unwrap();
        assert_eq!(mixer.next(20), &[0.; 20]);
    }

    #[test]
    fn instrument_only_rechecks_a_callback_gap_during_approval() {
        let hub = Arc::new(AudioHub::new());
        let mic = fed("mic", &[0.4; 400]);
        hub.insert(Role::Mic, mic.clone());
        hub.insert(Role::Synth, fed("interface", &[0.125; 400]));
        hub.set_call_private(true);
        let reserve = hub.private_instrument(&mic).unwrap();
        let trigger = Arc::new(Mutex::new(None::<std::sync::Weak<Counters>>));
        let pending = trigger.clone();
        let _run = reserve.bind_performance(move || {
            // Inject one missed callback after liveness was checked, just
            // before the input lock grants the pending approval.
            if let Some(out) = lock(&pending).take().and_then(|c| c.upgrade()) {
                out.check_instrument_gap(STALL_AFTER + Duration::from_secs(1));
            }
            true
        }).unwrap();
        hub.start_call(&config(DEFAULT_DEVICE), devices(&[DEFAULT_DEVICE])).unwrap();
        let out = hub.call_output().unwrap();
        let reviewed = hub.call_status();
        assert!(reviewed.instrument_ready);
        *lock(&trigger) = Some(Arc::downgrade(&out.counters));
        assert!(hub.send_instrument_only(&reviewed).is_err());
        assert!(hub.call_private());
        assert_eq!(out.mixer().next(20), &[0.; 20]);
        assert!(hub.send_instrument_only(&reviewed).is_err());
        hub.send_instrument_only(&hub.call_status()).unwrap();
        assert!(hub.sending_instrument());
    }

    #[test]
    fn instrument_only_refuses_a_group_as_the_physical_return() {
        let hub = Arc::new(AudioHub::new());
        let mic = fed("USB Mic", &[0.5; 400]);
        hub.insert(Role::Mic, mic.clone());
        hub.insert(Role::Synth, fed("Aggregate Device", &[0.5; 400]));
        hub.set_call_private(true);
        let reserve = hub.private_instrument(&mic).unwrap();
        let _run = reserve.bind_performance(|| true).unwrap();
        hub.start_call(&config(DEFAULT_DEVICE), devices(&[DEFAULT_DEVICE])).unwrap();
        let status = hub.call_status();
        assert!(status.loop_note.is_some());
        assert!(!status.instrument_ready);
        assert!(hub.send_instrument_only(&status).is_err());
        assert_eq!(hub.call_output().unwrap().mixer().next(20), &[0.; 20]);
    }

    #[test]
    fn instrument_only_loses_permission_at_the_callback_boundary() {
        for cause in ["stop", "restore", "mic", "synth", "mic fault", "synth fault", "out fault", "gap", "reopen", "close", "device", "vocoder"] {
            let hub = Arc::new(AudioHub::new());
            let (mic, mut mw) = fed_w("mic", &[0.625; 400]);
            let (synth, mut sw) = fed_w("synth", &[0.375; 400]);
            hub.insert(Role::Mic, mic.clone());
            hub.insert(Role::Synth, synth);
            hub.set_call_private(true);
            let check = hub.private_instrument(&mic).unwrap();
            let active = Arc::new(AtomicBool::new(true));
            let running = active.clone();
            let performance = check.bind_performance(move || running.load(Ordering::SeqCst)).unwrap();
            let devs = devices(&[DEFAULT_DEVICE, "phones"]);
            hub.start_call(&config(DEFAULT_DEVICE), devs.clone()).unwrap();
            let reviewed = hub.call_status();
            let out = hub.call_output().unwrap();
            let mut mixer = out.mixer();
            hub.send_instrument_only(&reviewed).unwrap();
            assert_eq!(mixer.next(20), &[0.; 20], "private audio leaked");
            for _ in 0..18 {
                sw.push(&[0.125; 20]);
                mw.push(&[0.625; 20]);
                mixer.next(20);
            }
            sw.push(&[0.125; 20]);
            assert_eq!(mixer.next(20), &[0.125; 20]);
            let (file, _w) = HubInput::replay_voice("saved", SR);
            assert!(hub.try_swap_replay_mic(file).is_err());
            match cause {
                "stop" => active.store(false, Ordering::SeqCst),
                "restore" => drop(performance),
                "mic" => hub.insert(Role::Mic, fed("mic", &[0.7; 400])),
                "synth" => hub.insert(Role::Synth, fed("synth", &[0.7; 400])),
                "mic fault" => mw.stream_error(),
                "synth fault" => sw.stream_error(),
                "out fault" => out.counters.stream_error(),
                "gap" => out.counters.check_instrument_gap(out.opened.elapsed() + STALL_AFTER + Duration::from_millis(1)),
                "reopen" => { hub.reopen_call(&out).unwrap().unwrap(); }
                "close" => {
                    // A watcher can close between the last liveness check and
                    // publishing the approval under the input lock.
                    out.close();
                    out.counters.allow_review();
                }
                "device" => { hub.start_call(&config("phones"), devs).unwrap(); }
                "vocoder" => { hub.vocoder.generation.fetch_add(1, Ordering::SeqCst); }
                _ => unreachable!(),
            }
            sw.push(&[0.125; 20]);
            mw.push(&[0.625; 20]);
            assert_eq!(mixer.next(20), &[0.; 20], "{cause}");
            assert!(hub.call_private(), "{cause}");
            assert!(hub.send_instrument_only(&reviewed).is_err(), "{cause}");
            assert_eq!(hub.call_output().unwrap().mixer().next(20), &[0.; 20]);
        }
    }

    #[test]
    fn private_instrument_never_follows_the_call_loop_even_after_clear() {
        use crate::{looper::LoopHear, vocoder::Hear};
        let hub = Arc::new(AudioHub::new());
        let mic = fed("mic", &[0.8; 400]);
        let synth = fed("synth", &[0.125; 400]);
        hub.insert(Role::Mic, mic.clone());
        hub.insert(Role::Synth, synth.clone());
        hub.set_call_private(true);
        let devs = devices(&[DEFAULT_DEVICE]);
        let looper = hub.start_looper(LoopHear {
            hear: Hear::plain(devs, false),
            level_db: Box::new(|| 0.),
            delay_ms: Box::new(|_| 0.),
        }).unwrap();
        let guard = hub.private_instrument(&mic).unwrap();
        looper.press(Instant::now()).unwrap();
        assert!(Arc::ptr_eq(&hub.call_inputs().synth.unwrap(), looper.with_synth()));
        assert!(hub.instrument_return().is_some_and(|input| Arc::ptr_eq(&input, &synth)));
        drop(guard);
        looper.clear();
        // The loop bus remains attached even after the player clears the deck.
        assert!(Arc::ptr_eq(&hub.call_inputs().synth.unwrap(), looper.with_synth()));
        let _again = hub.private_instrument(&mic).unwrap();
        assert!(hub.call_private());
        assert!(hub.instrument_return().is_some_and(|input| Arc::ptr_eq(&input, &synth)));
    }

    #[test]
    fn private_instrument_rejects_mic_alias_saved_voice_and_live_mic_replacement() {
        let hub = Arc::new(AudioHub::new());
        let mic = fed("interface", &[0.8; 400]);
        hub.insert(Role::Mic, mic.clone());
        hub.insert(Role::Synth, fed("interface", &[0.125; 400]));
        hub.set_call_private(true);
        assert!(hub.private_instrument(&mic).is_err());
        hub.insert(Role::Synth, fed("synth", &[0.125; 400]));
        let (file, mut writer) = HubInput::replay_voice("saved", SR);
        writer.push(&[0.5; 400]);
        hub.insert(Role::Mic, file.clone());
        assert!(hub.private_instrument(&file).is_err());
        let fresh = fed("interface", &[0.8; 400]);
        hub.insert(Role::Mic, fresh.clone());
        let _guard = hub.private_instrument(&fresh).unwrap();
        assert!(hub.instrument_return().is_some());
        hub.insert(Role::Mic, fed("interface", &[0.8; 400]));
        assert!(hub.instrument_return().is_none() && hub.call_private());
    }

    #[test]
    fn private_instrument_excludes_direct_mic_and_stale_approvals_across_restore() {
        let hub = Arc::new(AudioHub::new());
        let mic = fed("mic", &[0.8; 400]);
        hub.insert(Role::Mic, mic.clone());
        hub.insert(Role::Synth, fed("interface", &[0.125; 400]));
        hub.set_call_private(true);
        let settings = CallConfig { voice_mix: 1., ..config(DEFAULT_DEVICE) };
        let devs = devices(&[DEFAULT_DEVICE]);
        hub.start_call(&settings, devs.clone()).unwrap();
        let before = hub.call_status();
        assert_eq!(before.direct_mic_gain, Some(1.));
        let guard = hub.private_instrument(&mic).unwrap();
        let during = hub.call_status();
        assert!(during.private_instrument && hub.private_instrument(&mic).is_err());
        assert!((hub.instrument_return().unwrap().level_dbfs(0.1) + 18.06).abs() < 0.1);
        hub.set_call_private(false);
        for review in [&before, &during] {
            assert!(hub.unmute_reviewed_call(review).is_err());
        }
        assert_eq!(hub.call_output().unwrap().mixer().next(20), &[0.; 20]);
        drop(guard);
        assert!(hub.call_private() && hub.instrument_return().is_none());
        for review in [&before, &during] {
            assert!(hub.unmute_reviewed_call(review).is_err());
        }
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
        assert!(hub.private_instrument(&mic).is_err() && !hub.call_private());
        hub.set_call_private(true);
        let _second = hub.private_instrument(&mic).unwrap();
        hub.stop_call("restart during performance");
        assert!(hub.call_status().private_instrument);
        hub.start_call(&settings, devs).unwrap();
        assert!(hub.unmute_reviewed_call(&hub.call_status()).is_err());
        hub.insert(Role::Synth, fed("interface", &[0.4; 400]));
        assert!(hub.instrument_return().is_none());
        assert_eq!(hub.call_output().unwrap().mixer().next(20), &[0.; 20]);
    }

    #[test]
    fn increasing_approved_mic_gain_silences_the_same_call_until_reviewed_again() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.25; 480]));
        hub.insert(Role::Mic, fed("mic", &[0.5; 480]));
        hub.set_call_private(true);
        let devs = devices(&[DEFAULT_DEVICE]);
        let adjust = |voice_mix, level| {
            hub.start_call(&CallConfig { voice_mix, level, ..config(DEFAULT_DEVICE) }, devs.clone()).unwrap();
        };
        adjust(0.5, 0.5);
        let first = hub.call_status();
        hub.unmute_reviewed_call(&first).unwrap();
        adjust(0.25, 0.5);
        adjust(1.0, 0.25);
        assert!(!hub.call_private(), "at or below the reviewed gain");
        adjust(1.0, 0.3);
        assert_eq!(first.stream_id, hub.call_status().stream_id);
        assert!(hub.call_private(), "the unchanged stream exceeded the reviewed mic gain");
        assert_eq!(hub.call_output().unwrap().mixer().next(10), &[0.; 10]);
        adjust(0.25, 0.5);
        assert!(hub.call_private(), "lowering the mix does not reinstate approval");
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
        adjust(0.5, 0.5);
        assert!(hub.call_private(), "the second approval had a lower limit");
    }

    #[test]
    fn private_check_binds_unmute_to_the_reviewed_stream_and_mix() {
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("synth", &[0.25; 400]));
        hub.insert(Role::Mic, fed("mic", &[0.5; 400]));
        hub.set_call_private(true);
        let devs = devices(&[DEFAULT_DEVICE]);
        let settings = CallConfig { voice_mix: 0.5, ..config(DEFAULT_DEVICE) };
        hub.start_call(&settings, devs.clone()).unwrap();
        let first = hub.call_status();
        let out = hub.call_output().unwrap();
        out.levels.set(0.8, 1.);
        assert!(hub.unmute_reviewed_call(&first).is_err());
        out.levels.set(0.5, 1.);
        // Same name, different input. Reject even before the watcher swaps outputs.
        hub.insert(Role::Mic, fed("mic", &[0.6; 400]));
        assert!(hub.unmute_reviewed_call(&first).is_err());
        assert!(hub.call_private());
        hub.check_call().unwrap();
        let second = hub.call_status();
        assert_ne!(first.stream_id, second.stream_id);
        assert!(hub.unmute_reviewed_call(&first).is_err());
        hub.unmute_reviewed_call(&second).unwrap();
        assert!(!hub.call_private());
        assert!(hub.call_output().unwrap().mixer().next(10).iter().all(|x| *x > 0.5));
        hub.stop_call("test restart");
        hub.start_call(&settings, devs).unwrap();
        assert!(hub.call_private());
        assert!(hub.unmute_reviewed_call(&second).is_err());
        assert_eq!(hub.call_output().unwrap().mixer().next(10), &[0.; 10]);
    }

    #[test]
    fn reviewed_private_vocoder_rejects_saved_voice_even_after_mic_returns() {
        use crate::vocoder::{Hear, VoiceBlend};
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("interface", &[0.2; 480]));
        let (file, mut w) = HubInput::replay_voice("clip", SR);
        w.push(&[0.3; 480]);
        hub.insert(Role::Mic, file.clone());
        let devs = devices(&[DEFAULT_DEVICE]);
        let _run = hub.start_vocoder_on(Hear::plain(devs.clone(), true), Some(file)).unwrap();
        hub.set_call_private(true);
        hub.start_call(&config(DEFAULT_DEVICE), devs).unwrap();
        hub.voice_blend().unwrap().set(VoiceBlend::Speech);
        for _ in 0..2 {
            let reviewed = hub.call_status();
            assert!(reviewed.vocoder_mix.is_some() && !reviewed.inputs_changed);
            assert!(hub.unmute_reviewed_call(&reviewed).is_err());
            assert!(reviewed.private_replay && hub.call_private());
            assert_eq!(hub.call_output().unwrap().mixer().next(10), &[0.; 10]);
            hub.insert(Role::Mic, fed("mic", &[0.2; 480]));
        }
    }

    #[test]
    fn replay_blocks_review_through_vocoder_handoffs_but_allows_reopen() {
        use crate::vocoder::Hear;
        let hub = Arc::new(AudioHub::new());
        let devs = devices(&[DEFAULT_DEVICE]);
        let hear = || Hear::plain(devs.clone(), false);
        hub.insert(Role::Synth, fed("interface", &[0.2; 480]));
        let mic = fed("replay of clip", &[0.3; 480]);
        hub.insert(Role::Mic, mic.clone());
        let _live = hub.start_vocoder(hear()).unwrap();
        hub.set_call_private(true);
        hub.start_call(&config(DEFAULT_DEVICE), devs.clone()).unwrap();
        let before = hub.call_status();
        assert!(!before.private_replay && before.vocoder_mix.is_some());

        // Mic changed while the old run still reads the physical input.
        let (file, _writer) = HubInput::replay_voice("clip", SR);
        hub.insert(Role::Mic, file.clone());
        let during = hub.call_status();
        assert!(during.private_replay && !during.inputs_changed);
        assert!(hub.unmute_reviewed_call(&before).is_err());
        assert!(hub.check_call().is_none());

        let _saved = hub.start_vocoder_on(hear(), Some(file)).unwrap();
        hub.insert(Role::Mic, mic);
        let switching = hub.call_status();
        assert!(switching.private_replay && switching.inputs_changed && switching.vocoder_mix.is_none());
        hub.check_call().unwrap();
        let attached = hub.call_status();
        assert_ne!(attached.stream_id, before.stream_id);
        assert!(attached.private_replay && !attached.inputs_changed && attached.vocoder_mix.is_some());
        let mut stale = attached.clone();
        stale.private_replay = false;
        assert!(hub.unmute_reviewed_call(&stale).is_err());
        hub.set_call_private(false);
        let public = hub.call_status();
        assert!(!public.private && !public.private_replay && public.vocoder_mix.is_some());

        hub.set_call_private(true);
        let _back = hub.start_vocoder(hear()).unwrap();
        hub.check_call().unwrap();
        let after = hub.call_status();
        assert!(!after.private_replay && !after.inputs_changed);
        hub.unmute_reviewed_call(&after).unwrap();
    }

    #[test]
    fn unmute_waits_for_vocoder_to_leave_the_old_live_inputs() {
        use crate::vocoder::Hear;
        for role in Role::ALL {
            let hub = Arc::new(AudioHub::new());
            hub.insert(Role::Synth, fed("interface", &[0.2; 480]));
            hub.insert(Role::Mic, fed("mic", &[0.3; 480]));
            let devs = devices(&[DEFAULT_DEVICE]);
            let _run = hub.start_vocoder(Hear::plain(devs.clone(), true)).unwrap();
            hub.set_call_private(true);
            hub.start_call(&config(DEFAULT_DEVICE), devs.clone()).unwrap();
            let before = hub.call_status();
            assert!(before.private && !before.inputs_changed);
            let name = hub.input(role).unwrap().device.clone();
            hub.insert(role, fed(&name, &[0.5; 480]));
            // The output still plays the same vocoder, which reads the old source.
            let during = hub.call_status();
            assert_eq!(before.stream_id, during.stream_id);
            assert!(hub.unmute_reviewed_call(&during).is_err(), "approved the old vocoder {role:?}");
            assert!(during.inputs_changed && hub.call_private());
            let _next = hub.start_vocoder(Hear::plain(devs.clone(), true)).unwrap();
            hub.check_call().unwrap();
            let after = hub.call_status();
            assert!(!after.inputs_changed && after.private);
            hub.unmute_reviewed_call(&after).unwrap();
            assert!(!hub.call_private());
        }
    }

    #[test]
    fn reviewed_vocoder_cannot_unmute_another_blend_on_the_same_stream() {
        use crate::vocoder::{Hear, VoiceBlend};
        let hub = Arc::new(AudioHub::new());
        hub.insert(Role::Synth, fed("interface", &[0.2; 480]));
        hub.insert(Role::Mic, fed("mic", &[0.3; 480]));
        let devs = devices(&[DEFAULT_DEVICE]);
        let _run = hub.start_vocoder(Hear::plain(devs.clone(), true)).unwrap();
        hub.set_call_private(true);
        hub.start_call(&config("PS-3300"), devs).unwrap();
        let blend = hub.voice_blend().unwrap();
        blend.set(VoiceBlend::SynthOnly);
        let synth_only = hub.call_status();
        assert!(synth_only.private && synth_only.vocoder_mix.is_some());
        blend.set(VoiceBlend::Speech);
        let speech = hub.call_status();
        assert_eq!(speech.stream_id, synth_only.stream_id);
        assert_eq!(speech.direct_mic_gain, None);
        assert!(hub.unmute_reviewed_call(&synth_only).is_err());
        assert!(hub.call_private());
        hub.vocoder_detail().unwrap().fetch_xor(true, Ordering::Relaxed);
        assert!(hub.unmute_reviewed_call(&speech).is_err());
        assert!(hub.call_private());
        hub.unmute_reviewed_call(&hub.call_status()).unwrap();
        assert!(!hub.call_private());
    }

    #[test]
    fn processed_permission_cannot_follow_a_reopen_to_raw_mic() {
        let hub = Arc::new(AudioHub::new());
        let input = fed(crate::vocoder::OUTPUT_NAME, &[0.25; 400]);
        hub.insert(Role::Synth, input.clone());
        hub.set_call_private(true);
        let devs = devices_in(Arc::new(Mutex::new(named(&[DEFAULT_DEVICE]))));
        hub.start_call(&config("PS-3300"), devs).unwrap();
        let old = hub.call_output().unwrap();
        let reviewed = hub.call_status();
        hub.unmute_reviewed_call(&reviewed).unwrap();
        assert!(!hub.call_private());
        assert!(old.mixer().next(10).iter().any(|x| *x > 0.));
        hub.set_call_private(true);
        assert!(old.status(None).private);
        hub.unmute_reviewed_call(&reviewed).unwrap();
        hub.insert(Role::Mic, fed("mic", &[0.5; 400]));
        hub.check_call().unwrap();
        assert!(hub.call_private() && old.status(None).private);
        assert!(hub.unmute_reviewed_call(&reviewed).is_err());
        assert_eq!(hub.call_output().unwrap().mixer().next(10), &[0.; 10]);
    }

    #[test]
    fn a_larger_output_block_after_a_stall_resyncs_to_a_full_block() {
        let (input, mut writer) = HubInput::synthetic("interface", 0, 48000);
        let mut feed = Feed::new(input);
        let counts = Counters::default();
        for _ in 0..8 { writer.push(&[0.25; 48]); }
        feed.pull(&mut [0.; 48], &counts);
        // After a 40 ms pause the host now asks for 512 frames per callback.
        for _ in 0..40 { writer.push(&[0.5; 48]); }
        let mut out = [0.; 512];
        for _ in 0..8 {
            feed.pull(&mut out, &counts);
            assert_eq!(counts.feed_counts(), (0, 1));
            assert!(out.iter().all(|&x| x == 0.5));
            writer.push(&[0.5; 512]);
        }
    }

    #[test]
    fn a_larger_callback_during_refill_does_not_play_a_fragment_and_starve_again() {
        let (input, mut writer) = HubInput::synthetic("interface", 0, 48000);
        let mut feed = Feed::new(input);
        let counters = Counters::default();
        for _ in 0..8 { writer.push(&[0.25; 48]); }
        for _ in 0..4 { feed.pull(&mut [0.; 48], &counters); }
        assert_eq!(counters.feed_counts(), (1, 0));
        let mut out = [1.; 512];
        for _ in 0..4 { writer.push(&[0.5; 48]); }
        feed.pull(&mut out, &counters);
        assert_eq!(counters.feed_counts(), (1, 0));
        assert!(out.iter().all(|&x| x == 0.));
        for _ in 0..8 { writer.push(&[0.75; 48]); }
        feed.pull(&mut out, &counters);
        assert_eq!(&out[..192], &[0.5; 192]);
        assert_eq!(&out[192..], &[0.75; 320]);
        assert_eq!(counters.feed_counts(), (1, 0));
    }

    #[test]
    fn independent_clocks_hold_lag_through_whole_input_blocks_and_one_output_stall() {
        for (block, frames) in [(128, 512), (512, 512), (128, 256), (256, 128)] {
            for ppm in [-500_i64, 500] {
                let (input, mut writer) = HubInput::synthetic("independent", 0, 48000);
                let packet = vec![0.25; block];
                for _ in 0..32 {
                    writer.push(&packet);
                }
                let mut feed = Feed::new(input);
                let counts = Counters::default();
                let mut out = vec![0.; frames];
                feed.pull(&mut out, &counts);
                let initial = feed.target();
                let mut phase = 0;
                // Advance two independent clocks in integer millionths of a frame.
                // Only complete input packets become readable, even near a deadline.
                for k in 0..12000 {
                    phase += frames as i64 * (1_000_000 + ppm);
                    if k == 6000 {
                        phase += 4800 * 1_000_000_i64;
                    }
                    while phase >= block as i64 * 1_000_000 {
                        phase -= block as i64 * 1_000_000;
                        writer.push(&packet);
                    }
                    feed.pull(&mut out, &counts);
                    assert_eq!(counts.feed_counts(), (0, u64::from(k >= 6000)),
                        "input {block}, output {frames}, {ppm} ppm, pull {k}");
                    assert!(out.iter().all(|&v| v == 0.25));
                }
                assert_eq!(feed.target(), initial);
                let nudges = counts.nudges.load(Ordering::Relaxed);
                // Allow a packet of phase uncertainty on each side of the stall.
                let drift = frames as u64 * 12000 * ppm.unsigned_abs() / 1_000_000;
                assert!(nudges > 0 && nudges <= drift + 2 * block as u64,
                    "{nudges} corrections for {drift} frames of drift at {block}/{frames}");
            }
        }
    }

    #[test]
    fn large_resampled_blocks_preserve_tone_and_phase_at_callback_boundaries() {
        for frames in [4094_usize, 4098] {
            let (input, mut writer) = HubInput::synthetic("mic", 0, 192000);
            let mut mic = RateFeed::new(input, 48000);
            let counts = Counters::default();
            let mut written = 0;
            let mut packet = |n| {
                let data: Vec<_> = (written..written + n).map(|i| {
                    let phase = std::f64::consts::TAU * 1000. * i as f64 / (frames as f64 * 48000. / 1024.);
                    0.25 * phase.sin() as f32
                }).collect();
                writer.push(&data);
                written += n;
            };
            let mut out = [0.; 1024];
            for _ in 0..40 { packet(128); }
            mic.pull(&mut out, &counts);
            let mut prev = out[1023];
            let mut cycles = 0_i32;
            for _ in 0..480 {
                packet(frames);
                mic.pull(&mut out, &counts);
                for &sample in &out {
                    assert!((sample - prev).abs() < 0.033);
                    cycles += i32::from(prev < 0. && sample >= 0.);
                    prev = sample;
                }
            }
            assert_eq!(counts.feed_counts(), (0, 0));
            assert_eq!(counts.nudges.load(Ordering::Relaxed), 0);
            assert!((cycles - 10240).abs() <= 1, "1 kHz over 10.24 s gave {cycles} cycles");
        }
    }

    #[test]
    fn resampled_mic_keeps_full_packets_across_clock_skew_and_output_stall() {
        for (input_rate, output_rate) in [(44100, 48000), (48000, 44100), (96000, 48000), (192000, 48000)] {
            for ppm in [-500_i64, 500] {
                let (input, mut writer) = HubInput::synthetic("mic", 0, input_rate);
                let block = 128;
                let packet = vec![0.25; block];
                for _ in 0..40 { writer.push(&packet); }
                let mut feed = RateFeed::new(input, output_rate);
                let counts = Counters::default();
                let mut out = [0.; 1024];
                feed.pull(&mut out, &counts);
                let mut phase = 0_i64;
                let packet_units = block as i64 * i64::from(output_rate) * 1_000_000;
                for k in 0..3000 {
                    let elapsed = if k == 1500 { output_rate / 10 } else { 0 } + out.len() as u32;
                    phase += i64::from(elapsed) * i64::from(input_rate) * (1_000_000 + ppm);
                    while phase >= packet_units {
                        phase -= packet_units;
                        writer.push(&packet);
                    }
                    feed.pull(&mut out, &counts);
                    assert_eq!(counts.feed_counts(), (0, u64::from(k >= 1500)),
                        "{input_rate} to {output_rate} at {ppm} ppm, pull {k}");
                    assert!(out.iter().all(|&v| v == 0.25));
                }
            }
        }
    }

    #[test]
    fn drift_correction_never_skips_the_last_available_frame() {
        let (input, mut writer) = HubInput::synthetic("interface", 0, 48000);
        let mut feed = Feed::new(input);
        let counts = Counters::default();
        for _ in 0..8 { writer.push(&[0.25; 48]); }
        feed.pull(&mut [0.; 48], &counts);
        // A fast producer builds a high average lag, then stops temporarily.
        for _ in 0..3 { writer.push(&[0.25; 48]); }
        for _ in 0..40 {
            writer.push(&[0.25; 48]);
            feed.pull(&mut [0.; 48], &counts);
        }
        let remaining = feed.input.written() - feed.pos.unwrap();
        assert!(feed.ema > (feed.target + feed.slack) as f64);
        let mut out = vec![0.; remaining as usize];
        feed.pull(&mut out, &counts);
        assert_eq!(counts.feed_counts(), (0, 0));
        assert!(out.iter().all(|&x| x == 0.25));
    }

    #[test]
    fn vocoder_resampler_accepts_independent_replay_bursts() {
        let (input, mut writer) = HubInput::synthetic("file", 0, 48000);
        for _ in 0..40 { writer.push(&[0.25; 48]); }
        let mut voice = RateFeed::for_vocoder(input, 192000);
        let counters = Counters::default();
        let mut out = [0.; 256];
        for _ in 0..6 {
            for _ in 0..12 { voice.pull(&mut out, &counters); }
            assert_eq!(out, [0.25; 256]);
            for _ in 0..16 { writer.push(&[0.25; 48]); }
        }
        assert_eq!(counters.feed_counts(), (0, 0));
    }

    #[test]
    fn stopped_vocoder_drains_once_then_plays_silence_until_replaced() {
        let (input, mut writer) = HubInput::synthetic(crate::vocoder::OUTPUT_NAME, 0, 1000);
        for _ in 0..8 { writer.push(&[0.25; 10]); }
        let mut feed = Feed::new(input.clone());
        let counts = Counters::default();
        let mut out = [0.; 10];
        feed.pull(&mut out, &counts);
        input.close();
        feed.pull(&mut out, &counts);
        assert_eq!(out[0], 0.25);
        feed.pull(&mut out, &counts);
        assert_eq!(out, [0.; 10]);
        feed.pull(&mut out, &counts);
        assert_eq!(out, [0.; 10]);
        assert_eq!(counts.drained_buffers.load(Ordering::Relaxed), 2);
        assert_eq!(counts.feed_counts(), (0, 0));
    }

    #[test]
    fn call_covers_a_36ms_vocoder_pause_without_delaying_the_monitor() {
        let (input, mut writer) = HubInput::synthetic(crate::vocoder::OUTPUT_NAME, 0, 192000);
        for _ in 0..48 { writer.push(&[0.125; 256]); }
        let make = |device| CallOutput::synthetic(device, input.clone(), None, Levels::new(0., 1.)).mixer();
        let mut call = make(DEFAULT_DEVICE);
        let mut local = make("phones");
        local.next(512);
        assert_eq!(local.synth.target(), 3072);
        for _ in 0..14 { assert_eq!(call.next(512), &[0.125; 512]); }
        for _ in 0..28 { writer.push(&[0.125; 256]); }
        assert_eq!(call.next(512), &[0.125; 512]);
        assert_eq!(call.counters.feed_counts(), (0, 0));
    }

    #[test]
    fn vocoder_absorbs_a_worker_pause_and_keeps_learned_lag_across_unmute() {
        let (input, mut writer) = HubInput::synthetic(crate::vocoder::OUTPUT_NAME, 0, 48000);
        for _ in 0..16 { writer.push(&[0.25; 128]); }
        let mut feed = Feed::new(input);
        let counters = Counters::default();
        let mut out = [0.; 128];
        for _ in 0..5 {
            feed.pull(&mut out, &counters);
            assert_eq!(out, [0.25; 128]);
        }
        assert_eq!(counters.underruns.load(Ordering::Relaxed), 0);
        for _ in 0..4 { feed.pull(&mut out, &counters); }
        let learned = feed.target();
        assert!(learned > 768);
        feed.reset();
        feed.pull(&mut out, &counters);
        assert_eq!(feed.target(), learned);
    }

    /// An input that stops: the feed plays what is left, then zeros, and counts an underrun; one
    /// far behind jumps back to its lag; a slow drift is held by one-sample nudges.
    #[test]
    fn a_feed_holds_its_lag_through_silence_and_drift() {
        let (input, mut w) = fed_w("synth", &[0.25; 100]);
        let counters = Counters::default();
        let mut f = Feed::new(input.clone());
        let mut out = vec![1.0; 10];
        f.pull(&mut out, &counters);
        let lag = f.target();
        assert_eq!(out, vec![0.25; 10]);
        for _ in 0..(lag / 10 + 2) {
            f.pull(&mut out, &counters);
        }
        assert!(counters.underruns.load(Ordering::Relaxed) >= 1);
        assert!(out.iter().all(|&x| x == 0.0), "silence once the input stops: {out:?}");
        assert!(f.target() > lag, "the lag grows after an underrun");

        w.push(&[0.5; 500]);
        f.pull(&mut out, &counters);
        assert_eq!(counters.resyncs.load(Ordering::Relaxed), 1, "far behind: one jump back");
        assert_eq!(out, vec![0.5; 10]);

        // The input runs 1% fast against the output: nudges, no underrun, no jump.
        let (under, resyncs) = (counters.underruns.load(Ordering::Relaxed), counters.resyncs.load(Ordering::Relaxed));
        for k in 0..400 {
            w.push(&[0.5; 10]);
            if k % 10 == 0 {
                w.push(&[0.5; 1]);
            }
            f.pull(&mut out, &counters);
        }
        assert!(counters.nudges.load(Ordering::Relaxed) > 0);
        assert_eq!((counters.underruns.load(Ordering::Relaxed), counters.resyncs.load(Ordering::Relaxed)), (under, resyncs));
        let behind = input.written() - f.pos.unwrap();
        assert!(behind.abs_diff(f.target()) <= 2 * f.slack + 11, "lag {behind} held near {}", f.target());
    }

    /// PS-3300 Call is the default; without it the refusal names the driver and the outputs there.
    /// Seen failing with the default left at the old third-party device name.
    /// Blocks that come unevenly around the output's buffer, and one gap: the feed runs dry once,
    /// rebuilds its lag, and runs on without running dry again. Seen failing with the refill off
    /// (an underrun resuming at once with no lag in hand): it ran dry on every short block after
    /// the gap, the loopback run's 31 underruns in 779 callbacks.
    #[test]
    fn after_an_underrun_the_feed_rebuilds_its_lag_and_does_not_run_dry_again() {
        let (input, mut w) = fed_w("synth", &[0.25; 100]);
        let counters = Counters::default();
        let mut f = Feed::new(input.clone());
        let mut out = vec![0.0; 10];
        let blocks = [6usize, 14, 7, 13, 10];
        for k in 0..300 {
            if !(100..106).contains(&k) {
                w.push(&vec![0.25; blocks[k % blocks.len()]]);
            }
            f.pull(&mut out, &counters);
        }
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        assert_eq!(get(&counters.underruns), 1, "one gap, one underrun");
        assert_eq!(get(&counters.resyncs), 0);
        assert_eq!(out, vec![0.25; 10], "playing again");
        let behind = input.written() - f.pos.unwrap();
        assert!(behind + f.slack >= f.target(), "the lag is rebuilt: {behind} against {}", f.target());
    }

    #[test]
    fn an_output_is_found_by_part_of_its_name_and_ps3300_call_by_default() {
        let list = named(&["MacBook Pro Speakers", "PS-3300 Call"]);
        assert_eq!(resolve_output(None, &list).unwrap(), "PS-3300 Call");
        assert_eq!(resolve_output(Some(" macbook "), &list).unwrap(), "MacBook Pro Speakers");
        let e = resolve_output(None, &list[..1]).unwrap_err();
        assert!(e.contains("no audio output named \"PS-3300 Call\"") && e.contains("driver") && e.contains("MacBook Pro Speakers"), "{e}");
        let e = resolve_output(Some("Zoom"), &list).unwrap_err();
        assert!(e.contains("no audio output matching \"Zoom\"") && !e.contains("driver"), "{e}");
    }

    /// Installed and listed, installed and not loaded, or missing; and the commands that install
    /// and remove it, which the window shows and this program never runs.
    #[test]
    fn the_driver_state_reads_the_bundle_and_the_device_list() {
        let call = named(&["MacBook Pro Speakers", "PS-3300 Call"]);
        assert_eq!(driver_state(true, &call), DriverState::Ready);
        assert_eq!(driver_state(false, &call), DriverState::Ready, "listed is enough");
        assert_eq!(driver_state(true, &call[..1]), DriverState::NotLoaded);
        assert_eq!(driver_state(false, &call[..1]), DriverState::Missing);
    }

    #[test]
    fn a_missing_driver_never_suggests_running_a_build_directory_as_root() {
        assert!(driver_commands(None).install.is_empty());
    }

    #[test]
    fn driver_installation_protects_the_bundle_before_restarting_audio() {
        let app = driver_commands(Some(std::path::Path::new("/Applications/Player's $App/PS3300Call.driver"))).install;
        let dest = format!("{HAL_DIR}/{DRIVER_BUNDLE}");
        assert!(app.starts_with("sudo /bin/sh -c '"));
        assert!(app.ends_with(r"' sh '/Applications/Player'\''s $App/PS3300Call.driver'"));
        assert!(!app.contains(&format!("rm -rf {dest}")));
        assert!(app.contains("codesign --verify --strict --all-architectures"));
        let c = driver_commands(None);
        assert!(c.install.is_empty());
        assert!(driver_commands(Some(std::path::Path::new("driver/build.sh"))).install.is_empty());
        assert_eq!(c.uninstall, format!("sudo sh -c 'rm -rf {dest} && killall coreaudiod'"));
        let script = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../driver/build.sh")).unwrap();
        assert!(script.contains("installed=\"$hal/PS3300Call.driver\"") && script.contains("bundle=\"$out/PS3300Call.driver\""));
        let manual = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/video-calls.md")).unwrap();
        assert!(manual.contains("first install") && script.contains("install-first.sh"));
    }

    /// A device at another rate is said. That it plays at one the device does not offer is heard on
    /// the driver itself: `measure_call_latency` with `PS3300_CALL_RATE`.
    #[test]
    fn a_device_at_another_rate_is_said() {
        assert_eq!(rate_note("PS-3300 Call", 48_000, Some(48_000)), None);
        assert_eq!(rate_note("Speakers", 96_000, None), None);
        let note = rate_note("PS-3300 Call", 192_000, Some(48_000)).unwrap();
        assert!(note.contains("runs at 48000 Hz") && note.contains("192000 Hz"), "{note}");
    }

    /// The feedback guard, at each place it stands. Seen failing with `feedback` and
    /// `call_feedback` returning None: the call output started on the mic's device, the switch
    /// put the call output's device in as the mic, and the watcher kept playing into it.
    #[test]
    fn the_call_output_never_plays_into_an_input_the_hub_reads() {
        let hub = Arc::new(AudioHub::new());
        let devs = devices(&["PS-3300 Call", "MacBook Pro Speakers"]);
        assert!(hub.start_call(&config("PS-3300"), devs.clone()).unwrap_err().contains("no synth input"));

        hub.insert(Role::Synth, fed("microAUDIO 722", &[0.0; 100]));
        hub.insert(Role::Mic, fed("PS-3300 Call", &[0.0; 100]));
        let why = hub.start_call(&config("PS-3300"), devs.clone()).unwrap_err();
        assert!(why.contains("PS-3300 Call is the hub's mic input"), "{why}");
        assert!(hub.call_output().is_none(), "nothing started");
        assert_eq!(hub.call_status().problem.as_deref(), Some(why.as_str()), "the refusal stays readable");

        hub.insert(Role::Mic, fed("MacBook Pro Microphone", &[0.0; 100]));
        hub.start_call(&config("PS-3300"), devs.clone()).unwrap();
        assert_eq!(hub.call_device().as_deref(), Some("PS-3300 Call"));

        let open = |_: Option<&str>, _: u16| Ok::<_, String>(fed("PS-3300 Call", &[0.0; 10]));
        let why = hub.switch(Role::Mic, Some((Some("PS-3300"), 0)), &open).err().unwrap();
        assert!(why.contains("call output's device"), "{why}");
        assert_eq!(hub.input(Role::Mic).unwrap().device, "MacBook Pro Microphone", "the mic stays as it was");

        // Put in some other way: the watcher's next look stops the output.
        hub.insert(Role::Synth, fed("PS-3300 Call", &[0.0; 10]));
        let did = hub.check_call().unwrap();
        assert!(did.contains("hub's synth input"), "{did}");
        assert!(hub.call_output().is_none());
        assert!(!hub.call_status().on && hub.call_status().problem.is_some());
    }

    /// A device that may hold others inside it is played to and read, with a warning in the answer
    /// and the status that names it; it goes when the device does. Single devices get none. Seen
    /// failing with `unseen_loop` returning None: the start's answer said nothing of the aggregate.
    #[test]
    fn a_device_that_may_hold_others_is_warned_about_and_not_refused() {
        let hub = Arc::new(AudioHub::new());
        let devs = devices(&["PS-3300 Call", "Multi-Output Device"]);
        hub.insert(Role::Synth, fed("microAUDIO 722", &[0.0; 100]));
        hub.insert(Role::Mic, fed("Aggregate Device", &[0.0; 100]));
        for again in 0..2 {
            let what = hub.start_call(&config("PS-3300"), devs.clone()).expect("a group is no proof of a loop");
            assert!(what.contains("the mic input Aggregate Device may hold other devices"), "start {again}: {what}");
        }
        assert!(hub.call_status().loop_note.is_some_and(|n| n.contains("Aggregate Device") && !n.contains("PS-3300 Call")));

        hub.insert(Role::Mic, fed("MacBook Pro Microphone", &[0.0; 100]));
        assert_eq!(hub.call_status().loop_note, None, "nothing to say of single devices");
        let what = hub.start_call(&config("PS-3300"), devs.clone()).unwrap();
        assert!(!what.contains("warning"), "{what}");

        let what = hub.start_call(&config("Multi-Output"), devs).unwrap();
        assert!(what.contains("the call output Multi-Output Device may hold"), "{what}");
        hub.stop_call("the test is over");
        assert_eq!(hub.call_status().loop_note, None);
    }

    /// The delay the call output adds, on this machine's devices. Run by hand:
    /// `cargo test -p ps3300-audio measure_call_latency -- --ignored --nocapture`.
    ///
    /// With `PS3300_CALL_LOOPBACK` naming an input that hears the output (PS-3300 Call is both),
    /// it is a loopback capture: a synthetic synth input clicks every half second at the real
    /// rate, the output plays it at level 1 to `PS3300_CALL_OUT` (default PS-3300 Call), and each
    /// click's time in the capture is taken from the time it entered the synth ring, both by the
    /// callback clock (`HubInput::instant_of`). The interface's own input delay comes before the
    /// ring and is not counted: the synth reaches it with or without the call output.
    ///
    /// Without it, it opens the real synth input (`PS3300_CALL_IN`, default the microAUDIO) and
    /// plays it at level 0, so nothing is heard, to `PS3300_CALL_OUT`, and reports the ring lag
    /// the output holds and the output's buffer size from its callback rate. Device buffers past
    /// the callback are not seen that way: cpal's macOS playback stamp is one buffer by
    /// assumption, not a measurement.
    #[test]
    #[ignore]
    fn measure_call_latency() {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let out_name = resolve_output(var("PS3300_CALL_OUT").as_deref(), &output_device_list()).unwrap();
        match var("PS3300_CALL_LOOPBACK") {
            None => {
                let synth = HubInput::open(Some(var("PS3300_CALL_IN").as_deref().unwrap_or("microAUDIO")), 0).unwrap();
                let out = CallOutput::open(&out_name, synth.clone(), None, Levels::new(0.0, 0.0)).unwrap();
                let (c0, t0) = (out.counters.callbacks.load(Ordering::Relaxed), Instant::now());
                let reads = 4 * var("PS3300_CALL_SECONDS").and_then(|s| s.parse::<usize>().ok()).unwrap_or(10).max(1);
                let mut lags = Vec::new();
                for _ in 0..reads {
                    std::thread::sleep(Duration::from_millis(250));
                    lags.push(out.status(None).buffered_ms);
                }
                let s = out.status(None);
                let per_callback = f64::from(s.sample_rate) * t0.elapsed().as_secs_f64() / (s.callbacks - c0) as f64;
                let st = synth.stats();
                lags.sort_by(f64::total_cmp);
                eprintln!(
                    "silent run, {} -> {} at {} Hz for {} s: ring lag median {:.2} ms (min {:.2}, max {:.2}) over {} reads; \
                     output buffer {:.0} frames ({:.2} ms) from {} callbacks; input block {} frames; underruns {}, nudges {}, resyncs {}",
                    synth.device,
                    s.device.as_deref().unwrap_or(""),
                    s.sample_rate,
                    reads / 4,
                    lags[reads / 2],
                    lags[0],
                    lags[reads - 1],
                    reads,
                    per_callback,
                    per_callback * 1000.0 / f64::from(s.sample_rate),
                    s.callbacks - c0,
                    st.samples_written / st.callbacks.max(1),
                    s.underruns,
                    s.nudges,
                    s.resyncs
                );
                out.close();
                synth.close();
            }
            Some(loop_in) => {
                let capture = HubInput::open(Some(&loop_in), 0).unwrap();
                let sr = capture.sample_rate;
                // PS3300_CALL_RATE feeds the output at another rate than the device's.
                let fed: u32 = var("PS3300_CALL_RATE").and_then(|s| s.parse().ok()).unwrap_or(sr);
                let (synth, mut w) = HubInput::synthetic("clicks", 0, fed);
                let out = CallOutput::open(&out_name, synth.clone(), None, Levels::new(0.0, 1.0)).unwrap();
                let period = u64::from(fed) / 2;
                let click = u64::from(fed / 1000);
                // PS3300_CALL_SECONDS sets the run (default 8); clicks are timed over its last
                // 55 s at most, inside the 60 s ring, and the counters cover all of it.
                let seconds: u64 = var("PS3300_CALL_SECONDS").and_then(|s| s.parse().ok()).unwrap_or(8);
                let start = Instant::now();
                let mut pushed = 0u64;
                let block = 64usize;
                let mut buf = vec![0.0f32; block];
                // Underruns after a 2 s start, and at the end of the feeding: the output runs dry
                // on purpose once the clicks stop, and the status is read after that.
                let dry = || out.counters.underruns.load(Ordering::Relaxed);
                let mut settled = None;
                // The longest wait between two pushes after the start: this thread stands in for
                // an input's callback, and a wait longer than the lag in hand runs the output dry.
                let (mut last, mut longest_gap) = (Instant::now(), Duration::ZERO);
                while start.elapsed() < Duration::from_secs(seconds) {
                    if settled.is_none() && start.elapsed() >= Duration::from_secs(2) {
                        settled = Some(dry());
                    }
                    if settled.is_some() {
                        longest_gap = longest_gap.max(last.elapsed());
                    }
                    last = Instant::now();
                    let due = (start.elapsed().as_secs_f64() * f64::from(fed)) as u64;
                    while pushed + block as u64 <= due {
                        for (i, x) in buf.iter_mut().enumerate() {
                            let k = pushed + i as u64;
                            *x = if k % period < click && k > period { 0.8 } else { 0.0 };
                        }
                        w.push(&buf);
                        pushed += block as u64;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                let fed_dry = dry();
                let (start_dry, run_dry) = (settled.unwrap_or(fed_dry), fed_dry - settled.unwrap_or(fed_dry));
                std::thread::sleep(Duration::from_millis(300));
                let end = capture.written();
                let mut got = Vec::new();
                let from = end.saturating_sub(u64::from(sr) * (seconds + 1).min(55));
                capture.read_into(from, end, &mut got).unwrap();
                let mut onsets = Vec::new();
                let mut quiet = 0usize;
                for (i, &x) in got.iter().enumerate() {
                    if x.abs() > 0.4 && quiet > 1000 {
                        onsets.push(from + i as u64);
                    }
                    quiet = if x.abs() > 0.4 { 0 } else { quiet + 1 };
                }
                let mut ms: Vec<f64> = onsets
                    .iter()
                    .filter_map(|&j| {
                        let heard = capture.instant_of(j)?;
                        // The click played nearest before it was heard.
                        let sent_at = (1..).map(|n| n * period).take_while(|&k| k < pushed).filter_map(|k| synth.instant_of(k).map(|t| (k, t))).filter(|(_, t)| *t <= heard).last()?;
                        Some(heard.duration_since(sent_at.1).as_secs_f64() * 1000.0)
                    })
                    .collect();
                ms.sort_by(f64::total_cmp);
                assert!(ms.len() >= 8, "only {} clicks heard on {loop_in}: {ms:?}", ms.len());
                eprintln!(
                    "loopback, clicks at {fed} Hz -> {out_name} -> {} at {sr} Hz for {seconds} s: {} clicks, delay median {:.2} ms, min {:.2}, max {:.2}; \
                     underruns {start_dry} in the first 2 s, {run_dry} after while fed, the feeder's longest wait {:.1} ms; \
                     output status after the feeding stopped {:?}",
                    capture.device,
                    ms.len(),
                    ms[ms.len() / 2],
                    ms[0],
                    ms[ms.len() - 1],
                    longest_gap.as_secs_f64() * 1000.0,
                    out.status(None)
                );
                out.close();
                capture.close();
            }
        }
    }

    /// Mid-run events: a switched input opens the output again on it with the same levels; a new
    /// level is taken with no restart; an output that stops asking for audio (coreaudiod
    /// restarting) opens again once its device is listed, and stops when it is not listed again
    /// in time; a stop ends the watcher's claim. Seen failing with the reopen off: the first
    /// stall stopped the output instead of opening it again.
    #[test]
    fn the_call_output_follows_switched_inputs_and_comes_back_after_a_restart() {
        let hub = Arc::new(AudioHub::new());
        let list = Arc::new(Mutex::new(named(&["PS-3300 Call"])));
        let devs = devices_in(list.clone());
        hub.insert(Role::Synth, fed("microAUDIO 722", &[0.0; 100]));
        hub.start_call(&CallConfig { device: None, voice_mix: 0.3, level: 0.9 }, devs.clone()).unwrap();
        let first = hub.call_output().unwrap();
        assert!(hub.check_call().is_none(), "nothing changed");

        hub.start_call(&CallConfig { device: None, voice_mix: 0.6, level: 0.5 }, devs.clone()).unwrap();
        assert!(Arc::ptr_eq(&first, &hub.call_output().unwrap()), "a level change keeps the stream");
        assert_eq!(first.levels().get(), (0.6, 0.5));

        hub.set_call_private(true);
        hub.insert(Role::Mic, fed("MacBook Pro Microphone", &[0.25; 400]));
        let did = hub.check_call().unwrap();
        assert!(did.contains("voice MacBook Pro Microphone"), "{did}");
        let second = hub.call_output().unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert!(hub.call_status().private, "switching inputs must preserve mute");
        assert_eq!(second.mixer().next(20), &[0.; 20]);
        assert_eq!(second.status(None).muted_buffers, 1);
        assert_eq!(second.levels().get(), (0.6, 0.5), "the levels carry over");

        // coreaudiod restarts: the stream errors and its callbacks stop; the device is gone for
        // two looks, then listed again, and the output opens on it with the same levels.
        second.counters().stream_error();
        std::thread::sleep(STALL_AFTER + Duration::from_millis(50));
        lock(&list).clear();
        assert!(hub.check_call().unwrap().contains("waiting for PS-3300 Call to come back (1 of"));
        assert!(hub.check_call().unwrap().contains("(2 of"));
        *lock(&list) = named(&["PS-3300 Call"]);
        let did = hub.check_call().unwrap();
        assert!(did.contains("back on PS-3300 Call"), "{did}");
        let third = hub.call_output().unwrap();
        assert!(!Arc::ptr_eq(&second, &third) && third.is_live());
        assert!(hub.call_status().private, "restarting must preserve mute");
        hub.set_call_private(false);
        assert!(!third.status(None).private);
        hub.set_call_private(true);
        assert!(third.status(None).private);
        assert_eq!(third.levels().get(), (0.6, 0.5), "the levels carry over a restart");
        assert!(hub.check_call().is_none(), "playing again");

        // Callbacks stop with no error and the device is never listed again: it stops, and says why.
        std::thread::sleep(STALL_AFTER + Duration::from_millis(50));
        lock(&list).clear();
        for _ in 1..RESTART_LOOKS {
            assert!(hub.check_call().unwrap().starts_with("waiting"));
        }
        let why = hub.check_call().unwrap();
        assert!(why.contains("was not listed again within 10 s"), "{why}");
        assert!(hub.call_output().is_none());
        assert_eq!(hub.call_status().problem.as_deref(), Some(why.as_str()));

        *lock(&list) = named(&["PS-3300 Call"]);
        hub.start_call(&config("PS-3300"), devs).unwrap();
        hub.stop_call("the setting turned off");
        assert!(hub.call_output().is_none() && hub.call_status().problem.is_none());
    }
}
