//! Bramble, the creature: how long a key is held, how high it is and how fast keys follow each other
//! decide what it says. Read from what a run would send, not from sound.

use ps3300_core::cc::{mixer, panel};
use ps3300_core::character::{self, BRAMBLE_POLICY};
use ps3300_core::codec::cc_to_bipolar;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::policy::{Policy, PolicyInputs, Runner, STAGE_SENSITIVITY_DB, TICK_HZ, stage_mode};
use ps3300_core::safety::SafetyLimiter;
use ps3300_core::semantic::SemanticPatch;
use ps3300_core::settings::Singing;

struct Rig {
    runner: Runner,
    live: HardwarePatch,
    ticks: u64,
    /// Notes the policy sent beside the key in the hand.
    notes: usize,
}

/// What one tick left: LEFT's volume, its pitch over the key in semitones, and how lively it is.
#[derive(Debug, Clone, Copy)]
struct Seen {
    volume: u8,
    over: f64,
    energy: f32,
    syllables: u64,
}

impl Rig {
    fn new() -> Self {
        Self::on(Policy::from_json(&serde_json::from_str(BRAMBLE_POLICY).unwrap()).unwrap())
    }

    /// Stage's Chirp with Bramble chosen in the window. There only the speed of the keys steers it.
    fn in_chirp() -> Self {
        let chosen = Singing { character: "Bramble".into(), ..Default::default() };
        Self::on(Policy::new(stage_mode("chirp", STAGE_SENSITIVITY_DB, chosen).unwrap()).unwrap())
    }

    fn on(policy: Policy) -> Self {
        let mut sound = SemanticPatch::from_hardware(&HardwarePatch::default());
        sound.apply(policy.spec().setup.as_ref().unwrap());
        Self { live: sound.to_hardware(Default::default()), runner: Runner::new(policy), ticks: 0, notes: 0 }
    }

    fn left(&self, cc: u8) -> u8 {
        self.live.get(CcTarget::Panel(0), cc)
    }

    fn volume(&self) -> u8 {
        self.live.get(CcTarget::Mixer, mixer::CH1_VOLUME)
    }

    fn tick(&mut self, key: Option<u8>) -> Option<Seen> {
        let time_s = self.ticks as f64 / TICK_HZ;
        self.ticks += 1;
        let inputs = PolicyInputs { keys: key.into_iter().collect(), time_s, ..Default::default() };
        let writes = self.runner.tick(time_s, &inputs, &self.live);
        assert!(writes.len() <= self.runner.policy().most_ccs_per_tick());
        for w in writes {
            self.live.set(w.target, w.cc, w.value);
        }
        assert!(SafetyLimiter::hot_panels(&self.live).is_empty(), "the speaker saver had to act");
        self.notes += self.runner.take_notes().len();
        let now = self.runner.live_character()?;
        // SCALE is 16', 8', 4' and 2' over its travel, an octave apart. A key sounds as written at 8'.
        let octave = f64::from((u16::from(self.left(panel::SG_SCALE)) * 4 / 128) as u8) - 1.0;
        Some(Seen {
            volume: self.volume(),
            over: 12.0 * octave + f64::from(cc_to_bipolar(self.left(panel::SG_COARSE), 7.0)),
            energy: now.energy?,
            syllables: now.syllables?,
        })
    }

    fn hold(&mut self, key: u8, ticks: usize) -> Vec<Seen> {
        (0..ticks).map(|_| self.tick(Some(key)).expect("a held key is performed")).collect()
    }

    fn rest(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.tick(None);
            assert_eq!(self.volume(), 0, "it goes on with no key down");
        }
    }
}

fn mean(of: impl Iterator<Item = f64>) -> f64 {
    let all: Vec<f64> = of.collect();
    all.iter().sum::<f64>() / all.len().max(1) as f64
}

/// The mean pitch over the key while it sounds.
fn pitch(seen: &[Seen]) -> f64 {
    mean(seen.iter().filter(|s| s.volume > 0).map(|s| s.over))
}

fn level(seen: &[Seen]) -> f64 {
    mean(seen.iter().map(|s| f64::from(s.volume)))
}

#[test]
fn a_tap_hears_one_whole_sound() {
    for (place, mut rig) in [("its policy", Rig::new()), ("Chirp", Rig::in_chirp())] {
        for tap in 0..60 {
            let seen = rig.hold(72, 12);
            let loudest = seen.iter().map(|s| s.volume).max().unwrap();
            assert!(loudest > 20 && seen[0].volume > 0, "{place}, tap {tap}: at most {loudest}");
            // It ends in the rest after it, or in the next sound where none was drawn between them.
            assert!(seen.iter().any(|s| s.volume == 0 || s.syllables > 1), "{place}, tap {tap}: the sound is cut at the lift");
            rig.rest(200);
        }
        assert!(place == "Chirp" || rig.notes == 0, "LEFT has the key from the hand on it");
    }
}

#[test]
fn a_held_key_settles_it() {
    // Each press draws its own phrases, so twenty holds stand for the run of them.
    let mut rig = Rig::new();
    let (mut early, mut late) = (Vec::new(), Vec::new());
    for _ in 0..20 {
        let seen = rig.hold(72, 900);
        assert!((seen[79].energy - 0.5).abs() < 0.05, "{:?}", seen[79]);
        assert!(seen[899].energy < 0.1, "after 9 s it is still at {}", seen[899].energy);
        early.extend_from_slice(&seen[..100]);
        late.extend_from_slice(&seen[500..]);
        rig.rest(400);
    }
    let (first, then) = (pitch(&early), pitch(&late));
    assert!(then < first - 3.0, "it went from {first:.1} st over the key to {then:.1}");
    assert!(level(&late) < 0.75 * level(&early), "from {:.0} to {:.0}", level(&early), level(&late));
}

#[test]
fn quick_playing_frightens_it() {
    let climb = |mut rig: Rig, down: usize, up: usize| {
        let mut seen = Vec::new();
        for (i, key) in (60..84).step_by(2).enumerate() {
            let s = rig.hold(key, down);
            if i >= 6 {
                seen.extend(s);
            }
            rig.rest(up);
        }
        seen
    };
    let last = |seen: &[Seen]| seen.last().unwrap().energy;
    // Its own policy also lifts it up to 5 semitones as the keys come faster. Chirp does not.
    for (place, rig, up) in [("its policy", Rig::new as fn() -> Rig, 5.0), ("Chirp", Rig::in_chirp, 2.0)] {
        let (slow, quick) = (climb(rig(), 12, 150), climb(rig(), 12, 3));
        assert!(last(&quick) > 0.85 && last(&slow) < 0.65, "{place}: energy {} played fast and {} played slowly", last(&quick), last(&slow));
        assert!(pitch(&quick) > pitch(&slow) + up, "{place}: {:.1} st over the key played fast and {:.1} played slowly", pitch(&quick), pitch(&slow));
        assert!(level(&quick) > 1.2 * level(&slow), "{place}: level {:.0} and {:.0}", level(&quick), level(&slow));
    }
}

#[test]
fn low_keys_have_a_large_body_and_high_keys_a_small_one() {
    let mut rig = Rig::new();
    let mut body = |key: u8| {
        rig.hold(key, 60);
        rig.left(panel::RESO_3)
    };
    let sizes = [48, 60, 72, 84, 96].map(&mut body);
    assert!(sizes.windows(2).all(|w| w[1] > w[0] + 10), "{sizes:?}");
}

#[test]
fn there_are_eight_kinds_of_sound_and_a_phrase_opens_with_a_short_one() {
    let c = &character::named("Bramble").unwrap().character;
    assert_eq!((c.classes.len(), c.syllables.len()), (8, 74));
    // A tap hears no more than a phrase's first sound, so each one is short.
    let mut opens = true;
    for place in character::named("Bramble").unwrap().recital().unwrap() {
        if let Some(i) = place.filter(|_| opens) {
            assert!(c.syllables[i].st.len() <= 10, "a phrase opens with {} frames", c.syllables[i].st.len());
        }
        opens = place.is_none();
    }
}
