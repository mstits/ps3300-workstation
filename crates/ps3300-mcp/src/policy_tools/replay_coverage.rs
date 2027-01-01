//! File samples actually present in successful voice reads. The feeder can
//! stall while the policy meets every deadline, or catch up before the next
//! read. A complete saved file says nothing about those intermediate reads.
use super::{LiveVoice, ReplayFeed, ReplayWindow};

/// Each successful read has the same end for all features. Anything
/// between the previous end and this feature's start is lost for good.
#[derive(Default, serde::Serialize)]
struct Feature {
    window_samples: u64,
    uncovered_samples: u64,
    first_uncovered_sample: Option<u64>,
}

impl Feature {
    fn gap(&mut self, through: u64, next_start: u64) {
        if next_start > through {
            self.first_uncovered_sample.get_or_insert(through);
            self.uncovered_samples += next_start - through;
        }
    }
}

#[derive(Default, serde::Serialize)]
pub(super) struct Coverage {
    source_samples: u64,
    sample_rate: u32,
    source_windows: u64,
    covered_samples: u64,
    uncovered_samples: u64,
    first_uncovered_sample: Option<u64>,
    repeated_windows: u64,
    first_repeated_read: Option<u64>,
    unavailable_windows: u64,
    first_unavailable_read: Option<u64>,
    level: Feature,
    spectrum: Feature,
    #[serde(skip)]
    through: u64,
    #[serde(skip)]
    previous_end: Option<u64>,
}

impl Coverage {
    pub(super) fn new(feed: &ReplayFeed, reader: &LiveVoice) -> Self {
        let (level, spectrum) = reader.level_and_spectrum_samples();
        Self {
            source_samples: feed.source_samples,
            sample_rate: feed.input.sample_rate,
            level: Feature { window_samples: level as u64, ..Default::default() },
            spectrum: Feature { window_samples: spectrum as u64, ..Default::default() },
            ..Self::default()
        }
    }

    pub(super) fn observe(&mut self, read: u64, window: ReplayWindow) {
        let Some(sample) = window.sample else { return };
        // Only the original file can count. Two distinct padded reads may
        // overlap its last sample without repeating the feeder position.
        let end = sample + 1;
        let start = end.saturating_sub(window.window_samples);
        let stop = end.min(self.source_samples);
        if start >= stop {
            return;
        }
        if window.source_in_window.is_none() {
            self.unavailable_windows += 1;
            self.first_unavailable_read.get_or_insert(read);
            self.previous_end = None;
            return;
        }
        self.source_windows += 1;
        if self.previous_end.replace(end) == Some(end) {
            self.repeated_windows += 1;
            self.first_repeated_read.get_or_insert(read);
        }
        // This one input advances monotonically with a fixed reader window.
        // Count the union of file ranges, never the overlap twice.
        if start > self.through {
            self.first_uncovered_sample.get_or_insert(self.through);
        }
        for feature in [&mut self.level, &mut self.spectrum] {
            // Clip after subtracting. A padded read can cover the end of
            // the file in pitch history but miss it in the newest samples.
            let width = feature.window_samples.min(window.window_samples);
            feature.gap(self.through, end.saturating_sub(width).min(stop));
        }
        self.covered_samples += stop.saturating_sub(self.through.max(start));
        self.through = self.through.max(stop);
    }

    pub(super) fn finish(&mut self) {
        self.level.gap(self.through, self.source_samples);
        self.spectrum.gap(self.through, self.source_samples);
        self.uncovered_samples = self.source_samples - self.covered_samples;
        if self.through < self.source_samples {
            self.first_uncovered_sample.get_or_insert(self.through);
        }
    }
}
