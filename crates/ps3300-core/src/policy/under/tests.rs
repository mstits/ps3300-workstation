//! A gesture on the real state, ticked as the server ticks it: what a load, an edit, an undo and a
//! swap leave for it to move around.

use super::*;
use crate::state::SynthEngineState;

const M: CcTarget = CcTarget::Mixer;
/// CUTOFF, COARSE and FINE of the first sound. The middle of COARSE and FINE is 64.
const PLACES: [u8; 3] = [70, 64, 64];
const MOVED: [u8; 3] = [panel::DLPF_CUTOFF, panel::SG_COARSE, panel::SG_FINE];

fn sound(volumes: [u8; 3], places: [u8; 3]) -> HardwarePatch {
    let mut patch = HardwarePatch::default();
    for p in 0..3u8 {
        patch.set(M, mixer::CH_ON[usize::from(p)], 127);
        patch.set(M, mixer::CH_VOLUME[usize::from(p)], volumes[usize::from(p)]);
        patch.set(CcTarget::Panel(p), panel::DLPF_PEAK, 0);
        MOVED.into_iter().zip(places).for_each(|(cc, v)| patch.set(CcTarget::Panel(p), cc, v));
    }
    patch
}

/// 6 dB down, half an octave up and 2 semitones up from start to end, so that a control stands still
/// wherever its middle is.
fn gesture(name: &str, depth: f64, more: Value) -> Policy {
    let lanes = json!({ "level_db": [-6, -6], "brightness_oct": [0.5, 0.5], "pitch_st": [2, 2] });
    let mut spec = json!({ "name": name, "gesture": { "expression": { "frame_s": 1.0, "repeats": true, "lanes": lanes }, "depth": depth } });
    spec.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    Policy::from_json(&spec).unwrap()
}

fn rule(id: &str, field: &str, value: f64) -> Value {
    json!({ "id": id, "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [value, value] }, "target": { "field": field, "panels": [1, 2, 3] } })
}

/// Volume `v` as the gesture has it at `depth`.
fn level(v: u8, depth: f64) -> u8 {
    if depth == 0.0 { v } else { (curves::volume_under(f64::from(v) / 127.0, -6.0 * depth) * 127.0).round() as u8 }
}

/// CUTOFF `v` as the gesture has it on key 60.
fn opened(v: u8, depth: f64) -> u8 {
    let law = curves::cutoff_on_key(60);
    if depth == 0.0 { v } else { (law.inverse(law.forward(f64::from(v) / 127.0).value * 2f64.powf(0.5 * depth)).knob * 127.0).round() as u8 }
}

/// Lay `policy`'s setup as the server does: on a copy first, the rules' own controls among them.
fn lay(state: &mut SynthEngineState, policy: &Policy) {
    let Some(setup) = &policy.spec().setup else { return };
    let mut trial = state.run_trial();
    let before = trial.live_patch.clone();
    trial.apply_semantic("setup", setup);
    state.set_run_ccs(&trial.live_patch.diff(&before).collect::<Vec<_>>());
}

struct Desk {
    runner: Runner,
    state: SynthEngineState,
    now: f64,
}

impl Desk {
    fn on(policy: Policy, patch: HardwarePatch) -> Self {
        let mut state = SynthEngineState::default();
        state.load_patch("first", patch);
        state.begin_run();
        lay(&mut state, &policy);
        Self { runner: Runner::new(policy), state, now: 0.0 }
    }

    /// The run goes on with `policy`, its setup laid first.
    fn swap(&mut self, policy: Policy) {
        lay(&mut self.state, &policy);
        self.runner.replace(policy);
    }

    fn run(&mut self, ticks: usize, keys: &[u8]) {
        for _ in 0..ticks {
            let inputs = PolicyInputs { keys: keys.to_vec(), time_s: self.now, ..Default::default() };
            let writes = self.runner.tick_in_run(self.now, &inputs, &self.state.run_sees());
            self.state.set_run_ccs(&writes.iter().map(|w| (w.target, w.cc, w.value)).collect::<Vec<_>>());
            self.now += 1.0 / TICK_HZ;
        }
    }

    fn volumes(&self) -> [u8; 3] {
        mixer::CH_VOLUME.map(|cc| self.state.live_patch.get(M, cc))
    }

    fn cutoffs(&self) -> [u8; 3] {
        [0, 1, 2].map(|p| self.state.live_patch.get(CcTarget::Panel(p), panel::DLPF_CUTOFF))
    }

    /// Semitones panel `p` is tuned from the key.
    fn tuned(&self, p: u8) -> f64 {
        let at = |cc| self.state.live_patch.get(CcTarget::Panel(p), cc);
        f64::from(cc_to_bipolar(at(panel::SG_COARSE), 7.0)) + f64::from(cc_to_bipolar(at(panel::SG_FINE), 1.0))
    }
}

/// A sound loaded while it plays is the one it moves, at its own volumes: a soft one stays soft, a
/// panel stored at 0 stays silent and depth 0 leaves it as it is. A CUTOFF that is stored where the
/// gesture just stood is the new sound's too. Seen failing with a volume's middle read from the
/// run's own last ask, and with a load not told from a hand's move.
#[test]
fn a_sound_loaded_while_it_plays_is_the_one_it_moves() {
    for depth in [1.0, 0.0] {
        let mut d = Desk::on(gesture("moved", depth, json!({})), sound([100; 3], PLACES));
        d.run(30, &[60]);
        assert_eq!((d.volumes(), d.cutoffs()), ([level(100, depth); 3], [opened(70, depth); 3]), "before, at depth {depth}");
        let stood = d.cutoffs()[0];
        d.state.load_patch("next", sound([40, 0, 70], [stood, 84, 64]));
        d.run(30, &[60]);
        assert_eq!(d.volumes(), [40, 0, 70].map(|v| level(v, depth)), "at depth {depth}");
        assert_eq!(d.cutoffs(), [opened(stood, depth); 3], "at depth {depth}");
        let own = f64::from(cc_to_bipolar(84, 7.0));
        assert!((d.tuned(1) - own - 2.0 * depth).abs() < 0.011, "{} from {own} at depth {depth}", d.tuned(1));
    }
}

/// A volume an agent sets while it plays is the most that panel reaches, and undone it is the sound's
/// own again and no louder. Seen failing with a hand's limit remembered for the rest of the run.
#[test]
fn a_volume_undone_while_it_plays_is_the_sounds_own_again() {
    for depth in [1.0, 0.0] {
        let mut d = Desk::on(gesture("moved", depth, json!({})), sound([60; 3], PLACES));
        d.run(10, &[60]);
        let quieter = serde_json::from_value(json!({ "mixer": { "ch1_volume": 0.315 } })).unwrap();
        d.state.apply_semantic("quieter", &quieter);
        d.run(10, &[60]);
        assert!(d.volumes()[0].abs_diff(level(40, depth)) <= 1 && d.volumes()[1] == level(60, depth), "{:?} at depth {depth}", d.volumes());
        d.state.undo().unwrap();
        d.run(10, &[60]);
        assert_eq!(d.volumes(), [level(60, depth); 3], "undone, at depth {depth}");
    }
}

/// Swapped into a mode that had shut the volumes and moved the filters and the tuning, it moves around
/// the sound's own places and not around where that mode left them, and depth 0 is the sound as it
/// was. Seen failing with each middle read from the live patch, and with the volumes that the other
/// mode's setup asked for kept.
#[test]
fn swapped_into_a_mode_that_was_shut_it_moves_the_sounds_own() {
    let shut = json!({
        "name": "shut",
        "setup": { "mixer": { "ch1_volume": 0.0, "ch2_volume": 0.0, "ch3_volume": 0.0 } },
        "rules": [rule("level", "ch_volume", 0.0), rule("filter", "cutoff", 0.1), rule("tune", "coarse_semitones", -5.0), rule("fine", "fine_cents", 40.0)]
    });
    for depth in [1.0, 0.0] {
        let mut d = Desk::on(Policy::from_json(&shut).unwrap(), sound([100, 80, 60], PLACES));
        d.run(30, &[60]);
        assert_eq!((d.volumes(), d.cutoffs()), ([0; 3], [13; 3]), "the mode has them");
        d.runner.replace(gesture("breathe", depth, json!({})));
        d.run(30, &[60]);
        assert_eq!(d.volumes(), [100, 80, 60].map(|v| level(v, depth)), "at depth {depth}");
        assert_eq!(d.cutoffs(), [opened(70, depth); 3], "at depth {depth}");
        assert!((d.tuned(2) - 2.0 * depth).abs() < 0.011, "{} at depth {depth}", d.tuned(2));
    }
}

/// A swap lays the setup of the policy it goes to over the sound: a sentence's patch, or a gesture's own
/// setup. What that says of CUTOFF is the sound's from there, also where the gesture before had just left
/// it in the same place, and the next gesture moves around it. So it does when a tick of the gesture
/// before fell between the setup and the swap. RIGHT's CUTOFF is the one no sentence moves itself. Seen
/// failing with the values the gesture before had moved around kept.
#[test]
fn a_swap_moves_around_the_patch_it_lays() {
    let said = || Policy::from_json(&json!({ "name": "said", "phrase": { "name": "Black cat" } })).unwrap();
    let place = Desk::on(said(), sound([100; 3], PLACES)).cutoffs()[2];
    // The CUTOFF a gesture moves to where the patch has it.
    let there = (0..=127).find(|&v| v != place && opened(v, 1.0) == place).unwrap();
    for (from, depth) in [(there, 1.0), (there, 0.0), (70, 1.0), (70, 0.0)] {
        let mut d = Desk::on(gesture("moved", 1.0, json!({})), sound([100; 3], [from, 64, 64]));
        d.run(30, &[60]);
        assert_eq!(d.cutoffs()[2] == place, from == there, "{:?} from {from}", d.cutoffs());
        d.swap(said());
        d.run(30, &[]);
        assert_eq!(d.cutoffs()[2], place, "the sentence stands on its own patch, from {from}");
        d.swap(gesture("breathe", depth, json!({})));
        d.run(30, &[60]);
        assert_eq!(d.cutoffs()[2], opened(place, depth), "after a sentence, from {from}, at depth {depth}");

        for late in [0, 1] {
            let mut d = Desk::on(gesture("moved", 1.0, json!({})), sound([100; 3], [from, 64, 64]));
            d.run(30, &[60]);
            let next = gesture("breathe", depth, json!({ "setup": { "all_panels": { "cutoff": f64::from(place) / 127.0 } } }));
            lay(&mut d.state, &next);
            d.run(late, &[60]);
            d.runner.replace(next);
            d.run(30, &[60]);
            assert_eq!(d.cutoffs(), [opened(place, depth); 3], "with a setup, from {from}, at depth {depth}, {late} ticks late");
        }
    }
}

/// A volume its own setup asks for is what it moves around, and an update of its speed keeps it. Seen
/// failing with every volume read as it is set.
#[test]
fn a_volume_its_own_setup_asks_for_is_its_middle() {
    let setup = json!({ "setup": { "mixer": { "ch2_volume": 0.5 } } });
    let mut d = Desk::on(gesture("soft", 1.0, setup.clone()), sound([100; 3], PLACES));
    d.run(10, &[60]);
    let want = [level(100, 1.0), level(64, 1.0), level(100, 1.0)];
    assert_eq!(d.volumes(), want);
    d.runner.replace(gesture("soft again", 1.0, setup));
    d.run(10, &[60]);
    assert_eq!(d.volumes(), want, "after an update");
    d.state.load_patch("next", sound([30; 3], PLACES));
    d.run(10, &[60]);
    assert_eq!(d.volumes(), [level(30, 1.0); 3], "a sound loaded has its own");
}

/// The same with the setup laid by a swap: it is as loud there as a run that starts with it, and the
/// next policy has the volume as it is set. Seen failing with every volume read as it is set.
#[test]
fn a_volume_a_swaps_setup_asks_for_is_its_middle_too() {
    let mut d = Desk::on(gesture("moved", 1.0, json!({})), sound([100; 3], PLACES));
    d.run(10, &[60]);
    d.swap(gesture("soft", 1.0, json!({ "setup": { "mixer": { "ch2_volume": 0.5 } } })));
    d.run(10, &[60]);
    assert_eq!(d.volumes(), [level(100, 1.0), level(64, 1.0), level(100, 1.0)]);
    d.swap(gesture("moved", 1.0, json!({})));
    d.run(10, &[60]);
    assert_eq!(d.volumes(), [level(100, 1.0); 3], "without that setup");
}

/// A switch that is on when a policy with a setup of its own takes over leaves the setup as it was laid,
/// and gives the other controls back. Seen failing with the values from before the switch put back over
/// the setup: 70 where it asks for 114.
#[test]
fn a_switch_that_ends_with_a_swap_leaves_the_setup_as_it_was_laid() {
    let patch = json!({ "all_panels": { "cutoff": 0.2, "peak": 0.5 } });
    let on = json!({ "name": "switched", "switches": [{ "id": "shut", "input": "keys_held", "on_at": 1, "off_at": 0.5, "hold_ms": 0, "patch": patch }], "rules": [rule("tune", "coarse_semitones", 0.0)] });
    let mut d = Desk::on(Policy::from_json(&on).unwrap(), sound([100; 3], PLACES));
    d.run(30, &[60]);
    let peaks = |d: &Desk| [0, 1, 2].map(|p| d.state.live_patch.get(CcTarget::Panel(p), panel::DLPF_PEAK));
    assert_eq!((d.cutoffs(), peaks(&d)), ([25; 3], [64; 3]), "its switch is on");
    let next = json!({ "name": "open", "setup": { "all_panels": { "cutoff": 0.9 } }, "rules": [rule("tune", "coarse_semitones", 0.0)] });
    d.swap(Policy::from_json(&next).unwrap());
    d.run(30, &[60]);
    assert_eq!((d.cutoffs(), peaks(&d)), ([114; 3], [0; 3]));
}

/// A control that a rule goes on writing is the rule's: a switch that ends with the swap leaves it where
/// the rule had it, since the rule sends only what changes. Seen failing with every control taken as the
/// new setup has it: 64.
#[test]
fn a_switch_that_ends_with_a_swap_leaves_a_ruled_control_to_its_rule() {
    let open = |when: Value| {
        let mut rule = rule("open", "cutoff", 0.8);
        rule.as_object_mut().unwrap().extend(when.as_object().unwrap().clone());
        rule
    };
    let patch = json!({ "all_panels": { "cutoff": 0.2 } });
    let shut = json!({ "id": "shut", "input": "keys_held", "smoothing_ms": 0, "on_at": 1, "off_at": 0.5, "hold_ms": 0, "patch": patch });
    let first = json!({ "name": "shuts", "switches": [shut], "rules": [open(json!({ "when": { "switch": "shut", "on": false } }))] });
    let mut d = Desk::on(Policy::from_json(&first).unwrap(), sound([100; 3], PLACES));
    d.run(30, &[]);
    assert_eq!(d.cutoffs(), [102; 3], "the rule's");
    d.run(30, &[60]);
    assert_eq!(d.cutoffs(), [25; 3], "the switch's");
    let next = json!({ "name": "open", "setup": { "all_panels": { "cutoff": 0.5 } }, "rules": [open(json!({}))] });
    d.swap(Policy::from_json(&next).unwrap());
    d.run(30, &[60]);
    assert_eq!(d.cutoffs(), [102; 3], "the rule's again");
}

/// A character that goes on through a swap puts its panel back as the new setup has it when the key goes
/// up, and what that setup leaves alone as it was before the key. Seen failing with all of it as it was
/// before the key: CUTOFF 70 on LEFT, and 114 on the other two.
#[test]
fn a_character_that_goes_on_puts_its_panel_back_as_the_new_setup_has_it() {
    let chirp = |setup: Value| {
        let mut spec = json!({ "name": "chirp", "character": { "name": "chirp", "panel": 1 }, "rules": [rule("peak", "peak", 0.0)] });
        spec.as_object_mut().unwrap().extend(setup.as_object().unwrap().clone());
        Policy::from_json(&spec).unwrap()
    };
    let mut patch = sound([100; 3], PLACES);
    patch.set(CcTarget::Panel(0), panel::MG1_FREQ, 40);
    let mut d = Desk::on(chirp(json!({})), patch);
    d.run(30, &[60]);
    d.swap(chirp(json!({ "setup": { "all_panels": { "cutoff": 0.9 } } })));
    d.run(30, &[60]);
    d.run(30, &[]);
    assert_eq!((d.cutoffs(), d.state.live_patch.get(CcTarget::Panel(0), panel::MG1_FREQ)), ([114; 3], 40));
}

/// A swap gives every control back at once, also one the new policy only might write: a switch that
/// stays off, and a character on another panel. A switch that turns on with the swap keeps the
/// sound's own value to put back. Seen failing with the controls the new policy may write left
/// where they were, and with the switch reading the sound before they went back.
#[test]
fn a_swap_gives_back_what_the_new_policy_only_might_write() {
    let switch = |on_at: u8| {
        let patch = json!({ "all_panels": { "cutoff": 0.2 } });
        json!({ "name": "switched", "switches": [{ "id": "shut", "input": "keys_held", "smoothing_ms": 0, "on_at": on_at, "off_at": 0.5, "hold_ms": 0, "patch": patch }], "rules": [rule("peak", "peak", 0.0)] })
    };
    let mut d = Desk::on(gesture("moved", 1.0, json!({})), sound([100; 3], PLACES));
    d.run(30, &[60]);
    assert_eq!((d.volumes(), d.cutoffs()), ([level(100, 1.0); 3], [opened(70, 1.0); 3]));
    d.runner.replace(Policy::from_json(&switch(5)).unwrap());
    d.run(1, &[60]);
    assert_eq!((d.volumes(), d.cutoffs(), d.tuned(0)), ([100; 3], [70; 3], 0.0), "its switch stays off");

    let mut d = Desk::on(gesture("moved", 1.0, json!({})), sound([100; 3], PLACES));
    d.run(30, &[60]);
    d.runner.replace(Policy::from_json(&switch(1)).unwrap());
    d.run(30, &[60]);
    assert_eq!((d.volumes(), d.cutoffs()), ([100; 3], [25; 3]), "its switch is on");
    d.run(30, &[]);
    assert_eq!(d.cutoffs(), [70; 3], "and off again");

    let hum = json!({ "gesture": { "expression": { "frame_s": 0.1, "lanes": { "level_db": [0, -60] } } } });
    let mut d = Desk::on(gesture("died away", 1.0, hum), sound([100; 3], PLACES));
    d.run(30, &[60]);
    assert_eq!(d.volumes(), [0; 3], "it has died away");
    let chirp = json!({ "name": "chirp", "character": { "name": "chirp", "panel": 1 }, "mirror_keys": { "panels": [2, 3] }, "rules": [rule("peak", "peak", 0.0)] });
    d.runner.replace(Policy::from_json(&chirp).unwrap());
    d.run(30, &[60]);
    assert_eq!(d.volumes()[1..], [100; 2], "CENTER and RIGHT hold the key at the sound's own volume");
}
