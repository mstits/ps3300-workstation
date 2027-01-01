use super::*;
use crate::cc::mixer;
use crate::codec::cc_to_selector;
use crate::curves::{CH_VOLUME, SG_MG1_DEPTH};
use crate::policy::{FACTORY, Policy, PolicyInputs, PolicySpec, Runner, factory_at, saver_cap};
use crate::semantic::SemanticPatch;
use crate::settings::Singing;
use crate::voice_match::{Envelope, envelope_hz};
use crate::voice_mix::VoiceMix;

/// Who plays: a voice in phrases, keys in presses, or a voice, then keys, then the voice again, with
/// the two over each other for half a second at each change.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Who {
    Voice,
    Keys,
    Both,
}

fn vowel(formants: [f64; 3]) -> Envelope {
    envelope_hz().map(|hz| {
        let power: f64 = formants.iter().map(|f| 1.0 / (1.0 + ((hz - f) / 90.0).powi(2))).sum();
        (10.0 * (power + 1e-4).log10() - 6.0 * (hz / 500.0).log2()) as f32
    })
}

/// The voice and the keys at `t`: 0.65 s of one of three vowels in every 0.9, softer in turn, with an
/// "s" after it, and a chord down for 0.8 s in every 1.1.
fn at(t: f64, who: Who, bands: usize) -> PolicyInputs {
    const VOWELS: [[f64; 3]; 3] = [[730.0, 1090.0, 2440.0], [270.0, 2290.0, 3010.0], [300.0, 870.0, 2240.0]];
    let sings = who == Who::Voice || (who == Who::Both && !(2.0..4.0).contains(&t));
    let plays = who == Who::Keys || (who == Who::Both && (1.5..4.5).contains(&t));
    let (n, x) = ((t / 0.9) as usize, t % 0.9);
    let (sung, ess) = (sings && x < 0.65, sings && (0.7..0.82).contains(&x));
    let f = VOWELS[n % 3];
    let level = if sung { -24.0 - 6.0 * (n % 3) as f32 } else { -80.0 };
    PolicyInputs {
        pitch_midi: sung.then_some(48.0 + (n % 4) as f32 * 2.0),
        f1_hz: sung.then_some(f[0] as f32),
        f2_hz: sung.then_some(f[1] as f32),
        f3_hz: sung.then_some(f[2] as f32),
        level_dbfs: Some(level),
        unvoiced: Some(if ess { 1.0 } else { 0.0 }),
        consonant_dbfs: Some(if ess { -35.0 } else { -95.0 }),
        hf_centroid_hz: ess.then_some(5200.0),
        hf_share: Some(if ess { 0.9 } else { 0.05 }),
        envelope_db: sung.then(|| vowel(f)),
        band_dbfs: vec![level - 3.0; bands],
        keys: if plays && t % 1.1 < 0.8 { vec![55, 60, 64] } else { Vec::new() },
        time_s: t,
        ..Default::default()
    }
}

fn spec(name: &str) -> PolicySpec {
    factory_at(name, 6.0, Singing::default()).unwrap()
}

/// A run and the patch it plays on, as the engine keeps the two.
struct Rig {
    runner: Runner,
    live: HardwarePatch,
    tick: u32,
    who: Who,
    /// The most writes one tick made.
    most: usize,
}

impl Rig {
    fn new(spec: PolicySpec, who: Who) -> Self {
        Self::on(Policy::new(spec).unwrap(), who)
    }

    fn on(policy: Policy, who: Who) -> Self {
        let mut live = HardwarePatch::default();
        if let Some(setup) = &policy.spec().setup {
            live = SemanticPatch::from_hardware(&live).applied(setup).to_hardware(Default::default());
        }
        Self { runner: Runner::new(policy), live, tick: 0, who, most: 0 }
    }

    fn t(&self) -> f64 {
        f64::from(self.tick) / 100.0
    }

    /// One tick with the push at `push`: what it wrote.
    fn step(&mut self, push: f32) -> Vec<Write> {
        self.tick += 1;
        let inputs = PolicyInputs { push, ..at(self.t(), self.who, self.runner.policy().voice_bands().len()) };
        self.step_with(&inputs)
    }

    fn step_with(&mut self, inputs: &PolicyInputs) -> Vec<Write> {
        let writes = self.runner.tick(self.t(), inputs, &self.live);
        let mut fields: Vec<_> = writes.iter().map(|w| (w.target, w.cc)).collect();
        fields.sort_unstable_by_key(|f| format!("{f:?}"));
        fields.dedup();
        self.most = self.most.max(fields.len());
        writes.iter().for_each(|w| self.live.set(w.target, w.cc, w.value));
        writes
    }

    /// To `until_s` with the push held at `push`.
    fn run(&mut self, until_s: f64, push: f32) {
        while self.t() < until_s - 1e-6 {
            self.step(push);
        }
    }

    fn knob(&self, p: u8, cc: u8) -> f64 {
        f64::from(cc_to_unit(self.live.get(CcTarget::Panel(p), cc)))
    }

    /// Panel `p`'s volume, dB as measured.
    fn volume(&self, p: usize) -> f64 {
        CH_VOLUME.forward(f64::from(cc_to_unit(self.live.get(CcTarget::Mixer, mixer::CH_VOLUME[p])))).value.max(-60.0)
    }

    fn notes(&self, p: u8) -> Vec<u8> {
        let mut n: Vec<u8> = self.runner.sounding().iter().filter(|n| n.0 == p).map(|n| n.1).collect();
        n.sort_unstable();
        n
    }
}

/// Every mode has a push, its word fits and is its own, and the voice-and-stage page says both the
/// word and what moves in the table's own words. Seen failing with "stronger vowels" written
/// "stronger" on the page.
#[test]
fn every_mode_has_a_word_that_fits_and_the_documentation_says_it() {
    let page = include_str!("../../../../docs/tools/voice-and-stage.md");
    for name in FACTORY {
        assert!(of(name).is_some(), "{name} has no push");
    }
    for (i, p) in PUSHES.iter().enumerate() {
        assert!(p.word.chars().count() <= WORD_MOST, "{} is over {WORD_MOST} letters", p.word);
        assert!(!PUSHES[..i].iter().any(|q| q.word == p.word || q.mode == p.mode), "{} twice", p.word);
        let row = format!("| {} | {} |", p.word, p.moves);
        assert!(page.contains(&row), "docs/tools/voice-and-stage.md has no row ending {row:?}");
        assert_eq!(of(p.mode).is_some(), p.mode != "patch", "{}", p.mode);
    }
    assert_eq!(of("chirp_voice"), of("chirp"));
    assert_eq!(of("my policy"), None);
}

/// A full push moves every mode, from the voice and from the keys, by the amounts the page gives.
/// Each is read off this unit's measured curves, over 6 s. Seen failing for each mode with
/// `Pushed::of` answering nothing for it: "talkbox Voice: INT 0.00, from 0.85 to 0.85" and so on.
/// Match has its own, `match_pushed_plays_the_octave_under` and one in `voice_match`.
#[test]
fn a_full_push_is_a_large_change_in_every_mode_from_the_voice_and_from_the_keys() {
    for who in [Who::Voice, Who::Keys] {
        // Each tick's reading of a run at rest and of one pushed, over the ticks both sound.
        let pair = |name: &str, read: &dyn Fn(&Rig) -> f64| {
            let (mut rest, mut pushed) = (Rig::new(spec(name), who), Rig::new(spec(name), who));
            let (mut a, mut b, mut n) = (0.0, 0.0, 0.0);
            while rest.t() < 6.0 {
                rest.step(0.0);
                pushed.step(1.0);
                if rest.t() > 1.0 && rest.live.get(CcTarget::Mixer, mixer::CH1_VOLUME) > 12 {
                    (a, b, n) = (a + read(&rest), b + read(&pushed), n + 1.0);
                }
            }
            assert!(n > 100.0, "{name} {who:?} sounded for {n} ticks");
            (a / n, b / n)
        };
        let rose = |name: &str, what: &str, read: &dyn Fn(&Rig) -> f64, by: f64| {
            let (a, b) = pair(name, read);
            assert!(b - a >= by, "{name} {who:?}: {what} {:.2}, from {a:.2} to {b:.2}, under {by}", b - a);
        };
        rose("talkbox", "INT", &|r| r.knob(0, panel::RESO_INT), 0.12);
        // The formants stand further from the neutral mouth, semitones.
        let away = |r: &Rig| {
            let f = |band: usize, cc| 12.0 * (curves::RESO[band].forward(r.knob(0, cc)).value / MIDDLE_HZ[band]).log2().abs();
            f(0, panel::RESO_1) + f(1, panel::RESO_2)
        };
        rose("talkbox", "formants", &away, 3.0);
        rose("robot", "AMP MOD", &|r| r.knob(1, panel::AMP_MOD), 0.49);
        rose("robot", "pitch, cents", &|r| SG_MG1_DEPTH[1].forward(r.knob(1, panel::SG_MOD_MG1)).value, 450.0);
        rose("sing", "CENTER, dB", &|r| r.volume(1), 5.0);
        rose("sing", "notes", &|r| (r.runner.sounding().len()) as f64, 1.0);
        rose("voice", "RIGHT, dB", &|r| r.volume(2), 20.0);
        rose("vocoder", "notes", &|r| (r.runner.sounding().len()) as f64, if who == Who::Voice { 2.5 } else { 4.0 });
        rose("weird", "pitch, cents", &|r| SG_MG1_DEPTH[0].forward(r.knob(0, panel::SG_MOD_MG1)).value, 400.0);
        rose("weird", "AMP MOD", &|r| r.knob(0, panel::AMP_MOD), 0.3);
        if who == Who::Voice {
            rose("chirp", "scream, cents", &|r| SG_MG1_DEPTH[0].forward(r.knob(0, panel::SG_MOD_MG1)).value, 600.0);
            rose("chirp", "CENTER, dB", &|r| r.volume(1), 15.0);
        }
    }
    // How far Chirp's own phrases travel in pitch, semitones in 20 s: under a key, then answering.
    for (name, who, by) in [("chirp", Who::Keys, 1.4), ("chirp_voice", Who::Voice, 1.2)] {
        let travel = |push: f32| {
            let mut r = Rig::new(spec(name), who);
            let (mut sum, mut last) = (0.0, None);
            while r.t() < 20.0 {
                r.step(push);
                let left = CcTarget::Panel(0);
                let st = 12.0 * f64::from(cc_to_selector(r.live.get(left, panel::SG_SCALE), 4)) + f64::from(cc_to_bipolar(r.live.get(left, panel::SG_COARSE), 7.0));
                if r.live.get(CcTarget::Mixer, mixer::CH1_VOLUME) > 5 {
                    sum += last.replace(st).map_or(0.0, |l: f64| (st - l).abs());
                }
            }
            sum
        };
        let (rest, pushed) = (travel(0.0), travel(1.0));
        assert!(pushed > by * rest, "{name}: {pushed:.0} semitones against {rest:.0}");
    }
    // Weird's knobs are thrown further and faster: MIDI steps over 6 s, on every knob together.
    let travel = |push: f32| {
        let mut r = Rig::new(spec("weird"), Who::Voice);
        let mut sum = 0u64;
        while r.t() < 6.0 {
            let was = r.live.clone();
            sum += r.step(push).iter().map(|w| u64::from(w.value.abs_diff(was.get(w.target, w.cc)))).sum::<u64>();
        }
        sum
    };
    let (rest, pushed) = (travel(0.0), travel(1.0));
    assert!(pushed > 3 * rest, "weird: {pushed} steps against {rest}");
}

/// A push held and let go leaves nothing: against a run never pushed, every knob and note is the same
/// from half a second after it, and every volume within its rule's own hysteresis, whoever plays,
/// through the voice and the keys handing over, and let go in a silence. Chirp and Weird have a course
/// of their own that a push changes, so of them only the fields a push deepens are read. Seen failing
/// with the fields dropped the tick the hand lets go: Talkbox's RESONATOR on RIGHT stayed 19 off.
#[test]
fn a_push_let_go_leaves_nothing_behind() {
    for who in [Who::Voice, Who::Keys, Who::Both] {
        for name in FACTORY {
            // In the middle of a vowel, as the keys take over, as the voice does, and in a gap.
            for (from, to) in [(1.0, 1.3), (1.6, 2.2), (3.0, 4.2), (2.0, 2.6)] {
                let (mut never, mut pushed) = (Rig::new(spec(name), who), Rig::new(spec(name), who));
                pushed.run(from, 0.0);
                pushed.run(to, 1.0);
                assert_eq!(pushed.runner.report()["push"]["at"], 1.0);
                pushed.run(to + 0.5, 0.0);
                never.run(to + 0.5, 0.0);
                // Two runs send a moving volume at their own times, so one is apart from the other for
                // a few ticks at most.
                let mut apart = 0;
                while never.t() < 6.0 {
                    let mut far_now = None;
                    let own_course = matches!(name, "chirp" | "chirp_voice" | "weird");
                    assert!(pushed.runner.policy().push().is_some());
                    for (target, cc, v) in pushed.live.diff(&never.live).filter(|_| !own_course) {
                        let far = v.abs_diff(never.live.get(target, cc));
                        // Two runs may each stand up to 2 steps from one volume, and 1 from one match.
                        let near = if target == CcTarget::Mixer { 4 } else if name == "match" { 2 } else { 0 };
                        if far > near {
                            far_now = Some((target, cc, far));
                        }
                    }
                    apart = if far_now.is_some() { apart + 1 } else { 0 };
                    assert!(apart <= 6, "{name} {who:?} pushed {from} to {to}: {far_now:?} off for {apart} ticks at {:.2} s", never.t());
                    assert_eq!(pushed.runner.sounding().len(), never.runner.sounding().len(), "{name} {who:?}: notes at {:.2} s", never.t());
                    never.step(0.0);
                    pushed.step(0.0);
                }
            }
        }
    }
    // Weird's own ranges hold again: MG1 INT on LEFT at most 0.03 and on RIGHT 0.12, AMP MOD 0.25.
    let mut r = Rig::new(spec("weird"), Who::Voice);
    r.run(2.0, 1.0);
    r.run(2.5, 0.0);
    while r.t() < 8.0 {
        r.step(0.0);
        for (p, cc, most) in [(0, panel::SG_MOD_MG1, 0.03), (2, panel::SG_MOD_MG1, 0.12), (0, panel::AMP_MOD, 0.25)] {
            assert!(r.knob(p, cc) <= most + 0.004, "CC {cc} on panel {p} at {}", r.knob(p, cc));
        }
    }
}

/// The worst a push can ask for, on every mode and on both kinds of synth: jumped about at random
/// with a voice, keys, a third of them more, and PEAK all the way up. A tick's CCs stay inside the
/// plan's own bound and that inside 35, the notes inside the cap, and a hot panel's volume at the
/// speaker saver's. No push writes a volume beside the mode's own rule. Seen failing with Robot's fields
/// left out of `most_ccs_per_tick` and with `saver_cap` read off the patch without the push.
#[test]
fn a_push_stays_inside_the_message_limit_the_speaker_saver_and_the_note_cap() {
    let dials = Singing { voice: VoiceMix { strange: 60, choir: 70, machine: 30, ..Default::default() }, ..Default::default() };
    // A talkbox whose RESONANCE INT is cold on its own, so only the push makes its panels hot.
    let mut cold = spec("talkbox");
    cold.setup = None;
    cold.rules.retain(|r| r.target.field != "reso_intensity");
    let specs = FACTORY.iter().map(|n| spec(n)).chain([factory_at("vocoder", 6.0, dials).unwrap(), cold]);
    let (mut hot, mut capped) = (0, 0);
    // The plan's bound counts the fields only a push writes.
    let bound = |spec: PolicySpec| Policy::new(spec).unwrap().most_ccs_per_tick();
    let robot = spec("robot");
    let alone = Pushed::Robot.fields().iter().filter(|&&(t, cc)| !Policy::new(PolicySpec { name: "mine".into(), ..robot.clone() }).unwrap().may_write(t, cc)).count();
    assert_eq!((alone > 0, bound(robot.clone())), (true, bound(PolicySpec { name: "mine".into(), ..robot }) + alone));
    for spec in specs {
        for single in [false, true] {
            let policy = Policy::new(spec.clone()).unwrap();
            let policy = if single { policy.on_single_channel() } else { policy };
            assert!(policy.push_fields().all(|(t, _)| t != CcTarget::Mixer), "{} pushes a volume itself", spec.name);
            assert!(policy.most_ccs_per_tick() <= 35, "{} may send {}", spec.name, policy.most_ccs_per_tick());
            assert!(policy.push_fields().all(|(t, cc)| policy.may_write(t, cc)));
            let mut r = Rig::on(policy, Who::Both);
            let mut written = std::collections::HashSet::new();
            (0..3).for_each(|p| r.live.set(CcTarget::Panel(p), panel::DLPF_PEAK, 120));
            for k in 0u64..900 {
                let push = (crate::motion::noise(7, k / 13) as f32).max(0.0);
                r.tick += 1;
                let mut inputs = PolicyInputs { push: if k % 97 < 40 { 1.0 } else { push }, ..at(r.t(), Who::Both, r.runner.policy().voice_bands().len()) };
                if !inputs.keys.is_empty() && k % 3 == 0 {
                    inputs.keys.extend([48, 50, 52, 57, 67, 69, 72, 74, 76, 79]);
                }
                let before = r.live.clone();
                let writes = r.step_with(&inputs);
                written.extend(writes.iter().map(|w| (w.target, w.cc)));
                for w in writes.iter().filter(|w| w.target == CcTarget::Mixer) {
                    let Some(p) = mixer::CH_VOLUME.iter().position(|&cc| cc == w.cc) else { continue };
                    if let Some(cap) = saver_cap(&before, p) {
                        hot += 1;
                        assert!(w.value <= cap, "{}: panel {p} is hot and its volume goes to {}", spec.name, w.value);
                    }
                }
                for (p, &cc) in mixer::CH_VOLUME.iter().enumerate().filter(|_| spec.name == "talkbox" && spec.setup.is_none()) {
                    // The engine's limiter holds one that stood over the cap as the panel became hot.
                    let sent = writes.iter().any(|w| (w.target, w.cc) == (CcTarget::Mixer, cc));
                    capped += usize::from(sent && saver_cap(&before, p).is_some());
                }
                assert!(r.runner.sounding().len() <= crate::policy::MAX_NOTES);
            }
            assert!(written.len() <= r.runner.policy().most_ccs_per_tick(), "{}: {} fields written, over the plan's {}", spec.name, written.len(), r.runner.policy().most_ccs_per_tick());
            assert!(r.most <= r.runner.policy().most_ccs_per_tick(), "{}: {} CCs in one tick, over the plan's {}", spec.name, r.most, r.runner.policy().most_ccs_per_tick());
        }
    }
    assert!(capped > 50, "a panel only the push made hot had its volume written {capped} times");
    assert!(hot > 50, "a hot panel's volume was written {hot} times");
}

/// The hand jumps and the sound glides: a tenth of a second after a jump to 1 the push is past 0.8, no
/// tick moves it more than a fifth of the way, and it lands on exactly 1 and exactly 0. A number that
/// is none is 0, and one past the end is the end. Seen failing with `EASE_S` at 0.001.
#[test]
fn a_jump_of_the_hand_is_a_short_glide_that_ends_exactly() {
    let live = HardwarePatch::default();
    let mut l = Layer::default();
    let mut go = |asked: f32, ticks: u32| {
        let mut last = l.at();
        for _ in 0..ticks {
            let t = l.last_t.map_or(5.0, |t| t + 0.01);
            l.follow(t, asked, Some(Pushed::Voice), &live);
            assert!((l.at() - last).abs() < 0.2, "{} in one tick", l.at() - last);
            last = l.at();
        }
        last
    };
    let soon = go(1.0, 10);
    assert!((0.8..1.0).contains(&soon), "{soon}");
    assert_eq!(go(9.0, 40), 1.0);
    assert_eq!(go(f32::NAN, 50), 0.0);
    assert_eq!(go(-1.0, 5), 0.0);
}

/// The mode's own dial for the same thing adds to a push and stays where it was put when the push
/// ends: CHOIR moved past its middle under one, STRANGE up from 0, and Robot's AMP MOD turned down by
/// hand. Seen failing with `Layer::follow` never taking up a value from outside: AMP MOD went back
/// to the setup's 64.
#[test]
fn the_modes_own_dial_adds_to_a_push_and_stays_when_it_ends() {
    let vocoder = |choir: i8, strange: i8| factory_at("vocoder", 6.0, Singing { voice: VoiceMix { choir, strange, ..Default::default() }, ..Default::default() }).unwrap();
    let split = |r: &Rig| f64::from(cc_to_bipolar(r.live.get(CcTarget::Panel(1), panel::SG_FINE), 100.0));
    let mut r = Rig::new(vocoder(0, 0), Who::Keys);
    r.run(2.0, 1.0);
    let alone = split(&r);
    r.runner.replace(Policy::new(vocoder(49, 0)).unwrap());
    r.run(2.5, 1.0);
    let both = split(&r);
    assert!(both - alone > 6.0, "CHOIR adds to the push: {alone} to {both} cents");
    r.run(3.2, 0.0);
    let mut dial = Rig::new(vocoder(49, 0), Who::Keys);
    dial.run(3.2, 0.0);
    assert_eq!(split(&r), split(&dial), "CHOIR stays");
    // Under a voice CHOIR's own fifth and octave are there, and the push finds others.
    let mut sung = Rig::new(vocoder(60, 0), Who::Voice);
    sung.run(1.2, 0.0);
    let before = sung.runner.sounding().len();
    sung.run(1.5, 1.0);
    assert_eq!((before, sung.runner.sounding().len()), (3, 6), "{:?}", sung.runner.sounding());

    r.runner.replace(Policy::new(vocoder(49, 40)).unwrap());
    r.run(3.6, 1.0);
    r.run(4.2, 0.0);
    let mut dial = Rig::new(vocoder(49, 0), Who::Keys);
    dial.run(3.2, 0.0);
    dial.runner.replace(Policy::new(vocoder(49, 40)).unwrap());
    dial.run(4.2, 0.0);
    assert_eq!(split(&r), split(&dial), "STRANGE stays");

    let mut robot = Rig::new(spec("robot"), Who::Keys);
    robot.run(1.0, 1.0);
    assert_eq!(robot.live.get(CcTarget::Panel(1), panel::AMP_MOD), 127);
    robot.live.set(CcTarget::Panel(1), panel::AMP_MOD, 20);
    robot.run(1.5, 1.0);
    assert_eq!(robot.live.get(CcTarget::Panel(1), panel::AMP_MOD), 127, "the push goes on over it");
    robot.run(2.2, 0.0);
    assert_eq!(robot.live.get(CcTarget::Panel(1), panel::AMP_MOD), 20, "and ends where the hand put it");
}

/// Robot's modulation switch never turns with any depth on, coming or going, whatever the patch had
/// there, and the whole of it is back a few ticks after the push. Let go and pressed again in the
/// same breath, it goes round again. Seen failing with `ROBOT_SWITCH_S` at 0.
#[test]
fn robot_turns_its_modulation_on_and_off_only_at_no_depth() {
    let mut r = Rig::new(spec("robot"), Who::Keys);
    let center = CcTarget::Panel(1);
    // A patch that would jump out if the switch turned on it.
    r.live.set(center, panel::SG_MOD_MG1, 90);
    r.live.set(center, panel::SG_MOD_EXT, 70);
    let fields = [panel::SG_MOD_ON, panel::SG_MOD_MG1, panel::SG_MOD_EXT, panel::AMP_MOD];
    let before = fields.map(|cc| r.live.get(center, cc));
    let mut turns = 0;
    let mut go = |r: &mut Rig, until: f64, push: f32| {
        while r.t() < until {
            let was = r.live.clone();
            r.step(push);
            let on = |p: &HardwarePatch| p.get(center, panel::SG_MOD_ON) >= 64;
            if on(&was) != on(&r.live) {
                turns += 1;
                for p in [&was, &r.live] {
                    assert_eq!((p.get(center, panel::SG_MOD_MG1), p.get(center, panel::SG_MOD_EXT)), (0, 0), "at {:.2} s", r.t());
                }
            }
        }
    };
    go(&mut r, 1.0, 0.0);
    go(&mut r, 2.0, 1.0);
    go(&mut r, 2.34, 0.0);
    go(&mut r, 3.0, 0.7);
    go(&mut r, 4.0, 0.0);
    assert!(turns >= 2, "it turned {turns} times");
    assert_eq!(fields.map(|cc| r.live.get(center, cc)), before);
}

/// A policy with no push swapped in under a held one puts back what the push moved, but for a field
/// moved since, and starts from nothing if the push comes to a mode again. Seen failing with
/// `Layer::follow` dropping its fields unsent: RESONANCE INT stayed at 127.
#[test]
fn another_policy_swapped_in_puts_back_what_the_push_moved() {
    let mut r = Rig::new(spec("talkbox"), Who::Keys);
    r.live.set(CcTarget::Panel(2), panel::RESO_INT, 90);
    r.run(0.5, 0.0);
    let was = [0, 1].map(|p| r.live.get(CcTarget::Panel(p), panel::RESO_INT));
    r.run(1.0, 1.0);
    assert_eq!([0, 1, 2].map(|p| r.live.get(CcTarget::Panel(p), panel::RESO_INT)), [127; 3]);
    r.live.set(CcTarget::Panel(1), panel::RESO_INT, 33);
    let own = PolicySpec { name: "mine".into(), rules: vec![], ..spec("talkbox") };
    let rule = spec("talkbox").rules.into_iter().filter(|r| r.id == "vibrato");
    r.runner.replace(Policy::new(PolicySpec { rules: rule.collect(), ..own }).unwrap());
    r.run(1.1, 1.0);
    assert_eq!([0, 1].map(|p| r.live.get(CcTarget::Panel(p), panel::RESO_INT)), [was[0], 33]);
    assert!(r.runner.report()["push"].is_null());
}

/// A swap that lays a setup over a pushed knob leaves it as the setup has it, also where the push had
/// just brought it there, at the end of its travel: at once under a policy with no push, and as the push
/// lets go under the same mode. Seen failing with what the push stood on kept: 90 again under both.
#[test]
fn a_pushed_knob_goes_back_to_where_a_new_setup_has_it() {
    // No rule of its own on RESONANCE INT.
    let talkbox = PolicySpec { rules: spec("talkbox").rules.into_iter().filter(|r| r.id == "vibrato").collect(), ..spec("talkbox") };
    let intensity = |r: &Rig| [0, 1, 2].map(|p| r.live.get(CcTarget::Panel(p), panel::RESO_INT));
    for name in ["mine", "talkbox"] {
        let mut r = Rig::new(talkbox.clone(), Who::Keys);
        (0..3).for_each(|p| r.live.set(CcTarget::Panel(p), panel::RESO_INT, 90));
        r.run(1.0, 1.0);
        assert_eq!(intensity(&r), [127; 3]);
        let mut next = PolicySpec { name: name.into(), ..talkbox.clone() };
        next.setup.get_or_insert_default().all_panels.get_or_insert_default().reso_intensity = Some(1.0);
        r.runner.replace(Policy::new(next).unwrap());
        r.run(2.0, 0.0);
        assert_eq!(intensity(&r), [127; 3], "{name}");
    }
}

/// The notes a push adds: a sung note gets its fifth, octave and lower octave in turn, a chord of keys
/// octaves only, a single-channel synth all of them on LEFT's channel, and Sing an octave of each chord
/// note. None doubles a key held on the synth's keyboard, and all stop with the push. Seen failing
/// with `Layer::notes` held at 0.
#[test]
fn a_push_adds_notes_one_step_at_a_time() {
    let sung = |r: &mut Rig, until: f64, push: f32| {
        while r.t() < until {
            r.tick += 1;
            let i = PolicyInputs { push, ..at(1.0, Who::Voice, r.runner.policy().voice_bands().len()) };
            r.step_with(&PolicyInputs { time_s: r.t(), ..i });
        }
        [0, 1, 2].map(|p| r.notes(p))
    };
    let mut r = Rig::new(spec("vocoder"), Who::Voice);
    let [root, ..] = sung(&mut r, 1.0, 0.0);
    let k = root[0];
    assert_eq!(sung(&mut r, 1.5, 0.3), [vec![k], vec![k, k + 7], vec![k]]);
    assert_eq!(sung(&mut r, 2.0, 0.5), [vec![k], vec![k, k + 7], vec![k, k + 12]]);
    assert_eq!(sung(&mut r, 2.5, 1.0), [vec![k - 12, k], vec![k, k + 7], vec![k, k + 12]]);
    // A step stays until the push is well under where it came in.
    assert_eq!(sung(&mut r, 3.0, 0.65)[0].len(), 2);
    assert_eq!(sung(&mut r, 3.5, 0.0), [vec![k], vec![k], vec![k]]);

    let mut r = Rig::new(spec("vocoder"), Who::Keys);
    r.run(0.5, 1.0);
    assert_eq!([0, 1, 2].map(|p| r.notes(p)), [vec![67, 72, 76], vec![55, 60, 64, 67, 72, 76], vec![48, 52, 55, 60, 64, 79]]);
    r.run(1.0, 1.0);
    assert!(r.runner.sounding().is_empty(), "the keys are up: {:?}", r.runner.sounding());

    let mut r = Rig::on(Policy::new(spec("vocoder")).unwrap().on_single_channel(), Who::Keys);
    r.run(0.5, 1.0);
    assert!(!r.notes(0).is_empty() && r.notes(1).is_empty() && r.notes(2).is_empty());
    assert!(r.notes(0).iter().all(|k| ![55, 60, 64].contains(k)), "{:?}", r.notes(0));

    let mut r = Rig::new(spec("sing"), Who::Voice);
    let [root, ..] = sung(&mut r, 1.0, 0.0);
    let k = root[0];
    let full = sung(&mut r, 1.5, 1.0);
    let [l, c, t] = &full;
    assert_eq!((l.len(), c.len(), t.len()), (2, 2, 2), "{full:?}");
    assert!(l.contains(&k) && (c[1] - c[0], t[1] - t[0]) == (12, 12), "{full:?}");
    assert_eq!(sung(&mut r, 2.0, 0.0).map(|n| n.len()), [1, 1, 1]);
}

/// Match pushed plays the octave under the note sung, or under each of the lowest four held, on LEFT,
/// CENTER and RIGHT in turn. Seen failing with `Pushed::Match`
/// left out of `Runner::pushed_notes`.
#[test]
fn match_pushed_plays_the_octave_under() {
    for who in [Who::Voice, Who::Keys] {
        let (mut rest, mut pushed) = (Rig::new(spec("match"), who), Rig::new(spec("match"), who));
        rest.run(0.6, 0.0);
        pushed.run(0.6, 1.0);
        // On LEFT the synth's own keyboard sounds the keys held, so none of them is sent there.
        let played = if who == Who::Keys { vec![55, 60, 64] } else { rest.notes(1) };
        let under: Vec<u8> = played.iter().map(|k| k - 12).filter(|&k| k >= crate::cc::NOTE_MIN).collect();
        assert!(!under.is_empty(), "{who:?}: {played:?}");
        for p in 0..3 {
            let mut both = [rest.notes(p), under.clone()].concat();
            both.sort_unstable();
            assert_eq!(pushed.notes(p), both, "{who:?}, panel {p}");
        }
    }
}

/// A volume a push lifted lands on the mode's own value the tick the push is over, also where that is
/// nearer than the step the rule waits for. A level that holds, every half dB, against the same mode
/// sending every step. Seen failing with `RuleState::pushed` never set.
#[test]
fn a_volume_comes_back_to_its_own_value_exactly() {
    for name in ["sing", "chirp"] {
        let mut exact = spec(name);
        exact.rules.iter_mut().for_each(|r| r.hysteresis_steps = Some(1.0));
        for k in 0..12 {
            let level = -34.0 + 0.5 * k as f32;
            let settled = |spec: PolicySpec, pushed: bool| {
                let mut r = Rig::new(spec, Who::Voice);
                while r.t() < 4.0 {
                    r.tick += 1;
                    let push = if pushed && (1.0..2.0).contains(&r.t()) { 1.0 } else { 0.0 };
                    let i = PolicyInputs { push, level_dbfs: Some(level), time_s: r.t(), ..at(1.0, Who::Voice, r.runner.policy().voice_bands().len()) };
                    r.step_with(&i);
                }
                [1, 2].map(|p| r.live.get(CcTarget::Mixer, mixer::CH_VOLUME[p]))
            };
            let (own, back) = (settled(exact.clone(), false), settled(spec(name), true));
            assert!((0..2).all(|p| own[p].abs_diff(back[p]) <= 1), "{name} at {level} dBFS: {back:?} after a push, {own:?} without");
        }
    }
}
