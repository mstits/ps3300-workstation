//! A movement on a strike that has a breath under it, as Make it breathe keeps one.

use ps3300_core::curves::volume_db;
use ps3300_core::expression::{self, Expression, Lane, Lanes};
use ps3300_core::play_sound::{self, Kind};
use ps3300_core::weave;

use super::*;

const WOVEN: &str = "Tap woven";
/// The hum's three notes and more, and long after the tap alone would be over.
const HELD: Duration = Duration::from_millis(2_000);
/// The blow of the tap, from the key on.
const BLOW: Duration = Duration::from_millis(100);

/// A glass tapped once: two pitches that fall 40 dB in 0.4 s.
fn tap() -> Vec<f32> {
    let tone = |hz: f32, t: f32| (std::f32::consts::TAU * hz * t).sin();
    (0..6_400).map(|i| i as f32 / 16_000.0).map(|t| 0.3 * 10f32.powf(-5.0 * t) * (tone(500.0, t) + tone(1310.0, t))).collect()
}

/// What a key held for [`HELD`] did.
#[derive(Debug)]
struct Heard {
    /// The loudest LEFT was asked to be in [`BLOW`], dB on the measured law.
    blow_db: f64,
    /// How often the sound was struck.
    strikes: u64,
    /// How far LEFT's pitch went from where it began, in steps of COARSE.
    bent: u8,
    /// The volumes as the key went up.
    at_the_end: [u8; 3],
}

impl Rig {
    /// The woven tap is kept and chosen. Gives the key that plays it as it was recorded too.
    fn with_a_woven_tap(tag: &str) -> (Self, u8) {
        let mut r = Self::new(tag);
        let struck = play_sound::fit_one(&tap(), 16_000.0, [false; 3], Kind::Struck).unwrap().file;
        let file = weave::weave(&struck, &weave::breath()).unwrap();
        r.server.phrases().unwrap().save_new(WOVEN, &file).unwrap();
        r.sw.choose_sentence(WOVEN).unwrap();
        (r, file.key)
    }

    fn coarse(&self) -> u8 {
        self.synth.edit_buffer().unwrap().cc(CcTarget::Panel(0), panel::SG_COARSE).unwrap()
    }

    /// Hold `key` with `movement` on the sound.
    fn held_with(&mut self, movement: Option<&str>, key: u8) -> Heard {
        self.sw.choose_movement(movement).unwrap();
        self.until("it stands ready", |r| r.live().is_some_and(|l| !l.playing) && r.volumes() == [0; 3]);
        let (struck, at_rest, from) = (self.live().unwrap().phrases, self.coarse(), Instant::now());
        self.synth.play_key(key, true);
        let mut bent = 0;
        self.until("the key was held", |r| {
            bent = bent.max(r.coarse().abs_diff(at_rest));
            from.elapsed() > HELD
        });
        let (strikes, at_the_end) = (self.live().unwrap().phrases - struck, self.volumes());
        self.synth.play_key(key, false);
        let blow_db = (self.synth.received_timed().iter())
            .filter(|(at, m)| *at >= from && *at < from + BLOW && m[..2] == [0xb0, mixer::CH_VOLUME[0]])
            .map(|(_, m)| volume_db(m[2]))
            .fold(f64::NEG_INFINITY, f64::max);
        Heard { blow_db, strikes, bent, at_the_end }
    }
}

/// A hum bends the pitches of the strike and of what stands after it. The blow comes once and as hard as
/// the tap was, and the breath goes on under it. Seen failing with the whole hum laid over the sound.
#[test]
fn a_hum_on_a_woven_tap_bends_its_pitch_and_leaves_the_blow_and_the_breath() {
    let (mut r, key) = Rig::with_a_woven_tap("woven-hum");
    r.pick(StageMode::Sentence);
    r.until("it plays itself", |r| r.live().is_some_and(|l| l.playing));
    let [alone, hummed] = [None, Some("Rising hum")].map(|movement| r.held_with(movement, key));
    let said = format!("alone {alone:?}, and under the hum {hummed:?}");
    assert_eq!((alone.strikes, alone.bent), (1, 0), "{said}");
    assert!(alone.at_the_end.iter().all(|v| *v > 0), "{said}");
    assert!(hummed.bent > 20, "{said}");
    assert!((hummed.blow_db - alone.blow_db).abs() < 1.0, "{said}");
    assert_eq!(hummed.strikes, 1, "{said}");
    assert!(hummed.at_the_end.iter().all(|v| *v > 0), "{said}");
}

/// What a movement does to a woven sound is what its row says. One with no pitch, or whose pitch was drawn
/// flat, goes on it whole: with its pitch alone it would do nothing. So does every one on another sound.
#[test]
fn the_row_of_a_movement_says_what_it_does_to_the_sound_chosen() {
    let (mut r, _) = Rig::with_a_woven_tap("woven-rows");
    let hum = expression::find("Rising hum", None).unwrap();
    let flat = Lanes { pitch_st: vec![0.0; hum.lanes.pitch_st.len()], ..hum.lanes.clone() };
    r.server.expressions().unwrap().save_new(&Expression { name: "Flat".into(), lanes: flat, ..(*hum).clone() }).unwrap();
    let mut on = |sound: &str, movement: &str| {
        r.sw.choose_sentence(sound).unwrap();
        r.sw.choose_movement(Some(movement)).unwrap();
        let from = Instant::now() + LOOK;
        let row = r.sw.movements(from).into_iter().find(|m| m.name == movement).unwrap();
        let lanes = r.sw.sentence.policy(false).unwrap().spec().gesture.clone().unwrap().lanes;
        (lanes, row.again, row.does.unwrap())
    };
    let (lanes, again, does) = on(WOVEN, "Rising hum");
    assert_eq!((lanes, again, does.as_str()), (vec![Lane::Pitch], 0, "The sound gets higher and lower. It goes by once, and a longer sound goes on without it."));
    let (lanes, again, does) = on("Black cat", "Rising hum");
    assert_eq!((lanes, again), (vec![], 2));
    assert!(does.contains("louder and softer") && does.contains("higher and lower"), "{does}");
    let (lanes, again, does) = on(WOVEN, "Flat");
    assert_eq!((lanes, again), (vec![], 2));
    assert!(does.contains("louder and softer"), "{does}");
    let (lanes, _, does) = on(WOVEN, "Breathe");
    assert_eq!((lanes, does.as_str()), (vec![], "The sound gets louder and softer, brighter and darker. It repeats for as long as the sound lasts."));
}
