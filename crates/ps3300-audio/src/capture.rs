//! Takes recorded from an input of the audio hub (`hub`).
//!
//! A `Recorder` marks where its take starts in the input's ring, and a copy
//! thread moves the ring into the take every 20 ms, so a take can run past
//! the 60 s rewind (up to `MAX_SECONDS`). `Recorder::start` reuses the hub's
//! open input when it matches, and opens one otherwise; an input opened this
//! way stays in the hub as its synth input when it is the microAUDIO, the
//! synth slot is empty or stalled and the settings wish for that device and
//! channel (`AudioHub::found_or_opened`). It returns once the
//! input has delivered a buffer after the call, and `started()` is the moment
//! the take's first sample was taken, so note times measured against it line
//! up with the recording.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use crate::hub::{PREFERRED_INPUT, input_devices};
use crate::hub::{AudioHub, HubInput, HubStats, OPEN_TIMEOUT};

/// The longest take a recorder keeps.
pub const MAX_SECONDS: u32 = 300;
/// How often the copy thread moves the ring into the take.
const COPY_EVERY: Duration = Duration::from_millis(20);

#[derive(Debug, Clone)]
pub struct Recording {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub device: String,
    pub channel: u16,
}

/// The take so far and the next ring index to copy into it.
struct Take {
    samples: Vec<f32>,
    next: u64,
    padded: bool,
}

pub struct Recorder {
    input: Arc<HubInput>,
    /// Opened for this take only: closed when it stops.
    private: bool,
    baseline: HubStats,
    start_index: u64,
    end_index: u64,
    started: Instant,
    take: Arc<Mutex<Take>>,
    stop: mpsc::Sender<()>,
    copier: JoinHandle<()>,
    pub device: String,
    pub sample_rate: u32,
    /// Keeps the hub from closing `input` before this take ends.
    _taking: Arc<()>,
}

/// Copy what `input` wrote since `take.next` into the take, up to `end`.
/// Samples the ring overwrote before they were copied become silence, so
/// later samples keep their times, and count as a reader overrun.
fn copy_step(input: &HubInput, take: &Mutex<Take>, end: u64) {
    let to = input.written().min(end);
    let Ok(mut t) = take.lock() else { return };
    while t.next < to {
        let from = t.next;
        match input.read_into(from, to, &mut t.samples) {
            Ok(()) => t.next = to,
            Err(lost) => {
                t.padded = true;
                input.note_reader_overrun();
                let skip = lost.oldest.min(to) - from;
                t.samples.extend(std::iter::repeat_n(0.0, skip as usize));
                t.next = from + skip;
            }
        }
    }
}

impl Recorder {
    /// Record `channel` (0-based) of the input whose name contains `device_hint`, or of the
    /// microAUDIO with none given ([`HubInput::open`]), through the process-wide hub.
    pub fn start(device_hint: Option<&str>, channel: u16) -> Result<Self, String> {
        Self::start_with(&AudioHub::global(), device_hint, channel, HubInput::open)
    }

    /// `start` through `hub`, opening a new input with `open` when the hub has none to reuse. The
    /// new input becomes the hub's synth input only when it is the synth's interface (its name
    /// contains `PREFERRED_INPUT`) and the synth slot is empty or not live: a take from a
    /// microphone stays private and is closed when it stops, so the level guard and `capture_last`
    /// never take it for the synth.
    fn start_with(
        hub: &AudioHub,
        device_hint: Option<&str>,
        channel: u16,
        open: impl FnOnce(Option<&str>, u16) -> Result<Arc<HubInput>, String>,
    ) -> Result<Self, String> {
        if let Some(input) = hub.find(device_hint, channel) {
            match Self::on_input(input, false) {
                Ok(r) => return Ok(r),
                Err(e) => tracing::warn!("hub input stalled ({e}); opening it again"),
            }
        }
        let (input, private) = hub.found_or_opened(device_hint, channel, open)?;
        Self::on_input(input, private)
    }

    /// Record from `input`. `private` closes the input when the take stops.
    pub fn on_input(input: Arc<HubInput>, private: bool) -> Result<Self, String> {
        Self::on_input_within(input, private, OPEN_TIMEOUT)
    }

    /// `on_input`, refusing when no buffer arrives within `timeout`.
    pub fn on_input_within(input: Arc<HubInput>, private: bool, timeout: Duration) -> Result<Self, String> {
        let before = input.written();
        let max = u64::from(input.sample_rate) * u64::from(MAX_SECONDS);
        Self::begin(input, before, private, max, timeout)
    }

    /// The take starts after the first buffer past sample `before` arrives
    /// (within `timeout`), and keeps at most `max_samples`.
    fn begin(input: Arc<HubInput>, before: u64, private: bool, max_samples: u64, timeout: Duration) -> Result<Self, String> {
        let taking = input.taking();
        if !input.wait_for_audio(before, timeout) {
            if private {
                input.close();
            }
            return Err(format!("{} delivered no audio within {} ms", input.device, timeout.as_millis()));
        }
        let baseline = input.stats();
        let start_index = baseline.samples_written;
        let started = input.instant_of(start_index).unwrap_or_else(Instant::now);
        let sample_rate = input.sample_rate;
        let end_index = start_index + max_samples;
        let take = Arc::new(Mutex::new(Take { samples: Vec::with_capacity(sample_rate as usize * 30), next: start_index, padded: false }));
        let (stop, stop_rx) = mpsc::channel::<()>();
        let copier = {
            let (input, take) = (input.clone(), take.clone());
            std::thread::Builder::new()
                .name("ps3300-take-copy".into())
                .spawn(move || {
                    loop {
                        let r = stop_rx.recv_timeout(COPY_EVERY);
                        copy_step(&input, &take, end_index);
                        if r != Err(RecvTimeoutError::Timeout) {
                            break;
                        }
                    }
                })
                .map_err(|e| format!("cannot start the take copy thread: {e}"))?
        };
        let device = input.device.clone();
        Ok(Self { input, private, baseline, start_index, end_index, started, take, stop, copier, device, sample_rate, _taking: taking })
    }

    /// The hub input this take reads.
    pub fn input(&self) -> &Arc<HubInput> {
        &self.input
    }

    /// When the first recorded sample was taken.
    pub fn started(&self) -> Instant {
        self.started
    }

    /// Seconds into the recording at `t`.
    pub fn seconds_at(&self, t: Instant) -> f32 {
        t.saturating_duration_since(self.started).as_secs_f32()
    }

    /// Samples recorded so far. Rising between two reads is the proof the recorder is writing.
    pub fn samples_recorded(&self) -> usize {
        (self.input.written().min(self.end_index) - self.start_index) as usize
    }

    /// A copy of what was recorded between `from_s` and `to_s`, while recording goes on.
    pub fn span(&self, from_s: f32, to_s: f32) -> Vec<f32> {
        let sr = f64::from(self.sample_rate);
        let end = self.input.written().min(self.end_index);
        let at = |s: f32| self.start_index + (f64::from(s.max(0.0)) * sr).round() as u64;
        let a = at(from_s).min(end);
        let b = at(to_s).clamp(a, end);
        let mut out = Vec::new();
        if self.input.read_into(a, b, &mut out).is_ok() {
            return out;
        }
        // Older than the ring: the take holds it.
        let Ok(t) = self.take.lock() else { return out };
        let i = ((a - self.start_index) as usize).min(t.samples.len());
        let j = ((b - self.start_index) as usize).clamp(i, t.samples.len());
        t.samples[i..j].to_vec()
    }

    /// Reject a discontinuity during pre-roll before a measurement plays.
    /// The stream counters are shared. Only this copy's padding invalidates
    /// this take, even if another reader fell behind on the same input.
    pub fn check_continuity(&self) -> Result<(), String> {
        Self::check(&self.input, self.baseline, &self.take)
    }

    fn check(input: &HubInput, baseline: HubStats, take: &Mutex<Take>) -> Result<(), String> {
        let now = input.stats();
        if now.dropped_callbacks != baseline.dropped_callbacks
            || now.dropped_frames != baseline.dropped_frames
            || now.stream_errors != baseline.stream_errors
        {
            return Err(format!("Audio interrupted on {}. Check the input in Monitor and retry the measurement.", input.device));
        }
        let take = take.lock().map_err(|_| "Take copy failed.")?;
        if take.padded {
            return Err("Audio lost while copying this take. Reduce system load and retry the measurement.".into());
        }
        if take.samples.iter().any(|sample| !sample.is_finite()) {
            return Err("Invalid audio samples. Check the input before measuring again.".into());
        }
        Ok(())
    }

    /// Ordinary recordings retain the best available audio, including silence
    /// inserted to keep time when the copy thread fell behind.
    pub fn stop(self) -> Result<Recording, String> {
        self.finish(false)
    }

    /// Measurements cannot use missing samples as evidence about the instrument.
    pub fn stop_measurement(self) -> Result<Recording, String> {
        self.finish(true)
    }

    fn finish(self, strict: bool) -> Result<Recording, String> {
        let _ = self.stop.send(());
        let joined = self.copier.join();
        let continuity = if strict {
            Self::check(&self.input, self.baseline, &self.take)
        } else {
            Ok(())
        };
        if self.private {
            self.input.close();
        }
        joined.map_err(|_| "take copy thread panicked".to_string())?;
        continuity?;
        let samples = self.take.lock().map(|mut t| std::mem::take(&mut t.samples)).unwrap_or_default();
        Ok(Recording { samples, sample_rate: self.sample_rate, device: self.device, channel: self.input.channel })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::{Role, Writer};

    const SR: u32 = 1000;

    /// A recorder on the hub's microphone, one on an input opened for it alone, and a take to a file.
    /// Seen failing with only the hub's own inputs looked at: the one opened alone is missing.
    #[test]
    fn every_way_of_recording_an_input_is_seen_and_let_go() {
        use crate::hub::{being_recorded, tests::feed};
        let hub = AudioHub::new();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let open = |name: &str| {
            let (input, w) = HubInput::synthetic(name, 0, SR);
            (input, feed(w, SR, 0.1, stop.clone()))
        };
        let ((mic, a), (alone, b), (filed, c)) = (open("Mic"), open("Alone"), open("Filed"));
        hub.insert(Role::Mic, mic.clone());
        let read = |i: &Arc<HubInput>| being_recorded().iter().any(|r| Arc::ptr_eq(r, i));
        assert!(![&mic, &alone, &filed].into_iter().any(read), "open is not recorded");
        let on_mic = Recorder::on_input(mic.clone(), false).unwrap();
        let own = Recorder::start_with(&hub, Some("Alone"), 0, |_, _| Ok(alone.clone())).unwrap();
        let path = std::env::temp_dir().join(format!("ps3300-being-recorded-{}.wav", std::process::id()));
        let local = crate::consent::Recording::local(crate::consent::Source::Synth);
        let file = crate::FileTake::start(filed.clone(), false, &path, 1000, Duration::from_secs(5), None, local).unwrap();
        assert_eq!([&mic, &alone, &filed].map(read), [true; 3], "microphone, opened alone, to a file");
        on_mic.stop().unwrap();
        assert_eq!([&mic, &alone, &filed].map(read), [false, true, true]);
        drop(own);
        file.discard().unwrap();
        assert_eq!([&mic, &alone, &filed].map(read), [false; 3]);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        [a, b, c].into_iter().for_each(|t| drop(t.join()));
    }

    /// A synthetic input with `n` samples already written, value = index.
    fn input_with(n: u64) -> (Arc<HubInput>, Writer) {
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let v: Vec<f32> = (0..n).map(|i| i as f32).collect();
        w.push(&v);
        (input, w)
    }

    /// Start a recorder on `input` keeping at most `max` samples, feeding one
    /// buffer so the start sees audio arrive.
    fn start_capped(input: &Arc<HubInput>, w: &mut Writer, first: &[f32], max: u64) -> Recorder {
        let before = input.written();
        let input = input.clone();
        let starting = std::thread::spawn(move || Recorder::begin(input, before, false, max, OPEN_TIMEOUT));
        w.push(first);
        starting.join().unwrap().unwrap()
    }

    fn start(input: &Arc<HubInput>, w: &mut Writer, first: &[f32]) -> Recorder {
        start_capped(input, w, first, u64::from(SR * MAX_SECONDS))
    }

    #[test]
    fn measurement_rejects_new_gaps_and_preserves_ordinary_recordings() {
        let (input, mut w) = input_with(10);
        w.stream_error();
        let rec = start(&input, &mut w, &[0.; 10]);
        input.note_reader_overrun(); // another copier
        assert!(rec.check_continuity().is_ok());
        w.push_timed(&[0.; 10], Duration::ZERO);
        w.push_timed(&[0.; 10], Duration::from_millis(50));
        assert!(input.stats().dropped_frames > 0);
        assert!(rec.stop_measurement().unwrap_err().contains("Audio interrupted"));
        let fresh = start(&input, &mut w, &[0.; 10]);
        w.push(&[0.25; 10]);
        assert_eq!(fresh.stop_measurement().unwrap().samples, [0.25; 10]);
        let ordinary = start(&input, &mut w, &[0.; 10]);
        w.stream_error();
        w.push(&[0.5; 10]);
        assert_eq!(ordinary.stop().unwrap().samples, [0.5; 10]);
    }

    #[test]
    fn measurement_refuses_nonfinite_samples_even_after_the_meter_recovers() {
        let (input, mut w) = input_with(10);
        let rec = start(&input, &mut w, &[0.; 10]);
        w.push(&[f32::NAN]);
        w.push(&[0.; 500]);
        assert!(input.level_reading(0.1).is_some());
        assert!(rec.stop_measurement().unwrap_err().contains("Invalid audio samples"));
    }

    #[test]
    fn measurement_rejects_a_stream_error_after_preflight_and_closes_private_input() {
        let (input, w) = input_with(10);
        let rec = Recorder::begin(input.clone(), 0, true, 100, OPEN_TIMEOUT).unwrap();
        assert!(rec.check_continuity().is_ok());
        w.stream_error();
        assert!(rec.stop_measurement().is_err());
        assert!(!input.is_open());
    }

    #[test]
    fn a_take_starts_after_the_buffer_that_shows_the_input_is_live() {
        let (input, mut w) = input_with(500);
        let rec = start(&input, &mut w, &[-1.0; 100]);
        assert_eq!(rec.samples_recorded(), 0, "audio already in the rewind is not part of the take");
        let ramp: Vec<f32> = (0..2000).map(|i| i as f32).collect();
        w.push(&ramp);
        assert_eq!(rec.samples_recorded(), 2000);
        assert_eq!(rec.span(0.5, 0.503), [500.0, 501.0, 502.0]);
        assert_eq!(rec.span(1.9, 5.0).len(), 100, "a span is clamped to what was recorded");
        let r = rec.stop().unwrap();
        assert_eq!(r.samples, ramp);
        assert_eq!((r.sample_rate, r.device.as_str(), r.channel), (SR, "synthetic", 0));
        assert!(input.is_open(), "a hub input stays open after the take");
    }

    #[test]
    fn the_start_time_is_when_the_first_sample_of_the_take_was_taken() {
        let (input, mut w) = input_with(0);
        let before = Instant::now();
        let rec = start(&input, &mut w, &[0.0; 10]);
        let after = Instant::now();
        assert!(rec.started() >= before && rec.started() <= after);
        let t = rec.started() + Duration::from_millis(1500);
        assert!((rec.seconds_at(t) - 1.5).abs() < 1e-6);
        assert_eq!(rec.seconds_at(before - Duration::from_secs(1)), 0.0);
    }

    #[test]
    fn a_take_longer_than_the_rewind_is_kept_whole() {
        let (input, mut w) = input_with(0);
        let rec = start(&input, &mut w, &[0.0; 1]);
        // 90 s at 1 kHz, paced so the copy thread keeps up: 3 s per 20 ms copy.
        let mut i = 0u32;
        for _ in 0..30 {
            let chunk: Vec<f32> = (i..i + 3000).map(|k| k as f32).collect();
            w.push(&chunk);
            i += 3000;
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(rec.span(1.0, 1.002), [1000.0, 1001.0], "a span older than the ring comes from the take");
        let r = rec.stop().unwrap();
        assert_eq!(r.samples.len(), 90_000);
        assert!(r.samples.iter().enumerate().all(|(k, v)| *v == k as f32));
        assert_eq!(input.stats().reader_overruns, 0);
    }

    /// A copy that falls more than the ring behind loses samples. They come
    /// back as silence, so later samples keep their times, and the hub counts it.
    #[test]
    fn a_copy_that_falls_behind_counts_an_overrun_and_keeps_time() {
        let ring = u64::from(SR) * 62;
        let (input, _w) = input_with(ring + 5000);
        let take = Mutex::new(Take { samples: Vec::new(), next: 0, padded: false });
        copy_step(&input, &take, u64::MAX);
        let t = take.lock().unwrap();
        assert!(t.padded);
        assert_eq!(t.samples.len() as u64, ring + 5000, "lost samples are filled, not skipped");
        assert!(t.samples[..5000].iter().all(|v| *v == 0.0));
        assert_eq!(t.samples[5000], 5000.0);
        assert_eq!(*t.samples.last().unwrap(), (ring + 4999) as f32);
        assert_eq!(input.stats().reader_overruns, 1);
        assert_eq!(input.stats().overruns, 1);
    }

    #[test]
    fn a_silent_input_is_refused_and_the_take_stops_at_the_cap() {
        let (input, _w) = input_with(10);
        let t0 = Instant::now();
        let e = Recorder::on_input(input, false).err().unwrap();
        assert!(e.contains("delivered no audio") && t0.elapsed() >= OPEN_TIMEOUT, "{e}");

        let (input, mut w) = input_with(0);
        let rec = start_capped(&input, &mut w, &[0.0; 1], 50);
        w.push(&[1.0; 80]);
        assert_eq!(rec.samples_recorded(), 50);
        assert_eq!(rec.stop().unwrap().samples.len(), 50);

        let (input, _w) = input_with(10);
        let t0 = Instant::now();
        let e = Recorder::on_input_within(input, false, Duration::from_millis(200)).err().unwrap();
        assert!(e.contains("within 200 ms") && t0.elapsed() < Duration::from_secs(1), "{e}");
    }

    /// An input opened for a take; a thread feeds it so the take can start.
    fn opened(name: &str) -> Arc<HubInput> {
        let (input, mut w) = HubInput::synthetic(name, 0, SR);
        w.push(&[0.0; 10]);
        std::thread::spawn(move || {
            for _ in 0..200 {
                w.push(&[0.0; 10]);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        input
    }

    #[test]
    fn only_the_synth_interface_is_kept_as_the_hub_synth_input() {
        let hub = AudioHub::new();
        // A take named at a microphone, with no synth input open.
        let rec = Recorder::start_with(&hub, Some("MacBook"), 0, |_, _| Ok(opened("MacBook Pro Microphone"))).unwrap();
        assert!(hub.input(Role::Synth).is_none(), "the mic is not the synth");
        let mic = rec.input().clone();
        rec.stop().unwrap();
        assert!(!mic.is_open(), "a private input closes with its take");

        let rec = Recorder::start_with(&hub, None, 0, |_, _| Ok(opened("microAUDIO 722"))).unwrap();
        let synth = hub.input(Role::Synth).expect("the interface is kept");
        assert!(Arc::ptr_eq(&synth, rec.input()));
        rec.stop().unwrap();
        assert!(synth.is_open(), "the hub's input stays open after the take");
    }
}
