//! Most of these play a woven file as the app does, by a policy's run, and read what stands on the synth.

use std::sync::LazyLock;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

use super::*;
use crate::cc::{mixer, panel};
use crate::codec::{cc_to_bipolar, cc_to_ten_bit};
use crate::hardware::{CcTarget, HardwarePatch};
use crate::phrase::{PhraseTuning, Store, UnitTuning};
use crate::play_sound::{Kind, fit_one, predicted_apart};
use crate::policy::{Files, Policy, PolicyInputs, Runner};

static GLASS: LazyLock<PhraseFile> = LazyLock::new(|| fit_one(&made::glass(), made::RATE, [false; 3], Kind::Struck).unwrap().file);
static WOVEN: LazyLock<PhraseFile> = LazyLock::new(|| weave(&GLASS, &breath()).unwrap());

/// A run of a phrase file on a synth that holds what it is sent, one tick every 10 ms.
struct Rig {
    runner: Runner,
    live: HardwarePatch,
    now: f64,
    /// The keys the run holds on CENTER and RIGHT.
    app: Vec<(usize, u8)>,
}

impl Rig {
    fn of(file: &PhraseFile, set: Value, gesture: Option<Value>) -> Self {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("ps3300-woven-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
        let store = Store::new(dir.clone());
        store.save_new("Woven", file).unwrap();
        let mut policy = json!({ "name": "woven", "phrase": { "name": "Woven", "set": set } });
        if let Some(gesture) = gesture {
            policy["gesture"] = gesture;
        }
        let policy = Policy::from_json_with_files(&policy, Files { phrases: Some(&store), ..Default::default() }).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let setup = policy.spec().setup.clone().unwrap();
        let live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(&setup).to_hardware(Default::default());
        let mut rig = Self { runner: Runner::new(policy), live, now: 0.0, app: Vec::new() };
        rig.ticks(10, &[]);
        rig
    }

    fn plain(file: &PhraseFile) -> Self {
        Self::of(file, json!({}), None)
    }

    fn tick(&mut self, keys: &[u8]) {
        let inputs = PolicyInputs { keys: keys.to_vec(), time_s: self.now, ..Default::default() };
        for w in self.runner.tick(self.now, &inputs, &self.live) {
            self.live.set(w.target, w.cc, w.value);
        }
        for n in self.runner.take_notes() {
            let at = (usize::from(n.panel), n.note);
            self.app.retain(|k| *k != at);
            if n.velocity > 0 {
                self.app.push(at);
            }
        }
        self.now += 0.010;
    }

    fn ticks(&mut self, n: usize, keys: &[u8]) {
        (0..n).for_each(|_| self.tick(keys));
    }

    fn at(&self, p: usize, cc: u8) -> u8 {
        self.live.get(CcTarget::Panel(p as u8), cc)
    }

    fn volume(&self, p: usize) -> u8 {
        self.live.get(CcTarget::Mixer, mixer::CH_VOLUME[p])
    }

    fn keys(&self, p: usize) -> Vec<u8> {
        self.app.iter().filter(|k| k.0 == p).map(|k| k.1).collect()
    }

    /// The pitch LEFT or CENTER plays with the player on `key`, as a MIDI note at 4'.
    fn sounds(&self, p: usize, key: u8) -> f64 {
        let key = if p == LEFT { key } else { self.keys(p)[0] };
        let tuned = |cc: u8, most: f32| f64::from(cc_to_bipolar(self.at(p, cc), most));
        f64::from(key) + tuned(panel::SG_COARSE, 7.0) + tuned(panel::SG_FINE, 100.0) / 100.0
    }

    /// The pitch of any panel that plays a key, by the ten bits the synth holds a knob at, on `unit`.
    fn sounds_on(&self, p: usize, key: u8, unit: &UnitTuning) -> Option<f64> {
        let key = if p == LEFT { key } else { *self.keys(p).first()? };
        let knob = |cc| (f64::from(cc_to_ten_bit(self.at(p, cc))) - 516.0) / 511.5;
        Some(f64::from(key) + 7.0 * knob(panel::SG_COARSE) + knob(panel::SG_FINE) + unit.sounds[p][usize::from(key % 12)] / 100.0)
    }

    fn bands(&self, p: usize) -> [u8; 3] {
        [panel::RESO_1, panel::RESO_2, panel::RESO_3].map(|cc| self.at(p, cc))
    }

    /// Everything that shapes RIGHT, and its keys.
    fn right(&self) -> ([u8; 128], u8, Vec<u8>) {
        (self.live.panels[RIGHT], self.volume(RIGHT), self.keys(RIGHT))
    }
}

fn hold(file: &PhraseFile) -> Hold {
    file.keyed.hold.unwrap()
}

#[test]
fn it_is_a_phrase_that_is_loudest_where_the_tap_was() {
    let read = Phrase::from_json("again", &serde_json::to_string(&*WOVEN).unwrap()).unwrap();
    assert_eq!((read.says(), read.home_key()), (WOVEN.says.as_str(), WOVEN.key));
    let all = |file: &PhraseFile| levels_db(file, &[LEFT, CENTER, RIGHT]);
    assert_eq!(loudest(&all(&WOVEN)), loudest(&all(&GLASS)));
    let f = &WOVEN.frames;
    assert!([&f.left.volume, &f.center.volume, &f.right.volume].iter().all(|v| v.iter().all(|x| *x <= 100)));
    // What the window shows of it.
    assert_eq!(read.says(), "Your sound's strike, then a breath for as long as you hold the key");
    let mut machine = breath();
    machine.made_by = "a WAV".into();
    assert_eq!(weave(&GLASS, &machine).unwrap().says, "Your sound's strike, then the other sound for as long as you hold the key");
}

#[test]
fn it_strikes_as_the_tap_does_with_the_breath_under_it() {
    let mut rig = Rig::plain(&WOVEN);
    let struck_at = loudest(&levels_db(&GLASS, &[LEFT, CENTER]));
    for i in 0..struck_at + 3 {
        rig.tick(&[WOVEN.key]);
        let of_the_tap = [GLASS.frames.left.volume[i], GLASS.frames.center.volume[i]];
        assert_eq!([LEFT, CENTER].map(|p| rig.volume(p)), of_the_tap, "frame {i}");
    }
    let (tones, air) = (levels_db(&WOVEN, &[LEFT, CENTER]), levels_db(&WOVEN, &[RIGHT]));
    assert!((struck_at..struck_at + 3).all(|i| air[i] < tones[i] - TEXTURE_UNDER_DB), "{:?} over {:?}", &tones[..6], &air[..6]);
}

#[test]
fn under_a_held_key_the_breath_goes_round_and_the_tones_stand() {
    let texture = breath();
    let (mine, its) = (hold(&WOVEN), hold(&texture));
    let round = mine.to - mine.from;
    assert_eq!(round, its.to - its.from);
    let struck_at = loudest(&levels_db(&GLASS, &[LEFT, CENTER]));
    let laws = &WOVEN.laws;
    let mut rig = Rig::plain(&WOVEN);
    rig.ticks(mine.from, &[WOVEN.key]);
    let level = |v: u8| laws.volume_db(v.into());
    // Both stand as far under the louder one's strike, or the softer one is lost in the breath.
    let strike = most(&[LEFT, CENTER].map(|p| levels_db(&WOVEN, &[p])[struck_at]));
    let stands = [LEFT, CENTER].map(|p| {
        let under = strike - levels_db(&WOVEN, &[p])[mine.from];
        assert!((under - TONES_UNDER_DB).abs() < 0.8, "panel {p} stands {under:.1} dB under the strike");
        rig.volume(p)
    });
    let (mut quiet, mut loud) = (127, 0);
    for i in 0..2 * round + 40 {
        rig.tick(&[WOVEN.key]);
        let frame = its.from + i % round;
        assert_eq!(Some(rig.bands(RIGHT)), texture.frames.right.bands[frame], "tick {i}: RIGHT's resonators");
        assert_eq!([LEFT, CENTER].map(|p| rig.volume(p)), stands, "tick {i}: a tone moved");
        (quiet, loud) = (quiet.min(rig.volume(RIGHT)), loud.max(rig.volume(RIGHT)));
    }
    let swing = |low: u8, high: u8| level(high) - level(low);
    let own = &texture.frames.right.volume[its.from..its.to];
    let want = swing(*own.iter().min().unwrap(), *own.iter().max().unwrap());
    assert!((swing(quiet, loud) - want).abs() < 2.0 && want > 6.0, "{:.1} dB for {want:.1}", swing(quiet, loud));
    let under = most(&levels_db(&WOVEN, &[LEFT, CENTER])) - most(&levels_db(&WOVEN, &[RIGHT]));
    assert!((under - TEXTURE_UNDER_DB).abs() < 0.8, "the breath is {under:.1} dB under the strike");
}

#[test]
fn another_key_moves_the_tones_and_leaves_the_breath() {
    let home = WOVEN.key;
    for by in [-7i16, 5, 12] {
        let key = (i16::from(home) + by) as u8;
        let [mut plain, mut moved] = [(); 2].map(|()| Rig::plain(&WOVEN));
        for i in 0..400 {
            plain.tick(&[home]);
            moved.tick(&[key]);
            assert_eq!(moved.right(), plain.right(), "{by} semitones, tick {i}: RIGHT moved with the key");
        }
        for p in [LEFT, CENTER] {
            let went = moved.sounds(p, key) - plain.sounds(p, home);
            assert!((went - f64::from(by)).abs() < 0.02, "panel {p} went {went:.2} semitones for {by}");
            let sounding = |r: &Rig, key: u8| if p == LEFT { key } else { r.keys(p)[0] };
            // Both knobs were rounded to a step.
            let hz = |r: &Rig, key: u8, off: f64| WOVEN.laws.corner_hz(p, (f64::from(r.at(p, panel::DLPF_CUTOFF)) + off) / 127.0, sounding(r, key));
            let want = |off: f64| hz(&plain, home, off) * (f64::from(by) / 12.0).exp2();
            assert!(hz(&moved, key, -1.0) <= want(0.5) && want(-0.5) <= hz(&moved, key, 1.0), "panel {p}: {:.0} Hz for {:.0}", hz(&moved, key, 0.0), want(0.0));
        }
    }
}

/// As far as the hum that comes with the app goes. LEFT cannot take another key for it.
#[test]
fn a_hummed_line_moves_the_tones_and_leaves_the_breath() {
    let hum = json!({ "expression": { "name": "up", "frame_s": 1.0, "lanes": { "pitch_st": [0.0, 7.3] } }, "lanes": ["pitch"] });
    for key in [WOVEN.key, WOVEN.key - 7, WOVEN.key + 5] {
        let (mut plain, mut moved) = (Rig::plain(&WOVEN), Rig::of(&WOVEN, json!({}), Some(hum.clone())));
        for n in 0..100 {
            plain.tick(&[key]);
            moved.tick(&[key]);
            let asked = 7.3 * n as f64 / 100.0;
            for p in [LEFT, CENTER] {
                let by = moved.sounds(p, key) - plain.sounds(p, key);
                assert!((by - asked).abs() < 0.04, "key {key}, tick {n}: panel {p} moved {by:.2} semitones for {asked:.2}");
            }
            assert_eq!(moved.right(), plain.right(), "key {key}, tick {n}: RIGHT moved with the hum");
        }
    }
}

/// A line wider than LEFT's tuning. CENTER could go on by taking other keys, and does not leave LEFT.
#[test]
fn a_line_too_wide_for_left_takes_both_tones_as_far_as_it_goes() {
    for (file, name) in [(&*WOVEN, "woven"), (&*GLASS, "struck")] {
        for top in [12.0, -12.0] {
            let line = json!({ "expression": { "name": "wide", "frame_s": 0.4, "lanes": { "pitch_st": [0.0, top] } }, "lanes": ["pitch"] });
            let (mut plain, mut moved) = (Rig::plain(file), Rig::of(file, json!({}), Some(line)));
            let mut went = [0.0; 2];
            for n in 0..39 {
                plain.tick(&[file.key]);
                moved.tick(&[file.key]);
                went = [LEFT, CENTER].map(|p| moved.sounds(p, file.key) - plain.sounds(p, file.key));
                assert!((went[0] - went[1]).abs() < 0.04, "{name}, tick {n}: LEFT went {:.2} semitones and CENTER {:.2}", went[0], went[1]);
            }
            // COARSE and FINE go 7.9 either way, from where LEFT's own tone is tuned.
            let end = 7.9 * f64::signum(top) - file.frames.left.bend[0].unwrap();
            assert!((went[0] - end).abs() < 0.04, "{name}: {went:?} for {top}, and LEFT ends at {end:.2}");
        }
    }
}

/// CENTER's key is the key held and an interval. Over the top of the keyboard it takes the last key and
/// tunes it up, whether the key came first or over one held.
#[test]
fn a_key_pressed_over_a_held_one_keeps_both_tones() {
    let home = WOVEN.key;
    let last = (96 - i16::from(WOVEN.keyed.center_interval)) as u8;
    let bend = WOVEN.frames.center.bend[0].unwrap();
    for key in [last + 1, last + 4, last + 7] {
        let mut alone = Rig::plain(&WOVEN);
        alone.ticks(40, &[key]);
        for order in [[home, key], [key, home]] {
            let mut rig = Rig::plain(&WOVEN);
            rig.ticks(40, &order[..1]);
            rig.ticks(40, &order);
            assert_eq!(rig.keys(CENTER).len(), 2, "{order:?}: CENTER holds {:?}", rig.keys(CENTER));
            rig.ticks(40, &[key]);
            assert_eq!(rig.keys(CENTER), [96], "{order:?}, the lower one let go");
            let wants = f64::from(key) + f64::from(WOVEN.keyed.center_interval) + bend;
            assert!((rig.sounds(CENTER, key) - wants).abs() < 0.03, "{order:?}: CENTER sounds {:.2} for {wants:.2}", rig.sounds(CENTER, key));
            assert_eq!(rig.at(CENTER, panel::DLPF_CUTOFF), alone.at(CENTER, panel::DLPF_CUTOFF), "{order:?}");
        }
    }
    // A key too high for CENTER takes nothing from the one held under it.
    let mut rig = Rig::plain(&WOVEN);
    rig.ticks(40, &[last + 1]);
    rig.ticks(40, &[last + 1, 96]);
    assert_eq!(rig.keys(CENTER), [96], "CENTER on the lower key's tone");
}

/// The frame from which neither tone falls any more.
fn settled(file: &PhraseFile) -> usize {
    let (f, from) = (&file.frames, hold(file).from);
    (0..from).rfind(|&i| f.left.volume[i] != f.left.volume[from] || f.center.volume[i] != f.center.volume[from]).unwrap() + 1
}

#[test]
fn however_short_the_press_the_whole_strike_plays_and_then_the_release() {
    let (mine, settled) = (hold(&WOVEN), settled(&WOVEN));
    assert!((15..60).contains(&settled), "{settled}");
    let level = |v: u8| WOVEN.laws.volume_db(v.into());
    for held in [1, 2, 4, 10] {
        let [mut tapped, mut kept] = [(); 2].map(|()| Rig::plain(&WOVEN));
        for i in 0..settled {
            kept.tick(&[WOVEN.key]);
            tapped.ticks(1, &[WOVEN.key][..usize::from(i < held)]);
            assert_eq!([CENTER, RIGHT].map(|p| tapped.volume(p)), [CENTER, RIGHT].map(|p| kept.volume(p)), "{held} ticks, frame {i}");
            if kept.volume(LEFT) > 0 {
                // LEFT's own envelope closes once its key is up, and its volume makes up for it.
                let more = level(tapped.volume(LEFT)) - level(kept.volume(LEFT));
                assert!((-0.1..7.0).contains(&more), "{held} ticks, frame {i}: LEFT is {more:.1} dB over the held one");
            }
        }
        for i in 0..WOVEN.frames.class.len() - mine.release_from {
            tapped.tick(&[]);
            assert_eq!(tapped.volume(RIGHT), WOVEN.frames.right.volume[mine.release_from + i], "{held} ticks, {i} into the release");
        }
        tapped.tick(&[]);
        assert_eq!([LEFT, CENTER, RIGHT].map(|p| tapped.volume(p)), [0; 3], "{held} ticks: it is still open");
        assert!(tapped.app.is_empty(), "{held} ticks: {:?} still sound", tapped.app);
    }
}

#[test]
fn the_lift_plays_the_textures_release_and_the_tones_go_with_it() {
    let texture = breath();
    let (mine, its) = (hold(&WOVEN), hold(&texture));
    let after = texture.frames.class.len() - its.release_from;
    // Let go in the hold, and as soon as the tap has settled.
    for held in [mine.from + 130, settled(&WOVEN)] {
        let mut rig = Rig::plain(&WOVEN);
        rig.ticks(held, &[WOVEN.key]);
        let mut center = vec![rig.volume(CENTER)];
        for i in 0..after {
            rig.tick(&[]);
            assert_eq!(Some(rig.bands(RIGHT)), texture.frames.right.bands[its.release_from + i], "{held}, tick {i}");
            assert_eq!(rig.volume(RIGHT), WOVEN.frames.right.volume[mine.release_from + i], "{held}, tick {i}");
            center.push(rig.volume(CENTER));
        }
        assert!(center.is_sorted_by(|a, b| a >= b) && center[after] < center[1] / 2, "{held}: CENTER goes {center:?}");
        rig.tick(&[]);
        assert_eq!([LEFT, CENTER, RIGHT].map(|p| rig.volume(p)), [0; 3], "{held}: it is still open");
        assert!(rig.app.is_empty(), "{held}: {:?} still sound", rig.app);
    }
}

#[test]
fn the_breath_control_moves_the_breath_alone() {
    let [mut plain, mut more] = [0.0, 6.0].map(|db| Rig::of(&WOVEN, json!({ "breath_db": db }), None));
    let level = |rig: &Rig| WOVEN.laws.volume_db(rig.volume(RIGHT).into());
    for i in 0..300 {
        plain.tick(&[WOVEN.key]);
        more.tick(&[WOVEN.key]);
        assert_eq!([LEFT, CENTER].map(|p| more.volume(p)), [LEFT, CENTER].map(|p| plain.volume(p)), "tick {i}");
        if plain.volume(RIGHT) > 4 {
            let by = level(&more) - level(&plain);
            assert!((by - 6.0).abs() < 1.3, "tick {i}: the breath moved {by:.1} dB");
        }
    }
}

#[test]
fn a_struck_file_from_before_is_read_and_written_as_it_was() {
    const OLD: &str = r#"{"rings":true,"center_interval":7,"partials":true}"#;
    let read: KeyedSound = serde_json::from_str(OLD).unwrap();
    assert!(read.right_is_a_tone());
    assert_eq!(serde_json::to_string(&read).unwrap(), OLD);
    assert!(!serde_json::to_string(&*GLASS).unwrap().contains("right_is_noise"));
    // Its RIGHT still goes with the key.
    let mut rig = Rig::plain(&GLASS);
    rig.ticks(5, &[GLASS.key + 5]);
    assert_eq!(rig.keys(RIGHT), [GLASS.noises[0].keys[0] + 5]);
    // An app from before the new field refuses a file that has it, as this one does a later one's.
    let later = serde_json::from_str::<KeyedSound>(r#"{"partials":true,"later":true}"#).unwrap_err().to_string();
    assert!(later.contains("unknown field `later`"), "{later}");
}

#[test]
fn the_two_strongest_tones_play_whichever_panels_had_them() {
    // The lowest tone 20 dB down: the two above it lead.
    let mut tap = GLASS.clone();
    for v in &mut tap.frames.left.volume {
        *v = moved(&tap.laws, *v, -20.0);
    }
    let woven = weave(&tap, &breath()).unwrap();
    for (p, from, made) in [(LEFT, CENTER, 1299.0), (CENTER, RIGHT, 2380.0)] {
        let hz = tone(&woven, p).unwrap().hz;
        assert!((hz / made - 1.0f64).abs() < 0.005, "panel {p} plays {hz:.0} Hz for {made}");
        let (was, is) = (levels_db(&tap, &[from]), levels_db(&woven, &[p]));
        let at = loudest(&was);
        assert!((was[at] - is[at]).abs() < 0.8, "{made} Hz went from {:.1} to {:.1} dB", was[at], is[at]);
    }
    // One tone alone plays on LEFT, with CENTER shut.
    let mut single = GLASS.clone();
    single.frames.left.volume.fill(0);
    single.frames.right.volume.fill(0);
    let woven = weave(&single, &breath()).unwrap();
    assert!((tone(&woven, LEFT).unwrap().hz / 1299.0 - 1.0).abs() < 0.005 && woven.frames.center.volume.iter().all(|v| *v == 0));
}

/// The struck fit plays tones up to 5000 Hz, and half a semitone from a key ends at 4309.
#[test]
fn a_small_glass_or_a_bell_is_woven_too() {
    let ring: [&[(f64, f64, f64)]; 4] = [
        &[(1500.0, 1.0, 1.0), (4500.0, 0.8, 0.8)],
        &[(1500.0, 1.0, 1.0), (4900.0, 0.8, 0.8)],
        &[(2100.0, 1.0, 1.2), (4600.0, 0.8, 0.9), (7300.0, 0.5, 0.5)],
        &[(4990.0, 1.0, 1.0)],
    ];
    for tones in ring {
        let struck = fit_one(&made::tap(tones), made::RATE, [false; 3], Kind::Struck).unwrap().file;
        let woven = weave(&struck, &breath()).unwrap_or_else(|why| panic!("{tones:?}: {why}"));
        for (p, (made, ..)) in [LEFT, CENTER].into_iter().zip(tones) {
            let hz = tone(&woven, p).unwrap().hz;
            assert!((hz / made - 1.0).abs() < 0.005, "panel {p} plays {hz:.0} Hz for {made}");
        }
        let mut rig = Rig::plain(&woven);
        rig.ticks(20, &[woven.key]);
        assert!(rig.volume(LEFT) > 0, "{tones:?}: LEFT is shut");
        // One tone alone leaves CENTER shut.
        assert_eq!(rig.volume(CENTER) > 0 && !rig.keys(CENTER).is_empty(), tones.len() > 1, "{tones:?}: CENTER holds {:?}", rig.keys(CENTER));
    }
}

/// A second tone that is struck softer than the tones stand has nothing to fall to, and may not swell.
#[test]
fn a_soft_second_tone_stays_as_soft_as_it_was_struck() {
    let mut tap = GLASS.clone();
    for v in &mut tap.frames.center.volume {
        *v = moved(&tap.laws, *v, -20.0);
    }
    tap.frames.right.volume.fill(0);
    let struck_at = loudest(&levels_db(&tap, &[LEFT, CENTER]));
    let center = weave(&tap, &breath()).unwrap().frames.center.volume;
    assert!(center[struck_at] > 0 && center.iter().all(|v| *v <= center[struck_at]), "struck at {}, then {}", center[struck_at], center[200]);
}

#[test]
fn a_tap_that_falls_slowly_has_settled_before_the_hold_begins() {
    let mut texture = breath();
    let its = Hold { from: 10, to: 25, release_from: 310 };
    texture.keyed.hold = Some(its);
    let woven = weave(&GLASS, &texture).unwrap();
    let mine = hold(&woven);
    assert!(mine.from > 25 && (mine.from - its.from).is_multiple_of(15), "{mine:?}");
    let f = &woven.frames;
    for tone in [&f.left.volume, &f.center.volume] {
        assert!(tone[mine.from..mine.to].iter().all(|v| *v == tone[mine.from]), "a tone falls inside the hold: {:?}", &tone[mine.from..mine.to]);
        assert!(tone[mine.from - 15..mine.from].iter().any(|v| *v >= tone[mine.from]));
    }
    // The noise goes round all the way to it.
    assert!((10..mine.to).all(|i| f.right.bands[i] == texture.frames.right.bands[10 + (i - 10) % 15]));
}

#[test]
fn what_cannot_be_woven_says_why() {
    let why = |tap: &PhraseFile, texture: &PhraseFile| weave(tap, texture).unwrap_err();
    let texture = breath();
    assert!(why(&texture, &texture).contains("has to be a struck sound"));
    assert!(why(&GLASS, &GLASS).contains("dies away by itself"));
    let mut tones = GLASS.clone();
    tones.keyed.rings = false;
    tones.keyed.hold = Some(Hold { from: 5, to: 15, release_from: 15 });
    assert!(why(&GLASS, &tones).contains("no noise on RIGHT"));
    let mut shut = texture.clone();
    shut.frames.right.volume.fill(0);
    assert!(why(&GLASS, &shut).contains("no noise on RIGHT"));
    let mut elsewhere = texture.clone();
    elsewhere.laws.mixer_db[10][1] += 1.0;
    assert!(why(&GLASS, &elsewhere).contains("two synths"));
    let mut elsewhere = texture.clone();
    elsewhere.laws.resonators[RIGHT][0][0] += 0.05;
    assert!(why(&GLASS, &elsewhere).contains("two synths"));
    let mut broken = texture.clone();
    broken.frames.class.pop();
    assert!(why(&GLASS, &broken).starts_with("the texture: "));
    let mut silent = GLASS.clone();
    for v in [&mut silent.frames.left.volume, &mut silent.frames.center.volume, &mut silent.frames.right.volume] {
        v.fill(0);
    }
    assert!(why(&silent, &texture).contains("the tap has no tone"));
    // Without partials RIGHT is noise already, and the field would say nothing.
    let mut odd = texture;
    odd.keyed.right_is_noise = true;
    assert!(Phrase::new("odd", odd).unwrap_err().contains("right_is_noise"));
}

/// With a calibration every kind of kept sound that has a pitch comes out alike on a synth in tune and on
/// one whose keys are off. One of air and noise has none.
#[test]
fn every_kind_of_kept_sound_is_put_in_tune() {
    let row = |by: [f64; 3]| -> [f64; 12] { std::array::from_fn(|k| by[k % 3]) };
    let [right, off] = [[row([0.0; 3]); 3], [row([-5.0, 2.0, -9.0]), row([4.0, 0.0, -3.0]), row([-14.0, -2.0, -8.0])]]
        .map(|sounds| UnitTuning { sounds, meant: Default::default() });
    // One pitch: heard as a voice, the glass jumps from tone to tone, further than COARSE goes.
    let voiced = fit_one(&made::tap(&[(560.0, 1.0, 1.2)]), made::RATE, [false; 3], Kind::Voiced).unwrap().file;
    for file in [GLASS.clone(), voiced, WOVEN.clone()] {
        let mut rigs = [right, off].map(|unit| {
            let mut rig = Rig::plain(&file);
            rig.runner.tune_phrase_to(PhraseTuning { keys: Some(unit), ..Default::default() });
            rig
        });
        let mut heard = [0; 3];
        for key in [file.key, file.key - 5, file.key + 4] {
            for _ in 0..30 {
                rigs.iter_mut().for_each(|rig| rig.tick(&[key]));
                let [a, b] = [(right, 0), (off, 1)].map(|(unit, i)| [LEFT, CENTER, RIGHT].map(|p| rigs[i].sounds_on(p, key, &unit)));
                for p in [LEFT, CENTER, RIGHT] {
                    let noise = p == RIGHT && !file.keyed.right_is_a_tone() || p == CENTER && rigs[0].at(CENTER, panel::SG_MOD_ON) > 0;
                    let (Some(a), Some(b), false) = (a[p], b[p], noise) else { continue };
                    assert!((a - b).abs() < 0.02, "{} on key {key}: panel {p} is {:.1} cents off", file.says, 100.0 * (b - a));
                    heard[p] += 1;
                }
            }
            rigs.iter_mut().for_each(|rig| rig.ticks(200, &[]));
        }
        assert!(heard[LEFT] > 50, "{}: {heard:?} tones were looked at", file.says);
    }
}

/// By the measure the fits are scored with. The synth has the last word.
#[test]
fn neither_sound_loses_its_own_part() {
    let near = |sound: &[f32], frames: std::ops::Range<usize>, file: &PhraseFile, at: usize| predicted_apart(sound, made::RATE, frames, file, at).unwrap();
    let texture = breath();
    let strike = [&*GLASS, &*WOVEN].map(|file| near(&made::glass(), 0..5, file, 2));
    let heard_from = texture.frames.right.volume.iter().position(|v| *v > 0).unwrap();
    let round = hold(&texture).from - heard_from..hold(&texture).to - heard_from;
    let middle = [&texture, &*WOVEN].map(|file| near(&made::breath(), round.clone(), file, hold(file).from));
    assert!(strike[1] - strike[0] < 3.0, "the first 50 ms are {:.2} dB from the tap, struck alone {:.2}", strike[1], strike[0]);
    assert!(middle[1] - middle[0] < 3.0, "the hold is {:.2} dB from the breath, the breath alone {:.2}", middle[1], middle[0]);
}
