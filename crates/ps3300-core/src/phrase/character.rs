//! Who says a phrase: Bright or Low, by an amount from 0 to 1.
//!
//! The plain phrase is worked out first. A character then changes what LEFT and CENTER do while they
//! make the voice: the resonators, the low-pass, COARSE and FINE, and PEAK on CENTER. Nothing else
//! passes through here, so the consonants stay as planned: RIGHT, CENTER while it makes noise, the
//! three volumes and the timing. A control a character moved goes back to the plain phrase's value
//! before CENTER makes noise, and at once when the amount comes to 0 ([`Worn`]).
//!
//! How the mouth moves tells one word from another, most of all on the fast way out of a w or an l and
//! into a p. So a character leaves that as planned: the shape of each resonator's way, LEFT's low-pass,
//! and CENTER's wherever the plan has it under [`WORDS_HZ`]. What makes it another voice is its pitch, a
//! second pitch beside it, the size of its body and the colour over the words.
//!
//! Bright is precise and restrained:
//! - The melody closes in on notes [`NOTES_ST`] apart, counted from the held key, or in a kept sound from
//!   its own pitch. At 1 it steps from one to the next with no glide.
//! - CENTER stands over LEFT by up to a minor third, 6:5, the third a struck bell has. The two rows
//!   of harmonics then meet only at every sixth line of LEFT's, which is the metallic edge. The
//!   interval goes with the square root of the amount, so the slow beats of a small detuning are
//!   passed within the first few hundredths.
//! - PEAK on CENTER comes up to [`RING_PEAK`].
//!
//! Low is fluid:
//! - The melody is wider than planned, wanders, and slides up into each voiced stretch.
//! - CENTER drifts beside LEFT.
//! - The body is a twentieth larger.
//! - CENTER's low-pass drifts over the words, and its PEAK with it. The drifts come from the count of
//!   phrases in the run ([`Scene::seed`]): each press has its own, and the same press of another run
//!   has the same.
//!
//! The pulse width is left alone: PWM INTENSITY moves only the pwm wave form, and a phrase is planned
//! on a sawtooth. The characters are for sentences and other voiced sounds.
//!
//! Every figure from here on was measured on earlier plans of the three sentences. The plans the app
//! carries now have not been recorded.
//!
//! Both characters moved the mouth once. Takes from the synth, each heard eight times by a speech
//! recognizer, say what each part cost by itself. Of the words of Wash the cup, mouth shapes held for
//! 40 ms left 0.40, a lean toward the shape 70 ms on 0.53, a slow drift of the resonators 0.60, a slide
//! from 6.25 st under 0.65 and a body up to a fifth larger 0.73. Bright on one held note, with the
//! mouth as planned, kept 0.85 and 0.70 of them in two takes, so it has notes.
//!
//! What the forms here keep at amount 1, as the mean of the takes:
//!
//! | | Black cat | Fresh bread | Wash the cup |
//! |---|---|---|---|
//! | plain, 2, 3 and 3 takes | 0.98 | 0.96 | 0.94 |
//! | Bright, one take each | 1.00 | 1.00 | 0.95 |
//! | Low, 2, 3 and 3 presses | 1.00 | 0.92 | 0.94 |
//!
//! Black cat kept nearly every word with the mouth moving too, so a size is chosen on all three. No
//! person has judged the sizes yet.

use std::collections::BTreeSet;

use super::*;
use crate::motion::noise;

/// A character that can say a phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum PhraseCharacter {
    /// Precise and restrained: it steps from note to note, with a metallic edge.
    #[serde(alias = "bright")]
    Bright,
    /// Fluid: a wide, sliding melody and a colour that never settles.
    #[serde(alias = "low")]
    Low,
}

/// How far apart Bright's notes lie, semitones.
const NOTES_ST: f64 = 3.0;
/// How far CENTER stands over LEFT at amount 1, semitones: 6:5.
const RING_ST: f64 = 3.156;
/// PEAK on CENTER at amount 1. The speaker saver counts a panel as hot from 0.756. Up to 0.5 PEAK
/// added under 1 dB on the synth (`reference/measured-response.md`).
const RING_PEAK: f64 = 0.6;

/// How much wider than planned Low's melody is at amount 1.
const WIDER: f64 = 0.3;
/// How much larger its body is at amount 1. The tract holds the words down to 0.85.
const BODY: f64 = 0.05;
/// How far under the melody a voiced stretch begins, semitones, and how many ticks the slide takes to
/// come to 0.37 of that.
const SWOOP_ST: f64 = 1.5;
const SWOOP_TICKS: f64 = 6.0;
/// The ticks a slide is followed for. It has 0.007 of its depth left then.
const SWOOP_MOST: usize = 30;
/// How far the pitch wanders, semitones either way.
const WANDER_ST: f64 = 1.5;
/// How far CENTER drifts from LEFT, semitones either way.
const APART_ST: f64 = 0.3;
/// Where CENTER's low-pass stands when the colour begins to drift, and from where it drifts in full, Hz.
/// Lower down it shapes a word: it comes to 1.6 kHz in the w of "wash" and the l of "leave".
const WORDS_HZ: [f64; 2] = [2800.0, 4000.0];
/// How far that corner drifts, octaves either way, and the most CENTER's PEAK comes to. In a software
/// model of the voice an octave down cost "leave" and an octave up cost "cup". The speaker saver counts
/// a panel as hot from 0.756.
const CORNER_OCT: f64 = 0.5;
const LIQUID_PEAK: f64 = 0.7;
/// New points a second on a drift's path: the pitch and the colour.
const PITCH_HZ: f64 = 0.8;
const COLOUR_HZ: f64 = 1.6;

/// Where a run stands when a character speaks.
pub(super) struct Scene<'a> {
    pub phrase: &'a Phrase,
    /// Which phrase of the run this is. It seeds the drifts.
    pub seed: u64,
    /// How long the phrase has sounded, s, by the 10 ms places it has taken.
    pub seconds: f64,
    /// Semitones a gesture beside the phrase asks for.
    pub bent: f64,
    /// Semitones LEFT and CENTER get on top to be in tune on this synth. They take up some of their travel.
    pub trim: [f64; 2],
}

/// One voice as a character has it. `voice.bend` is the whole pitch over the key.
struct Shaped {
    voice: Voice,
    tract: f64,
    /// PEAK, for CENTER only.
    peak: f64,
}

/// A slow path between -1 and 1: a new point drawn at each whole `x`, and an eased way between two.
/// The points are drawn from the seed, the track and their place, so a path never comes round.
fn wander(seed: u64, track: u64, x: f64) -> f64 {
    let path = seed.wrapping_mul(64).wrapping_add(track);
    let from = x.max(0.0).floor();
    let along = x.max(0.0) - from;
    let share = along * along * (3.0 - 2.0 * along);
    noise(path, from as u64) * (1.0 - share) + noise(path, from as u64 + 1) * share
}

/// How far a character may move something that stands at `hz`: 0 up to the lower of [`WORDS_HZ`], 1 from
/// the upper, in a straight line over the octaves between.
fn over_the_words(hz: f64) -> f64 {
    let [from, all] = WORDS_HZ;
    ((hz / from).log2() / (all / from).log2()).clamp(0.0, 1.0)
}

impl Scene<'_> {
    /// The voice panel `p` has at `at` in the table, if it makes one there.
    fn voice(&self, p: usize, at: f64) -> Option<Voice> {
        if !(0.0..=(self.phrase.frames() - 1) as f64).contains(&at) {
            return None;
        }
        let moment = self.phrase.at(at);
        match moment.center {
            _ if p == LEFT => moment.left,
            Some(Center::Voice(v)) => Some(v),
            _ => None,
        }
    }

    /// How many steps of `step` frames, up to `most`, the voice goes on for from `at` on one of `panels`.
    fn goes_on(&self, panels: &[usize], at: f64, step: f64, most: usize) -> usize {
        (1..=most).take_while(|&n| panels.iter().any(|&p| self.voice(p, at + step * n as f64).is_some())).count()
    }

    fn drift(&self, track: u64, hz: f64) -> f64 {
        wander(self.seed, track, self.seconds * hz)
    }

    /// Panel `p`'s voice `v` as `who` says it.
    fn shaped(&self, controls: &PhraseControls, who: PhraseCharacter, p: usize, v: Voice) -> Shaped {
        let amount = controls.amount;
        let (own, melody) = (self.phrase.own_pitch, v.bend * controls.pitch);
        let on_center = |x: f64| if p == CENTER { x } else { 0.0 };
        match who {
            PhraseCharacter::Bright => {
                let ring = RING_ST * amount.sqrt();
                // LEFT stops short of the end of its travel, so CENTER still has the interval over it.
                let notes = |st: f64| (st - own) / NOTES_ST;
                let note = own + NOTES_ST * notes(melody).round().clamp(notes(-TUNE_ST).ceil(), notes(TUNE_ST - RING_ST).floor());
                let on_top = [self.trim[LEFT], self.trim[CENTER] + ring];
                let [low, high] = [-TUNE_ST - on_top[0].min(on_top[1]), TUNE_ST - on_top[0].max(on_top[1])];
                let melody = (melody + amount * (note - melody) + self.bent).clamp(low, high);
                Shaped { voice: Voice { bend: melody + on_center(ring), ..v }, tract: controls.tract, peak: RING_PEAK * amount }
            }
            PhraseCharacter::Low => {
                // Both panels slide together, from where the first of them began.
                let since = self.goes_on(&[LEFT, CENTER], v.at, -controls.speed, SWOOP_MOST) as f64;
                let swoop = SWOOP_ST * (-since / SWOOP_TICKS).exp();
                let apart = on_center(APART_ST * self.drift(3, PITCH_HZ));
                let wide = own + (melody - own) * (1.0 + amount * WIDER);
                let bend = wide + self.bent + amount * (WANDER_ST * self.drift(2, PITCH_HZ) + apart - swoop);
                let colour = amount * on_center(over_the_words(v.corner_hz));
                let corner_hz = v.corner_hz * (colour * CORNER_OCT * self.drift(13, COLOUR_HZ)).exp2();
                let peak = colour * LIQUID_PEAK * (0.5 + 0.5 * self.drift(4, COLOUR_HZ));
                let [low, high] = PhraseControls::TRACT;
                Shaped { voice: Voice { bend, corner_hz, ..v }, tract: (controls.tract * (1.0 - amount * BODY)).clamp(low, high), peak }
            }
        }
    }
}

/// What a character has moved off the plain phrase.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Worn {
    /// The value the plain phrase last had for each control, by [`place`].
    plain: BTreeMap<(u8, u8), u8>,
    /// The controls of LEFT and CENTER that stand somewhere else.
    moved: BTreeSet<(u8, u8)>,
}

impl Worn {
    /// The settings of one tick, `plain`, as the character in the controls has them.
    pub(super) fn over(&mut self, plain: Settings, scene: Scene) -> Vec<Setting> {
        // The gesture's bend is in the voice a character shapes, and no key is moved under a voice.
        let Settings { laws, controls, keys, corner, lift: _, trim, mut out, said, noise_near, for_noise } = plain;
        // Without a voice the bends are a tuning, not a melody a character could flatten.
        let who = controls.character.filter(|_| controls.amount > 0.0 && scene.phrase.voice);
        if who.is_none() && self.moved.is_empty() {
            return out;
        }
        // The phrase never sets PEAK, so its plain value is the one its patch puts on CENTER.
        let laid = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(scene.phrase.patch()).to_hardware(Default::default());
        self.plain.insert((CENTER as u8, panel::DLPF_PEAK), laid.get(CcTarget::Panel(CENTER as u8), panel::DLPF_PEAK));
        self.plain.extend(out.iter().map(|&(target, cc, value)| (place(target, cc), value)));
        for (p, v) in said.into_iter().enumerate() {
            let (Some(who), Some(v)) = (who, v) else { continue };
            let as_said = scene.shaped(&controls, who, p, v);
            let controls = PhraseControls { pitch: 1.0, tract: as_said.tract, ..controls };
            let out_of_own = Vec::with_capacity(8);
            let mut own = Settings { laws, controls, keys, corner, lift: [0.0; 3], trim, out: out_of_own, said: [None; 2], noise_near, for_noise };
            own.set_voice(p, as_said.voice);
            if p == CENTER {
                own.set(CENTER, panel::DLPF_PEAK, knob_cc(as_said.peak));
            }
            for (target, cc, value) in own.out {
                let at = place(target, cc);
                match out.iter_mut().find(|s| (s.0, s.1) == (target, cc)) {
                    Some(set) => set.2 = value,
                    None => out.push((target, cc, value)),
                }
                if self.plain[&at] == value { self.moved.remove(&at) } else { self.moved.insert(at) };
            }
        }
        // CENTER's noise and a character laid down want the plain values back. The phrase may set
        // some of them itself on this tick.
        let goes = |&(p, _): &(u8, u8)| who.is_none() || (for_noise && usize::from(p) == CENTER);
        let back: Vec<(u8, u8)> = self.moved.iter().copied().filter(goes).collect();
        for at in back {
            self.moved.remove(&at);
            if !out.iter().any(|s| place(s.0, s.1) == at) {
                out.push((CcTarget::Panel(at.0), at.1, self.plain[&at]));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::PhraseCharacter::{Bright, Low};
    use super::*;
    use crate::safety::SafetyLimiter;

    const PEAK: u8 = panel::DLPF_PEAK;

    /// One tick of a run: what it sent, what the synth held after it and RIGHT's keys.
    struct Tick {
        sent: Vec<Setting>,
        synth: HardwarePatch,
        cluster: Vec<u8>,
    }

    impl Tick {
        fn at(&self, p: usize, cc: u8) -> u8 {
            self.synth.get(CcTarget::Panel(p as u8), cc)
        }

        /// The pitch panel `p` is tuned to, semitones over the key.
        fn pitch(&self, p: usize) -> f64 {
            let fine = f64::from(cc_to_bipolar(self.at(p, panel::SG_FINE), FINE_CENTS)) / 100.0;
            f64::from(cc_to_bipolar(self.at(p, panel::SG_COARSE), COARSE_ST)) + fine
        }

        fn bands(&self, p: usize) -> [u8; 3] {
            BANDS.map(|cc| self.at(p, cc))
        }

        /// What the phrase may write on panel `p`, as it stands.
        fn whole(&self, p: usize) -> Vec<(u8, u8)> {
            Phrase::fields().filter(|f| f.0 == CcTarget::Panel(p as u8)).map(|f| (f.1, self.at(p, f.1))).collect()
        }

        fn volumes(&self) -> [u8; 3] {
            mixer::CH_VOLUME.map(|cc| self.synth.get(CcTarget::Mixer, cc))
        }

        /// Whether CENTER is set to make noise.
        fn noise(&self) -> bool {
            self.at(CENTER, panel::SG_MOD_ON) == switch_to_cc(true)
        }

        /// Whether panel `p` can be heard with the voice.
        fn voices(&self, p: usize) -> bool {
            self.volumes()[p] > 0 && !(p == CENTER && self.noise())
        }
    }

    fn worn(character: PhraseCharacter, amount: f64) -> PhraseControls {
        PhraseControls { character: Some(character), amount, ..Default::default() }
    }

    fn named(name: &str) -> Phrase {
        built_in(name).unwrap().unwrap()
    }

    /// The first phrase of a run on a synth in tune, with no movement beside it.
    fn scene(phrase: &Phrase, seconds: f64) -> Scene<'_> {
        Scene { phrase, seed: 1, seconds, bent: 0.0, trim: [0.0; 2] }
    }

    /// A phrase on a synth that holds what it is sent, one tick every 10 ms: `presses` presses of
    /// `key`, each held past the end, with the controls `set` gives for each tick. `peak` is PEAK on
    /// CENTER before the run.
    fn said_by(phrase: &Phrase, key: u8, presses: usize, peak: u8, set: impl Fn(usize) -> PhraseControls) -> Vec<Tick> {
        let mut synth = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
        synth.set(CcTarget::Panel(CENTER as u8), PEAK, peak);
        let mut run = PhraseRun::default();
        let mut ticks: Vec<Tick> = Vec::new();
        for _ in 0..presses {
            let held = (phrase.frames() as f64 / set(ticks.len()).speed) as usize + 10;
            for n in 0..held + 10 {
                run.controls = set(ticks.len());
                let keys: &[u8] = if n < 10 { &[] } else { std::slice::from_ref(&key) };
                let now = tick(&mut run, phrase, &mut synth, ticks.len(), keys);
                ticks.push(now);
            }
        }
        ticks
    }

    /// Tick `n` of a run, on a synth that holds what it is sent.
    fn tick(run: &mut PhraseRun, phrase: &Phrase, synth: &mut HardwarePatch, n: usize, keys: &[u8]) -> Tick {
        let sent = run.step(phrase, n as f64 * FRAME_S, Hands { keys, restruck: false }, synth, |_, volume| volume);
        for &(target, cc, value) in &sent {
            synth.set(target, cc, value);
        }
        Tick { sent, synth: synth.clone(), cluster: run.noise_keys(phrase).to_vec() }
    }

    fn said(phrase: &Phrase, key: u8, presses: usize, controls: PhraseControls) -> Vec<Tick> {
        said_by(phrase, key, presses, 0, |_| controls)
    }

    #[test]
    fn at_amount_0_the_plain_phrase_is_sent_message_for_message() {
        for (name, _) in BUILT_IN {
            let phrase = named(name);
            for key in [NOTE_MIN, phrase.home_key(), NOTE_MAX] {
                for (pitch, speed, tract) in [(1.0, 1.0, 1.0), (2.0, 1.3, 0.85), (0.0, 0.7, 1.2)] {
                    let with = |character| PhraseControls { pitch, speed, tract, breath_db: 3.0, character, amount: 0.0 };
                    // PEAK stands where a hand left it: the plain phrase does not touch it.
                    let plain = said_by(&phrase, key, 2, 40, |_| with(None));
                    for who in [Bright, Low] {
                        let same = said_by(&phrase, key, 2, 40, |_| with(Some(who)));
                        for (i, (a, b)) in plain.iter().zip(&same).enumerate() {
                            assert_eq!(a.sent, b.sent, "{name}, {who:?} at 0, key {key}, tick {i}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_consonants_stay_as_planned() {
        for (name, _) in BUILT_IN {
            let phrase = named(name);
            for speed in [1.0, 1.7] {
                let with = |c: PhraseControls| PhraseControls { speed, breath_db: -4.0, ..c };
                let plain = said(&phrase, 60, 2, with(PhraseControls::default()));
                for who in [Bright, Low] {
                    let own = said(&phrase, 60, 2, with(worn(who, 1.0)));
                    let (mut noises, mut moved) = (0, 0);
                    for (i, (a, b)) in plain.iter().zip(&own).enumerate() {
                        let why = format!("{name}, {who:?}, speed {speed}, tick {i}");
                        assert_eq!(a.cluster, b.cluster, "RIGHT's keys: {why}");
                        assert_eq!(a.whole(RIGHT), b.whole(RIGHT), "RIGHT: {why}");
                        assert_eq!((a.volumes(), a.noise()), (b.volumes(), b.noise()), "{why}");
                        if a.noise() {
                            noises += 1;
                            assert_eq!(a.whole(CENTER), b.whole(CENTER), "CENTER's noise: {why}");
                        } else {
                            moved += usize::from(a.voices(CENTER) && a.whole(CENTER) != b.whole(CENTER));
                        }
                    }
                    assert!(noises > 5 && moved > 50, "{name}, {who:?}: {noises} ticks of noise and {moved} of voice moved");
                }
            }
        }
    }

    #[test]
    fn laid_down_it_leaves_the_plain_phrase() {
        let phrase = named("Black cat");
        let plain = said(&phrase, 64, 1, PhraseControls::default());
        for who in [Bright, Low] {
            // Laid down in voice, in noise and in a rest, and while it waits for a key.
            for until in (2..plain.len()).step_by(5) {
                let own = said_by(&phrase, 64, 1, 0, |tick| worn(who, if tick < until { 1.0 } else { 0.0 }));
                for (i, (a, b)) in plain.iter().zip(&own).enumerate().skip(until) {
                    assert_eq!(a.synth, b.synth, "{who:?} until tick {until}: tick {i}");
                }
            }
        }
    }

    /// The run goes over to another sentence in the middle of a word, with nothing laid between the two, as
    /// when both were planned on one patch. One of them opens with CENTER's noise.
    #[test]
    fn it_leaves_nothing_in_the_next_sentence() {
        const NOISE_FIRST: &str = "From a noise";
        let named = |name: &str| if name == NOISE_FIRST { from_a_noise(CENTER) } else { named(name) };
        let next_after = |first: &str, next: &str, on: [Option<PhraseCharacter>; 2]| {
            let [first, next] = [first, next].map(named);
            let set = on.map(|character| PhraseMove { character, amount: Some(1.0), ..Default::default() });
            let mut synth = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(first.patch()).to_hardware(Default::default());
            let mut run = PhraseRun::starting(set[0]);
            // The key goes down at tick 10. CENTER speaks at the change, with its colour free.
            let free = |f: usize| matches!(first.at(f as f64).center, Some(Center::Voice(v)) if v.corner_hz > WORDS_HZ[1]);
            let speaks = (40..first.frames()).find(|&f| free(f)).unwrap();
            let change = 10 + speaks + 1;
            for n in 0..change {
                tick(&mut run, &first, &mut synth, n, if n < 10 { &[] } else { &[60] });
            }
            assert_eq!(synth.get(CcTarget::Panel(CENTER as u8), PEAK) > 0, on[0].is_some(), "{on:?} at the change");
            run.recast(set[1]);
            (change..change + next.frames()).map(|n| tick(&mut run, &next, &mut synth, n, &[60])).collect::<Vec<Tick>>()
        };
        for who in [Bright, Low] {
            for (first, next) in [("Fresh bread", NOISE_FIRST), ("Wash the cup", NOISE_FIRST), ("Black cat", "Fresh bread")] {
                let plain = next_after(first, next, [None; 2]);
                let dropped = next_after(first, next, [Some(who), None]);
                let kept = next_after(first, next, [Some(who); 2]);
                let mut noises = 0;
                for (i, a) in plain.iter().enumerate() {
                    let left: Vec<Setting> = dropped[i].synth.diff(&a.synth).collect();
                    // The tick of the change shuts the volumes and nothing else, so what is left there is not heard.
                    let shut = i == 0 && dropped[i].volumes() == [0; 3];
                    assert!(shut || left.is_empty(), "{who:?} on {first} only, tick {i} of {next}: {left:?}");
                    if a.noise() {
                        noises += 1;
                        assert_eq!(a.whole(CENTER), kept[i].whole(CENTER), "{who:?} on both, tick {i} of {next}");
                    }
                }
                assert!(noises > 5, "{next}: {noises} ticks of noise");
            }
        }
    }

    /// A character's PEAK is off CENTER for the whole of the wait, not from the tick before the noise on.
    #[test]
    fn its_peak_is_off_center_while_a_noise_waits() {
        let phrase = from_a_noise(CENTER);
        let plain = said(&phrase, 60, 2, PhraseControls::default());
        for who in [Bright, Low] {
            let own = said(&phrase, 60, 2, worn(who, 1.0));
            // A press at tick 10, held 10 ticks past the end, and 10 with no key before the next.
            let end = 10 + phrase.frames();
            assert!(own[..end].iter().any(|t| t.at(CENTER, PEAK) > 0), "{who:?} never moved it");
            for i in end + 2..end + 20 {
                assert_eq!(plain[i].whole(CENTER), own[i].whole(CENTER), "{who:?}, tick {i}, {} after the end", i - end);
            }
        }
    }

    #[test]
    fn peak_goes_back_to_where_the_patch_has_it() {
        // Set for all the panels at once, which a file may do.
        let mut file: serde_json::Value = serde_json::from_str(BUILT_IN[0].1).unwrap();
        for p in ["panel_1", "panel_2", "panel_3"] {
            file["patch"][p].as_object_mut().unwrap().remove("peak");
        }
        file["patch"]["all_panels"] = serde_json::json!({ "peak": 0.3 });
        let phrase = Phrase::from_json("Peaked", &file.to_string()).unwrap();
        let planned = knob_cc(0.3);
        let own = said_by(&phrase, 64, 1, planned, |tick| worn(Bright, if tick < 60 { 0.1 } else { 0.0 }));
        assert!(own[..60].iter().any(|t| t.at(CENTER, PEAK) != planned), "the character never moved it");
        let after: BTreeSet<u8> = own[60..].iter().map(|t| t.at(CENTER, PEAK)).collect();
        assert_eq!(after, BTreeSet::from([planned]));
    }

    #[test]
    fn it_stays_inside_the_instrument() {
        let may: BTreeSet<(u8, u8)> = Phrase::fields().map(|(target, cc)| place(target, cc)).collect();
        assert_eq!(may.len(), 25);
        for (name, _) in BUILT_IN {
            let phrase = named(name);
            for who in [Bright, Low] {
                for (key, pitch, speed, tract, breath_db) in [(NOTE_MIN, 2.0, 2.0, 0.8, 12.0), (NOTE_MAX, 2.0, 0.6, 1.25, -12.0), (72, 0.0, 1.0, 1.0, 0.0)] {
                    let ticks = said(&phrase, key, 2, PhraseControls { pitch, speed, tract, breath_db, ..worn(who, 1.0) });
                    for (i, t) in ticks.iter().enumerate() {
                        let places: BTreeSet<(u8, u8)> = t.sent.iter().map(|s| place(s.0, s.1)).collect();
                        assert_eq!(places.len(), t.sent.len(), "{name}, {who:?}, tick {i}: a control was sent twice");
                        assert!(places.is_subset(&may) && t.sent.iter().all(|s| s.2 <= 127), "{name}, {who:?}, tick {i}: {:?}", t.sent);
                        assert_eq!(SafetyLimiter::hot_panels(&t.synth), [0; 0], "{name}, {who:?}, tick {i}: the speaker saver had to act");
                    }
                }
            }
        }
    }

    #[test]
    fn bright_stands_on_notes_and_center_a_minor_third_over_them() {
        for (name, _) in BUILT_IN {
            let phrase = named(name);
            let scene = scene(&phrase, 0.0);
            // Twice the melody runs into the end of COARSE's travel.
            for (pitch, amount) in [(1.0, 1.0), (2.0, 1.0), (1.0, 0.5), (2.0, 0.1), (2.0, 0.5)] {
                let ticks = said(&phrase, 60, 1, PhraseControls { pitch, ..worn(Bright, amount) });
                let ring = RING_ST * amount.sqrt();
                let (mut both, mut notes) = (0, BTreeSet::new());
                // The key goes down at tick 10.
                for (i, t) in ticks.iter().enumerate().skip(10).filter(|(_, t)| t.voices(LEFT) && t.voices(CENTER)) {
                    both += 1;
                    let (left, center) = (t.pitch(LEFT), t.pitch(CENTER));
                    assert!((center - left - ring).abs() < 0.03, "{name} at {amount}, tick {i}: {center:.3} over {left:.3}");
                    if amount < 1.0 {
                        continue;
                    }
                    let note = (left / NOTES_ST).round();
                    assert!((left - NOTES_ST * note).abs() < 0.02, "{name}, tick {i}: LEFT is {left:.3} st from the key, between two notes");
                    let planned = phrase.melody(scene.voice(LEFT, i as f64 - 10.0).unwrap().bend, pitch);
                    let room = -TUNE_ST + NOTES_ST / 2.0..TUNE_ST - RING_ST - NOTES_ST / 2.0;
                    assert!(!room.contains(&planned) || (left - planned).abs() < NOTES_ST / 2.0 + 0.03, "{name}, tick {i}: {left:.2} for {planned:.2}");
                    notes.insert(note as i32);
                }
                assert!(both > 50, "{name}: {both} ticks with both voices");
                assert!(amount < 1.0 || notes.len() > 2, "{name}: the melody is gone, it has {notes:?}");
            }
        }
    }

    /// How the mouth moves tells one word from another. On the synth, held shapes made "blash" of "wash".
    #[test]
    fn the_mouth_moves_as_planned_where_a_word_is_told() {
        for (name, _) in BUILT_IN {
            let phrase = named(name);
            let planned = |tract| said(&phrase, 60, 1, PhraseControls { tract, ..Default::default() });
            let (plain, larger) = (planned(1.0), planned(1.0 - BODY));
            let [bright, low] = [Bright, Low].map(|who| said(&phrase, 60, 1, worn(who, 1.0)));
            let scene = scene(&phrase, 0.0);
            let (mut told, mut free, mut over) = (0, 0, 0);
            // The key goes down at tick 10.
            for frame in 0..phrase.frames() {
                let i = frame + 10;
                for p in [LEFT, CENTER] {
                    let Some(v) = scene.voice(p, frame as f64) else { continue };
                    let why = format!("{name}, panel {p}, frame {frame}, planned at {:.0} Hz", v.corner_hz);
                    let corner = |ticks: &[Tick]| ticks[i].at(p, panel::DLPF_CUTOFF);
                    assert_eq!((bright[i].bands(p), corner(&bright)), (plain[i].bands(p), corner(&plain)), "Bright: {why}");
                    assert_eq!(low[i].bands(p), larger[i].bands(p), "Low: {why}");
                    if p == LEFT || v.corner_hz <= WORDS_HZ[0] {
                        told += usize::from(p == CENTER);
                        assert_eq!(corner(&low), corner(&larger), "Low's low-pass: {why}");
                    } else {
                        over += 1;
                        free += usize::from(corner(&low) != corner(&larger));
                    }
                }
            }
            assert!(
                told > 10 && over > 20 && free > over / 2,
                "{name}: CENTER's low-pass is held to the plan on {told} frames and drifts on {free} of {over}"
            );
        }
    }

    #[test]
    fn a_gestures_bend_goes_on_top_of_a_character() {
        let phrase = named("Black cat");
        let v = phrase.ready.left.unwrap();
        for who in [Bright, Low] {
            let bend = |bent: f64| Scene { bent, ..scene(&phrase, 0.5) }.shaped(&worn(who, 1.0), who, LEFT, v).voice.bend;
            let by = bend(1.0) - bend(0.0);
            assert!((by - 1.0).abs() < 1e-9, "{who:?} goes {by:.2} st with a gesture that asks for 1");
        }
    }

    /// A kept sound's own pitch is to a character what the key is to a sentence.
    #[test]
    fn a_character_takes_a_kept_sound_from_its_own_pitch() {
        let steady = |bend: f64, keyed: KeyedSound| {
            let mut file = PhraseFile { keyed, ..named("Black cat").file().clone() };
            for own in file.frames.left.bend.iter_mut().chain(&mut file.frames.center.bend).flatten() {
                *own = bend;
            }
            Phrase::new("Steady", file).unwrap()
        };
        let sentence = steady(0.0, KeyedSound::default());
        let kept = steady(1.4, KeyedSound { rings: true, ..Default::default() });
        for who in [Bright, Low] {
            let bend = |phrase: &Phrase| scene(phrase, 0.5).shaped(&worn(who, 1.0), who, LEFT, phrase.ready.left.unwrap()).voice.bend;
            let over = bend(&kept) - bend(&sentence);
            assert!((over - 1.4).abs() < 1e-9, "{who:?} has the kept sound {over:.2} semitones over the sentence, for 1.4");
        }
    }

    #[test]
    fn low_s_center_drifts_beside_left() {
        let mut over = Vec::new();
        for (name, _) in BUILT_IN {
            let ticks = said(&named(name), 60, 4, worn(Low, 1.0));
            // At the ends of COARSE's travel there is no room beside LEFT.
            let free = ticks.iter().filter(|t| t.voices(LEFT) && t.voices(CENTER) && t.pitch(LEFT).abs() < TUNE_ST - 1.0);
            over.extend(free.map(|t| t.pitch(CENTER) - t.pitch(LEFT)));
        }
        let (least, most) = over.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        assert!(least > -APART_ST - 0.03 && most < APART_ST + 0.03, "{least:.2} to {most:.2} st over LEFT");
        assert!(least < -APART_ST / 2.0 && most > APART_ST / 2.0, "it stands still: {least:.2} to {most:.2} st over LEFT");
    }

    #[test]
    fn low_s_body_stays_inside_the_tracts_range() {
        let phrase = named("Black cat");
        let v = phrase.ready.left.unwrap();
        let scene = scene(&phrase, 0.0);
        let body = |tract: f64| scene.shaped(&PhraseControls { tract, ..worn(Low, 1.0) }, Low, LEFT, v).tract;
        let [low, high] = PhraseControls::TRACT;
        assert_eq!([low, 1.0].map(body), [low, 1.0 - BODY], "a body past the largest the tract goes to");
        assert!(body(high) < high);
    }

    /// With time standing still the pitch wanders nowhere, so what it moves by inside a stretch is the slide.
    #[test]
    fn low_slides_up_into_each_voiced_stretch_and_widens_the_melody() {
        for (name, _) in BUILT_IN {
            let phrase = named(name);
            let scene = scene(&phrase, 0.5);
            let bend = |p: usize, i: usize, pitch: f64| {
                let v = scene.voice(p, i as f64)?;
                Some((scene.shaped(&PhraseControls { pitch, ..worn(Low, 1.0) }, Low, p, v).voice.bend, v.bend))
            };
            let (mut slides, mut began, mut far) = (0, 0.0, 0);
            for i in 1..phrase.frames() {
                // On the key, so without the melody.
                let Some((now, melody)) = bend(LEFT, i, 0.0) else { continue };
                assert!((bend(LEFT, i, 1.0).unwrap().0 - now - (1.0 + WIDER) * melody).abs() < 1e-9, "{name}, frame {i}: the melody");
                let both = [LEFT, CENTER].map(|p| scene.voice(p, i as f64 - 1.0).is_some());
                if both == [false; 2] {
                    (slides, began, far) = (slides + 1, now, 0);
                } else {
                    far += 1;
                    if far == 12 {
                        assert!((0.8 * SWOOP_ST..SWOOP_ST).contains(&(now - began)), "{name}, frame {i}: it came up {:.2} st", now - began);
                    }
                }
            }
            assert!(slides >= 2, "{name}: {slides} slides");
        }
    }

    #[test]
    fn low_differs_from_press_to_press_and_comes_again_in_another_run() {
        let phrase = named("Black cat");
        let one = said(&phrase, 64, 3, worn(Low, 1.0));
        let press = one.len() / 3;
        let shape = |i: usize| (one[i].bands(CENTER), one[i].at(CENTER, panel::DLPF_CUTOFF), one[i].at(CENTER, PEAK));
        for (a, b) in [(0, 1), (1, 2), (0, 2)] {
            let differ = (0..press).filter(|&i| one[a * press + i].voices(CENTER) && shape(a * press + i) != shape(b * press + i)).count();
            // The colour is free where the plan has the low-pass over `WORDS_HZ`.
            let free = (0..phrase.frames()).filter(|&f| matches!(phrase.at(f as f64).center, Some(Center::Voice(v)) if v.corner_hz > WORDS_HZ[0])).count();
            assert!(free > 50 && differ > free * 3 / 4, "presses {a} and {b} differ on {differ} ticks, and {free} are free");
        }
        let again = said(&phrase, 64, 3, worn(Low, 1.0));
        assert!(one.iter().zip(&again).all(|(a, b)| a.sent == b.sent), "the same presses of another run came out otherwise");
        // Bright has no chance in it.
        let same = said(&phrase, 64, 2, worn(Bright, 1.0));
        let press = same.len() / 2;
        assert!((10..press).all(|i| same[i].synth == same[press + i].synth));
    }

    #[test]
    fn a_drift_is_slow_and_does_not_come_round() {
        let path: Vec<f64> = (0..12_000).map(|i| wander(3, 10, f64::from(i) * FRAME_S * COLOUR_HZ)).collect();
        assert!(path.iter().all(|x| x.abs() <= 1.0));
        let step = path.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
        assert!(step < 0.05, "it moved {step} in 10 ms");
        for lag in (200..6_000).step_by(25) {
            let apart = (0..6_000).map(|i| (path[i] - path[i + lag]).powi(2)).sum::<f64>() / 6_000.0;
            assert!(apart > 0.05, "after {lag} ticks it comes round");
        }
    }
}
