//! Check the note and controller plans of the saved speech experiments without a port.
use ps3300_core::cc::panel;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::policy::{Policy, PolicyInput, PolicyInputs, PolicyMap, PolicySpec, RunRestore, Runner};

const SPLIT: &str = include_str!("../../../scripts/measure/probes/pitch-peak-and-air.json");
const BALANCED: &str = include_str!("../../ps3300-app/src/app/stage_switch/independent_vowel.json");
const HARMONICS: &str = include_str!("../../ps3300-app/src/app/stage_switch/harmonics.json");

/// Decisions on LEFT and CENTER at 10 ms grid indices. Missing rows model a stalled
/// reader. A row with no pitch is an actual observation of silence.
fn sung_events(spec: PolicySpec, reads: &[(u32, Option<f32>)]) -> Vec<(u32, u8, u8)> {
    let mut runner = Runner::new(Policy::new(spec).unwrap());
    let mut live = HardwarePatch::default();
    let mut restore = RunRestore::new(live.clone(), 0);
    let mut events = Vec::new();
    for &(k, pitch) in reads {
        let t = f64::from(k) / 100.0;
        let inputs = PolicyInputs {
            time_s: t,
            pitch_midi: pitch,
            level_dbfs: Some(if pitch.is_some() { -30.0 } else { -90.0 }),
            hf_share: Some(0.05),
            ..Default::default()
        };
        for w in runner.tick(t, &inputs, &live) {
            live.set(w.target, w.cc, w.value);
        }
        for [status, key, _] in restore.note_notes(&runner.take_notes(), |m| m) {
            if status & 15 < 2 {
                events.push((k, status, key));
            }
        }
    }
    events
}

#[test]
fn a_stall_during_the_onset_cannot_turn_one_pitch_read_into_a_note() {
    // M03W. Omit the two unpitched readings between 2640 and 2670 ms.
    let mut reads = vec![
        (264, Some(44.142)), (265, None), (266, None), (267, Some(44.297)), (268, None),
        (269, Some(44.984)), (270, Some(45.063)), (271, Some(45.134)), (290, None),
    ];
    let expected = [(271, 0x90, 57), (271, 0x91, 57), (290, 0x80, 57), (290, 0x81, 57)];
    let run = |ticks: &[_]| sung_events(serde_json::from_str(HARMONICS).unwrap(), ticks);
    assert_eq!(run(&reads), expected);
    reads.retain(|(k, _)| !matches!(k, 265 | 266));
    assert_eq!(run(&reads), expected);
}

#[test]
fn a_stall_during_a_move_cannot_replace_a_held_note_on_one_read() {
    // W1 from 9420 ms. Two brief excursions beyond the 150 cent threshold.
    let pitches = [
        48.213, 48.426, 48.225, 47.883, 48.209, 48.456, 48.716, 48.757, 48.706, 48.783,
        48.661, 48.739, 48.622, 48.777, 49.331, 49.533, 49.220, 49.030, 49.752, 49.910, 48.974,
    ];
    let mut reads: Vec<_> = (942..).zip(pitches.into_iter().map(Some)).collect();
    reads.push((981, None));
    let run = |ticks: &[_]| sung_events(serde_json::from_str(HARMONICS).unwrap(), ticks);
    let expected = [(944, 0x90, 60), (944, 0x91, 60), (981, 0x80, 60), (981, 0x81, 60)];
    assert_eq!(run(&reads), expected);
    reads.retain(|(k, _)| !(958..=960).contains(k));
    assert_eq!(run(&reads), expected);
}

#[test]
fn a_stall_restarts_the_move_wait_and_keeps_the_octave_guard() {
    for (pitch, wait) in [(60.0, 10), (50.0, 2)] {
        let mut reads = vec![(1, Some(48.0)), (2, Some(48.0)), (3, Some(48.0)), (4, Some(pitch))];
        reads.extend((16..=16 + wait).map(|k| (k, Some(pitch))));
        let events = sung_events(serde_json::from_str(HARMONICS).unwrap(), &reads);
        let onsets: Vec<_> = events.iter().filter(|e| e.1 == 0x90).map(|e| e.0).collect();
        assert_eq!(onsets, [3, 16 + wait], "{events:?}");
    }
}

#[test]
fn normal_read_spacing_still_allows_short_and_zero_note_waits() {
    // Start past the setup delay shared by all the held and sung notes.
    for (wait, tick) in [(5.0, 12), (0.0, 11), (10.0, 12), (20.0, 13)] {
        let mut spec: PolicySpec = serde_json::from_str(HARMONICS).unwrap();
        let sung = spec.sung_notes.as_mut().unwrap();
        sung.onset_ms = Some(wait);
        sung.change_ms = Some(wait);
        let reads = [(11, Some(48.0)), (12, Some(48.0)), (13, Some(48.0)), (14, Some(50.0)), (15, Some(50.0)), (16, Some(50.0))];
        let events = sung_events(spec, &reads);
        let onsets: Vec<_> = events.iter().filter(|e| e.1 == 0x90).map(|e| (e.0, e.2)).collect();
        assert_eq!(onsets, [(tick, 60), (tick + 3, 62)], "{wait} ms");
    }
}

fn median_vowels() -> PolicySpec {
    let mut spec: PolicySpec = serde_json::from_str(HARMONICS).unwrap();
    for rule in &mut spec.rules {
        if rule.input == PolicyInput::VoiceF2Hz {
            let PolicyMap::Follow { scale } = rule.map else { panic!("expected the original follow map") };
            rule.map = PolicyMap::MedianFollow { scale };
        }
    }
    spec
}

fn vowel(r: &mut Runner, live: &mut HardwarePatch, k: u32, f2: Option<f32>) -> [u8; 3] {
    let t = f64::from(k) / 100.;
    let i = PolicyInputs {
        time_s: t,
        pitch_midi: Some(64.55),
        f1_hz: Some(630.),
        f2_hz: f2,
        level_dbfs: Some(-29.),
        band_dbfs: vec![-30., -36., -64.],
        ..Default::default()
    };
    for w in r.tick(t, &i, live) {
        live.set(w.target, w.cc, w.value);
    }
    [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| live.get(CcTarget::Panel(1), cc))
}

#[test]
fn median_follow_keeps_the_vowel_change_without_chasing_the_single_high_peak() {
    // F07 second formant in Hz from 4710 ms, the first valid read after a gap.
    // Prime the history and rate limits before comparing 4820 through 4940 ms.
    let hz = [
        2120.497, 2136.23, 2185.962, 3902.333, 2659.653, 2003.103, 2015.331, 1961.54,
        1799.769, 1772.912, 1754.907, 1034.901, 1040.149, 1043.301, 1746.235, 1059.486,
        1752.413, 2476.316, 1792.904, 1091.815, 1077.914, 1744.623, 1065.904, 1052.087,
    ];
    let travel = |spec| {
        let mut r = Runner::new(Policy::new(spec).unwrap());
        let mut live = HardwarePatch::default();
        let mut trace = Vec::new();
        for (k, f) in (471..).zip(hz) {
            let center = vowel(&mut r, &mut live, k, Some(f))[1];
            if k >= 482 && trace.last() != Some(&center) {
                trace.push(center);
            }
        }
        trace
    };
    let raw = travel(serde_json::from_str(HARMONICS).unwrap());
    let filtered = travel(median_vowels());
    assert_eq!(raw, [70, 82, 91, 71, 82, 70]);
    assert_eq!(filtered, [83, 70, 82, 83, 71]);
}

fn unsmoothed_vowels() -> PolicySpec {
    let mut spec = median_vowels();
    for rule in &mut spec.rules {
        if rule.input == PolicyInput::VoiceF2Hz {
            rule.smoothing_ms = Some(0.);
            rule.max_rate_hz = Some(100.);
        }
    }
    spec
}

#[test]
fn median_follow_rejects_one_read_and_follows_two_without_carrying_a_gap() {
    let policy = Policy::new(unsmoothed_vowels()).unwrap();
    let mut r = Runner::new(policy.clone());
    let mut live = HardwarePatch::default();
    let (a, b) = (Some(1050.), Some(1750.));
    let low = vowel(&mut r, &mut live, 0, a);
    r.replace(policy);
    assert_eq!(vowel(&mut r, &mut live, 1, b), low);
    let high = vowel(&mut r, &mut live, 2, b);
    assert!(high.iter().zip(low).all(|(&h, l)| h > l));
    assert_eq!(vowel(&mut r, &mut live, 3, a), high);
    assert_eq!(vowel(&mut r, &mut live, 4, b), high);
    assert_eq!(vowel(&mut r, &mut live, 5, None), high);
    assert_eq!(vowel(&mut r, &mut live, 6, a), low);
    assert_eq!(vowel(&mut r, &mut live, 7, b), low);
    assert_eq!(vowel(&mut r, &mut live, 8, a), low);
    assert_eq!(vowel(&mut r, &mut live, 9, a), low);
    assert_eq!(vowel(&mut r, &mut live, 25, b), high);
}

#[test]
fn median_follow_discards_the_previous_vowel_when_the_rule_rests() {
    let mut spec = unsmoothed_vowels();
    spec.switches.push(serde_json::from_str(r#"{
        "id":"pause", "input":"voice_f2_hz", "on_at":2300, "off_at":2000,
        "smoothing_ms":0, "hold_ms":0, "patch":{"panel_3":{"sg_mod_on":false}}
    }"#).unwrap());
    for rule in &mut spec.rules {
        if rule.input == PolicyInput::VoiceF2Hz {
            rule.when = Some(ps3300_core::policy::PolicyWhen { switch: "pause".into(), on: false });
        }
    }
    let mut r = Runner::new(Policy::new(spec).unwrap());
    let mut live = HardwarePatch::default();
    let low = vowel(&mut r, &mut live, 0, Some(1050.));
    assert_eq!(vowel(&mut r, &mut live, 1, Some(2500.)), low);
    assert_eq!(r.switch_on("pause"), Some(true));
    let high = vowel(&mut r, &mut live, 2, Some(1750.));
    assert!(high.iter().zip(low).all(|(&h, l)| h > l));
}

#[test]
fn median_follow_cannot_delay_the_pitch_track() {
    let mut spec = median_vowels();
    spec.rules.iter_mut().find(|r| r.input == PolicyInput::VoiceF2Hz).unwrap().input = PolicyInput::VoicePitchHz;
    assert!(Policy::new(spec).unwrap_err().contains("median_follow needs a voice formant"));
}

#[test]
fn every_speech_probe_uses_the_instrument_alone() {
    for json in [
        SPLIT,
        BALANCED,
        include_str!("../../../scripts/measure/probes/three-peaks.json"),
        include_str!("../../../scripts/measure/probes/two-peaks-and-air.json"),
    ] {
        let policy = Policy::new(serde_json::from_str(json).unwrap()).unwrap();
        assert!(!policy.spec().vocoder && policy.spec().key_voice.is_none());
        assert!(policy.needs_voice() && policy.plays_notes());
    }
}

#[test]
fn pitch_and_peak_move_separately_and_release_their_own_keys() {
    check_keys(SPLIT);
    check_keys(BALANCED);
}

fn check_keys(recipe: &str) {
    let mut r = Runner::new(Policy::new(serde_json::from_str(recipe).unwrap()).unwrap());
    let mut live = HardwarePatch::default();
    let mut restore = RunRestore::new(live.clone(), 0);
    let mut center_events = Vec::new();
    let mut coarse = Vec::new();
    for k in 0..120 {
        let t = f64::from(k) / 100.;
        let i = if (10..80).contains(&k) {
            PolicyInputs {
                time_s: t,
                pitch_midi: Some(if k < 55 { 52. } else { 55. }),
                f1_hz: Some(470.),
                f2_hz: Some(if k < 30 { 1200. } else { 2200. }),
                level_dbfs: Some(-27.),
                band_dbfs: vec![-30., -36., -64.],
                hf_share: Some(0.04),
                unvoiced: Some(0.),
                consonant_dbfs: Some(-90.),
                ..Default::default()
            }
        } else {
            PolicyInputs { time_s: t, level_dbfs: Some(-90.), band_dbfs: vec![-90.; 3], ..Default::default() }
        };
        for w in r.tick(t, &i, &live) {
            live.set(w.target, w.cc, w.value);
        }
        let events = restore.note_notes(&r.take_notes(), |m| m);
        center_events.extend(events.into_iter().filter(|m| m[0] & 15 == 1));
        if matches!(k, 25 | 50 | 75) {
            let offs = restore.notes_off();
            assert_eq!(offs.len(), 7);
            assert!(offs.contains(&[0x80, if k < 55 { 64 } else { 67 }, 0]));
            assert!(offs.contains(&[0x81, 81, 0]));
            coarse.push(live.get(CcTarget::Panel(1), panel::SG_COARSE));
        }
    }
    assert!(coarse[0] < coarse[1], "the second vowel peak moved up");
    assert_eq!(coarse[1], coarse[2], "LEFT changed pitch without moving CENTER");
    assert_eq!(center_events, [[0x91, 81, 44], [0x81, 81, 0]]);
    let mut remaining = restore.notes_off();
    remaining.sort();
    assert_eq!(remaining, [84, 86, 89, 91, 94].map(|key| [0x82, key, 0]), "only the air cluster needs release at stop");
}
