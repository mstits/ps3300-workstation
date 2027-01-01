use super::*;
use crate::hardware::HardwarePatch;
use crate::policy::{self, Policy, PolicyInputs, Runner, STAGE_SENSITIVITY_DB, TICK_HZ};
use crate::semantic::SemanticPatch;
use crate::settings::{SingKey, SingScale, Singing, Tonic};

/// A run on a synth that takes every write at once, with a figure open.
struct Run {
    runner: Runner,
    live: HardwarePatch,
    recorder: Recorder,
    k: u64,
}

impl Run {
    fn new(mode: &str, singing: Singing) -> Self {
        let policy = Policy::new(policy::stage_mode(mode, STAGE_SENSITIVITY_DB, singing).unwrap()).unwrap();
        let mut live = HardwarePatch::default();
        if let Some(setup) = policy.spec().setup.as_ref() {
            live = SemanticPatch::from_hardware(&live).applied(setup).to_hardware(Default::default());
        }
        Self { runner: Runner::new(policy), live, recorder: Recorder::new(false), k: 0 }
    }

    fn held(&self) -> Held {
        Held::read(|t, cc| self.live.get(t, cc), [None; 3])
    }

    /// One tick, sent whole.
    fn tick(&mut self, inputs: PolicyInputs) -> Figure {
        self.k += 1;
        let t = self.k as f64 / TICK_HZ;
        let inputs = PolicyInputs { time_s: t, ..inputs };
        for w in self.runner.tick(t, &inputs, &self.live) {
            self.live.set(w.target, w.cc, w.value);
        }
        self.recorder.record(&self.runner.decided(&inputs), &self.held()).figure
    }

    fn ticks(&mut self, n: usize, inputs: &PolicyInputs) -> Vec<Figure> {
        (0..n).map(|_| self.tick(inputs.clone())).collect()
    }
}

/// A vowel at `pitch` with the formants of "ah".
fn voice_at(pitch: f32) -> PolicyInputs {
    PolicyInputs {
        pitch_midi: Some(pitch),
        level_dbfs: Some(-24.0),
        band_dbfs: vec![-26.0, -34.0],
        // Falling with the frequency. Robot matches it, and opens no volume without it.
        envelope_db: Some(std::array::from_fn(|k| -30.0 - k as f32)),
        f1_hz: Some(730.0),
        f2_hz: Some(1090.0),
        f3_hz: Some(2440.0),
        unvoiced: Some(0.0),
        hf_share: Some(0.05),
        consonant_dbfs: Some(-100.0),
        ..Default::default()
    }
}

fn silence() -> PolicyInputs {
    PolicyInputs { level_dbfs: Some(-90.0), consonant_dbfs: Some(-100.0), ..Default::default() }
}

/// An "s".
fn ess() -> PolicyInputs {
    PolicyInputs {
        level_dbfs: Some(-38.0),
        band_dbfs: vec![-42.0, -38.0],
        unvoiced: Some(1.0),
        hf_share: Some(0.9),
        hf_centroid_hz: Some(5000.0),
        consonant_dbfs: Some(-40.0),
        ..Default::default()
    }
}

fn keys(keys: &[u8], inputs: PolicyInputs) -> PolicyInputs {
    PolicyInputs { keys: keys.to_vec(), ..inputs }
}

fn in_key(scale: SingScale) -> Singing {
    Singing { key: SingKey { tonic: Tonic::C, scale }, ..Default::default() }
}

macro_rules! figure {
    ($f:expr, $v:ident) => {
        match $f {
            Figure::$v(t) => t,
            f => panic!("{f:?}"),
        }
    };
}

#[test]
fn each_mode_fills_its_own_figure_and_the_others_none() {
    for (mode, want) in [("sing", Some(Mode::Sing)), ("robot", Some(Mode::Robot)), ("talkbox", Some(Mode::Talkbox)), ("voice", Some(Mode::Voice)), ("chirp", Some(Mode::Chirp)), ("weird", Some(Mode::Weird)), ("match", None), ("vocoder", None)] {
        let f = Run::new(mode, Singing::default()).tick(silence());
        let got = match f {
            Figure::None => None,
            Figure::Sing(_) => Some(Mode::Sing),
            Figure::Robot(_) => Some(Mode::Robot),
            Figure::Talkbox(_) => Some(Mode::Talkbox),
            Figure::Voice(_) => Some(Mode::Voice),
            Figure::Chirp(_) => Some(Mode::Chirp),
            Figure::Weird(_) => Some(Mode::Weird),
        };
        assert_eq!(got, want, "{mode}");
    }
}

/// No voice and no note yet: nothing reads 0 in their place.
#[test]
fn what_is_absent_stays_absent() {
    let quiet = |mode: &str| Run::new(mode, Singing::default()).ticks(50, &silence())[49];
    let t = figure!(quiet("sing"), Sing);
    assert_eq!((t.note, t.voice, t.bracket, t.sounds), (None, None, None, false));
    let t = figure!(quiet("robot"), Robot);
    assert_eq!((t.note, t.voice, t.bracket, t.far), (None, None, None, None));
    let t = figure!(quiet("talkbox"), Talkbox);
    assert_eq!((t.heard, t.word), ([None; 3], None));
    assert_eq!(figure!(quiet("voice"), Voice).heard, [None; 3]);
    let t = figure!(quiet("chirp"), Chirp);
    assert_eq!((t.note, t.voice, t.bracket, t.key), (None, None, None, None));
    assert_eq!(figure!(quiet("weird"), Weird).bracket, None);
}

/// The bracket's ends are where the chord moves: held just inside either end the voice never moves
/// it, just past it does, on every note of a key, on none, and sung 15 cents off the note.
#[test]
fn the_bracket_ends_where_the_chord_moves() {
    for scale in [SingScale::Off, SingScale::Major, SingScale::Minor] {
        for note in 57..69 {
            for off in [0.0, 0.15] {
                for (end, way) in [(0, -1.0), (1, 1.0)] {
                    for (past, moves) in [(-0.02, false), (0.02, true)] {
                        let mut r = Run::new("sing", in_key(scale));
                        let t = figure!(*r.ticks(60, &voice_at(note as f32 + off)).last().unwrap(), Sing);
                        let key = r.runner.sung_key().unwrap();
                        let (low, high) = t.bracket.unwrap();
                        let to = [low, high][end] + way * past;
                        r.ticks(1, &voice_at(to));
                        // Fewer ticks than the note's own centre takes to follow.
                        r.ticks(35, &voice_at(to));
                        assert_eq!(r.runner.sung_key() != Some(key), moves, "{scale:?}, note {note} sung {off} off, end {end}, {past} past: {:?}", (low, high));
                    }
                }
            }
        }
    }
    let mut r = Run::new("sing", in_key(SingScale::Major));
    let (low, high) = figure!(r.ticks(60, &voice_at(60.0))[59], Sing).bracket.unwrap();
    assert!((low - 59.3).abs() < 1e-3 && (high - 61.2).abs() < 1e-3, "{low} {high}");
}

/// Robot's wait fills from the bracket's end to the step, and is gone inside.
#[test]
fn the_wait_past_the_bracket_fills_until_the_step() {
    let mut r = Run::new("robot", Singing::default());
    let t = figure!(r.ticks(60, &voice_at(60.0))[59], Robot);
    assert_eq!((t.note, t.far, t.bracket), (Some(0), None, Some((58.0, 62.0))));
    let far: Vec<Option<f32>> = r.ticks(40, &voice_at(64.0)).into_iter().map(|f| figure!(f, Robot).far).collect();
    let run: Vec<f32> = far.iter().map_while(|f| *f).collect();
    assert_eq!(run.len(), 20, "{far:?}");
    assert!(run[0] == 0.0 && run.windows(2).all(|w| w[1] > w[0]) && run[19] > 0.9 && run[19] < 1.0, "{run:?}");
    let t = figure!(r.tick(voice_at(64.0)), Robot);
    assert_eq!((t.note, t.far), (Some(4), None));
}

/// Sing waits 80 ms for a third and 100 ms for an octave, and 50 ms is a share of the wait it has.
#[test]
fn the_wait_for_a_leap_is_the_longer_one() {
    for (to, share) in [(64.0, 0.625), (72.0, 0.5)] {
        let mut r = Run::new("sing", Singing::default());
        r.ticks(60, &voice_at(60.0));
        let far: Vec<f32> = (0..60)
            .map_while(|_| {
                let inputs = PolicyInputs { time_s: (r.k + 1) as f64 / TICK_HZ, ..voice_at(to) };
                r.tick(voice_at(to));
                r.runner.decided(&inputs).far
            })
            .collect();
        assert!(far.len() < 60 && (far[5] - share).abs() < 1e-3, "to {to}: {far:?}");
    }
}

/// Keys held on Robot pick the notes: they are chosen, the bar is on the lowest, and no bracket.
#[test]
fn held_keys_take_the_place_of_the_bracket() {
    let mut r = Run::new("robot", Singing::default());
    r.ticks(60, &voice_at(60.0));
    let t = figure!(r.ticks(5, &keys(&[64, 67], voice_at(60.0)))[4], Robot);
    assert_eq!((t.by_keys, t.note, t.bracket), (true, Some(4), None));
    assert_eq!(t.chosen, std::array::from_fn(|n| n == 4 || n == 7));
    assert!(t.sounds && t.voice.is_some());
}

/// A Robot chord can still sound on CENTER or RIGHT after the player shuts LEFT.
#[test]
fn robot_steps_follow_the_keys_on_open_panels() {
    let mut held = Run::new("robot", Singing::default()).held();
    let keys = (1u128 << 64) | (1u128 << 67);
    let mut d = Decided { mode: Some(Mode::Robot), by_keys: true, keys, notes: [0, keys, keys], ..Decided::default() };
    let mut recorder = Recorder::new(false);
    let read = |r: &mut Recorder, d: &Decided, h: &Held| figure!(r.record(d, h).figure, Robot);
    for open in 0..3 {
        for (p, panel) in held.panels.iter_mut().enumerate() {
            panel.on = p == open;
            panel.volume = 60;
        }
        let t = read(&mut recorder, &d, &held);
        assert!(t.sounds && t.chosen[4] && t.chosen[7], "panel {open}: {t:?}");
        assert_eq!(t.note, Some(4));
    }
    held.panels[2].volume = 0;
    let quiet = read(&mut recorder, &d, &held);
    assert!(!quiet.sounds && quiet.note == Some(4));
    held.panels[2].volume = 60;
    d.notes[2] = 0;
    assert!(!read(&mut recorder, &d, &held).sounds, "RIGHT open without a mirrored note");
    assert!(read(&mut Recorder::new(true), &d, &held).sounds, "the keyboard plays RIGHT in single-channel mode");
}

#[test]
fn robot_steps_follow_the_sung_note_with_left_at_zero() {
    let mut held = Run::new("robot", Singing::default()).held();
    held.panels[1].volume = 60;
    let mut d = Decided { mode: Some(Mode::Robot), chord: [Some(60); 3], ..Decided::default() };
    let mut recorder = Recorder::new(false);
    let t = figure!(recorder.record(&d, &held).figure, Robot);
    assert!(t.sounds && t.chosen[0] && t.note == Some(0), "{t:?}");
    d.chord[1] = None;
    assert!(!figure!(recorder.record(&d, &held).figure, Robot).sounds);
}

/// The bar is LEFT's note with the FINE the synth holds. With FINE still where it was, whatever the
/// tick asked for, so is the bar.
#[test]
fn the_bar_is_what_the_synth_holds() {
    let mut r = Run::new("sing", in_key(SingScale::Major));
    let t = figure!(r.ticks(100, &voice_at(60.4))[99], Sing);
    let at = |note: f32| (note + 6.0).rem_euclid(12.0) - 6.0;
    assert!((at(t.note.unwrap()) - 0.4).abs() < 0.03, "{t:?}");
    assert_eq!(t.chosen, std::array::from_fn(|n| [0, 4, 7].contains(&n)));
    assert_eq!(t.out, std::array::from_fn(|n| [1, 3, 6, 8, 10].contains(&n)));
    assert!((t.voice.unwrap().note - 60.4).abs() < 1e-3);
    let mut held = r.held();
    held.panels[0].fine_cents = -25.0;
    let inputs = PolicyInputs { time_s: 1.0, ..voice_at(60.4) };
    let t = figure!(r.recorder.record(&r.runner.decided(&inputs), &held).figure, Sing);
    assert!((at(t.note.unwrap()) + 0.25).abs() < 1e-3, "{t:?}");
    // Its channel shut by the saver or a hand: it does not sound, and stands where it was.
    held.panels[0].volume = 0;
    let shut = figure!(r.recorder.record(&r.runner.decided(&inputs), &held).figure, Sing);
    assert_eq!((shut.sounds, shut.note), (false, t.note));
}

/// A voice that drifts off its note while the chord holds bends every panel with it. The chord keeps
/// its names, and none is a note outside the key.
#[test]
fn a_bent_chord_keeps_its_names() {
    for mode in ["sing", "robot"] {
        let mut r = Run::new(mode, in_key(SingScale::Major));
        r.ticks(100, &voice_at(60.0));
        let names = |r: &mut Run, voice: f32| {
            let f = r.ticks(60, &voice_at(voice))[59];
            match f {
                Figure::Sing(t) => (t.bracket.unwrap(), t.chosen, None),
                Figure::Robot(t) => (t.bracket.unwrap(), t.chosen, t.note),
                f => panic!("{f:?}"),
            }
        };
        let straight = names(&mut r, 60.0);
        assert!(straight.1[0], "{mode}: {straight:?}");
        let mut furthest = 0.0f32;
        for k in 1..=6 {
            let bent = names(&mut r, 60.0 + 0.1 * k as f32);
            assert_eq!((bent.1, bent.2), (straight.1, straight.2), "{mode}: the voice {k} tenths off");
            assert!((bent.0.0 - straight.0.0).abs() < 0.3, "{mode}: the chord moved, which is another matter: {bent:?}");
            furthest = furthest.max(r.held().panels[0].fine_cents);
        }
        // Robot plays the note itself; Sing follows the voice off it, by over half a semitone here.
        assert!(mode == "robot" || furthest > 55.0, "{furthest}");
    }
}

/// A soft voice is a dimmer lamp than a loud one, and the lamp goes with the voice.
#[test]
fn the_lamp_dims_with_the_voice_and_goes_with_it() {
    let mut r = Run::new("sing", Singing::default());
    r.ticks(400, &voice_at(60.0));
    let light = |r: &mut Run, level: f32| figure!(r.ticks(3, &PolicyInputs { level_dbfs: Some(level), ..voice_at(60.0) })[2], Sing).voice.unwrap().level.unwrap();
    let (loud, soft) = (light(&mut r, -24.0), light(&mut r, -36.0));
    assert!(loud > 0.9 && (0.3..0.7).contains(&soft), "{loud} {soft}");
    let t = figure!(r.tick(silence()), Sing);
    assert_eq!(t.voice, None);
    assert!(t.note.is_some());
}

/// The bars say the vowel sent, by its word; the word waits before it changes, and an "s" takes it
/// and RIGHT.
#[test]
fn talkbox_names_the_vowel_the_bars_make() {
    let sing = |f: [f32; 3]| keys(&[60], PolicyInputs { f1_hz: Some(f[0]), f2_hz: Some(f[1]), f3_hz: Some(f[2]), ..voice_at(60.0) });
    let mut r = Run::new("talkbox", Singing { talkbox_panels: 3, ..Default::default() });
    r.ticks(100, &sing([730.0, 1090.0, 2440.0]));
    let t = figure!(r.tick(sing([730.0, 1090.0, 2440.0])), Talkbox);
    assert!(t.sounds && t.word == Some(2), "{t:?}");
    for (sent, heard) in t.sent.into_iter().zip([730.0, 1090.0, 2440.0]) {
        assert!((sent / heard).log2().abs() < 0.1, "{t:?}");
    }
    let to_ee: Vec<TalkboxTick> = r.ticks(60, &sing([270.0, 2290.0, 3010.0])).into_iter().map(|f| figure!(f, Talkbox)).collect();
    let near = |t: &TalkboxTick, v: usize| (t.sent[0] / VOWELS_HZ[v][0]).log2().hypot((t.sent[1] / VOWELS_HZ[v][1]).log2());
    let left = to_ee.iter().position(|t| (0..7).any(|v| near(t, 2) - near(t, v) >= WORD_NEARER_OCT)).unwrap();
    assert!(to_ee[..left + 3].iter().all(|t| t.word == Some(2)), "the word changed before its time");
    assert_ne!(to_ee[left + 3].word, Some(2));
    assert_eq!(to_ee[59].word, Some(6));
    let t = figure!(r.ticks(20, &keys(&[60], ess()))[19], Talkbox);
    assert_eq!((t.word, t.heard), (Some(WORD_S), [None; 3]));
    let of_two = |band: usize| (r.held().panels[0].reso_hz(band) * r.held().panels[1].reso_hz(band)).sqrt();
    assert!((t.sent[1] / of_two(1) - 1.0).abs() < 1e-3, "RIGHT is in the bars while it hisses: {t:?}");
}

/// Each part of the voice on its own dial and panel. The hiss lamp waits for the level that opens
/// RIGHT, whatever the spectrum's centre.
#[test]
fn voice_gives_each_part_its_dial() {
    let mut r = Run::new("voice", Singing::default());
    let t = figure!(r.ticks(100, &keys(&[60], PolicyInputs { hf_centroid_hz: Some(5000.0), ..voice_at(60.0) }))[99], Voice);
    assert_eq!((t.sounds, t.heard[2]), ([true, true, false], None));
    for (sent, heard) in t.sent.into_iter().zip(t.heard).take(2) {
        assert!((sent - heard.unwrap()).abs() < 0.08, "{t:?}");
    }
    assert!((t.heard[0].unwrap() - (730f32 / 250.0).ln() / (900f32 / 250.0).ln()).abs() < 1e-4);
    let t = figure!(r.ticks(30, &keys(&[60], ess()))[29], Voice);
    assert_eq!((t.sounds, t.heard[0], t.heard[1]), ([false, false, true], None, None));
    assert!((t.heard[2].unwrap() - 0.5).abs() < 1e-3 && (t.sent[2] - 0.5).abs() < 0.03, "{t:?}");
    // No key: LEFT and CENTER have nothing to sound.
    let t = figure!(r.ticks(60, &voice_at(60.0))[59], Voice);
    assert_eq!(t.sounds, [false; 3]);
}

/// With a key held the bar is the pitch the character performs: its frame's own, moved by the key.
/// A rest leaves it where it was, and the bracket holds the last .45 s.
#[test]
fn chirp_stands_where_its_character_performs() {
    let c = crate::character::chirp();
    let mut performer = crate::character::Performer::new(1);
    performer.restart(1, 0);
    let steer = crate::character::Steer { stray: 0.0, energy: Some(policy::CHARACTER_HELD as f32), recite: false, lift: 0.0 };
    let mut r = Run::new("chirp", Singing::default());
    let key = c.home_key() - 5;
    let (mut off, mut rests, mut last) = (Vec::new(), 0, None::<ChirpTick>);
    let mut seen: Vec<f32> = Vec::new();
    let mut widths = Vec::new();
    for _ in 0..800 {
        let t = figure!(r.tick(keys(&[key], silence())), Chirp);
        let f = performer.frame(c, steer);
        assert_eq!((t.key, t.voice), (Some(key), None));
        let note = t.note.unwrap();
        if f.on {
            off.push((note - (69.0 + 12.0 * (1000.0f32 / 440.0).log2() + f.st - 5.0)).abs());
        } else {
            rests += 1;
            assert!(!t.sounds && t.level == 0.0);
            if let Some(l) = last {
                assert_eq!(t.note, l.note, "a rest moved the bar");
            }
        }
        seen.push(note);
        let (low, high) = t.bracket.unwrap();
        for n in seen.iter().rev().take(45) {
            assert!(low <= n - 0.79 && high >= n + 0.79, "{n} outside {low} to {high}");
        }
        widths.push(high - low);
        last = Some(t);
    }
    off.sort_by(f32::total_cmp);
    assert!(rests > 20 && off[off.len() / 2] < 0.1 && off[off.len() * 9 / 10] < 0.2, "median {} p90 {}", off[off.len() / 2], off[off.len() * 9 / 10]);
    // It closes slowly: never by more in a tick than its time constant lets it.
    assert!(widths.windows(2).all(|w| w[0] - w[1] <= 0.04 * w[0] + 1e-3), "the bracket snapped shut");
    let t = figure!(r.tick(silence()), Chirp);
    assert_eq!((t.key, t.bracket, t.sounds, t.note), (None, None, false, last.unwrap().note));
}

/// With a voice, the lamp stands where LEFT plays it, so a mouth in the middle puts bar and lamp
/// on one place, and the bracket is as far as the mouth reaches.
#[test]
fn chirp_puts_the_voice_where_left_plays_it() {
    let mut r = Run::new("chirp", Singing::default());
    let middle = (policy::CHIRP_MOUTH_HZ[0] + policy::CHIRP_MOUTH_HZ[1]) / 2.0;
    let t = figure!(r.ticks(150, &PolicyInputs { f2_hz: Some(middle), ..voice_at(50.0) })[149], Chirp);
    let (note, voice) = (t.note.unwrap(), t.voice.unwrap().note);
    assert!(t.sounds && t.level > 0.8 && (note - voice).abs() < 0.1 && (voice - 86.0).abs() < 1e-3, "{t:?}");
    let (low, high) = t.bracket.unwrap();
    assert!((low - (voice - 7.0)).abs() < 0.05 && (high - (voice + 7.0)).abs() < 0.05, "{t:?}");
    let t = figure!(r.ticks(60, &PolicyInputs { f2_hz: Some(policy::CHIRP_MOUTH_HZ[1]), ..voice_at(50.0) })[59], Chirp);
    assert!((t.note.unwrap() - voice - 7.0).abs() < 0.2, "{t:?}");
}

/// The energy is the character's own, rises as the keys come faster, and leaves with the keys.
/// Chirp whistling with a voice has none.
#[test]
fn chirp_s_energy_is_what_the_character_is_steered_with() {
    let mut r = Run::new("chirp", Singing::default());
    assert_eq!(figure!(r.tick(silence()), Chirp).energy, None);
    let held = figure!(r.ticks(200, &keys(&[84], silence()))[199], Chirp).energy.unwrap();
    assert!((f64::from(held) - policy::CHARACTER_HELD).abs() < 0.02, "{held}");
    let mut fast = 0.0f32;
    for k in 0..100 {
        let t = figure!(r.tick(keys(&[84 + k / 10 % 2], silence())), Chirp);
        fast = fast.max(t.energy.unwrap());
    }
    assert!(fast > held + 0.1, "{fast} against {held}");
    let quiet = figure!(r.ticks(300, &silence())[299], Chirp);
    assert_eq!((quiet.key, quiet.energy), (None, None));
    let sung = figure!(r.ticks(150, &voice_at(50.0))[149], Chirp);
    assert!(sung.voice.is_some() && sung.energy.is_none(), "{sung:?}");
}

/// The three speeds are the mouth's and the highest key's own places on the ranges the rules use,
/// and each is gone, not 0, when its input is.
#[test]
fn weird_s_speeds_are_the_jaw_the_mouth_and_the_top_key() {
    let mut r = Run::new("weird", Singing::default());
    let mouth = PolicyInputs { f1_hz: Some(550.0), f2_hz: Some(policy::WEIRD_MOUTH_HZ[0]), ..voice_at(60.0) };
    let t = figure!(r.tick(keys(&[50, 57], mouth.clone())), Weird);
    let near = |a: Option<f32>, b: f32| (a.unwrap() - b).abs() < 1e-3;
    assert!(near(t.speeds[0], 0.5) && near(t.speeds[1], 0.0) && near(t.speeds[2], 0.25), "{t:?}");
    assert_eq!(figure!(r.tick(mouth), Weird).speeds[2], None);
    assert_eq!(figure!(r.tick(silence()), Weird).speeds, [None; 3]);
}

/// One knob leads at a time and for a second at least, inside the swing it is allowed; louder is
/// wilder; and it all rests a while after the panels shut.
#[test]
fn weird_has_one_knob_in_charge() {
    let mut r = Run::new("weird", Singing::default());
    let soft = PolicyInputs { level_dbfs: Some(-44.0), ..voice_at(60.0) };
    r.ticks(400, &voice_at(60.0));
    // An open jaw drives PWM, then a shut one with the mouth forward drives the filter and PITCH.
    let shut_jaw = PolicyInputs { f1_hz: Some(policy::WEIRD_JAW_HZ[0]), f2_hz: Some(policy::WEIRD_MOUTH_HZ[1]), ..voice_at(60.0) };
    let mut loud = r.ticks(500, &voice_at(60.0));
    loud.extend(r.ticks(700, &shut_jaw));
    let loud: Vec<WeirdTick> = loud.into_iter().map(|f| figure!(f, Weird)).collect();
    let lead = |t: &WeirdTick| (0..9).max_by(|&a, &b| t.grown[a].total_cmp(&t.grown[b])).unwrap();
    let mut changed = Vec::new();
    for (i, w) in loud.windows(2).enumerate() {
        assert!((w[1].grown.iter().sum::<f32>() - 1.0).abs() < 1e-3, "{:?}", w[1].grown);
        if lead(&w[0]) != lead(&w[1]) {
            changed.push(i);
        }
    }
    assert!(!changed.is_empty() && changed.windows(2).all(|w| w[1] - w[0] >= 99), "{changed:?}");
    for t in loud.iter().filter(|t| t.grown.contains(&1.0)) {
        let (low, high) = t.bracket.unwrap();
        let at = t.knobs[lead(t)];
        // A step of the 7-bit knob either way.
        assert!(low - 0.009 <= at && at <= high + 0.009, "{at} outside {low} to {high}");
    }
    let held: Vec<WeirdTick> = r.ticks(600, &soft).into_iter().map(|f| figure!(f, Weird)).collect();
    let wild = |t: &[WeirdTick]| t.iter().map(|t| t.wild).sum::<f32>() / t.len() as f32;
    let width = |t: &WeirdTick| t.bracket.map(|(a, b)| b - a).unwrap();
    assert!(wild(&loud) > wild(&held[200..]) + 0.05, "{} {}", wild(&loud), wild(&held[200..]));
    assert!(held[200..].iter().any(|t| width(t) < 0.95 * loud.iter().filter(|l| lead(l) == lead(t)).map(width).fold(f32::MAX, f32::min)), "a soft voice narrows no bracket");
    let mut shut = 0;
    for f in r.ticks(400, &silence()) {
        let t = figure!(f, Weird);
        shut = if r.live.get(CcTarget::Mixer, mixer::CH_VOLUME[0]) == 0 && !t.sounds { shut + 1 } else { 0 };
        assert!(t.sounds || (t.grown == [0.0; 9] && t.wild == 0.0 && t.bracket.is_none()));
    }
    assert!(shut > 100, "it never rests");
}

/// Two knobs that take turns moving, each further ahead than it needs, every 0.3 s: the lead still
/// changes at most once a second.
#[test]
fn weird_s_lead_lasts_a_second() {
    let mut r = Recorder::new(false);
    let mut h = Held::default();
    h.panels[0] = HeldPanel { on: true, volume: 80, ..Default::default() };
    let mut leads = Vec::new();
    let mut last = None;
    for k in 0..1000u64 {
        let turn = (k / 30 % 2) as usize;
        // Each turn moves further than the last, so its travel is well ahead when it ends.
        h.panels[0].knobs[turn] = if k % 2 == 0 { 0 } else { 2 + (k / 10) as u8 };
        let d = Decided { tick: k, time_s: k as f64 / TICK_HZ, mode: Some(Mode::Weird), ..Default::default() };
        let t = figure!(r.record(&d, &h).figure, Weird);
        let lead = (0..2).find(|&i| t.grown[i] > 0.5);
        if lead.is_some() && lead != last {
            leads.push(k);
            last = lead;
        }
    }
    assert!(leads.len() > 3 && leads.windows(2).all(|w| w[1] - w[0] >= 99), "{leads:?}");
}

/// A swap to another mode starts the figure over.
#[test]
fn another_mode_starts_over() {
    let mut r = Run::new("sing", Singing::default());
    assert!(figure!(r.ticks(60, &voice_at(60.0))[59], Sing).note.is_some());
    assert!(figure!(r.ticks(60, &silence())[59], Sing).note.is_some());
    r.runner.replace(Policy::new(policy::chirp_mode(STAGE_SENSITIVITY_DB)).unwrap());
    assert_eq!(figure!(r.tick(silence()), Chirp).note, None);
}
