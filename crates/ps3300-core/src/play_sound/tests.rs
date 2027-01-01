use std::sync::LazyLock;

use super::*;
use crate::cc::mixer;
use crate::hardware::CcTarget;
use crate::phrase::{Hands, Phrase, PhraseRun};

const RATE: f64 = 24_000.0;

/// Noise that is the same every time, -1 to 1.
fn hiss(n: usize) -> impl Iterator<Item = f64> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    (0..n).map(move |_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as f64 / u64::MAX as f64 * 2.0 - 1.0
    })
}

/// Noise through one resonance at `hz`.
fn ringing_hiss(n: usize, hz: f64, q: f64) -> Vec<f64> {
    let w = 2.0 * PI * hz / RATE;
    let r = 1.0 - w / (2.0 * q);
    let (mut a, mut b) = (0.0, 0.0);
    hiss(n)
        .map(|x| {
            let y = (1.0 - r) * x + 2.0 * r * w.cos() * a - r * r * b;
            (b, a) = (a, y);
            y
        })
        .collect()
}

fn made(seconds: f64, at: impl Fn(usize, f64) -> f64) -> Vec<f32> {
    let lead = (0.05 * RATE) as usize;
    let sound: Vec<f64> = (0..(seconds * RATE) as usize).map(|i| at(i, i as f64 / RATE)).collect();
    let peak = sound.iter().fold(0.0f64, |m, x| m.max(x.abs()));
    std::iter::repeat_n(0.0, lead).chain(sound.iter().map(|x| (0.5 * x / peak) as f32)).collect()
}

/// A tap on a glass: partials that are no harmonics, each falling at its own speed.
fn glass() -> Vec<f32> {
    let click: Vec<f64> = hiss((0.003 * RATE) as usize).collect();
    made(1.0, |i, t| {
        let ring = [(560.0, 1.0, 0.4), (1299.0, 0.7, 0.24), (2380.0, 0.45, 0.13), (3713.0, 0.3, 0.06)];
        let ring: f64 = ring.iter().map(|(hz, level, fall)| level * 10f64.powf(-t / fall) * (2.0 * PI * hz * t).sin()).sum();
        ring + 0.5 * click.get(i).copied().unwrap_or(0.0)
    })
}

/// A call: a gliding pitch whose tone colour opens and closes.
fn call() -> Vec<f32> {
    let f0 = |t: f64| 210.0 + 110.0 * (PI * (t / 1.2).min(1.0)).sin();
    let mut phase = 0.0;
    let phases: Vec<f64> = (0..(1.2 * RATE) as usize)
        .map(|i| {
            phase += f0(i as f64 / RATE) / RATE;
            phase
        })
        .collect();
    made(1.2, |i, t| {
        let open = (PI * t / 1.2).sin();
        let formants = [(420.0 + 500.0 * open, 1.0), (1000.0 + 900.0 * open, 0.5), (3000.0, 0.15)];
        let voice: f64 = (1..=30)
            .map(|n| {
                let hz = f64::from(n) * f0(t);
                let through: f64 = formants.iter().map(|(f, g)| g / (1.0 + (5.0 * (hz / f - f / hz)).powi(2)).sqrt()).sum();
                through / f64::from(n) * (2.0 * PI * f64::from(n) * phases[i]).sin()
            })
            .sum();
        voice * (t / 0.04).min(1.0) * ((1.2 - t) / 0.12).min(1.0)
    })
}

/// A machine: noise in two bands that swings six times a second, over a hum.
fn machine() -> Vec<f32> {
    let n = (2.0 * RATE) as usize;
    let (low, high) = (ringing_hiss(n, 900.0, 5.0), ringing_hiss(n, 2400.0, 6.0));
    made(2.0, |i, t| {
        let swing = |depth_db: f64| 10f64.powf(depth_db * (0.5 * (2.0 * PI * 6.0 * t).sin() - 0.5) / 20.0);
        let hum: f64 = [(98.0, 1.0), (196.0, 0.5), (294.0, 0.25)].iter().map(|(hz, g)| g * (2.0 * PI * hz * t).sin()).sum();
        let whole = 6.0 * low[i] * swing(10.0) + 6.0 * high[i] * swing(16.0) + 0.12 * hum;
        whole * (t / 0.08).min(1.0) * ((2.0 - t) / 0.3).min(1.0)
    })
}

fn fitted(sound: &[f32]) -> Fitted {
    fit(sound, RATE, [false; 3]).unwrap()
}

/// Each made sound is fitted once for all the tests.
static GLASS: LazyLock<Fitted> = LazyLock::new(|| fitted(&glass()));
static CALL: LazyLock<Fitted> = LazyLock::new(|| fitted(&call()));
static MACHINE: LazyLock<Fitted> = LazyLock::new(|| fitted(&machine()));

fn volumes(file: &PhraseFile) -> [&Vec<u8>; 3] {
    [&file.frames.left.volume, &file.frames.center.volume, &file.frames.right.volume]
}

fn way(f: &Fitted, kind: Kind) -> &Way {
    f.ways.iter().chain(&f.still).find(|w| w.kind == kind).unwrap()
}

#[test]
fn each_sound_is_played_best_in_the_way_it_was_made() {
    for (name, f, best) in [("glass", &*GLASS, Kind::Struck), ("call", &*CALL, Kind::Voiced), ("machine", &*MACHINE, Kind::Breathed)] {
        assert_eq!(f.ways.len(), 3, "{name}: {:?}", f.passed_over);
        assert_eq!(f.ways[0].kind, best, "{name}: {:?}", f.ways.iter().map(|w| (w.kind, w.error)).collect::<Vec<_>>());
        assert!(f.ways.windows(2).all(|w| w[0].error.all <= w[1].error.all), "{name} is not ranked");
        let still = f.still.as_ref().unwrap().error;
        assert!(f.ways[0].error.all + 5.0 < still.all, "{name}: {:?} against {still:?}", f.ways[0].error);
    }
}

#[test]
fn it_hears_what_a_sound_does() {
    let (glass, call, machine) = (&GLASS.heard, &CALL.heard, &MACHINE.heard);
    assert!(glass.rings && !call.rings && !machine.rings);
    // Made with 50 ms of silence first, and the level is read over 20 ms.
    for h in [glass, call, machine] {
        assert!((0.03..=0.06).contains(&h.from_s), "{h:?}");
    }
    assert!(glass.attack_ms <= 30.0 && machine.attack_ms > glass.attack_ms, "{glass:?} {machine:?}");
    let swing = machine.movement.unwrap();
    assert!(swing.of == "level" && (swing.hz - 6.0).abs() < 0.3 && swing.depth > 6.0, "{swing:?}");
    assert!(glass.movement.is_none() && call.movement.is_none(), "{:?}", call.movement);
    let pitch = call.pitch_hz.unwrap();
    assert!((210.0..=320.0).contains(&pitch), "{pitch}");
}

/// The pitches a struck file plays with its home key down, and each one's volumes.
fn pitches(file: &PhraseFile) -> Vec<(f64, &Vec<u8>)> {
    let patch = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(&file.patch).panels;
    let f = &file.frames;
    let center = (i16::from(file.key) + i16::from(file.keyed.center_interval)) as u8;
    let n = &file.noises[0];
    let right = f64::from(patch[RIGHT].coarse_semitones) + f64::from(patch[RIGHT].fine_cents) / 100.0;
    let hz = |scale, key, bend| Tuned { scale, key }.sounds(bend);
    vec![
        (hz(patch[LEFT].scale, file.key, f.left.bend[LEAD].unwrap()), &f.left.volume),
        (hz(patch[CENTER].scale, center, f.center.bend[LEAD].unwrap()), &f.center.volume),
        (hz(n.scale, n.keys[0], right), &f.right.volume),
    ]
}

#[test]
fn a_glass_keeps_its_own_pitches_and_falls() {
    let struck = way(&GLASS, Kind::Struck);
    let laws = crate::phrase::measured().1;
    // Frames until a panel is 20 dB under its loudest.
    let falls = |v: &[u8]| {
        let top = v.iter().map(|x| laws.volume_db(f64::from(*x))).fold(f64::NEG_INFINITY, f64::max);
        let from = v.iter().position(|x| laws.volume_db(f64::from(*x)) == top).unwrap();
        v[from..].iter().position(|x| laws.volume_db(f64::from(*x)) < top - 20.0).unwrap()
    };
    // Its falls to -20 dB are 400, 240 and 130 ms. The mixer steps by a dB or more down there.
    for ((hz, volumes), (made, frames)) in pitches(&struck.file).into_iter().zip([(560.0, 40.0), (1299.0, 24.0), (2380.0, 13.0)]) {
        assert!((hz / made - 1.0f64).abs() < 0.005, "{hz} for {made}");
        let took = falls(volumes) as f64;
        assert!((took / frames - 1.0f64).abs() < 0.3, "{hz}: {took} frames for {frames}");
    }
    assert!(struck.file.keyed.rings && struck.file.keyed.partials);
}

#[test]
fn a_call_keeps_its_glide_and_a_machine_its_swing() {
    let bends: Vec<f64> = way(&CALL, Kind::Voiced).file.frames.left.bend.iter().flatten().copied().collect();
    let (low, high) = bends.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
    // 210 to 320 Hz is 7.3 semitones.
    assert!((6.0..=8.5).contains(&(high - low)), "{low} to {high}");
    let file = &way(&MACHINE, Kind::Breathed).file;
    let hold = file.keyed.hold.unwrap();
    let cycles = (hold.to - hold.from) as f64 * FRAME_S * 6.0;
    assert!((cycles - cycles.round()).abs() < 0.12 && cycles > 0.9, "{cycles} swings go round");
}

/// LEFT sounds the key a player presses, so its own tuning is all that a sound's pitch leaves over.
#[test]
fn a_sounds_home_key_is_the_one_nearest_to_its_pitch() {
    for (name, f) in [("glass", &*GLASS), ("call", &*CALL), ("machine", &*MACHINE)] {
        // Heard as one voice, the glass jumps from partial to partial, further than COARSE goes.
        for w in f.ways.iter().filter(|w| (name, w.kind) != ("glass", Kind::Voiced)) {
            let bends: Vec<f64> = w.file.frames.left.bend.iter().flatten().copied().collect();
            let (low, high) = bends.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
            let middle = if bends.is_empty() { 0.0 } else { (low + high) / 2.0 };
            assert!(middle.abs() <= 0.51, "{name} {:?}: LEFT is tuned {low} to {high} semitones from key {}", w.kind, w.file.key);
        }
    }
}

/// It is not tuned, so its octave is as near as it comes.
#[test]
fn a_still_sound_is_in_the_octave_of_its_recording() {
    for (name, f, hz) in [("glass", &*GLASS, 560.0), ("call", &*CALL, 290.0), ("machine", &*MACHINE, 98.0)] {
        let file = &f.still.as_ref().unwrap().file;
        let sounds = f64::from(file.key) + footage_st(file.patch.panel(LEFT).unwrap().scale.unwrap());
        assert!((sounds - midi(hz)).abs() <= 6.0, "{name}: {:.1} semitones off", sounds - midi(hz));
    }
}

#[test]
fn every_file_is_a_phrase_within_the_mixers_top() {
    for f in [&*GLASS, &*CALL, &*MACHINE] {
        for w in f.ways.iter().chain(&f.still) {
            let text = serde_json::to_string(&w.file).unwrap();
            let read = Phrase::from_json("again", &text).unwrap();
            assert_eq!(read.says(), w.kind.says());
            for v in volumes(&w.file) {
                assert!(v.iter().all(|x| *x <= MOST_VOLUME) && v[..LEAD] == [0; LEAD], "{:?}", w.kind);
            }
            // The speaker saver leaves a panel its volume only while PEAK is down.
            for p in 0..3 {
                assert_eq!(w.file.patch.panel(p).unwrap().peak, Some(0.0));
            }
            // What was said of it is said of what is in the file.
            let reread: PhraseFile = serde_json::from_str(&text).unwrap();
            assert_eq!(sounded(&reread), sounded(&w.file));
        }
    }
}

/// One way must not win a comparison by being louder.
#[test]
fn every_way_is_as_loud_as_the_others() {
    for (name, f) in [("glass", &*GLASS), ("call", &*CALL), ("machine", &*MACHINE)] {
        let loudest = |w: &Way| sounded(&w.file).iter().map(|b| db(b.iter().sum())).fold(f64::NEG_INFINITY, f64::max);
        let levels: Vec<f64> = f.ways.iter().chain(&f.still).map(loudest).collect();
        let (low, high) = levels.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
        assert!(high - low < 1.5 && high < AIM_DB + 1.0, "{name}: {levels:?}");
    }
}

/// A noise wanders by chance. The file holds its course, not each chance.
#[test]
fn a_steady_noise_is_played_steadily() {
    let noise = ringing_hiss((0.5 * RATE) as usize, 1200.0, 2.0);
    let sound = made(0.5, |i, _| noise[i]);
    let file = &fitted(&sound).ways.into_iter().find(|w| w.kind == Kind::Breathed).unwrap().file;
    let played: Vec<f64> = sounded(file)[LEAD..].iter().map(|b| db(b.iter().sum())).collect();
    let heard = Sound::hear(&sound, RATE).unwrap();
    let [from, to] = heard.body;
    let wander = |v: &[f64]| v[from + 2..to - 2].windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (to - from - 5) as f64;
    let (own, ours) = (wander(&heard.level_db), wander(&played));
    assert!(ours < 0.5 * own, "{ours} dB a frame, the recording {own}");
}

#[test]
fn a_panel_left_out_stays_shut() {
    let sound = &glass()[..(0.4 * RATE) as usize];
    for left_out in 0..3 {
        let mut leave = [false; 3];
        leave[left_out] = true;
        let f = fit(sound, RATE, leave).unwrap();
        assert!(!f.ways.is_empty());
        for w in f.ways.iter().chain(&f.still) {
            assert!(volumes(&w.file)[left_out].iter().all(|v| *v == 0), "{:?} plays panel {left_out}", w.kind);
            assert!(volumes(&w.file).iter().any(|v| v.iter().any(|x| *x > 0)), "{:?} is silent", w.kind);
            Phrase::new("x", w.file.clone()).unwrap();
        }
        assert_eq!(f.still.is_none(), left_out == LEFT);
    }
    let f = fit(sound, RATE, [false, true, true]).unwrap();
    assert_eq!(f.passed_over, [(Kind::Breathed, "it is played on CENTER and RIGHT, and both are left out".to_owned())]);
}

#[test]
fn how_loud_a_recording_is_changes_nothing() {
    let sound = &glass()[..(0.4 * RATE) as usize];
    let quiet: Vec<f32> = sound.iter().map(|x| x * 0.125).collect();
    let frames = |x: &[f32]| fitted(x).ways.into_iter().map(|w| (w.kind, w.file.frames)).collect::<Vec<_>>();
    assert_eq!(frames(sound), frames(&quiet));
}

/// A key must sound at once, and a recording made in a room starts before its sound does.
#[test]
fn the_room_before_a_sound_is_no_part_of_it() {
    let lead = (0.3 * RATE) as usize;
    for (name, sound) in [("glass", glass()), ("call", call()), ("machine", machine())] {
        let clean = Sound::hear(&sound, RATE).unwrap().heard;
        let air = ringing_hiss(2 * lead + sound.len(), 400.0, 0.7);
        let rms = (air.iter().map(|x| x * x).sum::<f64>() / air.len() as f64).sqrt();
        for under_db in [50.0, 35.0] {
            let mut heard: Vec<f32> = air.iter().map(|x| (0.5 * x / rms * 10f64.powf(-under_db / 20.0)) as f32).collect();
            heard[lead..].iter_mut().zip(&sound).for_each(|(h, s)| *h += s);
            let heard = Sound::hear(&heard, RATE).unwrap().heard;
            let late = heard.from_s - 0.3 - clean.from_s;
            assert!(late.abs() < 0.035 && heard.attack_ms <= clean.attack_ms + 10.0, "{name} {under_db} dB: {late} s, {heard:?}");
            assert!(heard.seconds < clean.seconds + 0.1, "{name} {under_db} dB: {heard:?}, alone {clean:?}");
        }
        // Cut to the sound itself, there is no room to hear. Only the faintest of a rise or a long
        // fall is taken for it.
        let from = (clean.from_s * RATE) as usize;
        let cut = Sound::hear(&sound[from..], RATE).unwrap().heard;
        assert!(cut.from_s < 0.025 && (cut.seconds - clean.seconds).abs() < 0.075, "{name}: {cut:?}, whole {clean:?}");
    }
}

#[test]
fn a_take_is_held_against_its_recording_from_where_each_starts() {
    let sound = glass();
    let later: Vec<f32> = std::iter::repeat_n(0.0, 2400).chain(sound.iter().map(|x| x * 0.3)).collect();
    let (same, heard) = apart(&sound, &later, RATE).unwrap();
    assert!(same.all < 0.2 && (heard.from_s - GLASS.heard.from_s - 0.1).abs() < 0.001, "{same:?} {heard:?}");
    let (other, _) = apart(&sound, &call(), RATE).unwrap();
    assert!(other.all > 10.0, "{other:?}");
}

#[test]
fn what_cannot_be_played_says_why() {
    let why = |sound: &[f32], rate: f64, leave: [bool; 3]| fit(sound, rate, leave).unwrap_err();
    let tone: Vec<f32> = (0..RATE as usize).map(|i| (i as f32 * 0.1).sin() * 0.3).collect();
    assert!(why(&tone.repeat(5), RATE, [false; 3]).contains("5.0 s long: choose 4 s of it or less"));
    assert!(why(&[0.0; 24_000], RATE, [false; 3]).contains("nothing sounds"));
    assert!(why(&tone[..600], RATE, [false; 3]).contains("50 ms or more"));
    assert!(why(&tone, 4_000.0, [false; 3]).contains("4000 samples a second"));
    assert!(why(&tone, RATE, [true; 3]).contains("every panel is left out"));
    let mut broken = tone.clone();
    broken[100] = f32::NAN;
    assert!(why(&broken, RATE, [false; 3]).contains("no numbers"));
}

/// The volumes a run sends for a file, tick by tick, with `key` down for the first `held` of them.
fn played(file: &PhraseFile, key: u8, held: usize, ticks: usize) -> Vec<[u8; 3]> {
    let phrase = Phrase::new("x", file.clone()).unwrap();
    let mut live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
    let mut run = PhraseRun::default();
    let mut now = 0.0;
    let mut step = |keys: &[u8]| {
        now += FRAME_S;
        for (target, cc, value) in run.step(&phrase, now, Hands { keys, restruck: false }, &live, |_, v| v) {
            live.set(target, cc, value);
        }
        mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc))
    };
    for _ in 0..10 {
        step(&[]);
    }
    let down = [key];
    (0..ticks).map(|i| step(if i < held { &down } else { &[] })).collect()
}

#[test]
fn a_machine_runs_as_long_as_the_key_is_down_and_then_runs_down() {
    let file = &way(&MACHINE, Kind::Breathed).file;
    let hold = file.keyed.hold.unwrap();
    let left = file.frames.class.len() - hold.release_from;
    let held = 3 * file.frames.class.len();
    for key in [53, 60, 76] {
        let run = played(file, key, held, held + left + 5);
        assert!(run[LEAD + 10..held].iter().all(|v| *v != [0; 3]), "key {key}: it stops under the key");
        assert!(run[held + left / 2] != [0; 3], "key {key}: it is cut at the lift");
        assert_eq!(run[held + left + 4], [0; 3], "key {key}: it is still open");
    }
}

/// Three pitches that fall 40 dB in `falls` seconds, recorded for `seconds`.
fn bell(falls: [f64; 3], seconds: f64) -> Vec<f32> {
    made(seconds, |_, t| {
        let ring = [(520.0, falls[0]), (1240.0, falls[1]), (2210.0, falls[2])];
        ring.iter().map(|(hz, fall)| 10f64.powf(-2.0 * t / fall) * (2.0 * PI * hz * t).sin()).sum()
    })
}

/// A bell dies away however long the key is down, also one that takes seconds and whose recording ends
/// before it does.
#[test]
fn a_slow_bell_dies_away_under_a_held_key() {
    for (falls, seconds) in [([2.0, 1.6, 1.2], 1.5), ([3.6, 3.0, 2.4], 1.5), ([3.6, 3.0, 2.4], 3.0)] {
        let heard = Sound::hear(&bell(falls, seconds), RATE).unwrap().heard;
        assert!(heard.rings, "{falls:?} over {seconds} s: {heard:?}");
    }
    let file = &fitted(&bell([2.0, 1.6, 1.2], 1.0)).ways.into_iter().find(|w| w.kind == Kind::Struck).unwrap().file;
    let run = played(file, 60, 800, 800);
    assert!(run[LEAD + 20].iter().all(|v| *v > 0) && run[file.frames.class.len() + 5] == [0; 3], "it is held like an organ");
}

/// With the front cut close, only the end is left to hear a room in. A ring that goes on there is none, and
/// a room after it is one.
#[test]
fn a_ring_is_heard_to_where_its_recording_stops() {
    let lead = (0.05 * RATE) as usize;
    for (falls, seconds) in [([1.2, 1.0, 0.8], 0.8), ([2.0, 1.6, 1.2], 1.5), ([3.6, 3.0, 2.4], 3.0)] {
        let sound = &bell(falls, seconds)[lead..];
        let heard = Sound::hear(sound, RATE).unwrap().heard;
        assert!(heard.seconds > seconds - 0.025, "{falls:?} over {seconds} s: {heard:?}");

        let mut roomy = ringing_hiss(sound.len() + (0.5 * RATE) as usize, 400.0, 0.7);
        let rms = (roomy.iter().map(|x| x * x).sum::<f64>() / roomy.len() as f64).sqrt();
        roomy.iter_mut().for_each(|x| *x *= 0.5 * 10f64.powf(-35.0 / 20.0) / rms);
        roomy.iter_mut().zip(sound).for_each(|(x, s)| *x += f64::from(*s));
        let roomy: Vec<f32> = roomy.iter().map(|x| *x as f32).collect();
        let heard = Sound::hear(&roomy, RATE).unwrap().heard;
        assert!(heard.seconds < seconds, "{falls:?} over {seconds} s and a room after: {heard:?}");
    }
}

/// LEFT's key goes up with the player's, and its own envelope must not take it away before its table ends.
#[test]
fn lefts_envelope_outlasts_a_long_ring() {
    for w in fit(&bell([3.6, 3.0, 2.4], 3.0), RATE, [false, true, true]).unwrap().ways {
        let release = w.file.patch.panel(LEFT).unwrap().em_release.unwrap();
        let rings_s = crate::curves::EM_RELEASE.forward(release.into()).value / 1000.0;
        let table_s = w.file.frames.class.len() as f64 * FRAME_S;
        assert!(rings_s > 2.0 * table_s && table_s > 2.5, "{:?}: 40 dB down after {rings_s} s, under a table of {table_s} s", w.kind);
    }
}

/// A voice sinks a little as it goes and an organ does not, and both end when they are let go.
#[test]
fn a_note_that_is_held_does_not_ring() {
    let note = |sinks_db: f64| made(1.5, |_, t| 10f64.powf(-sinks_db * t / 1.5 / 20.0) * ((1.5 - t) / 0.2).min(1.0) * (2.0 * PI * 330.0 * t).sin());
    for sinks_db in [0.0, 3.0, 6.0, 9.0] {
        let heard = Sound::hear(&note(sinks_db), RATE).unwrap().heard;
        assert!(!heard.rings, "one that sinks {sinks_db} dB: {heard:?}");
    }
}

#[test]
fn a_glass_rings_on_after_a_short_press() {
    let file = &way(&GLASS, Kind::Struck).file;
    let n = file.frames.class.len();
    let run = played(file, 60, 3, n + 5);
    // CENTER and RIGHT hold their own keys: the table comes out as written.
    let written: Vec<[u8; 2]> = (3..n).map(|i| [file.frames.center.volume[i], file.frames.right.volume[i]]).collect();
    assert_eq!(run[3..n].iter().map(|v| [v[1], v[2]]).collect::<Vec<_>>(), written);
    assert_eq!(run[n + 4], [0; 3]);
}
