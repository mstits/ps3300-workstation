//! A saved phrase in a policy: its section, what it may not stand beside, and how loud its panels
//! may be. The player itself is [`crate::phrase`].
use super::*;
use crate::phrase::{Phrase, PhraseMove};

/// A phrase planned from a recording and kept as a table, which the synth says by itself. No
/// recording plays. LEFT and CENTER make the voice on the held key and RIGHT makes the consonants. A
/// key starts it from the top and lifting the key stops it. A key pressed over another keeps the
/// place and moves the pitch, and the formants stay where they are. A sound made by play_from_a_key
/// goes on to its release at the lift, and one that rings plays to its end and starts again at each
/// key. For them the run writes LEFT's EM RELEASE too. It lays its own patch on the
/// sound for the run, and every 10 ms writes the resonators, COARSE, FINE and CUTOFF of LEFT and
/// CENTER, RIGHT's noise and the three volumes. A character on it writes PEAK of CENTER. No rule may
/// write those. Needs multi-channel mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyPhrase {
    /// Name of a built-in phrase (Black cat, Fresh bread, Row your boat or Wash the cup) or of one kept
    /// in the app's phrases folder.
    pub name: String,
    /// Where its controls start. Left out, it plays as planned. update_policy moves them as it runs. One
    /// named here and not in the set that replaces this goes back to as planned.
    #[serde(default)]
    pub set: PhraseMove,
}

/// What stands in a phrase's way: it plays all three panels from the keys and writes its own
/// controls on every tick.
pub(super) fn not_beside_a_phrase(phrase: &Phrase, spec: &PolicySpec, rules: &[Compiled], switches: &[CompiledSwitch]) -> Vec<String> {
    let players = [
        ("character", spec.character.is_some()),
        ("mirror_keys", spec.mirror_keys.is_some()),
        ("held_notes", spec.held_notes.is_some()),
        ("sung_notes", spec.sung_notes.is_some()),
        ("key_voice", spec.key_voice.is_some()),
        ("vocoder", spec.vocoder),
        ("panel_detune_cents", spec.panel_detune_cents.is_some()),
        ("the switches' notes", switches.iter().any(|s| s.notes.is_some())),
    ];
    let there: Vec<&str> = players.iter().filter(|p| p.1).map(|p| p.0).collect();
    let mut errors = Vec::new();
    if !there.is_empty() {
        let voice = if spec.character.is_some() { ". A sentence takes its voice from phrase.set.character" } else { "" };
        errors.push(format!("phrase: it plays all three panels itself, so leave out {}{voice}", there.join(", ")));
    }
    let by_rules = rules.iter().flat_map(|r| &r.outputs).map(|o| (o.target, o.cc));
    let by_switches = switches.iter().flat_map(|s| &s.ccs).map(|&(target, cc, _)| (target, cc));
    let mut taken: Vec<String> = by_rules.chain(by_switches).filter(|f| phrase.writes().any(|own| own == *f)).map(|(t, cc)| field_name(t, cc)).collect();
    taken.dedup();
    if !taken.is_empty() {
        errors.push(format!("phrase: it writes {} itself, so no rule or switch may", taken.join(", ")));
    }
    errors
}

impl Policy {
    /// The controls a knob turned on the synth is carried on while its phrase plays. A knob the phrase
    /// leaves alone and a rule moves is the rule's.
    pub fn turnable(&self) -> Vec<(CcTarget, u8)> {
        let Some(phrase) = &self.phrase else { return Vec::new() };
        phrase.turnable().into_iter().filter(|&(t, cc)| phrase.writes().any(|w| w == (t, cc)) || !self.may_write(t, cc)).collect()
    }
}

/// What to ask of a panel's volume from the one a phrase has there. A volume set by hand holds its
/// own panel down, and the three make one voice, so the others come down to the lowest of them. The
/// speaker saver's cap comes last.
pub(super) fn level(by_hand: [u8; 3], live: &HardwarePatch) -> impl Fn(usize, u8) -> u8 {
    let db = by_hand.map(curves::volume_db);
    let lowest = db.into_iter().fold(0.0, f64::min);
    let caps: [Option<u8>; 3] = std::array::from_fn(|p| saver_cap(live, p));
    move |p, volume| {
        let down = lowest - db[p];
        let asked = if down < 0.0 { (volume_under(f64::from(volume) / 127.0, down) * 127.0).round() as u8 } else { volume };
        caps[p].map_or(asked, |most| asked.min(most))
    }
}

impl Policy {
    /// In words, the channel volumes set by hand that keep a sentence silent. `by_hand` is
    /// `run_mixer::RunSees::limits`. None where it can be heard, and for a policy that says none.
    pub fn sentence_shut(&self, by_hand: [u8; 3]) -> Option<String> {
        self.phrase.as_ref()?;
        let down = |&p: &usize| curves::volume_db(by_hand[p]) <= curves::SILENCE_DB;
        let named: Vec<String> = (0..3).filter(down).map(|p| format!("CHANNEL {}", p + 1)).collect();
        (!named.is_empty()).then(|| {
            format!(
                "the sentence is silent: the volume of {} is all the way down, and its three panels are one voice, no louder than the lowest of them. Turn it up to hear the sentence",
                named.join(" and ")
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phrase::{PhraseCharacter, PhraseControls};
    use crate::run_mixer::RunSees;
    use serde_json::json;

    fn compile(more: Value) -> Result<Policy, String> {
        let mut v = json!({ "name": "said", "phrase": { "name": "Black cat" } });
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        Policy::from_json(&v)
    }

    /// A run that is sent what it asks for, on a patch that holds its setup.
    struct Rig {
        runner: Runner,
        live: HardwarePatch,
        by_hand: [u8; 3],
        now: f64,
    }

    impl Rig {
        fn on(policy: Policy) -> Self {
            let mut rig = Self { live: HardwarePatch::default(), by_hand: [127; 3], now: 0.0, runner: Runner::new(policy) };
            rig.lay_setup();
            rig
        }

        fn lay_setup(&mut self) {
            let mut sound = SemanticPatch::from_hardware(&self.live);
            sound.apply(self.runner.policy().spec().setup.as_ref().unwrap());
            sound.write_into(&mut self.live);
        }

        fn tick(&mut self, keys: &[u8], restruck: &[u8]) -> Vec<NoteEvent> {
            let inputs = PolicyInputs { keys: keys.to_vec(), physical_repeats: restruck.to_vec(), time_s: self.now, ..Default::default() };
            let sees = RunSees { limits: self.by_hand, sounds: self.live.clone(), asked: self.live.clone(), set: self.by_hand, loaded: 0 };
            for w in self.runner.tick_in_run(self.now, &inputs, &sees) {
                self.live.set(w.target, w.cc, w.value);
            }
            self.now += 1.0 / TICK_HZ;
            self.runner.take_notes()
        }

        fn ticks(&mut self, n: usize, keys: &[u8]) -> Vec<NoteEvent> {
            (0..n).flat_map(|_| self.tick(keys, &[])).collect()
        }

        fn volumes(&self) -> [u8; 3] {
            mixer::CH_VOLUME.map(|cc| self.live.get(CcTarget::Mixer, cc))
        }

        fn shown(&self) -> LivePhrase {
            self.runner.live_phrase().unwrap()
        }
    }

    const fn note(panel: u8, note: u8, on: bool) -> NoteEvent {
        NoteEvent { panel, note, velocity: if on { KEYBOARD_VELOCITY } else { 0 } }
    }

    #[test]
    fn its_patch_is_laid_over_the_setup_given_beside_it() {
        let setup = json!({ "all_panels": { "peak": 0.9, "scale": "ft2" }, "mixer": { "ch1_volume": 1.0 } });
        let policy = compile(json!({ "setup": setup })).unwrap();
        let laid = policy.spec().setup.clone().unwrap();
        let mut both: PartialSemanticPatch = serde_json::from_value(setup).unwrap();
        both.merge(crate::phrase::find("Black cat", None).unwrap().patch());
        assert_eq!(laid, both);
        assert_eq!(laid.panel_1.as_ref().unwrap().scale, crate::phrase::find("Black cat", None).unwrap().patch().panel_1.as_ref().unwrap().scale);
        // Compiled again from its own spec, as a swap does, it is the same policy.
        assert_eq!(Policy::new(policy.spec().clone()).unwrap(), policy);
    }

    #[test]
    fn what_stands_in_its_way_is_named() {
        let why = |more: Value| compile(more).unwrap_err();
        for (more, named) in [
            (json!({ "character": { "name": "chirp", "panel": 1 } }), "character"),
            (json!({ "mirror_keys": { "panels": [2] } }), "mirror_keys"),
            (json!({ "held_notes": { "panel": 3, "keys": [60] } }), "held_notes"),
            (json!({ "sung_notes": listening(0.0) }), "sung_notes"),
            (json!({ "vocoder": true }), "vocoder"),
            (json!({ "panel_detune_cents": [0.0, 5.0, 0.0] }), "panel_detune_cents"),
            (json!({ "switches": [{ "id": "s", "input": "keys_held", "on_at": 1.0, "off_at": 0.0, "notes": { "panel": 2, "keys": [60] } }] }), "the switches' notes"),
        ] {
            let said = why(more);
            assert!(said.contains(&format!("phrase: it plays all three panels itself, so leave out {named}")), "{said}");
            assert_eq!(said.contains("takes its voice from phrase.set.character"), named == "character", "{said}");
        }
        let rule = |field: &str, panel: u8| json!({ "id": field, "input": "keys_held", "map": { "kind": "linear", "from": [0.0, 1.0], "to": [0.0, 1.0] }, "target": { "field": field, "panels": [panel] } });
        let said = why(json!({ "rules": [rule("cutoff", 1), rule("ch_volume", 3)] }));
        assert!(said.contains("phrase: it writes panel_1.cutoff, mixer.ch3_volume itself, so no rule or switch may"), "{said}");
        // Only a character writes this one, and one can be put on at any time.
        let said = why(json!({ "rules": [rule("peak", 2)] }));
        assert!(said.contains("phrase: it writes panel_2.peak itself, so no rule or switch may"), "{said}");
        let said = why(json!({ "switches": [{ "id": "s", "input": "keys_held", "on_at": 1.0, "off_at": 0.0, "patch": { "panel_2": { "sg_mod_on": true } } }] }));
        assert!(said.contains("phrase: it writes panel_2.sg_mod_on itself"), "{said}");
        // RIGHT's cutoff is not the phrase's.
        compile(json!({ "rules": [rule("cutoff", 3)] })).unwrap();
        assert!(why(json!({ "phrase": { "name": "Nobody" } })).contains("phrase: "));
        assert!(why(json!({ "phrase": { "name": "Black cat", "set": { "speed": 9.0 } } })).contains("phrase: speed 9 is outside 0.25 to 2"));
        assert!(Policy::from_json(&json!({ "name": "nothing" })).unwrap_err().contains("0 rules: a policy has 1 to 32"));
    }

    #[test]
    fn it_says_what_it_needs_and_writes() {
        let p = compile(json!({})).unwrap();
        assert!(p.plays_notes() && p.keys_suffice() && p.follows_physical_repeats());
        assert!(!p.needs_voice() && !p.needs_synth() && !p.keys_wait_for_voice());
        assert!((0..3).all(|panel| p.plays_panel(panel)));
        let may: Vec<(CcTarget, u8)> = (0..4)
            .flat_map(|t| (0..128).map(move |cc| (if t == 3 { CcTarget::Mixer } else { CcTarget::Panel(t) }, cc)))
            .filter(|&(t, cc)| p.may_write(t, cc))
            .collect();
        assert!(may.len() == 25 && Phrase::fields().all(|f| may.contains(&f)), "{may:?}");
        assert_eq!(p.most_ccs_per_tick(), 25);
        // Laid again on a running sound, the setup leaves the phrase's own controls to the phrase, but
        // for PEAK of CENTER, which a plain phrase never writes.
        let peak = (CcTarget::Panel(1), panel::DLPF_PEAK);
        let mut high = HardwarePatch::default();
        (0..3).for_each(|panel| high.set(CcTarget::Panel(panel), panel::DLPF_PEAK, 114));
        let again = p.setup_beside_rules(&high);
        assert!(again.contains(&(peak.0, peak.1, 0)), "{again:?}");
        assert!(again.iter().map(|&(t, cc, _)| (t, cc)).filter(|&f| f != peak).all(|f| !Phrase::fields().any(|own| own == f)), "{again:?}");
        for name in ["Black cat", "Row your boat"] {
            let plan = compile(json!({ "phrase": { "name": name } })).unwrap().plan();
            let file = crate::phrase::find(name, None).unwrap().file().clone();
            assert_eq!((&plan["phrase"]["says"], &plan["phrase"]["home_key"]), (&json!(file.says), &json!(file.key)));
        }
    }

    /// The plan gives the time the sentence takes at the speed it starts with, as it does for a gesture.
    #[test]
    fn the_plan_gives_a_sentences_length_at_its_speed() {
        for name in ["Black cat", "Row your boat"] {
            let frames = crate::phrase::find(name, None).unwrap().frames();
            // A frame is a hundredth of a second, and these speeds make each of them 1, 2 and 4.
            for (set, times) in [(json!({}), 1), (json!({ "speed": 0.5 }), 2), (json!({ "speed": 0.25 }), 4)] {
                let p = compile(json!({ "phrase": { "name": name, "set": set } })).unwrap();
                assert_eq!(p.plan()["phrase"]["seconds"], (frames * times) as f64 / 100.0, "{name}, {set}");
            }
        }
    }

    /// What a policy moved goes back as it is swapped out, where it still stands as the policy left it.
    /// A sentence's patch puts some controls at that very value, and those are the sentence's then.
    #[test]
    fn nothing_the_policy_before_it_moved_comes_back_over_its_patch() {
        let sentence = compile(json!({})).unwrap();
        let written = |v: Value| Policy::from_json(&v).unwrap();
        let still = json!({ "id": "still", "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [0, 0] }, "target": { "field": "peak", "panels": [1] } });
        let on = json!({ "id": "on", "input": "keys_held", "on_at": 1, "off_at": 0, "patch": { "panel_3": { "peak": 0.9, "cutoff": 0.93 } } });
        let hum = json!({ "frame_s": 0.05, "lanes": { "brightness_oct": [0, 1, 1, 1, 1, 1, 1, 1, 1, 1] } });
        for (how, before) in [
            ("a switch", written(json!({ "name": "on", "rules": [still], "switches": [on] }))),
            ("a push", Policy::new(factory("weird", Singing::default()).unwrap()).unwrap()),
            ("a gesture", written(json!({ "name": "hum", "gesture": { "expression": hum } }))),
        ] {
            let tick = |rig: &mut Rig, push: f32| {
                let inputs = PolicyInputs { keys: vec![60], time_s: rig.now, push, ..Default::default() };
                let sees = RunSees { limits: rig.by_hand, sounds: rig.live.clone(), asked: rig.live.clone(), set: rig.by_hand, loaded: 0 };
                for w in rig.runner.tick_in_run(rig.now, &inputs, &sees) {
                    rig.live.set(w.target, w.cc, w.value);
                }
                rig.now += 1.0 / TICK_HZ;
                rig.runner.take_notes();
            };
            let mut stood = 0;
            for from in 0..=127 {
                let mut start = HardwarePatch::default();
                for (target, cc, _) in sentence.setup_beside_rules(&start) {
                    start.set(target, cc, from);
                }
                let mut rig = Rig { live: start.clone(), by_hand: [127; 3], now: 0.0, runner: Runner::new(before.clone()) };
                (0..30 + from).for_each(|_| tick(&mut rig, 1.0));
                let left = rig.live.clone();
                rig.runner.replace(sentence.clone());
                for (target, cc, value) in sentence.setup_beside_rules(&left) {
                    rig.live.set(target, cc, value);
                }
                let same = |&(target, cc, _): &(CcTarget, u8, u8)| left.get(target, cc) == rig.live.get(target, cc) && start.get(target, cc) != left.get(target, cc);
                stood += sentence.setup_beside_rules(&start).iter().filter(|w| same(w)).count();
                (0..20).for_each(|_| tick(&mut rig, 0.0));
                let off = sentence.setup_beside_rules(&rig.live);
                assert!(off.is_empty(), "{how}, from {from}: {off:?}");
            }
            assert!(stood > 0, "{how} left no control where the sentence has it");
        }
    }

    /// RIGHT's CUT OFF stands still in the phrase, so a knob turned there is carried. With a rule that
    /// moves it, it is the rule's.
    #[test]
    fn a_knob_that_a_rule_moves_is_not_carried() {
        let right = (CcTarget::Panel(2), panel::DLPF_CUTOFF);
        let rule = json!({ "id": "bright", "input": "keys_held", "map": { "kind": "linear", "from": [0.0, 1.0], "to": [0.0, 1.0] }, "target": { "field": "cutoff", "panels": [3] } });
        let [alone, beside] = [json!({}), json!({ "rules": [rule] })].map(|more| compile(more).unwrap().turnable());
        assert!(alone.contains(&right));
        assert_eq!(beside, alone.into_iter().filter(|c| *c != right).collect::<Vec<_>>());
    }

    #[test]
    fn a_held_key_sounds_center_and_the_consonants_sound_right() {
        let mut rig = Rig::on(compile(json!({})).unwrap());
        assert!(rig.ticks(6, &[]).is_empty() && rig.volumes() == [0; 3]);
        assert_eq!(rig.tick(&[60], &[]), [note(1, 60, true)], "LEFT has the key from the hand on it");
        let phrase = rig.runner.policy().phrase.clone().unwrap();
        let said = rig.ticks(phrase.frames() + 2, &[60]);
        assert!(said.iter().all(|n| n.panel == 2), "{said:?}");
        let struck = said.iter().filter(|n| n.velocity > 0).count();
        assert!(struck > 0 && struck == said.len() - struck, "RIGHT is left sounding: {said:?}");
        assert!(rig.shown().progress == 0.0 && rig.shown().phrases == 1);
        assert_eq!(rig.tick(&[], &[]), [note(1, 60, false)]);
    }

    #[test]
    fn center_plays_every_key_the_hand_does() {
        let mut rig = Rig::on(compile(json!({})).unwrap());
        rig.ticks(6, &[]);
        rig.ticks(40, &[60]);
        let mut center = |keys: &[u8]| rig.tick(keys, &[]).into_iter().filter(|n| n.panel == 1).collect::<Vec<_>>();
        assert_eq!(center(&[60, 67]), [note(1, 67, true)]);
        assert_eq!(center(&[67]), [note(1, 60, false)]);
        assert_eq!(center(&[]), [note(1, 67, false)], "let go, it sounded on");
    }

    #[test]
    fn asked_to_say_it_it_plays_its_own_key_on_both_voices() {
        let mut rig = Rig::on(compile(json!({ "phrase": { "name": "Black cat", "set": { "say": true, "speed": 2.0 } } })).unwrap());
        let phrase = rig.runner.policy().phrase.clone().unwrap();
        let (own, at_speed_2) = (phrase.home_key(), phrase.frames() / 2);
        let said = rig.ticks(at_speed_2 + 30, &[]);
        let voices: Vec<NoteEvent> = said.into_iter().filter(|n| n.panel < 2).collect();
        assert_eq!(voices, [note(0, own, true), note(1, own, true), note(0, own, false), note(1, own, false)]);
        rig.runner.move_phrase(&PhraseMove { say: true, ..Default::default() });
        assert_eq!(rig.tick(&[], &[]).first(), Some(&note(0, own, true)));
        assert_eq!(rig.shown().controls.speed, 2.0);
    }

    #[test]
    fn a_key_struck_again_sounds_center_again_and_starts_it_again() {
        let mut rig = Rig::on(compile(json!({})).unwrap());
        rig.ticks(6, &[]);
        rig.ticks(40, &[60]);
        let before = rig.shown().progress;
        let again: Vec<NoteEvent> = rig.tick(&[60], &[60]).into_iter().filter(|n| n.panel == 1).collect();
        assert_eq!(again, [note(1, 60, false), note(1, 60, true)]);
        assert!(before > 0.2 && rig.shown().progress == 0.0 && rig.shown().phrases == 2);
    }

    /// A struck sound has each panel on a key of its own, and they sound on after the lift.
    #[test]
    fn a_struck_sound_plays_its_partials_and_lets_go_of_them_at_its_end() {
        let (policy, struck) = tap("ends");
        let mut rig = Rig::on(policy);
        rig.ticks(6, &[]);
        let key = 62;
        let center = key + struck.keyed.center_interval as u8;
        let right = struck.noises[0].keys[0] + key - struck.key;
        assert!(center > key && right > key, "{:?} {:?}", struck.keyed, struck.noises);
        let mut on = rig.tick(&[key], &[]);
        on.sort_by_key(|n| n.panel);
        assert_eq!(on, [note(1, center, true), note(2, right, true)]);
        let again: Vec<NoteEvent> = rig.tick(&[key], &[key]).into_iter().filter(|n| n.panel == 1).collect();
        assert_eq!(again, [note(1, center, false), note(1, center, true)]);
        assert!(rig.ticks(20, &[]).is_empty(), "the lift cut it");
        let mut off = rig.ticks(struck.frames.class.len(), &[]);
        off.sort_by_key(|n| n.panel);
        assert_eq!((off, rig.volumes()), (vec![note(1, center, false), note(2, right, false)], [0; 3]));
    }

    #[test]
    fn a_character_leaves_a_struck_sound_as_it_is() {
        let (policy, _) = tap("worn");
        let [mut plain, mut rig] = [0; 2].map(|_| Rig::on(policy.clone()));
        for who in [PhraseCharacter::Bright, PhraseCharacter::Low] {
            rig.runner.move_phrase(&PhraseMove { character: Some(who), amount: Some(1.0), ..Default::default() });
            let mut sounded = 0;
            for n in 0..40 {
                let keys: &[u8] = if (10..30).contains(&n) { &[60] } else { &[] };
                assert_eq!(rig.tick(keys, &[]), plain.tick(keys, &[]));
                assert_eq!(rig.live, plain.live, "{who:?} at tick {n}");
                sounded += usize::from(plain.volumes().iter().all(|&v| v > 0));
            }
            assert!(sounded > 5, "{who:?}: only {sounded} ticks sounded");
        }
    }

    /// Another sound chosen while a character speaks has nothing of it, PEAK on CENTER least of all.
    #[test]
    fn a_sound_chosen_while_a_character_speaks_takes_nothing_from_it() {
        let (glass, _) = tap("after");
        let peak = |rig: &Rig| rig.live.get(CcTarget::Panel(1), panel::DLPF_PEAK);
        let mut rig = Rig::on(compile(json!({ "phrase": { "name": "Black cat", "set": { "character": "Bright", "amount": 1.0 } } })).unwrap());
        let plain = peak(&rig);
        rig.ticks(6, &[]);
        rig.ticks(40, &[60]);
        assert!(peak(&rig) > 60, "PEAK is at {}", peak(&rig));
        let setup = glass.setup_beside_rules(&rig.live);
        rig.runner.replace(glass);
        setup.into_iter().for_each(|(t, cc, value)| rig.live.set(t, cc, value));
        rig.ticks(6, &[]);
        assert_eq!(peak(&rig), plain);
    }

    /// Air with a hum under it, played as noise: the hum is tuned, and neither a character nor the
    /// melody's control may take it off its pitch.
    #[test]
    fn a_breathed_sound_has_no_voice_to_change() {
        let mut seed = 1u32;
        let air: Vec<f32> = (0..19_200)
            .map(|i| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                0.1 * (seed as f32 / u32::MAX as f32 * 2.0 - 1.0) + 0.05 * (std::f32::consts::TAU * 120.0 * i as f32 / 24_000.0).sin()
            })
            .collect();
        let fitted = crate::play_sound::fit(&air, 24_000.0, [false; 3]).unwrap();
        let file = &fitted.ways.iter().find(|w| w.kind == crate::play_sound::Kind::Breathed).unwrap().file;
        assert!(file.frames.left.bend.iter().flatten().any(|st| st.abs() > 0.1), "LEFT has no hum off its key");
        let policy = kept("air", file);
        for by in [
            PhraseMove { character: Some(PhraseCharacter::Bright), amount: Some(1.0), ..Default::default() },
            PhraseMove { character: Some(PhraseCharacter::Low), amount: Some(1.0), ..Default::default() },
            PhraseMove { pitch: Some(0.0), ..Default::default() },
        ] {
            let [mut plain, mut rig] = [0; 2].map(|_| Rig::on(policy.clone()));
            rig.runner.move_phrase(&by);
            let mut sounded = 0;
            for n in 0..50 {
                let keys: &[u8] = if n < 10 { &[] } else { &[60] };
                assert_eq!(rig.tick(keys, &[]), plain.tick(keys, &[]));
                assert_eq!(rig.live, plain.live, "{by:?} at tick {n}");
                sounded += usize::from(plain.volumes()[0] > 0);
            }
            assert!(sounded > 5, "the hum sounded on {sounded} ticks");
        }
    }

    /// A policy that plays `file`, kept for as long as it takes to read it.
    fn kept(for_test: &str, file: &crate::phrase::PhraseFile) -> Policy {
        let dir = crate::test_dir::fresh(&format!("kept-{for_test}"));
        let store = crate::phrase::Store::new(dir.clone());
        store.save_new("Kept", file).unwrap();
        let files = Files { phrases: Some(&store), ..Default::default() };
        let policy = Policy::from_json_with_files(&json!({ "name": "kept", "phrase": { "name": "Kept" } }), files).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        policy
    }

    /// 60 ms of a high tone that falls 40 dB in each 0.2 s, and one below it, fitted as a struck sound:
    /// a policy that plays it, and its file. `for_test` keeps two tests' folders apart.
    fn tap(for_test: &str) -> (Policy, crate::phrase::PhraseFile) {
        let dir = crate::test_dir::fresh(&format!("struck-{for_test}"));
        let store = crate::phrase::Store::new(dir.clone());
        let tap: Vec<f32> = (0..9600)
            .map(|i| {
                let t = i as f32 / 24_000.0;
                let tone = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
                0.2 * 10f32.powf(-10.0 * t) * (tone(500.0) + tone(1310.0) + tone(2290.0))
            })
            .collect();
        let fitted = crate::play_sound::fit(&tap, 24_000.0, [false; 3]).unwrap();
        let struck = &fitted.ways.iter().find(|w| w.kind == crate::play_sound::Kind::Struck).unwrap().file;
        store.save_new("Tap", struck).unwrap();
        let files = Files { phrases: Some(&store), ..Default::default() };
        let policy = Policy::from_json_with_files(&json!({ "name": "tap", "phrase": { "name": "Tap" } }), files).unwrap();
        // The file is read once, when the run is made.
        std::fs::remove_dir_all(&dir).unwrap();
        (policy, struck.clone())
    }

    #[test]
    fn with_every_key_down_the_consonants_still_sound() {
        let every: Vec<u8> = (NOTE_MIN..=NOTE_MAX).collect();
        let mut rig = Rig::on(compile(json!({})).unwrap());
        rig.ticks(6, &[]);
        let phrase = rig.runner.policy().phrase.clone().unwrap();
        let mut heard = 0;
        for _ in 0..phrase.frames() {
            rig.tick(&every, &[]);
            let cluster = rig.runner.phrase.noise_keys(&phrase);
            let sounds = |k: &u8| rig.runner.sounding.contains(&(2, *k));
            assert!(cluster.iter().all(sounds) && rig.runner.sounding.len() <= MAX_NOTES);
            heard += usize::from(!cluster.is_empty());
        }
        assert!(heard > 10);
    }

    /// A volume the player turned down holds its own panel under the run's mixer. The three make one
    /// voice, so the other two are asked for less by as many dB.
    #[test]
    fn the_lowest_volume_set_by_hand_is_the_voices() {
        let live = HardwarePatch::default();
        let free = level([127; 3], &live);
        assert!((0..3).all(|p| (0..=127).all(|v| free(p, v) == v)));
        let by_hand = [127, 60, 90];
        let held = level(by_hand, &live);
        let under = |p: usize, v: u8| {
            let asked = volume_under(f64::from(held(p, v)) / 127.0, curves::volume_db(by_hand[p])) * 127.0;
            curves::volume_db(asked.round() as u8)
        };
        for v in [70, 85, 100] {
            let sounds: [f64; 3] = std::array::from_fn(|p| under(p, v));
            let want = curves::volume_db(v) + curves::volume_db(60);
            assert!(sounds.iter().all(|db| (db - want).abs() < 0.8), "{v}: {sounds:?} for {want}");
        }
        assert_eq!(std::array::from_fn::<u8, 3, _>(|p| level([127, 0, 127], &live)(p, 100)), [0, 100, 0], "CENTER at 0 is shut by its own volume");
        // What shuts it is said, just where nothing of the three comes through the mixer.
        let says = compile(json!({})).unwrap();
        for low in 0..=127 {
            let by_hand = [127, 90, low];
            let comes_through = |p: usize| volume_under(f64::from(level(by_hand, &live)(p, 127)) / 127.0, curves::volume_db(by_hand[p]));
            let silent = (0..3).all(|p| (comes_through(p) * 127.0).round() == 0.0);
            assert_eq!(says.sentence_shut(by_hand).is_some(), silent, "CHANNEL 3 at {low}");
        }
        let why = says.sentence_shut([0, 127, 0]).unwrap();
        assert!(why.contains("the volume of CHANNEL 1 and CHANNEL 3 is all the way down"), "{why}");
        assert_eq!(Policy::new(factory("chirp", Singing::default()).unwrap()).unwrap().sentence_shut([0; 3]), None);
        // In a run too, and from the tick the hand moves it.
        let mut rig = Rig::on(compile(json!({})).unwrap());
        rig.ticks(6, &[]);
        rig.ticks(40, &[60]);
        let open = rig.volumes();
        rig.by_hand = by_hand;
        rig.tick(&[60], &[]);
        assert!(rig.volumes()[0] < open[0], "{open:?} then {:?}", rig.volumes());
    }

    #[test]
    fn the_speaker_saver_caps_what_it_asks_for() {
        let mut hot = HardwarePatch::default();
        for cc in [panel::DLPF_PEAK, panel::RESO_INT] {
            hot.set(CcTarget::Panel(0), cc, 127);
        }
        assert_eq!([0, 1].map(|p| level([127; 3], &hot)(p, 127)), [CAP_SINGLE, 127]);
    }

    #[test]
    fn a_swap_keeps_the_place_and_another_sentence_stands_ready() {
        let named = |name: &str, set: Value| compile(json!({ "phrase": { "name": name, "set": set } })).unwrap();
        let mut rig = Rig::on(named("Black cat", json!({ "speed": 0.5 })));
        rig.ticks(6, &[]);
        rig.ticks(40, &[60]);
        rig.runner.move_phrase(&PhraseMove { pitch: Some(0.0), ..Default::default() });
        let was = rig.shown();
        // The same spec again moves nothing the player moved since.
        rig.runner.replace(named("Black cat", json!({ "speed": 0.5 })));
        assert_eq!((rig.shown().progress, rig.shown().controls.pitch), (was.progress, 0.0));
        rig.runner.replace(named("Black cat", json!({ "speed": 0.75 })));
        assert_eq!((rig.shown().progress, rig.shown().controls.pitch, rig.shown().controls.speed), (was.progress, 0.0, 0.75));
        // What the settings before named and these leave out plays as planned, whoever moved it last.
        let all = json!({ "pitch": 1.5, "speed": 0.75, "tract": 0.9, "breath_db": 3.0, "character": "Bright", "amount": 0.9 });
        let mut left_out = rig.runner.clone();
        left_out.replace(named("Black cat", all));
        left_out.move_phrase(&PhraseMove { tract: Some(1.1), ..Default::default() });
        left_out.replace(named("Black cat", json!({ "breath_db": -3.0 })));
        assert_eq!(left_out.live_phrase().unwrap().controls, PhraseControls { breath_db: -3.0, ..Default::default() });
        // update_policy lays the whole patch again, the sentence's own controls with it. From the
        // next tick every panel that sounds has the settings of a run left alone.
        rig.ticks(20, &[60]);
        let mut alone = Rig { runner: rig.runner.clone(), live: rig.live.clone(), by_hand: rig.by_hand, now: rig.now };
        rig.runner.replace(named("Black cat", json!({ "speed": 0.75 })));
        rig.lay_setup();
        let mut noises = 0;
        while alone.shown().playing {
            assert_eq!(rig.tick(&[60], &[]), alone.tick(&[60], &[]));
            assert_eq!(rig.volumes(), alone.volumes());
            // RIGHT takes its settings with its keys, and LEFT and CENTER with their volume.
            let hiss = alone.runner.sounding.iter().any(|&(p, _)| p == 2);
            let heard = |t: CcTarget| matches!(t, CcTarget::Panel(p) if if p == 2 { hiss } else { alone.volumes()[usize::from(p)] > 0 });
            let off: Vec<_> = rig.live.diff(&alone.live).filter(|d| heard(d.0)).collect();
            assert!(off.is_empty(), "{off:?} stand where the patch put them");
            noises += usize::from(hiss);
        }
        assert!(noises > 20, "RIGHT sounded on {noises} ticks");
        // Another sentence starts from its own settings, shut until its patch has landed.
        rig.runner.replace(named("Fresh bread", json!({ "tract": 0.9 })));
        rig.lay_setup();
        rig.tick(&[60], &[]);
        assert_eq!(rig.volumes(), [0; 3]);
        let now = rig.shown();
        assert_eq!((now.name.as_str(), now.playing, now.controls.speed, now.controls.tract), ("Fresh bread", false, 1.0, 0.9));
        rig.ticks(6, &[60]);
        assert!(rig.shown().playing);
        // A policy with none lets go of what it held, here a noise of RIGHT's.
        let hiss = |rig: &Rig| {
            let mut keys: Vec<NoteEvent> = rig.runner.sounding.iter().filter(|n| n.0 == 2).map(|n| note(2, n.1, false)).collect();
            keys.sort_by_key(|n| n.note);
            keys
        };
        while hiss(&rig).is_empty() {
            assert!(rig.shown().playing, "RIGHT never sounded");
            rig.tick(&[60], &[]);
        }
        let held = hiss(&rig);
        rig.runner.replace(Policy::new(factory("chirp", Singing::default()).unwrap()).unwrap());
        let mut off: Vec<NoteEvent> = rig.tick(&[60], &[]).into_iter().filter(|n| n.panel == 2).collect();
        off.sort_by_key(|n| n.note);
        assert_eq!((off, hiss(&rig)), (held, vec![]));
        assert!(rig.runner.live_phrase().is_none());
    }

    #[test]
    fn a_character_is_put_on_and_taken_off_while_it_sounds() {
        let who = |amount: f64| PhraseMove { character: Some(PhraseCharacter::Bright), amount: Some(amount), ..Default::default() };
        let peak = |rig: &Rig| rig.live.get(CcTarget::Panel(1), panel::DLPF_PEAK);
        let [mut plain, mut rig] = [0; 2].map(|_| Rig::on(compile(json!({})).unwrap()));
        for r in [&mut plain, &mut rig] {
            r.ticks(6, &[]);
            r.ticks(20, &[60]);
        }
        rig.runner.move_phrase(&who(1.0));
        assert_eq!(rig.ticks(5, &[60]), plain.ticks(5, &[60]), "the keys of a sound are not the character's");
        assert!(peak(&rig) > 60 && peak(&plain) == 0, "PEAK on CENTER is at {}", peak(&rig));
        assert_eq!((rig.shown().controls.character, rig.shown().controls.amount), (Some(PhraseCharacter::Bright), 1.0));
        rig.runner.move_phrase(&who(0.0));
        assert_eq!(rig.ticks(1, &[60]), plain.ticks(1, &[60]));
        assert_eq!(rig.live, plain.live, "something of the character stayed");
        // A policy can start with one, and says what it cannot take.
        let set = |set: Value| compile(json!({ "phrase": { "name": "Black cat", "set": set } }));
        let started = Runner::new(set(json!({ "character": "low", "amount": 0.25 })).unwrap()).live_phrase().unwrap().controls;
        assert_eq!((started.character, started.amount), (Some(PhraseCharacter::Low), 0.25));
        assert!(set(json!({ "character": "Bright", "amount": 1.5 })).unwrap_err().contains("phrase: amount 1.5 is outside 0 to 1"));
        assert!(set(json!({ "character": "Nobody" })).unwrap_err().contains("Nobody"));
    }

    #[test]
    fn a_report_counts_what_it_sent() {
        let mut rig = Rig::on(compile(json!({})).unwrap());
        rig.ticks(6, &[]);
        let ready = rig.runner.sends();
        rig.ticks(20, &[60]);
        assert!(ready >= 3 && rig.runner.sends() > ready + 20);
        let said = rig.runner.report();
        assert_eq!((&said["phrase"]["name"], &said["phrase"]["playing"], &said["phrase"]["key"]), (&json!("Black cat"), &json!(true), &json!(60)));
    }
}
