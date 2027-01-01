//! A gesture beside a phrase: the phrase does the writing and all of it moves. Most tests run the
//! phrase twice in step, plain and with the gesture, and compare what the two leave on the synth.

use super::*;
use crate::codec::cc_to_ten_bit;
use crate::phrase::{Meant, PhraseLaws, PhraseTuning, Store, UnitTuning};
use crate::play_sound::{Kind, fit};
use crate::run_mixer::RunSees;

const KEY: u8 = 57;

/// A run that is sent what it asks for, on a patch that holds its setup.
struct Rig {
    runner: Runner,
    live: HardwarePatch,
    now: f64,
    /// The keys the app holds on CENTER and RIGHT, by the notes it sent.
    app: Vec<(u8, u8)>,
}

impl Rig {
    fn on(policy: Policy) -> Self {
        let mut live = HardwarePatch::default();
        let mut sound = SemanticPatch::from_hardware(&live);
        sound.apply(policy.spec().setup.as_ref().unwrap());
        sound.write_into(&mut live);
        let mut rig = Self { runner: Runner::new(policy), live, now: 0.0, app: Vec::new() };
        rig.run(0.1, &[]);
        rig
    }

    fn tick(&mut self, keys: &[u8]) {
        let inputs = PolicyInputs { keys: keys.to_vec(), time_s: self.now, ..Default::default() };
        let sees = RunSees { limits: [127; 3], sounds: self.live.clone(), asked: self.live.clone(), set: [127; 3], loaded: 0 };
        for w in self.runner.tick_in_run(self.now, &inputs, &sees) {
            self.live.set(w.target, w.cc, w.value);
        }
        self.now += 1.0 / TICK_HZ;
        for n in self.runner.take_notes() {
            self.app.retain(|&(p, k)| (p, k) != (n.panel, n.note));
            if n.velocity > 0 {
                self.app.push((n.panel, n.note));
            }
        }
    }

    fn run(&mut self, seconds: f64, keys: &[u8]) {
        (0..(seconds * TICK_HZ).round() as usize).for_each(|_| self.tick(keys));
    }

    fn at(&self, p: usize, cc: u8) -> u8 {
        self.live.get(CcTarget::Panel(p as u8), cc)
    }

    /// The pitch panel `p` is tuned to, semitones from its key.
    fn tuned(&self, p: usize) -> f64 {
        tuned_st(self.at(p, panel::SG_COARSE), self.at(p, panel::SG_FINE))
    }

    /// Whether panel `p` holds a key. LEFT's is the player's own and rings on by its envelope.
    fn sounding(&self, p: usize) -> bool {
        p == 0 || self.app.iter().any(|n| usize::from(n.0) == p)
    }

    /// The key panel `p` sounds with the player on `key`.
    fn key(&self, p: usize, key: u8) -> u8 {
        if p == 0 { key } else { self.app.iter().find(|n| usize::from(n.0) == p).expect("the panel has no key").1 }
    }

    /// The pitch it plays there, semitones.
    fn sounds(&self, p: usize, key: u8) -> f64 {
        f64::from(self.key(p, key)) + self.tuned(p)
    }

    fn volume(&self, p: usize) -> u8 {
        self.live.get(CcTarget::Mixer, mixer::CH_VOLUME[p])
    }

    fn phrases(&self) -> u64 {
        self.runner.live_phrase().unwrap().phrases
    }

    fn plays(&self) -> bool {
        self.runner.live_phrase().unwrap().playing
    }

    fn progress(&self) -> f32 {
        self.runner.live_phrase().unwrap().progress
    }

    /// How far into the gesture it is, s.
    fn moved_for(&self) -> f64 {
        self.runner.gesture.at
    }
}

/// One lane of an expression a second long, as a line of values.
fn shape(lane: &str, values: &[f64]) -> Value {
    json!({ "name": "moved", "frame_s": 1.0 / (values.len() - 1) as f64, "lanes": { lane: values } })
}

fn with(mut policy: Value, gesture: Option<Value>) -> Value {
    if let Some(expression) = gesture {
        policy["gesture"] = json!({ "expression": expression });
    }
    policy
}

fn black_cat(gesture: Option<Value>) -> Policy {
    Policy::from_json(&with(json!({ "name": "said", "phrase": { "name": "Black cat" } }), gesture)).unwrap()
}

fn laws() -> PhraseLaws {
    crate::phrase::measured().1
}

/// The plain phrase and the moved one under the same key, tick by tick.
fn side_by_side(gesture: Value, ticks: usize, mut look: impl FnMut(usize, &Rig, &Rig)) {
    let (mut plain, mut moved) = (Rig::on(black_cat(None)), Rig::on(black_cat(Some(gesture))));
    for n in 0..ticks {
        plain.tick(&[KEY]);
        moved.tick(&[KEY]);
        look(n, &plain, &moved);
    }
}

#[test]
fn a_hummed_line_bends_the_phrase_and_leaves_its_vowels() {
    let bands = [panel::RESO_1, panel::RESO_2, panel::RESO_3, panel::DLPF_CUTOFF];
    let mut furthest = [0.0f64; 2];
    side_by_side(shape("pitch_st", &[0.0, 4.0]), 100, |n, plain, moved| {
        // A quiet panel keeps the tuning it had.
        for p in [0, 1].into_iter().filter(|&p| plain.volume(p) > 0) {
            let asked = 4.0 * n as f64 / 100.0;
            // On top of the sentence's own melody, as far as the tuning goes.
            let want = (plain.tuned(p) + asked).min(TUNE_ST);
            assert!((moved.tuned(p) - want).abs() < 0.03, "tick {n}: panel {p} is at {:.3} semitones for {want:.3}", moved.tuned(p));
            furthest[p] = furthest[p].max(moved.tuned(p) - plain.tuned(p));
            assert_eq!(bands.map(|cc| moved.at(p, cc)), bands.map(|cc| plain.at(p, cc)), "tick {n}: panel {p}'s vowel moved");
        }
        assert_eq!([0, 1, 2].map(|p| moved.volume(p)), [0, 1, 2].map(|p| plain.volume(p)), "tick {n}: a level moved");
    });
    assert!(furthest.iter().all(|st| *st > 3.0), "the line never got there: {furthest:.2?}");
}

#[test]
fn a_level_moves_all_three_panels_by_its_db() {
    let laws = laws();
    let mut seen = [0; 3];
    // For as long as the movement lasts.
    side_by_side(shape("level_db", &[-9.0, -9.0]), 100, |n, plain, moved| {
        for (p, seen) in seen.iter_mut().enumerate() {
            let (before, after) = (f64::from(plain.volume(p)), f64::from(moved.volume(p)));
            // The law's lowest value is as quiet as a panel gets with its volume open.
            if laws.volume_db(before) > laws.volume_db(1.0) + 12.0 {
                let by = laws.volume_db(after) - laws.volume_db(before);
                let step = laws.volume_db(after + 1.0) - laws.volume_db(after - 1.0);
                assert!((by + 9.0).abs() <= step, "tick {n}: panel {p} went from {before} to {after}, {by:.1} dB");
                *seen += 1;
            }
        }
    });
    assert!(seen.iter().all(|&n| n > 5), "too few ticks to tell: {seen:?}");
}

#[test]
fn brighter_opens_the_low_pass_of_the_voice() {
    let laws = laws();
    let mut seen = 0;
    side_by_side(shape("brightness_oct", &[1.0, 1.0]), 100, |n, plain, moved| {
        let (before, after) = (f64::from(plain.at(0, panel::DLPF_CUTOFF)), f64::from(moved.at(0, panel::DLPF_CUTOFF)));
        if after < 127.0 && plain.volume(0) > 0 {
            let hz = |value: f64| laws.corner_hz(0, value / 127.0, KEY);
            // Both were rounded to a step of the control.
            let fits = hz(after - 1.0) <= 2.0 * hz(before) && 2.0 * hz(before) <= hz(after + 1.0);
            assert!(fits, "tick {n}: {:.0} to {:.0} Hz", hz(before), hz(after));
            seen += 1;
        }
    });
    assert!(seen > 20, "{seen}");
}

#[test]
fn at_depth_nothing_it_is_the_plain_phrase() {
    let every = json!({ "name": "all", "frame_s": 0.5, "lanes": { "level_db": [-20, 0, -9], "brightness_oct": [1, -1, 2], "pitch_st": [3, -3, 5] } });
    let (mut plain, mut moved) = (Rig::on(black_cat(None)), Rig::on(black_cat(Some(every))));
    moved.runner.move_gesture(&GestureMove { depth: Some(0.0), ..Default::default() });
    // The way down from the depth it started at.
    moved.run(DEPTH_S + 0.05, &[]);
    plain.run(DEPTH_S + 0.05, &[]);
    for n in 0..200 {
        plain.tick(&[KEY]);
        moved.tick(&[KEY]);
        assert_eq!(moved.live, plain.live, "tick {n}");
    }
}

#[test]
fn an_onset_says_it_again_under_the_key_and_never_by_itself() {
    let tapped = json!({ "name": "two taps", "frame_s": 0.1, "length_s": 1.5, "lanes": { "strikes": [0.0, 0.3] } });
    let mut rig = Rig::on(black_cat(Some(tapped)));
    rig.run(0.28, &[KEY]);
    assert_eq!(rig.phrases(), 1);
    let before = rig.progress();
    rig.run(0.05, &[KEY]);
    assert_eq!(rig.phrases(), 2, "the second tap did not start it again");
    assert!(rig.progress() < before, "{} then {}", before, rig.progress());
    // Said by the run itself it would never come to its end.
    rig.run(0.3, &[]);
    rig.runner.move_phrase(&PhraseMove { say: true, ..Default::default() });
    rig.run(1.0, &[]);
    assert_eq!(rig.phrases(), 3);
}

/// A tap of three tones, one a panel, that dies away in about half a second.
fn tap(gesture: Option<Value>) -> Policy {
    tap_of([500.0, 1310.0, 2290.0], gesture)
}

fn tap_of(tones: [f32; 3], gesture: Option<Value>) -> Policy {
    static MADE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let nth = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("ps3300-carried-{}-{nth}", std::process::id()));
    let store = Store::new(dir.clone());
    let sound: Vec<f32> = (0..14_400)
        .map(|i| {
            let t = i as f32 / 24_000.0;
            let tone = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
            0.2 * 10f32.powf(-3.0 * t) * tones.map(tone).iter().sum::<f32>()
        })
        .collect();
    let fitted = fit(&sound, 24_000.0, [false; 3]).unwrap();
    store.save_new("Tap", &fitted.ways.iter().find(|w| w.kind == Kind::Struck).unwrap().file).unwrap();
    let policy = with(json!({ "name": "tap", "phrase": { "name": "Tap" } }), gesture);
    let policy = Policy::from_json_with_files(&policy, Files { phrases: Some(&store), ..Default::default() }).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    policy
}

/// The plain tap and one with a gesture on its pitch.
fn taps(pitch_st: &[f64]) -> [Rig; 2] {
    [Rig::on(tap(None)), Rig::on(tap(Some(shape("pitch_st", pitch_st))))]
}

#[test]
fn a_struck_sound_bends_on_all_three_panels_and_goes_on_past_the_lift() {
    for key in [48, 60, 67] {
        let [mut plain, mut moved] = taps(&[0.0, 5.0]);
        let mut compared = [0; 3];
        for n in 0.. {
            // A tap on the key: it is up again after 80 ms and the sound rings on to its end.
            let keys: &[u8] = if n < 8 { &[key] } else { &[] };
            plain.tick(keys);
            moved.tick(keys);
            assert_eq!(moved.plays(), plain.plays(), "key {key}: one of them ended by tick {n}");
            if !plain.plays() {
                assert!(n > 30, "key {key}: it was over at tick {n}");
                break;
            }
            let asked = 5.0 * n as f64 / 100.0;
            for (p, times) in compared.iter_mut().enumerate() {
                assert_eq!(moved.sounding(p), plain.sounding(p), "key {key}, tick {n}: panel {p} let go of its key in one of them alone");
                if plain.sounding(p) {
                    let by = moved.sounds(p, key) - plain.sounds(p, key);
                    assert!((by - asked).abs() < 0.04, "key {key}, tick {n}: panel {p} moved {by:.3} semitones for {asked:.3}");
                    *times += 1;
                }
            }
        }
        assert!(compared.iter().all(|&n| n > 35), "key {key}: the panels rang for {compared:?} ticks");
    }
}

#[test]
fn a_tones_low_pass_goes_with_its_pitch() {
    let laws = laws();
    let [mut plain, mut moved] = taps(&[4.0, 4.0]);
    for rig in [&mut plain, &mut moved] {
        rig.run(0.05, &[60]);
    }
    for p in 0..3 {
        // The laws have no low-pass for RIGHT, so CENTER's stands in.
        let hz = |r: &Rig, off: f64| laws.corner_hz(p.min(1), (f64::from(r.at(p, panel::DLPF_CUTOFF)) + off) / 127.0, r.key(p, 60));
        let want = |off: f64| hz(&plain, off) * (4.0f64 / 12.0).exp2();
        assert!(hz(&moved, -1.0) <= want(0.5) && want(-0.5) <= hz(&moved, 1.0), "panel {p}: {:.0} Hz, then {:.0}", hz(&plain, 0.0), hz(&moved, 0.0));
    }
}

#[test]
fn a_tap_over_a_ringing_one_starts_both_again() {
    let [_, mut rig] = taps(&[0.0, 5.0]);
    rig.run(0.05, &[60]);
    rig.run(0.25, &[]);
    assert!(rig.moved_for() > 0.25 && rig.volume(0) > 0, "nothing rings any more");
    rig.tick(&[60]);
    assert!(rig.phrases() == 2 && rig.moved_for() < 0.02, "the tap started again and its movement went on from {}", rig.moved_for());
}

#[test]
fn without_the_gesture_right_is_back_where_its_patch_has_it() {
    let [mut plain, mut moved] = taps(&[2.0, 2.0]);
    for rig in [&mut plain, &mut moved] {
        rig.run(0.05, &[60]);
    }
    let bent = moved.sounds(2, 60) - plain.sounds(2, 60);
    moved.runner.replace(tap(None));
    for rig in [&mut plain, &mut moved] {
        rig.run(DEPTH_S + 0.02, &[60]);
    }
    let left = moved.sounds(2, 60) - plain.sounds(2, 60);
    assert!((bent - 2.0).abs() < 0.03 && left.abs() < 0.03, "bent {bent:.2}, then {left:.2}");
}

#[test]
fn brought_in_under_a_held_key_it_does_not_jump() {
    let (mut plain, mut rig) = (Rig::on(black_cat(None)), Rig::on(black_cat(None)));
    plain.run(0.3, &[KEY]);
    rig.run(0.3, &[KEY]);
    rig.runner.replace(black_cat(Some(shape("pitch_st", &[2.0, 2.0]))));
    let (mut early, mut whole) = (0, 0);
    for n in 0..60 {
        plain.tick(&[KEY]);
        rig.tick(&[KEY]);
        if plain.volume(0) > 0 {
            let share = (n as f64 / (DEPTH_S * TICK_HZ)).min(1.0);
            let by = rig.tuned(0) - plain.tuned(0);
            assert!((by - 2.0 * share).abs() < 0.03, "tick {n}: {by:.2} semitones, {share:.2} of the way");
            if share < 1.0 { early += 1 } else { whole += 1 }
        }
    }
    assert_eq!(rig.phrases(), 1, "the phrase started again");
    assert!(early > 3 && whole > 3, "it was silent all the way: {early}, {whole}");
}

/// None chosen, or another movement: the old one goes out as the depth does, and the phrase goes on.
#[test]
fn taken_off_while_the_phrase_sounds_it_does_not_jump() {
    for next in [None, Some(shape("level_db", &[0.0, 0.0]))] {
        let (mut plain, mut rig) = (Rig::on(black_cat(None)), Rig::on(black_cat(Some(shape("pitch_st", &[2.0, 2.0])))));
        plain.run(0.3, &[KEY]);
        rig.run(0.3, &[KEY]);
        rig.runner.replace(black_cat(next));
        let (mut early, mut gone) = (0, 0);
        for n in 1..=60 {
            plain.tick(&[KEY]);
            rig.tick(&[KEY]);
            if plain.volume(0) > 0 {
                let share = (1.0 - n as f64 / (DEPTH_S * TICK_HZ)).max(0.0);
                let by = rig.tuned(0) - plain.tuned(0);
                assert!((by - 2.0 * share).abs() < 0.03, "tick {n}: {by:.2} semitones, {share:.2} of it left");
                if share > 0.0 { early += 1 } else { gone += 1 }
            }
        }
        assert_eq!(rig.phrases(), 1, "the phrase started again");
        assert!(early > 3 && gone > 3, "it was silent all the way: {early}, {gone}");
    }
}

/// Most movements die away at their end. One that stayed there would leave the rest of the phrase
/// silent.
#[test]
fn a_phrase_that_outlasts_its_movement_goes_on_as_it_was_made() {
    let dies = json!({ "name": "dies away", "frame_s": 0.25, "lanes": { "level_db": [0.0, -60.0], "pitch_st": [0.0, 3.0] } });
    let (mut quiet, mut after) = (0, 0);
    side_by_side(dies, 150, |n, plain, moved| {
        let at = n as f64 / TICK_HZ;
        if at > 0.25 + DEPTH_S + 0.02 {
            assert_eq!(moved.live, plain.live, "tick {n}");
            after += usize::from(plain.volume(0) > 0);
        } else if (0.2..0.25).contains(&at) {
            quiet += usize::from(moved.volume(0) + 10 < plain.volume(0));
        }
    });
    assert!(quiet > 2 && after > 20, "{quiet} ticks under the movement, {after} after it");
}

/// Bright's CENTER stands over LEFT by a set interval, which has to stay where the two come to the
/// end of their tuning. The cents a calibration adds take some of that way, on each panel its own.
#[test]
fn a_characters_interval_stays_under_a_movement() {
    let movements = [json!("Rising hum"), shape("pitch_st", &[7.0, 7.0]), shape("pitch_st", &[-9.0, -9.0])];
    // What a calibration found the keys of LEFT and CENTER to sound, cents.
    for off in [None, Some([5.0, -25.0]), Some([-25.0, 5.0]), Some([25.0, 25.0])] {
        let mut ends = [0.0f64; 2];
        for (movement, amount) in movements.iter().flat_map(|m| [0.25f64, 0.5, 1.0].map(|a| (m, a))) {
            let said = json!({ "name": "Black cat", "set": { "character": "Bright", "amount": amount } });
            let mut rig = Rig::on(Policy::from_json(&json!({ "name": "both", "phrase": said, "gesture": { "expression": movement } })).unwrap());
            if let Some([left, center]) = off {
                let keys = UnitTuning { sounds: [[left; 12], [center; 12], [0.0; 12]], meant: Meant::default() };
                rig.runner.tune_phrase_to(PhraseTuning { keys: Some(keys), ..Default::default() });
            }
            let stands = |rig: &Rig, p: usize| {
                let Some(off) = off else { return rig.tuned(p) };
                let knob = |cc| (f64::from(cc_to_ten_bit(rig.at(p, cc))) - 516.0) / 511.5;
                7.0 * knob(panel::SG_COARSE) + knob(panel::SG_FINE) + off[p] / 100.0
            };
            let (mut seen, want) = (0, 3.156 * amount.sqrt());
            for n in 0..230 {
                rig.tick(&[KEY]);
                if rig.volume(0) > 0 && rig.volume(1) > 0 && rig.at(1, panel::SG_MOD_ON) < 64 {
                    let by = stands(&rig, 1) - stands(&rig, 0);
                    let why = || format!("keys {off:?} cents off, amount {amount}, {movement}, tick {n}");
                    assert!((by - want).abs() < 0.03, "{}: CENTER stands {by:.3} semitones over LEFT for {want:.3}", why());
                    (seen, ends) = (seen + 1, [ends[0].min(rig.tuned(0)), ends[1].max(rig.tuned(1))]);
                }
            }
            assert!(seen > 50, "{seen} ticks");
        }
        assert!(ends[0] < 0.1 - TUNE_ST && ends[1] > TUNE_ST - 0.1, "they never came to the end of their tuning: {ends:.2?}");
    }
}

/// CENTER and RIGHT are nearest the end of their tuning there. The three stop together.
#[test]
fn a_struck_sound_on_a_high_key_bends_as_one() {
    for key in [72, 76, 84] {
        let [mut plain, mut moved] = taps(&[7.0, 7.0]);
        let mut bent = 0.0f64;
        for n in 0..30 {
            plain.tick(&[key]);
            moved.tick(&[key]);
            // A tone past the last key is left out.
            let there = |p: &usize| [&plain, &moved].iter().all(|r| *p == 0 || r.app.iter().any(|n| usize::from(n.0) == *p));
            let by: Vec<f64> = (0..3).filter(there).map(|p| moved.sounds(p, key) - plain.sounds(p, key)).collect();
            assert!(by.len() > 1, "key {key}: LEFT is alone");
            let (low, high) = by.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &st| (l.min(st), h.max(st)));
            assert!(high - low < 0.04, "key {key}, tick {n}: the panels moved {by:.2?} semitones");
            bent = bent.max(high);
        }
        assert!(bent > 1.0, "key {key}: it moved {bent:.2} semitones");
    }
}

/// A hum over a tapped glass is to move the glass, not pull it apart. LEFT sounds the player's own key, so a
/// tap has to be fitted near one, and a movement that goes further than any key covers takes all three as
/// far as they go together.
#[test]
fn a_tapped_sound_moves_as_one_whatever_its_tones_and_the_movement() {
    // The tones, how far the movement goes in one second and how far the three must follow it.
    for (tones, to, follows) in [([900.0, 2070.0, 3400.0], 7.0, 6.9), ([500.0, 1310.0, 2290.0], 7.0, 6.9), ([500.0, 1310.0, 2290.0], 16.0, 7.4), ([900.0, 2070.0, 3400.0], -16.0, 7.4)] {
        let [mut plain, mut moved] = [None, Some(shape("pitch_st", &[0.0, to]))].map(|gesture| Rig::on(tap_of(tones, gesture)));
        let home = plain.runner.policy().phrase.as_ref().unwrap().home_key();
        let mut furthest = 0.0f64;
        for n in 0..100 {
            plain.tick(&[home]);
            moved.tick(&[home]);
            if !plain.plays() {
                break;
            }
            let asked = to * n as f64 / 100.0;
            let by: Vec<f64> = (0..3).filter(|&p| plain.sounding(p) && moved.sounding(p)).map(|p| moved.sounds(p, home) - plain.sounds(p, home)).collect();
            let (low, high) = by.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), &st| (l.min(st), h.max(st)));
            assert!(high - low < 0.1, "{tones:?} Hz to {to}, tick {n}: asked for {asked:.2}, the panels moved {by:.2?} semitones");
            assert!(asked.abs() > follows || (by[0] - asked).abs() < 0.05, "{tones:?} Hz to {to}, tick {n}: asked for {asked:.2}, they moved {by:.2?}");
            furthest = furthest.max(asked.abs().min(by[0].abs()));
        }
        assert!(furthest > 2.5, "{tones:?} Hz to {to}: it was over at {furthest:.2} semitones");
    }
}

/// The sentence is over and the key still down. A movement chosen then asks for no sound.
#[test]
fn chosen_over_a_silent_key_it_waits_for_a_press() {
    let tapped = json!({ "name": "two taps", "frame_s": 0.1, "length_s": 1.5, "lanes": { "strikes": [0.0, 0.3] } });
    let mut rig = Rig::on(black_cat(None));
    rig.run(2.0, &[KEY]);
    assert!(!rig.plays() && rig.phrases() == 1);
    rig.runner.replace(black_cat(Some(tapped)));
    rig.run(1.0, &[KEY]);
    assert_eq!(rig.phrases(), 1, "it spoke by itself");
    rig.run(0.1, &[]);
    rig.run(0.35, &[KEY]);
    assert_eq!(rig.phrases(), 3, "a press starts it, and the second tap again");
}

#[test]
fn it_moves_a_phrase_whole_or_not_at_all() {
    let beside = |more: Value| {
        let mut g = json!({ "expression": "Rising hum" });
        g.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        Policy::from_json(&json!({ "name": "x", "phrase": { "name": "Black cat" }, "gesture": g }))
    };
    let said = beside(json!({ "panels": [1] })).unwrap_err();
    assert!(said.contains("one voice on three panels"), "{said}");
    let policy = beside(json!({})).unwrap();
    let phrase = policy.phrase.as_ref().unwrap();
    // Nothing more may be written than the phrase writes, and nothing is counted twice.
    assert_eq!(policy.most_ccs_per_tick(), phrase.writes().count());
    assert_eq!(policy.plan()["gesture"]["moves_the_phrase"], json!(true));
}
