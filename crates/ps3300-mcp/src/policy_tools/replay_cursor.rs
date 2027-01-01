//! Fake feeder comparison only. Real replay keeps the actual latest sample.
//! No waiting or history repair. A missed deadline must remain visible.
use super::*;

#[test]
fn short_features_can_miss_a_burst_even_when_the_long_voice_reader_sees_it() {
    let reader = LiveVoice::new(48_000, -54.);
    let trial = |ends: &[u64]| {
        let (input, mut writer) = HubInput::replay_voice("features", 48_000);
        let feed = ReplayFeed {
            play: Arc::new(AtomicBool::new(true)), input, began: Arc::new(OnceLock::from(0)),
            source_samples: 2100,
        };
        let mut timing = ReadTiming {
            replay_coverage: Some(replay_coverage::Coverage::new(&feed, &reader)),
            ..Default::default()
        };
        let mut data = Vec::new();
        let mut detected = (false, false);
        let start = Instant::now();
        let n = reader.window_len() as u64;
        for &end in ends {
            // A short transient just after the first read, lost when the feeder jumps ahead.
            let block: Vec<f32> = (feed.input.written()..end).map(|p| if (1000..1060).contains(&p) { 0.25 } else { 0. }).collect();
            writer.push(&block);
            assert!(read_mic_window(&feed.input, end, n, true, &mut data));
            let (frame, bands) = reader.read_with_bands(&data, &[[3000., 7899.]]);
            detected.0 |= frame.level_dbfs > -90.;
            detected.1 |= bands[0] > -90.;
            let due = start + tick() * timing.reads as u32;
            timing.replay_windows(&mut None, || feed.window(end, n, true, 0, 0));
            timing.observe_read([due; 4], 0, None, None);
        }
        assert_eq!(timing.skip_events, 0);
        let coverage = timing.replay_coverage.as_mut().unwrap();
        coverage.finish();
        let report = json!(coverage);
        assert_eq!(report["uncovered_samples"], 0);
        assert_eq!(report["repeated_windows"], 0);
        (report, detected)
    };
    let (miss, silent) = trial(&[1000, 2100]);
    assert_eq!(silent, (false, false));
    let (hit, audible) = trial(&[480, 1000, 1480, 1950, 2100]);
    assert_eq!(audible, (true, true));
    // At 48 kHz the RMS reads 960 samples. The FFT rounds up to 1024.
    assert_eq!(miss["level"]["uncovered_samples"], 180);
    assert_eq!(miss["spectrum"]["uncovered_samples"], 76);
    assert_eq!(miss["level"]["first_uncovered_sample"], 0);
    assert_eq!(miss["spectrum"]["first_uncovered_sample"], 1000);
    for name in ["level", "spectrum"] {
        assert_eq!(hit[name]["uncovered_samples"], 0);
        assert!(hit[name]["first_uncovered_sample"].is_null());
    }
    let (tail, _) = trial(&[480, 960, 1440, 1920, 3000]);
    assert_eq!(tail["level"]["uncovered_samples"], 120);
    assert_eq!(tail["spectrum"]["uncovered_samples"], 56);
    let (past, _) = trial(&[480, 960, 1440, 1920, 3600]);
    assert_eq!(past["level"]["uncovered_samples"], 180);
    assert_eq!(past["spectrum"]["uncovered_samples"], 180);
    assert_eq!(past["spectrum"]["first_uncovered_sample"], 1920);
}

#[test]
fn replay_coverage_distinguishes_stale_input_from_unread_audio_without_a_timer_skip() {
    // Feeder positions in samples. The controller stays silent, so a content
    // comparison would incorrectly call every fresh block a repeat.
    let simulate = |steps: &[(u64, bool)]| {
        let (input, mut writer) = HubInput::replay_voice("coverage", 48_000);
        let feed = ReplayFeed {
            play: Arc::new(AtomicBool::new(true)),
            input,
            began: Arc::new(OnceLock::from(5)),
            source_samples: 12,
        };
        let mut timing = ReadTiming {
            replay_coverage: Some(replay_coverage::Coverage::new(&feed, &LiveVoice::new(48_000, -54.))),
            ..Default::default()
        };
        let mut data = Vec::new();
        let start = Instant::now();
        for &(at, available) in steps {
            writer.push(&vec![0.; (at - feed.input.written()) as usize]);
            let ok = available && read_mic_window(&feed.input, at, 4, true, &mut data);
            assert_eq!(ok, available);
            let due = start + tick() * timing.reads as u32;
            timing.replay_windows(&mut None, || feed.window(at, 4, ok, 0, 0));
            timing.observe_read([due; 4], 0, None, None);
        }
        timing.replay_coverage.as_mut().unwrap().finish();
        assert_eq!(timing.skip_events, 0);
        json!(timing)["replay_coverage"].clone()
    };
    let clean = simulate(&[(5,true), (8,true), (12,true), (16,true), (18,true), (20,true), (21,true)]);
    assert_eq!(clean["covered_samples"], 12);
    assert_eq!(clean["source_windows"], 5);
    assert_eq!(clean["repeated_windows"], 0, "tail overlap differs from an unchanged head");
    assert!(clean["first_uncovered_sample"].is_null());
    let gap = simulate(&[(5,true), (9,true), (9,true), (10,false), (16,true), (17,true)]);
    assert_eq!((gap["covered_samples"].as_u64(), gap["uncovered_samples"].as_u64()), (Some(9), Some(3)));
    assert_eq!(gap["first_uncovered_sample"], 4);
    assert_eq!(gap["repeated_windows"], 1);
    assert_eq!(gap["first_repeated_read"], 3);
    assert_eq!(gap["unavailable_windows"], 1);
    assert_eq!(gap["first_unavailable_read"], 4);
    let stop = simulate(&[(8,true)]);
    assert_eq!(stop["uncovered_samples"], 9);
    assert_eq!(stop["first_uncovered_sample"], 3);
    let recovered = simulate(&[(9,true), (10,false), (13,true), (17,true)]);
    assert_eq!(recovered["uncovered_samples"], 0);
    assert_eq!(recovered["unavailable_windows"], 1);
}

// Place zero ends half a tick into the file. Use the grid place, including
// missed ones, and round once per window. Never advance into future data.
fn end(mic: &HubInput, first: u64, place: u64) -> Option<u64> {
    let ms = place.checked_mul(10)?.checked_add(5)?;
    let at = first.checked_add(ms.checked_mul(u64::from(mic.sample_rate))? / 1000)?;
    (at <= mic.written()).then_some(at)
}

#[test]
fn file_positions_ignore_feeder_jitter_and_keep_the_opening_and_tail() {
    let source: Vec<f32> = (1..=3_001).map(|v| v as f32 / 4096.).collect();
    let play = |pre: usize, leads: &[usize]| {
        let (mic, mut w) = HubInput::replay_voice("cursor", 48_000);
        w.push(&vec![0.; pre]);
        let mut all = source.clone();
        all.resize(48 * 150, 0.);
        let mut last = 0;
        let mut frames = Vec::new();
        for k in 0..12 {
            let available = (10 * k + leads[k % leads.len()]) * 48;
            w.push(&all[last..available]);
            last = available;
            let at = end(&mic, pre as u64, k as u64).unwrap();
            let mut data = Vec::new();
            assert!(read_mic_window(&mic, at, 960, true, &mut data));
            assert_eq!(data.len(), 960);
            frames.push(data);
        }
        frames
    };
    let a = play(48, &[7, 8]);
    let b = play(7_200, &[11, 12, 9, 10]);
    assert!(a == b, "changing the feeder head changed the windows");
    assert_eq!(&a[0][..720], &[0.; 720]);
    assert_eq!(&a[0][720..], &source[..240]);
    assert_eq!(&a[6][..841], &source[2160..]);
    assert_eq!(&a[6][841..], &[0.; 119]);
    assert!(a[8..].iter().flatten().all(|x| *x == 0.));
}

#[test]
fn a_short_feed_cannot_provide_a_partial_window_or_substitute_another_place() {
    let (mic, mut w) = HubInput::replay_voice("late", 44_100);
    w.push(&[0.; 220]);
    let mut data = Vec::new();
    assert!(!read_mic_window(&mic, 221, 400, true, &mut data));
    assert!(data.is_empty());
    assert_eq!(end(&mic, 1, 0), None);
    w.push(&[0.; 1000]);
    assert_eq!(end(&mic, 1, 0), Some(221));
    assert_eq!(end(&mic, 1, 2), Some(1103));
    assert_eq!(end(&mic, 1, 3), None);
    assert_eq!(end(&mic, 1, u64::MAX), None);
}
