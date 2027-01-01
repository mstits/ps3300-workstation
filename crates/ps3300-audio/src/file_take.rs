//! Long takes written to disk while they record, for session recordings.
//!
//! A `Recorder` (`capture`) keeps its take in memory and stops at 300 s. A `FileTake` marks
//! where it starts in a hub input's ring, as a `Recorder` does, and a writer thread moves the
//! ring into a mono 32-bit float WAV every 50 ms, so a take can last as long as the disk allows,
//! up to the cap it is given. The samples go to a `.part` file beside the target, created only
//! if nothing has that name, whose header is rewritten every second so it reads as a WAV even if
//! the process ends; `stop` finalizes it and renames it onto the target, so a symlink or a link
//! put at the target is replaced, never written through (as `wav::write_mono` does).
//!
//! Samples the ring overwrote before the writer copied them are written as silence, so later
//! samples keep their times, and are counted as lost.

use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::consent::{Recording, Source};
use crate::hub::{HubInput, HubStats};

/// How often the writer thread moves the ring into the file.
const WRITE_EVERY: Duration = Duration::from_millis(50);
/// How often the file's header is brought up to date.
const HEADER_EVERY: Duration = Duration::from_secs(1);

type Wav = hound::WavWriter<BufWriter<std::fs::File>>;

/// What a stopped take wrote.
#[derive(Debug, Clone, PartialEq)]
pub struct FileTakeSummary {
    pub path: PathBuf,
    pub device: String,
    /// 0-based channel of the device.
    pub channel: u16,
    pub sample_rate: u32,
    pub samples: u64,
    /// Samples the ring overwrote before they were copied, written as silence.
    pub lost_samples: u64,
    /// The take reached its cap and wrote nothing after it.
    pub reached_cap: bool,
}

impl FileTakeSummary {
    pub fn seconds(&self) -> f64 {
        self.samples as f64 / f64::from(self.sample_rate.max(1))
    }
}

/// Counters the writer thread keeps and the owner reads.
#[derive(Debug, Default)]
struct Progress {
    written: AtomicU64,
    lost: AtomicU64,
    capped: AtomicBool,
    error: Mutex<Option<String>>,
}

pub struct FileTake {
    recording: Recording,
    input: Arc<HubInput>,
    /// Opened for this take only: closed when it stops.
    private: bool,
    started: Instant,
    progress: Arc<Progress>,
    stop: mpsc::Sender<()>,
    writer: JoinHandle<Result<(HubStats, HubStats), String>>,
    part: PathBuf,
    target: PathBuf,
    /// Keeps the hub from closing `input` before this take ends.
    _taking: Arc<()>,
}

/// Move what `input` wrote from `*next` up to `end` into `wav`.
fn write_step(input: &HubInput, wav: &mut Wav, next: &mut u64, end: u64, buf: &mut Vec<f32>, progress: &Progress) -> Result<(), String> {
    let to = input.written().min(end);
    while *next < to {
        buf.clear();
        let from = *next;
        match input.read_into(from, to, buf) {
            Ok(()) => *next = to,
            Err(lost) => {
                input.note_reader_overrun();
                let skip = lost.oldest.min(to) - from;
                buf.extend(std::iter::repeat_n(0.0, skip as usize));
                progress.lost.fetch_add(skip, Ordering::Relaxed);
                *next = from + skip;
            }
        }
        for s in buf.iter() {
            wav.write_sample(*s).map_err(|e| e.to_string())?;
        }
        progress.written.fetch_add(buf.len() as u64, Ordering::Relaxed);
    }
    if to >= end {
        progress.capped.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// A new `.part` file beside `target`.
fn part_path(target: &Path) -> Result<PathBuf, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = target.file_name().ok_or_else(|| format!("{}: not a file name", target.display()))?;
    let dir = target.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    Ok(dir.join(format!(".{}.{}-{n}.part", name.to_string_lossy(), std::process::id())))
}

impl FileTake {
    /// Record `input` into `target`, keeping at most `max_samples`. Returns once the input has
    /// delivered a buffer after the call (refused when none arrives within `timeout`) and the
    /// file is open. `private` closes the input when the take stops. `at` is the moment the first
    /// sample is taken, the same for every take that is to line up; `None` is now.
    pub fn start(input: Arc<HubInput>, private: bool, target: &Path, max_samples: u64, timeout: Duration, at: Option<Instant>, recording: Recording) -> Result<Self, String> {
        let refuse = |e: String| {
            if private {
                input.close();
            }
            Err(e)
        };
        if let Err(e) = recording.check() {
            return refuse(e);
        }
        let taking = input.taking();
        let before = input.written();
        if !input.wait_for_audio(before, timeout) {
            return refuse(format!("{} delivered no audio within {} ms", input.device, timeout.as_millis()));
        }
        let part = match part_path(target) {
            Ok(p) => p,
            Err(e) => return refuse(e),
        };
        let spec = hound::WavSpec { channels: 1, sample_rate: input.sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float };
        let opened = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|e| format!("{}: {e}", part.display()))
            .and_then(|file| {
                let stream = file.try_clone().map_err(|e| e.to_string())?;
                hound::WavWriter::new(BufWriter::new(stream), spec)
                    .map(|wav| (wav, file)).map_err(|e| format!("{}: {e}", part.display()))
            });
        let (mut wav, mut file) = match opened {
            Ok(w) => w,
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return refuse(e);
            }
        };
        let opened = input.stats();
        let start_index = at.and_then(|at| input.index_at(at)).unwrap_or(opened.samples_written);
        let started = input.instant_of(start_index).unwrap_or_else(Instant::now);
        let end = start_index.saturating_add(max_samples);
        let progress = Arc::new(Progress::default());
        let (stop, stop_rx) = mpsc::channel::<()>();
        let spawned = {
            let (input, progress) = (input.clone(), progress.clone());
            let recording = recording.clone();
            std::thread::Builder::new().name("ps3300-file-take".into()).spawn(move || {
                let (mut next, mut buf, mut header) = (start_index, Vec::new(), Instant::now());
                let result = loop {
                    let r = stop_rx.recv_timeout(WRITE_EVERY);
                    if let Err(e) = recording.check() {
                        break Err(e);
                    }
                    if let Err(e) = write_step(&input, &mut wav, &mut next, end, &mut buf, &progress) {
                        break Err(e);
                    }
                    if r != Err(RecvTimeoutError::Timeout) {
                        break Ok((opened, input.stats()));
                    }
                    if header.elapsed() >= HEADER_EVERY {
                        if let Err(e) = wav.flush() {
                            break Err(e.to_string());
                        }
                        header = Instant::now();
                    }
                };
                let result = result.and_then(|stats| {
                    wav.finalize().map_err(|e| e.to_string())?;
                    // A local recording may continue when its channel becomes the
                    // mic. Classify the finished samples before exposing the WAV.
                    let source = if recording.source == Source::Synth && input.was_microphone() {
                        Source::Microphone
                    } else {
                        recording.source
                    };
                    crate::wav::mark_source(&mut file, source).map_err(|e| e.to_string())?;
                    Ok(stats)
                });
                if let Err(e) = &result
                    && let Ok(mut slot) = progress.error.lock()
                {
                    *slot = Some(e.clone());
                }
                result
            })
        };
        let writer = match spawned {
            Ok(w) => w,
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                return refuse(format!("cannot start the take writer thread: {e}"));
            }
        };
        Ok(Self { recording, input, private, started, progress, stop, writer, part, target: target.to_path_buf(), _taking: taking })
    }

    /// The hub input this take reads.
    pub fn input(&self) -> &Arc<HubInput> {
        &self.input
    }

    /// When the first recorded sample was taken.
    pub fn started(&self) -> Instant {
        self.started
    }

    /// Samples written to the file so far. Rising between two reads is the proof it is writing.
    pub fn samples_written(&self) -> u64 {
        self.progress.written.load(Ordering::Relaxed)
    }

    /// Samples the ring overwrote before they were copied, so far.
    pub fn lost_samples(&self) -> u64 {
        self.progress.lost.load(Ordering::Relaxed)
    }

    /// Wait until the file holds at least one sample. False on timeout.
    pub fn wait_writing(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.samples_written() == 0 {
            if Instant::now() >= deadline || self.error().is_some() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// The take reached its cap.
    pub fn reached_cap(&self) -> bool {
        self.progress.capped.load(Ordering::Relaxed)
    }

    /// Why the writer stopped early, if it did.
    pub fn error(&self) -> Option<String> {
        self.progress.error.lock().ok().and_then(|e| e.clone())
    }

    /// Where the take is going while it records.
    pub fn part_path(&self) -> &Path {
        &self.part
    }

    /// Copy what is left, finalize the file and rename it onto the target. A take whose writer
    /// failed on the way (a full disk) is an error that says why, and what it wrote before that
    /// is kept on the target: its header was brought up to date every second.
    pub fn stop(self) -> Result<FileTakeSummary, String> {
        self.stop_with_input_stats().map(|(s, _, _)| s)
    }

    /// Like stop, with input counters at the opening sample selection and
    /// after the writer drained its last samples, before finalizing the file.
    /// For a shared start in the past, use the counters saved at that start.
    /// These are observations near each boundary, not per-sample timestamps.
    pub fn stop_with_input_stats(self) -> Result<(FileTakeSummary, HubStats, HubStats), String> {
        let _ = self.stop.send(());
        let written = self.writer.join().map_err(|_| "the take writer thread panicked".to_string()).and_then(|r| r);
        if self.private {
            self.input.close();
        }
        // A revoked recording must never be promoted by partial take recovery.
        if let Err(e) = self.recording.check() {
            std::fs::remove_file(&self.part).map_err(|io| format!("{e}. Could not discard the partial recording ({io})"))?;
            return Err(e);
        }
        if let Err(e) = &written
            && self.progress.written.load(Ordering::Relaxed) > 0
            && std::fs::rename(&self.part, &self.target).is_ok()
        {
            return Err(format!("{e}; what it wrote before that is kept in {}", self.target.display()));
        }
        let renamed = written.and_then(|stats| std::fs::rename(&self.part, &self.target).map(|()| stats).map_err(|e| format!("{}: {e}", self.target.display())));
        let (opened, drained) = renamed.inspect_err(|_| {
            let _ = std::fs::remove_file(&self.part);
        })?;
        if self.recording.source == Source::Microphone {
            tracing::info!("saved microphone stem to {}", self.target.display());
        }
        let summary = FileTakeSummary {
            path: self.target,
            device: self.input.device.clone(),
            channel: self.input.channel,
            sample_rate: self.input.sample_rate,
            samples: self.progress.written.load(Ordering::Relaxed),
            lost_samples: self.progress.lost.load(Ordering::Relaxed),
            reached_cap: self.progress.capped.load(Ordering::Relaxed),
        };
        Ok((summary, opened, drained))
    }

    /// Stop the take and keep nothing of it, however its writer ended. The target is left alone:
    /// only `stop` puts anything there. An error says which file could not be removed.
    pub fn discard(self) -> Result<(), String> {
        let _ = self.stop.send(());
        let _ = self.writer.join();
        if self.private {
            self.input.close();
        }
        std::fs::remove_file(&self.part).map_err(|e| format!("{} was not removed: {e}", self.part.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Writer;
    use crate::wav;

    const SR: u32 = 1000;

    /// A folder no other call in this process gets: `ps3300_core::test_dir::fresh`, which this crate
    /// is not built on.
    fn dir(tag: &str) -> PathBuf {
        static MADE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nth = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("ps3300-file-take-{tag}-{}-{nth}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Seen failing with the count left out of the name.
    #[test]
    fn two_folders_of_one_tag_differ() {
        let (first, second) = (dir("twice"), dir("twice"));
        assert_ne!(first, second);
        for d in [first, second] {
            std::fs::remove_dir_all(d).unwrap();
        }
    }

    /// Start a take on a synthetic input, feeding one buffer so the start sees audio arrive.
    fn start(input: &Arc<HubInput>, w: &mut Writer, target: &Path, max: u64) -> FileTake {
        let (input, target) = (input.clone(), target.to_path_buf());
        let starting = std::thread::spawn(move || FileTake::start(input, false, &target, max, Duration::from_secs(2), None, Recording::local(Source::Synth)));
        while !starting.is_finished() {
            w.push(&[-1.0; 10]);
            std::thread::sleep(Duration::from_millis(2));
        }
        starting.join().unwrap().unwrap()
    }

    #[test]
    fn the_stop_counters_include_the_final_buffer_and_keep_prior_errors_separate() {
        let d = dir("input-times");
        let (input, mut w) = HubInput::synthetic("synth", 0, SR);
        w.stream_error();
        let t = start(&input, &mut w, &d.join("take.wav"), 10 * u64::from(SR));
        w.push_timed(&[0.1; 10], Duration::ZERO);
        w.stream_error();
        w.push_timed(&[0.1; 10], Duration::from_millis(30));
        let (summary, opened, drained) = t.stop_with_input_stats().unwrap();
        w.stream_error();
        assert_eq!((opened.stream_errors, drained.stream_errors), (1, 2));
        assert_eq!(drained.dropped_frames - opened.dropped_frames, 20);
        assert_eq!(summary.samples, drained.samples_written - opened.samples_written);
        assert_eq!(summary.lost_samples, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn local_synth_take_retains_a_microphone_assignment_made_after_start() {
        let d = dir("late-mic");
        for private in [false, true] {
            let target = d.join(if private { "shared.wav" } else { "separate.wav" });
            let (input, mut writer) = HubInput::synthetic("interface", 0, SR);
            let take = start(&input, &mut writer, &target, u64::from(SR));
            if private {
                input.mark_private();
            }
            writer.push(&[0.25; 100]);
            take.stop().unwrap();
            assert_eq!(wav::file_source(&target), if private { Source::Microphone } else { Source::Synth });
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_take_streams_to_a_wav_that_reads_back_sample_for_sample() {
        let d = dir("stream");
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let target = d.join("synth.wav");
        let take = start(&input, &mut w, &target, 1_000_000);
        let ramp: Vec<f32> = (0..2500).map(|i| i as f32 / 2500.0).collect();
        w.push(&ramp);
        assert!(take.wait_writing(Duration::from_secs(2)), "the writer writes");
        assert!(!target.exists(), "the target appears only at stop");
        std::thread::sleep(Duration::from_millis(150));
        let s = take.stop().unwrap();
        let (back, sr) = wav::read_mono(&target, None).unwrap();
        // The start helper's last -1.0 buffers can land after the take's first index.
        let lead = back.iter().take_while(|&&v| v == -1.0).count();
        assert_eq!((s.samples, s.lost_samples, s.reached_cap), (2500 + lead as u64, 0, false));
        assert_eq!((back[lead..].to_vec(), sr), (ramp, SR));
        assert!(std::fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".part")), "no part file left");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_take_stops_at_its_cap() {
        let d = dir("cap");
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let target = d.join("capped.wav");
        let take = start(&input, &mut w, &target, 300);
        w.push(&[0.5; 1000]);
        std::thread::sleep(Duration::from_millis(150));
        assert!(take.reached_cap());
        let s = take.stop().unwrap();
        assert_eq!((s.samples, s.reached_cap), (300, true));
        assert_eq!(wav::read_mono(&target, None).unwrap().0.len(), 300);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_put_at_the_target_is_replaced_not_written_through() {
        let d = dir("link");
        let victim = d.join("victim.wav");
        std::fs::write(&victim, b"keep").unwrap();
        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let target = d.join("take.wav");
        let take = start(&input, &mut w, &target, 1_000_000);
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        w.push(&[0.25; 200]);
        std::thread::sleep(Duration::from_millis(120));
        take.stop().unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert!(!std::fs::symlink_metadata(&target).unwrap().file_type().is_symlink());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_input_that_delivers_nothing_is_refused_and_leaves_no_file() {
        let d = dir("silent");
        let (input, _w) = HubInput::synthetic("synthetic", 0, SR);
        let err = FileTake::start(input, false, &d.join("x.wav"), 100, Duration::from_millis(50), None, Recording::local(Source::Synth)).err().unwrap();
        assert!(err.contains("delivered no audio"), "{err}");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Two takes given one moment hold the same sound from the same sample, though one starts
    /// 200 ms after the other and their inputs had been open for different times.
    #[test]
    fn takes_given_one_moment_begin_together() {
        let d = dir("together");
        let epoch = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        // Both hear one ramp of time; the second opened 300 ms later.
        let feed = |after: u64, name: &str| {
            let (input, mut w) = HubInput::synthetic(name, 0, SR);
            let stop = stop.clone();
            let h = std::thread::spawn(move || {
                let mut next = after;
                while !stop.load(Ordering::SeqCst) {
                    let now = epoch.elapsed().as_millis() as u64;
                    if now >= next + 10 {
                        let x: Vec<f32> = (next..next + 10).map(|ms| ms as f32 / 10_000.0).collect();
                        w.push_timed(&x, Duration::from_millis(next - after));
                        next += 10;
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            });
            (input, h)
        };
        let ((a, ha), (b, hb)) = (feed(0, "synth"), feed(300, "mic"));
        assert!(b.wait_for_audio(50, Duration::from_secs(3)));
        let at = Some(Instant::now());
        let first = FileTake::start(a, false, &d.join("a.wav"), 1_000_000, Duration::from_secs(2), at, Recording::local(Source::Synth)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let second = FileTake::start(b, false, &d.join("b.wav"), 1_000_000, Duration::from_secs(2), at, Recording::local(Source::Synth)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        first.stop().unwrap();
        second.stop().unwrap();
        stop.store(true, Ordering::SeqCst);
        ha.join().unwrap();
        hb.join().unwrap();
        let start = |f: &str| wav::read_mono(&d.join(f), None).unwrap().0[0] * 10_000.0;
        // A block of 10 ms is stamped up to a few ms late by this feeder's own sleep.
        assert!((start("a.wav") - start("b.wav")).abs() <= 8.0, "{} and {} ms", start("a.wav"), start("b.wav"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A take into `d`/x.wav whose writer wrote 300 samples and then failed, on a private input.
    fn failed_take(d: &Path) -> (FileTake, PathBuf) {
        let (input, _w) = HubInput::synthetic("synthetic", 0, SR);
        let (part, target) = (d.join(".x.part"), d.join("x.wav"));
        wav::write_mono(&part, &[0.5; 300], SR).unwrap();
        let progress = Arc::new(Progress::default());
        progress.written.store(300, Ordering::Relaxed);
        let (stop, _rx) = mpsc::channel();
        let writer = std::thread::spawn(|| Err("no space left on device".to_string()));
        let _taking = input.taking();
        (FileTake { recording: Recording::local(Source::Synth), input, private: true, started: Instant::now(), progress, stop, writer, part, target: target.clone(), _taking }, target)
    }

    /// A discarded take leaves no file, one whose writer failed included, closes a private input,
    /// and leaves a file someone else put at its target alone. Seen failing with `discard` made of
    /// `stop` and a remove of what it returned: x.wav was left.
    #[test]
    fn a_discarded_take_leaves_nothing() {
        let d = dir("discard");
        let left = || std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name()).collect::<Vec<_>>();
        let (take, target) = failed_take(&d);
        let input = take.input().clone();
        take.discard().unwrap();
        assert!(left().is_empty(), "{:?}", left());
        assert!(!input.is_open());

        let (input, mut w) = HubInput::synthetic("synthetic", 0, SR);
        let take = start(&input, &mut w, &target, 1_000_000);
        std::fs::write(&target, b"keep").unwrap();
        take.discard().unwrap();
        assert_eq!((left().len(), std::fs::read(&target).unwrap()), (1, b"keep".to_vec()));
        assert!(input.is_open(), "the hub's own input stays open");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A writer that fails part way (a full disk) is an error, and what it wrote is kept.
    #[test]
    fn a_take_whose_writer_fails_keeps_what_it_wrote() {
        let d = dir("full");
        let (take, target) = failed_take(&d);
        let e = take.stop().unwrap_err();
        assert!(e.contains("no space left") && e.contains("is kept in"), "{e}");
        assert_eq!(wav::read_mono(&target, None).unwrap().0.len(), 300);
        let _ = std::fs::remove_dir_all(&d);
    }
}
