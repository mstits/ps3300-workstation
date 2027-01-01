use super::*;
use crate::run_mixer::RunSees;

const M: CcTarget = CcTarget::Mixer;
/// Where the test sound stands: the volumes, CUTOFF and EM RELEASE.
const VOLUME: u8 = 100;
const CUTOFF: u8 = 70;
const RELEASE: u8 = 64;

/// A second that moves in every lane, struck at its start and twice more.
fn shape() -> Value {
    json!({
        "name": "every lane",
        "frame_s": 0.1,
        "lanes": {
            "level_db": [-12, -6, 0, -3, -6, -9, -12, -15, -18, -21, -24],
            "brightness_oct": [-1, -0.5, 0, 0.5, 1, 1, 0.5, 0, -0.5, -1, -1],
            "pitch_st": [0, 1, 2, 3, 4, 5, 4, 3, 2, 1, 0],
            "strikes": [0, 0.25, 0.6],
            "decay_s": 0.5
        }
    })
}

fn expression() -> Expression {
    serde_json::from_value(shape()).unwrap()
}

fn compile(gesture: Value) -> Result<Policy, String> {
    Policy::from_json(&json!({ "name": "moved", "gesture": gesture }))
}

/// `shape` with more said about how to play it.
fn play(more: Value) -> Value {
    let mut g = json!({ "expression": shape() });
    g.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    g
}

/// A run on a plain sound that is sent what it asks for.
struct Rig {
    runner: Runner,
    live: HardwarePatch,
    by_hand: [u8; 3],
    now: f64,
}

impl Rig {
    fn of(gesture: Value) -> Self {
        Self::on(compile(gesture).unwrap())
    }

    fn on(policy: Policy) -> Self {
        let mut live = HardwarePatch::default();
        for p in 0..3u8 {
            let on = CcTarget::Panel(p);
            live.set(M, mixer::CH_VOLUME[usize::from(p)], VOLUME);
            live.set(M, mixer::CH_ON[usize::from(p)], 127);
            live.set(on, panel::DLPF_CUTOFF, CUTOFF);
            live.set(on, panel::SG_COARSE, bipolar_to_cc(0.0, COARSE_ST));
            live.set(on, panel::SG_FINE, bipolar_to_cc(0.0, FINE_CENTS));
            live.set(on, panel::DLPF_PEAK, 0);
            live.set(on, panel::EM_RELEASE, RELEASE);
        }
        Self { runner: Runner::new(policy), live, by_hand: [127; 3], now: 0.0 }
    }

    fn step(&mut self, dt: f64, keys: &[u8], restruck: &[u8]) -> Vec<NoteEvent> {
        let inputs = PolicyInputs { keys: keys.to_vec(), physical_repeats: restruck.to_vec(), time_s: self.now, ..Default::default() };
        let set = self.by_hand.map(|limit| if limit < 127 { limit } else { VOLUME });
        let sees = RunSees { limits: self.by_hand, sounds: self.live.clone(), asked: self.live.clone(), set, loaded: 0 };
        for w in self.runner.tick_in_run(self.now, &inputs, &sees) {
            self.live.set(w.target, w.cc, w.value);
        }
        self.now += dt;
        self.runner.take_notes()
    }

    fn tick(&mut self, keys: &[u8]) -> Vec<NoteEvent> {
        self.step(1.0 / TICK_HZ, keys, &[])
    }

    fn run(&mut self, seconds: f64, keys: &[u8]) -> Vec<NoteEvent> {
        (0..(seconds * TICK_HZ).round() as usize).flat_map(|_| self.tick(keys)).collect()
    }

    fn at(&self) -> LiveGesture {
        self.runner.live_gesture().unwrap()
    }

    fn volume(&self, p: usize) -> u8 {
        self.live.get(M, mixer::CH_VOLUME[p])
    }

    fn cutoff(&self, p: usize) -> u8 {
        self.live.get(CcTarget::Panel(p as u8), panel::DLPF_CUTOFF)
    }

    fn bent(&self, p: usize) -> f64 {
        let on = CcTarget::Panel(p as u8);
        tuned_st(self.live.get(on, panel::SG_COARSE), self.live.get(on, panel::SG_FINE))
    }

    /// How far panel `p` is from where the sound stood: dB, octaves on key 60 and semitones.
    fn moved(&self, p: usize) -> [f64; 3] {
        let hz = |cc: u8| curves::cutoff_on_key(60).forward(f64::from(cc) / 127.0).value;
        [curves::volume_db(self.volume(p)) - curves::volume_db(VOLUME), (hz(self.cutoff(p)) / hz(CUTOFF)).log2(), self.bent(p)]
    }
}

fn near(what: &str, got: f64, want: f64, by: f64) {
    assert!((got - want).abs() <= by, "{what}: {got:.3} for {want:.3}");
}

/// Each lane moves its own control by its own amount times the depth, on all three panels, and
/// takes the time it says. Half a step of the control is the error allowed: 0.6 dB of volume at the
/// low end, 0.08 octaves of cutoff, 1 cent. Seen failing with the depth left out of the bend.
#[test]
fn each_lane_moves_its_own_control_by_its_own_amount() {
    let e = expression();
    for depth in [1.0, 0.5] {
        let mut rig = Rig::of(play(json!({ "depth": depth })));
        for i in 0..=100 {
            rig.tick(&[60]);
            let t = f64::from(i) / TICK_HZ;
            for p in 0..3 {
                let [db, octaves, st] = rig.moved(p);
                near(&format!("level at {t} s, depth {depth}"), db, depth * e.level_at(t, false), 0.6);
                near(&format!("brightness at {t} s, depth {depth}"), octaves, depth * e.brightness_at(t), 0.08);
                near(&format!("pitch at {t} s, depth {depth}"), st, depth * e.pitch_at(t), 0.011);
            }
        }
        assert!((rig.at().place - 1.0).abs() < 1e-6, "{:?}", rig.at());
    }
}

/// At depth 0 a run sends no control and strikes nothing again: the sound is the player's own. The
/// synth's own keyboard plays LEFT, and the run holds the key on CENTER and RIGHT. Seen failing
/// with the onsets not asked for the depth.
#[test]
fn depth_0_is_the_sound_as_it_was() {
    let mut rig = Rig::of(play(json!({ "depth": 0 })));
    let before = rig.live.clone();
    let mut notes = rig.run(0.1, &[]);
    notes.extend(rig.run(1.5, &[60]));
    notes.extend(rig.run(1.5, &[]));
    assert_eq!((rig.runner.sends(), rig.live == before), (0, true));
    let on = |panel| NoteEvent { panel, note: 60, velocity: KEYBOARD_VELOCITY };
    let off = |panel| NoteEvent { panel, note: 60, velocity: 0 };
    assert_eq!(notes, [on(1), on(2), off(1), off(2)]);
}

/// The first key starts it from its top, a key over a held one keeps its place, the tail goes on
/// after the last key for as long as the sound rings, and then it stands ready at the top. Seen
/// failing with a new key always starting it again, and with no tail.
#[test]
fn the_first_key_starts_it_and_the_last_one_lets_it_ring() {
    let mut rig = Rig::of(play(json!({ "panels": [1] })));
    rig.run(0.2, &[]);
    let ready = rig.at();
    assert_eq!((ready.moving, ready.place, ready.starts), (false, 0.0, 0));
    near("the volume waits at the top", rig.moved(0)[0], -12.0, 0.6);
    let place = |rig: &Rig| f64::from(rig.at().place);
    rig.run(0.5, &[60]);
    near("half way", place(&rig), 0.49, 1e-6);
    rig.run(0.2, &[60, 64]);
    rig.run(0.1, &[64]);
    near("a key over it goes on", place(&rig), 0.79, 1e-6);
    assert_eq!(rig.at().starts, 1);
    let rings = curves::EM_RELEASE.forward(f64::from(RELEASE) / 127.0).value / 1000.0;
    assert!((0.06..0.2).contains(&rings), "the test sound rings {rings:.3} s");
    rig.run(0.05, &[]);
    assert!(rig.at().moving && place(&rig) > 0.83, "the tail goes on: {:?}", rig.at());
    rig.run(rings, &[]);
    assert_eq!((rig.at().moving, rig.at().place), (false, 0.0), "then it stands ready");
    near("at the top's level", rig.moved(0)[0], -12.0, 0.6);
    // Held past its end it stays there, until a key is pressed or struck again.
    rig.run(1.5, &[60]);
    assert_eq!((rig.at().moving, rig.at().place, rig.at().starts), (false, 1.0, 2));
    near("held at its end", rig.moved(0)[0], -24.0, 1.0);
    rig.run(0.1, &[60, 67]);
    assert_eq!((rig.at().moving, rig.at().starts), (true, 3), "a new key");
    rig.run(0.1, &[60]);
    rig.step(0.01, &[60], &[60]);
    assert_eq!((rig.at().place, rig.at().starts), (0.0, 4), "the same key struck again");
}

/// Half speed takes twice as long, backwards is the mirror, and turned round in flight it goes back
/// from where it stands. A move of the depth is taken over 0.15 s. Seen failing with the speed left
/// out, with a turn starting it over, and with the depth taken at once.
#[test]
fn speed_reverse_and_depth_move_while_it_plays() {
    let e = expression();
    let mut rig = Rig::of(play(json!({ "speed": 0.5 })));
    rig.run(1.01, &[60]);
    near("half speed", f64::from(rig.at().place), 0.5, 1e-6);
    rig.runner.move_gesture(&GestureMove { speed: Some(2.0), ..Default::default() });
    rig.run(0.2, &[60]);
    near("then double", f64::from(rig.at().place), 0.9, 1e-6);

    let mut back = Rig::of(play(json!({ "reverse": true })));
    for i in 0..=60 {
        back.tick(&[60]);
        let t = 1.0 - f64::from(i) / TICK_HZ;
        near(&format!("backwards at {t} s"), back.bent(0), e.pitch_at(t), 0.011);
    }
    back.runner.move_gesture(&GestureMove { reverse: Some(false), ..Default::default() });
    back.tick(&[60]);
    near("turned round where it stands", f64::from(back.at().place), 0.41, 1e-6);

    let mut rig = Rig::of(play(json!({ "depth": 0, "lanes": ["pitch"] })));
    rig.run(0.51, &[60]);
    rig.runner.move_gesture(&GestureMove { depth: Some(1.0), ..Default::default() });
    let mut last = rig.bent(0);
    assert_eq!(last, 0.0);
    for _ in 0..15 {
        rig.tick(&[60]);
        assert!((rig.bent(0) - last).abs() < 0.5, "a step of {:.2} semitones", rig.bent(0) - last);
        last = rig.bent(0);
    }
    near("and the whole depth", last, e.pitch_at(0.65), 0.011);
}

/// An onset strikes the held keys again on CENTER and RIGHT and never on LEFT, which the synth's own
/// keyboard plays. The key itself is the first strike, a lane left out strikes nothing, and nor
/// does an onset in the tail. Seen failing with every panel struck, with the lane not asked, and with
/// a synth on one channel played.
#[test]
fn its_onsets_strike_the_held_keys_again_on_the_panels_the_app_plays() {
    let struck = |notes: &[NoteEvent], panel: u8| notes.iter().filter(|n| n.panel == panel && n.velocity > 0).count();
    let mut rig = Rig::of(play(json!({})));
    let notes = rig.run(1.2, &[60, 67]);
    assert_eq!([0, 1, 2].map(|p| struck(&notes, p)), [0, 6, 6], "two keys, three strikes");
    assert_eq!(rig.at().strikes, 2);
    let quiet = rig.run(0.5, &[]);
    assert_eq!(struck(&quiet, 1), 0);
    let mut plain = Rig::of(play(json!({ "lanes": ["pitch", "accent"] })));
    let notes = plain.run(1.2, &[60]);
    assert_eq!([0, 1, 2].map(|p| struck(&notes, p)), [0, 1, 1]);
    let mut tail = Rig::of(play(json!({})));
    tail.run(0.23, &[60]);
    assert_eq!(struck(&tail.run(0.06, &[]), 1), 0, "an onset in the tail has no key to strike");
    let mut right = Rig::of(play(json!({ "panels": [3] })));
    let notes = right.run(1.2, &[60]);
    assert_eq!([0, 1, 2].map(|p| struck(&notes, p)), [0, 0, 3], "only the panel asked for");
    // One note plays every panel of a synth on one channel, so the run sends none.
    let mut single = Rig::on(compile(play(json!({ "lanes": ["pitch"] }))).unwrap().on_single_channel());
    assert_eq!(single.run(0.5, &[60]), []);
}

/// Strikes come no closer than a key can be struck: at four times the speed, over the loop's end and
/// right after the key itself. Seen failing with every onset struck.
#[test]
fn strikes_keep_their_distance_at_any_speed() {
    let roll: Vec<f64> = (0..10).map(|i| 0.02 + f64::from(i) * 0.1).collect();
    let mut rig = Rig::of(json!({ "expression": { "frame_s": 0.1, "length_s": 1.0, "repeats": true, "lanes": { "strikes": roll } }, "speed": 4 }));
    let mut at = Vec::new();
    for i in 0..200 {
        let notes = rig.tick(&[60]);
        at.extend(notes.iter().filter(|n| n.panel == 1 && n.velocity > 0).map(|_| i));
    }
    let closest = at.windows(2).map(|w| w[1] - w[0]).min().unwrap();
    assert!(closest >= 5, "{closest} ticks of 10 ms between two strikes");
    assert!(at.len() > 25, "and it goes on striking: {} in 2 s", at.len());
}

/// Panels tuned apart keep their interval all the way: they bend together as far as the first that
/// comes to the end of its tuning, and the plan says so in words. A panel that is off or stored at
/// volume 0 has no interval to keep and holds none back. Seen failing with each panel clipped by
/// itself, and with a silent panel counted.
#[test]
fn panels_tuned_apart_bend_together() {
    for (apart, reach) in [(5.0f32, 2.9), (7.0, 0.9), (-5.0, 7.3)] {
        let mut rig = Rig::of(json!({ "expression": "Rising hum" }));
        rig.live.set(CcTarget::Panel(1), panel::SG_COARSE, bipolar_to_cc(apart, COARSE_ST));
        let interval = rig.bent(1);
        near("tuned", interval, f64::from(apart), 0.06);
        let plan = rig.runner.policy().plan_on(&rig.live)["gesture"].clone();
        let mut highest = 0.0f64;
        for i in 0..250 {
            rig.tick(&[60]);
            near(&format!("the interval at tick {i}"), rig.bent(1) - rig.bent(0), interval, 0.03);
            near("RIGHT goes with LEFT", rig.bent(2), rig.bent(0), 1e-9);
            highest = highest.max(rig.bent(0));
        }
        near(&format!("as far as it goes, {apart} apart"), highest, reach, 0.1);
        let says = plan["held_back"].as_str();
        assert_eq!(says.is_some_and(|s| s.contains("CENTER is tuned +")), apart > 0.0, "{says:?}");
    }
    for (what, cc, value) in [("off", mixer::CH_ON[1], 0), ("at volume 0", mixer::CH_VOLUME[1], 0)] {
        let mut rig = Rig::of(json!({ "expression": "Rising hum", "lanes": ["pitch"] }));
        rig.live.set(CcTarget::Panel(1), panel::SG_COARSE, bipolar_to_cc(7.0, COARSE_ST));
        rig.live.set(M, cc, value);
        let plan = rig.runner.policy().plan_on(&rig.live)["gesture"].clone();
        assert!(plan["held_back"].is_null(), "{what}: {plan:#}");
        if cc == mixer::CH_ON[1] {
            let highest = (0..250).map(|_| {
                rig.tick(&[60]);
                rig.bent(0)
            });
            assert!(highest.fold(0.0, f64::max) > 7.0, "{what}: LEFT goes all the way");
        }
    }
}

/// A control the player moves while it runs is the new middle, a volume set by hand is the most its
/// panel is asked for, and the speaker saver's cap holds. Seen failing with the first place kept
/// for good, with the hand's volume not read, and with no cap.
#[test]
fn the_players_hand_and_the_speaker_saver_come_first() {
    let mut rig = Rig::of(play(json!({ "lanes": ["brightness", "accent"] })));
    rig.run(0.2, &[60]);
    rig.live.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, 40);
    rig.run(0.2, &[60]);
    let hz = |cc: u8| curves::cutoff_on_key(60).forward(f64::from(cc) / 127.0).value;
    let at = f64::from(rig.at().place);
    near("around the new place", (hz(rig.cutoff(1)) / hz(40)).log2(), expression().brightness_at(at), 0.08);
    near("the others as they were", rig.moved(0)[1], expression().brightness_at(at), 0.08);
    // The run's mixer puts the hand's volume over the run's ask, so the ask is from a full one.
    let mut rig = Rig::of(play(json!({ "lanes": ["accent"] })));
    rig.by_hand[0] = 50;
    rig.run(0.21, &[60]);
    assert_eq!((rig.volume(0), rig.volume(1)), (127, VOLUME), "at its loudest");
    // With PEAK and the resonators up on all three panels, what it asks for on its way is capped.
    let most = |hot: bool| {
        let mut rig = Rig::of(play(json!({ "lanes": ["accent"] })));
        for (p, cc) in (0..3u8).flat_map(|p| [(p, panel::DLPF_PEAK), (p, panel::RESO_INT)]) {
            rig.live.set(CcTarget::Panel(p), cc, if hot { 127 } else { 0 });
        }
        let sent = (0..100).map(|_| {
            rig.tick(&[60]);
            rig.volume(1)
        });
        sent.filter(|&v| v != VOLUME).max().unwrap()
    };
    assert!(most(false) > CAP_STACKED && most(true) == CAP_STACKED, "{} and {}", most(false), most(true));
}

/// Turned round once it is over, it goes back from its end if the key is still down, by a move and by a
/// swap. With no key down, or turned to the way it went, it stays over. Seen failing with one that is over
/// left where it ended.
#[test]
fn turned_round_at_its_end_it_goes_back_under_the_key() {
    let turn = |reverse| GestureMove { reverse: Some(reverse), ..Default::default() };
    for swapped in [false, true] {
        let mut rig = Rig::of(play(json!({})));
        rig.run(1.5, &[60]);
        assert!(!rig.at().moving && rig.at().place == 1.0, "{:?}", rig.at());
        rig.runner.move_gesture(&turn(false));
        rig.run(0.1, &[60]);
        assert!(!rig.at().moving, "it went that way already");
        if swapped {
            rig.runner.replace(compile(play(json!({ "reverse": true }))).unwrap());
        } else {
            rig.runner.move_gesture(&turn(true));
        }
        rig.run(0.5, &[60]);
        near("half of it back", f64::from(rig.at().place), 0.5, 0.011);
        near("and bent as far as it stands", rig.bent(0), 5.0, 0.2);
        assert_eq!(rig.at().starts, 1);
    }
    let mut rig = Rig::of(play(json!({})));
    rig.run(1.5, &[60]);
    rig.tick(&[]);
    rig.runner.move_gesture(&turn(true));
    rig.run(0.3, &[]);
    assert!(!rig.at().moving, "no key is down");
}

/// A swap to fewer lanes, or to no gesture, puts back what is no longer moved, but not over a field
/// the new policy writes or somebody moved since. Seen failing with nothing put back, with a field put
/// back over the new rule, and with other parts of the same movement begun from the top.
#[test]
fn a_swap_puts_back_what_it_no_longer_moves() {
    let mut rig = Rig::of(play(json!({})));
    rig.run(0.5, &[60]);
    assert!(rig.bent(0) > 4.0 && rig.cutoff(0) > CUTOFF && rig.volume(0) < VOLUME);
    rig.runner.replace(compile(play(json!({ "lanes": ["accent"] }))).unwrap());
    rig.tick(&[60]);
    assert_eq!((rig.bent(0), rig.cutoff(0)), (0.0, CUTOFF));
    // Other parts of the same movement go on where it stands, and so does the same one at another speed.
    near("other parts go on", f64::from(rig.at().place), 0.51, 0.011);
    rig.runner.replace(compile(play(json!({ "lanes": ["accent", "pitch"] }))).unwrap());
    rig.tick(&[60]);
    near("a part taken again is where the movement is", rig.bent(0), 4.8, 0.2);
    rig.runner.replace(compile(play(json!({ "lanes": ["accent", "pitch"], "loop": true }))).unwrap());
    rig.tick(&[60]);
    near("another gesture starts from its top", rig.moved(0)[0], -12.0, 0.6);
    rig.runner.replace(compile(play(json!({ "lanes": ["accent"] }))).unwrap());
    rig.tick(&[60]);
    rig.run(0.3, &[60]);
    let place = rig.at().place;
    rig.runner.replace(compile(play(json!({ "lanes": ["accent"], "speed": 0.5 }))).unwrap());
    rig.tick(&[60]);
    near("the same one goes on", f64::from(rig.at().place - place), 0.005, 1e-6);

    let mut rig = Rig::of(play(json!({})));
    rig.run(0.5, &[60]);
    rig.live.set(CcTarget::Panel(1), panel::DLPF_CUTOFF, 33);
    let rule = json!({ "id": "own", "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [0.9, 0.9] }, "target": { "field": "cutoff", "panels": [1] } });
    let other = Policy::from_json(&json!({ "name": "other", "rules": [rule] })).unwrap();
    rig.runner.replace(other);
    rig.run(0.5, &[60]);
    assert_eq!([0, 1, 2].map(|p| rig.cutoff(p)), [114, 33, CUTOFF], "the rule's, the player's, and the sound's own");
    assert_eq!(([0, 1, 2].map(|p| rig.volume(p)), rig.bent(0)), ([VOLUME; 3], 0.0));
    assert!(rig.runner.live_gesture().is_none() && rig.runner.report()["gesture"].is_null());
}

/// Its place is the clock's, so ticks that come late do not make it slower, and one that starts free
/// goes round and round without a key. Seen failing with a tick counted as 10 ms.
#[test]
fn it_keeps_time_by_the_clock_and_goes_round_when_free() {
    let mut late = Rig::of(play(json!({})));
    late.tick(&[60]);
    for i in 0..20 {
        late.step(if i % 3 == 0 { 0.05 } else { 0.01 }, &[60], &[]);
    }
    let ran = late.now;
    late.tick(&[60]);
    near("the place", f64::from(late.at().place), ran, 1e-6);

    let mut free = Rig::of(json!({ "expression": "Breathe", "start": "free", "panels": [1] }));
    let (mut last, mut step, mut low, mut high) = (free.volume(0), 0, 127, 0);
    for i in 0..1500 {
        free.tick(&[]);
        let v = free.volume(0);
        if i > 0 {
            step = step.max(v.abs_diff(last));
        }
        (last, low, high) = (v, low.min(v), high.max(v));
    }
    assert!(step <= 1, "no jump where one breath meets the next: {step}");
    assert_eq!(high, VOLUME);
    near("as quiet as it says", curves::volume_db(low) - curves::volume_db(VOLUME), -14.0, 0.6);
    let at = free.at();
    assert!(at.moving && at.starts == 0);
    near("two breaths of 5 s and 4.99 s of the third", f64::from(at.place), 0.998, 1e-3);
    let mut once = Rig::of(json!({ "expression": "Breathe", "start": "free", "loop": false }));
    once.run(5.2, &[]);
    assert_eq!((once.at().moving, once.at().place), (false, 1.0));
}

/// CUTOFF follows the key, so its octaves are worked out on the key each panel sounds: a hand's, or a
/// note the policy holds with no hand on the keys, and the last one sounded while it rings. Seen
/// failing with the hand's keys alone read.
#[test]
fn the_cutoff_is_worked_out_on_the_key_that_sounds() {
    let value = |key: u8, from: u8, octaves: f64| {
        let law = curves::cutoff_on_key(key);
        (law.inverse(law.forward(f64::from(from) / 127.0).value * 2f64.powf(octaves)).knob * 127.0).round() as u8
    };
    // In octaves the laws of two keys lie almost side by side, so ask where they differ most.
    let places = (10..=120u8).flat_map(|from| [-2.0, -1.0, 1.0, 2.0].map(|octaves| (from, octaves)));
    let (from, octaves) = places.max_by_key(|&(from, o)| value(48, from, o).abs_diff(value(96, from, o)).min(value(curves::CUTOFF_KEY, from, o).abs_diff(value(96, from, o)))).unwrap();
    let (low, high) = (value(48, from, octaves), value(96, from, octaves));
    assert!(low.abs_diff(high) > 1, "the keys tell nothing apart: {low} and {high} from {from}");
    let gesture = json!({ "expression": { "frame_s": 1.0, "lanes": { "brightness_oct": [octaves, octaves] } }, "start": "free" });
    let held = json!({ "name": "held", "held_notes": { "panel": 3, "keys": [96] }, "gesture": gesture });
    let mut rig = Rig::on(Policy::from_json(&held).unwrap());
    for p in 0..3 {
        rig.live.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, from);
    }
    rig.run(0.2, &[]);
    assert_eq!(rig.cutoff(2), high, "a note the policy holds");
    rig.run(0.2, &[48]);
    assert_eq!([0, 1, 2].map(|p| rig.cutoff(p)), [low; 3], "the hand's, the lowest on RIGHT too");
    rig.run(0.2, &[]);
    assert_eq!([0, 1, 2].map(|p| rig.cutoff(p)), [low, low, high], "it rings on, and RIGHT still holds its note");
}

/// The plan says when a run strikes, in the time the run takes, at any speed and either way. The key
/// itself is the strike a run begins on. Seen failing with the shape's own times, as it was.
#[test]
fn the_plan_says_when_a_run_strikes() {
    for (speed, reverse) in [(1.0, false), (0.5, false), (2.0, false), (0.5, true)] {
        let shape = json!({ "frame_s": 0.1, "lanes": { "level_db": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], "strikes": [0.2, 0.8] } });
        let policy = compile(json!({ "expression": shape, "speed": speed, "reverse": reverse })).unwrap();
        let plan = policy.plan()["gesture"]["strikes_again"]["at_s"].clone();
        let mut rig = Rig::on(policy);
        let (mut at, mut strikes) = (Vec::new(), 0);
        for i in 0..250 {
            rig.tick(&[60]);
            if rig.at().strikes > strikes {
                (strikes, at) = (rig.at().strikes, [at, vec![f64::from(i) / 100.0]].concat());
            }
        }
        assert_eq!(at.len(), 2, "at speed {speed}, backwards {reverse}: {at:?}");
        for (i, at) in at.into_iter().enumerate() {
            near(&format!("strike {i} at speed {speed}, backwards {reverse}"), plan[i].as_f64().unwrap(), at, 0.021);
        }
    }
}

/// The plan says the values the run then sends: for each control its lowest, highest and mean, on
/// the sound there is, at the speed asked for and under the policy's own setup. Seen failing with the
/// setup left out, and with the speed left out.
#[test]
fn the_plan_says_the_values_a_run_sends() {
    let mut spec = json!({ "name": "moved", "gesture": play(json!({ "depth": 0.7 })) });
    let rig = Rig::on(compile(play(json!({}))).unwrap());
    let policy = Policy::from_json(&spec).unwrap();
    let plan = policy.plan_on(&rig.live)["gesture"].clone();
    assert_eq!(plan["takes"], json!(["rhythm", "accent", "brightness", "pitch", "decay"]));
    assert_eq!((plan["seconds"].clone(), plan["strikes_again"]["panels"].clone()), (json!(1.0), json!([2, 3])));
    assert_eq!(plan["moves"]["pitch_semitones"], json!({ "lowest": 0.0, "highest": 3.5, "mean": 1.73 }));
    let mut rig = Rig::on(policy);
    let mut seen: std::collections::BTreeMap<String, Vec<f64>> = Default::default();
    for _ in 0..=100 {
        rig.tick(&[60]);
        for (name, target, cc) in [("mixer.ch2_volume", M, mixer::CH_VOLUME[1]), ("panel_2.cutoff", CcTarget::Panel(1), panel::DLPF_CUTOFF), ("panel_2.coarse_semitones", CcTarget::Panel(1), panel::SG_COARSE)] {
            seen.entry(name.into()).or_default().push(f64::from(rig.live.get(target, cc)));
        }
    }
    let controls = plan["controls"].as_object().unwrap();
    assert_eq!(controls.len(), 12);
    for (name, v) in seen {
        let row = controls.iter().find(|(n, _)| **n == name).unwrap_or_else(|| panic!("no {name} in {:?}", controls.keys())).1;
        for (what, want) in [("lowest", v.iter().copied().fold(127.0, f64::min)), ("highest", v.iter().copied().fold(0.0, f64::max)), ("mean", v.iter().sum::<f64>() / v.len() as f64)] {
            near(&format!("{name} {what}"), row[what].as_f64().unwrap(), want, 0.051);
        }
    }
    // At another speed the run reads the shape at other places, and so does the plan.
    let spike = json!({ "expression": { "frame_s": 0.01, "lanes": { "pitch_st": [0, 0, 0, 6, 0, 0, 0] } }, "panels": [1], "speed": 4 });
    let policy = compile(spike).unwrap();
    let plan = policy.plan_on(&rig.live);
    let mut rig = Rig::on(policy);
    let seen = (0..6).map(|_| {
        rig.tick(&[60]);
        rig.live.get(CcTarget::Panel(0), panel::SG_COARSE)
    });
    let highest = seen.max().unwrap();
    assert_eq!(plan["gesture"]["controls"]["panel_1.coarse_semitones"]["highest"], json!(f64::from(highest)), "a spike the run steps over");
    spec["setup"] = json!({ "panel_2": { "cutoff": 0.2 } });
    let plan = Policy::from_json(&spec).unwrap().plan_on(&rig.live);
    assert_eq!(plan["gesture"]["controls"]["panel_2.cutoff"]["stands_at"], json!(25), "{plan:#}");
}

/// A strike dies away in `decay_s` only where no level path says how loud it is, and
/// `falls_after_strikes` says what is heard. Seen failing with it giving the movement's `decay_s` as it
/// stands.
#[test]
fn a_strike_dies_away_only_where_no_level_path_says_how_loud_it_is() {
    for levels in [true, false] {
        let [short, long] = [0.2, 5.0].map(|decay_s| {
            let mut e = shape();
            e["lanes"]["decay_s"] = json!(decay_s);
            if !levels {
                e["lanes"].as_object_mut().unwrap().remove("level_db");
            }
            let mut rig = Rig::of(json!({ "expression": e }));
            let heard = |_| {
                rig.tick(&[60]);
                rig.volume(1)
            };
            let heard: Vec<u8> = (0..100).map(heard).collect();
            let e: Expression = serde_json::from_value(e).unwrap();
            (heard, falls_after_strikes(&e, &e.has()))
        });
        assert_eq!((short.0 == long.0, [short.1, long.1]), if levels { (true, [None; 2]) } else { (false, [Some(0.2), Some(5.0)]) });
    }
}

/// What a gesture cannot be is refused by name: a lane the expression lacks, a panel off the synth,
/// a depth or speed out of range, a rule on a control it moves, another player beside it. Seen
/// failing for the rule with the check left out.
#[test]
fn what_it_cannot_do_is_refused_by_name() {
    let refused = |g: Value, says: &str| {
        let e = compile(g.clone()).unwrap_err();
        assert!(e.contains(says), "{g}: {e}");
    };
    refused(play(json!({ "depth": 1.5 })), "depth 1.5 is outside 0 to 1");
    refused(play(json!({ "speed": 0.1 })), "speed 0.1 is outside 0.25 to 4");
    refused(play(json!({ "panels": [4] })), "panel 4 is not 1, 2 or 3");
    refused(play(json!({ "panels": [2, 2] })), "panel 2 is not 1, 2 or 3, or is there twice");
    refused(play(json!({ "lanes": ["rhythm"], "panels": [1] })), "rhythm alone strikes CENTER and RIGHT");
    refused(json!({ "expression": "Breathe", "lanes": ["pitch"] }), "Breathe has no pitch. It has accent and brightness");
    refused(json!({ "expression": "Sneeze" }), "Sneeze");
    refused(json!({ "expression": { "frame_s": 0.1, "lanes": { "level_db": [0, 3] } } }), "level_db[1] is 3");
    refused(json!({ "expression": { "frame_s": 0.1, "lanes": { "loudness": [0, 0] } } }), "unknown field `loudness`");
    let rule = json!({ "id": "own", "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [0, 1] }, "target": { "field": "cutoff", "panels": [2] } });
    let with = |lanes: Value| Policy::from_json(&json!({ "name": "both", "rules": [rule], "gesture": play(json!({ "lanes": lanes })) }));
    let e = with(json!(["brightness"])).unwrap_err();
    assert!(e.contains("it moves") && e.contains("so no rule or switch may"), "{e}");
    assert!(with(json!(["pitch"])).is_ok(), "a rule on another control may stand beside it");
    let e = Policy::from_json(&json!({ "name": "both", "character": { "name": "chirp", "panel": 1 }, "gesture": play(json!({})) })).unwrap_err();
    assert!(e.contains("a character moves the same controls"), "{e}");
    // What it needs of the synth: a channel for each panel only where it strikes one.
    let plays = |more: Value| compile(play(more)).unwrap().plays_notes();
    assert_eq!([plays(json!({})), plays(json!({ "panels": [1] })), plays(json!({ "lanes": ["pitch"] }))], [true, false, false]);
    let p = compile(play(json!({ "panels": [2] }))).unwrap();
    assert!(p.keys_suffice() && !p.needs_voice() && p.plays_panel(1) && !p.plays_panel(0));
    assert!(p.may_write(M, mixer::CH_VOLUME[1]) && !p.may_write(M, mixer::CH_VOLUME[0]));
    // It goes through JSON as it was written.
    let again: PolicySpec = serde_json::from_value(serde_json::to_value(p.spec()).unwrap()).unwrap();
    assert_eq!(&again, p.spec());
}
