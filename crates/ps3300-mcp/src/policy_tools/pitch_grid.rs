//! Observe only the source samples available to this dispatch.
//! No waiting, prediction, second MIDI writer or catch-up policy ticks.
use super::{Duration, Instant, LiveVoice, LiveVoiceFrame, ReplayFeed, read_mic_window};
use ps3300_core::policy::{PitchBatch, PitchPoint};

mod fall;

const HZ: u64 = 200;
const STALE: Duration = Duration::from_millis(21);

pub(super) fn stale(age: Duration) -> bool {
    age > STALE
}

#[derive(Default, serde::Serialize)]
pub(super) struct Observer {
    observations: u64,
    repeated_polls: u64,
    discontinuities: u64,
    omitted: u64,
    max_batch: usize,
    max_work_us: u128,
    #[serde(skip)]
    batch_work_us: u128,
    #[serde(skip)]
    last: u64,
    #[serde(skip)]
    advanced: Option<(Instant, u64)>,
    #[serde(skip)]
    saw_source_end: bool,
    #[serde(skip)]
    points: Vec<PitchPoint>,
    #[serde(skip)]
    window: Vec<f32>,
    #[serde(skip)]
    fall: Option<fall::Tracker>,
}

impl Observer {
    pub(super) fn new(fall: bool) -> Self {
        Self { points: Vec::with_capacity(5), fall: fall.then(fall::Tracker::default), ..Self::default() }
    }

    // Only queried after a successful read. A repeated poll has zero points.
    pub(super) fn batch_timing(&self) -> (usize, u128) {
        (self.points.len(), self.batch_work_us)
    }

    /// A late wake can cross both the unread part of the file and its release
    /// tail. The feeder can be ahead of the reader, so never poll it at expiry.
    pub(super) fn at_deadline(&self) -> Option<String> {
        (!self.saw_source_end).then(|| "pitch grid replay stopped before reading the end of the source".into())
    }

    fn range(&mut self, end: u64, rate: u64, now: Instant) -> Result<(u64, u64, bool), &'static str> {
        let (at, prior) = self.advanced.unwrap_or((now, 0));
        let elapsed = now.saturating_duration_since(at);
        let delta = end.checked_sub(prior).ok_or("source clock reversed")?;
        let last = end * HZ / rate;
        if last == self.last && stale(elapsed) {
            return Err("source clock stopped");
        }
        if last > self.last || self.advanced.is_none() {
            self.advanced = Some((now, end));
        }
        let gap = stale(elapsed) || u128::from(delta) * 1000 > u128::from(rate) * STALE.as_millis();
        let mut first = self.last + 1;
        if gap && last >= first {
            self.discontinuities += 1;
            self.omitted += last - first;
            first = last;
        }
        self.last = last;
        Ok((first, last, gap))
    }

    pub(super) fn read(&mut self, feed: &ReplayFeed, reader: &LiveVoice, written: u64, now: Instant,
                       full: &LiveVoiceFrame, samples: &[f32]) -> Result<(PitchBatch<'_>, Option<u64>), &'static str> {
        let began = Instant::now();
        let rate = u64::from(feed.input.sample_rate);
        let start = feed.began.get().copied().unwrap_or(written);
        let end = written.saturating_sub(start);
        self.points.clear();
        let (first, last, gap) = self.range(end, rate, now)?;
        for step in first..=last {
            // Round each position separately, including at fractional rates.
            let stop = start + (step * rate).div_ceil(HZ);
            let frame;
            let point = if stop == written {
                full
            } else {
                // End at this exact 5 ms point. The full replay window usually
                // covers several earlier pitch windows, including start padding.
                // Fall back to the ring if the cached samples do not go back far enough.
                let prefix = usize::try_from(written - stop).ok()
                    .and_then(|age| samples.len().checked_sub(age));
                let pitch_samples = match prefix {
                    Some(n) if n >= reader.pitch_samples() => &samples[n - reader.pitch_samples()..n],
                    _ => {
                        if !read_mic_window(&feed.input, stop, reader.window_len() as u64, true, &mut self.window) {
                            return Err("source history unavailable");
                        }
                        &self.window[..]
                    }
                };
                frame = reader.read_pitch(pitch_samples);
                &frame
            };
            self.points.push(PitchPoint {
                step_5ms: step, level_dbfs: point.level_dbfs, midi: point.midi, hf_share: point.hf_share,
            });
        }
        // The successful full read covers [end - window_len, end). It can
        // include the last sample even between two 5 ms grid points. A read
        // wholly inside the padding cannot recover a missed tail.
        self.saw_source_end |= end >= feed.source_samples
            && end.saturating_sub(reader.window_len() as u64) < feed.source_samples;
        self.repeated_polls += u64::from(first > last);
        self.observations += self.points.len() as u64;
        self.max_batch = self.max_batch.max(self.points.len());
        let batch = PitchBatch { points: &self.points, gap };
        let step = self.fall.as_mut().and_then(|f| f.check(batch, end, samples));
        self.batch_work_us = began.elapsed().as_micros();
        self.max_work_us = self.max_work_us.max(self.batch_work_us);
        Ok((batch, step))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_pitch_points_match_separate_ring_reads_including_leading_silence() {
        use std::sync::{Arc, OnceLock, atomic::AtomicBool};
        // At 32 kHz the rounded FFT is wider than the pitch window.
        for rate in [22_050, 32_000, 44_100, 48_000, 96_000, 192_000] {
            let mut reader = LiveVoice::new(rate, -54.);
            reader.set_trim_db(-2.);
            let (input, mut writer) = ps3300_audio::HubInput::replay_voice("pitch-cache", rate);
            let samples: Vec<_> = (0..rate / 3).map(|i| {
                let t = i as f32 / rate as f32;
                0.25 * (t * (900. + 3200. * t)).sin()
            }).collect();
            let feed = ReplayFeed {
                play: Arc::new(AtomicBool::new(true)), input, began: Arc::new(OnceLock::from(7)),
                source_samples: samples.len() as u64 - 7,
            };
            writer.push(&samples);
            let start = Instant::now();
            let mut cached = Observer::new(false);
            let mut separate = Observer::new(false);
            let mut buf = Vec::new();
            let mut voiced = 0;
            for ms in (9..300).step_by(13) {
                let now = start + Duration::from_millis(ms);
                let written = 7 + ms * u64::from(rate) / 1000;
                assert!(read_mic_window(&feed.input, written, reader.window_len() as u64, true, &mut buf));
                let full = reader.read(&buf);
                let (actual, _) = cached.read(&feed, &reader, written, now, &full, &buf).unwrap();
                let (expected, _) = separate.read(&feed, &reader, written, now, &full, &[]).unwrap();
                assert!(!actual.gap && !expected.gap);
                assert_eq!(actual.points.len(), expected.points.len());
                for (a, b) in actual.points.iter().zip(expected.points) {
                    assert_eq!((a.step_5ms, a.level_dbfs, a.midi, a.hf_share),
                               (b.step_5ms, b.level_dbfs, b.midi, b.hf_share), "{rate} Hz at {ms} ms");
                    voiced += usize::from(a.midi.is_some());
                }
            }
            assert!(voiced > 30, "rate {rate}");
            assert!(cached.window.is_empty() && !separate.window.is_empty());
        }
    }

    #[test]
    fn deadline_uses_the_last_source_sample_in_a_successful_read() {
        use std::sync::{Arc, OnceLock, atomic::AtomicBool};
        let reader = LiveVoice::new(48_000, -54.);
        let (input, mut writer) = ps3300_audio::HubInput::replay_voice("grid-end", 48_000);
        let feed = ReplayFeed {
            play: Arc::new(AtomicBool::new(true)), input, began: Arc::new(OnceLock::from(96)),
            source_samples: 481,
        };
        let start = Instant::now();
        let end = 96 + feed.source_samples;
        let tail = end + reader.window_len() as u64;
        writer.push(&vec![0.; tail as usize]);
        let read = |grid: &mut Observer, written: u64, ms| {
            let mut buf = Vec::new();
            assert!(read_mic_window(&feed.input, written, reader.window_len() as u64, true, &mut buf));
            grid.read(&feed, &reader, written, start + Duration::from_millis(ms), &reader.read(&buf), &buf).unwrap();
        };
        let mut grid = Observer::new(false);
        read(&mut grid, end - 1, 10);
        assert_eq!(grid.batch_timing(), (2, grid.max_work_us));
        assert!(grid.at_deadline().is_some(), "the feeder ran ahead of the final read");
        read(&mut grid, end, 11);
        assert_eq!(grid.repeated_polls, 1);
        assert_eq!(grid.batch_timing().0, 0);
        assert!(grid.batch_timing().1 <= grid.max_work_us);
        assert_eq!(grid.at_deadline(), None);
        read(&mut grid, tail, 1000);
        assert_eq!(grid.at_deadline(), None);

        let mut jumped = Observer::new(false);
        read(&mut jumped, end - 1, 10);
        read(&mut jumped, tail, 1000);
        assert!(jumped.at_deadline().is_some(), "the last sample fell outside the window");
        let mut overlap = Observer::new(false);
        read(&mut overlap, tail - 1, 1000);
        assert_eq!(overlap.at_deadline(), None, "one source sample remains in the window");
    }

    #[test]
    fn observation_grid_is_independent_of_wake_phase_and_fractional_samples() {
        for rate in [22_050, 44_100, 48_000, 192_000] {
            for phase in 0..10 {
                let mut observer = Observer::new(false);
                let start = Instant::now();
                let mut observed = vec![];
                for ms in (phase..1000).step_by(10).chain([1000]) {
                    if (500..510).contains(&ms) { continue; }
                    let end = ms * rate / 1000;
                    let (first, last, gap) = observer.range(end, rate, start + Duration::from_millis(ms)).unwrap();
                    assert!(!gap);
                    for step in first..=last {
                        assert!((step * rate).div_ceil(HZ) <= end);
                        observed.push(step);
                    }
                }
                assert_eq!(observed, (1..=200).collect::<Vec<_>>());
                assert_eq!(observer.omitted, 0);
            }
        }
    }

    #[test]
    fn duplicated_reversed_and_stalled_input_cannot_advance_confirmation() {
        let mut grid = Observer::new(false);
        let start = Instant::now();
        let mut read = |sample, us| grid.range(sample, 48_000, start + Duration::from_micros(us));
        assert_eq!(read(480, 0), Ok((1, 2, false)));
        assert_eq!(read(480, 10_000), Ok((3, 2, false)));
        assert_eq!(read(479, 11_000), Err("source clock reversed"));
        assert_eq!(read(480, 21_000), Ok((3, 2, false)));
        assert_eq!(read(481, 21_001), Err("source clock stopped"));
    }

    #[test]
    fn stale_audio_or_host_stalls_discard_old_decisions() {
        for (sample, us, last) in [(1440, 23_242, 6), (1920, 10_000, 8)] {
            let mut grid = Observer::new(false);
            let start = Instant::now();
            assert_eq!(grid.range(480, 48_000, start), Ok((1, 2, false)));
            assert_eq!(grid.range(sample, 48_000, start + Duration::from_micros(us)), Ok((last, last, true)));
            assert_eq!((grid.discontinuities, grid.omitted), (1, last - 3));
        }
    }
}
