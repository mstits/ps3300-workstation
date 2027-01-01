//! What a record is drawn as, and when one is held open. Runs of the modes from end to end are in
//! `runs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ps3300_audio::vocoder;
use ps3300_core::run_tick::{RobotTick, ChirpTick, Figure, Heard as Voice, SingTick, TalkboxTick, VoiceTick, WeirdTick};
use ps3300_core::voice_match::{self, MatchHeard, MatchSent};
use ps3300_midi::{EngineConfig, PolicyStatus};

use super::super::figures::Notes;
use super::super::figures::states::{State, chirp_by_voice, state};
use super::super::stage::tests::window::{Dir, Ends, window};
use super::*;

const STEP_S: f32 = 0.01;

/// A run's record of the last 0.45 s, its ticks 10 ms apart, each made from how old it is.
fn ticks(of: impl Fn(f32) -> Figure) -> Reading {
    Reading::Run((0..46).map(|i| i as f32 * STEP_S).map(|age| (age, of(age))).collect())
}

/// The voice of a look whose places are `to` notes, `age` back: it came the trail's way in 0.33 s.
fn came(voice: &Heard, age: f32, to: impl Fn(f32) -> f32) -> Option<Voice> {
    let from = voice.trail.first().map_or(voice.at, |t| t.0);
    let at = voice.at + (from - voice.at) * (age / 0.33).min(1.0);
    Some(Voice { note: to(at), level: Some(voice.level) })
}

fn note(degrees: f32) -> f32 {
    60.0 + degrees / 30.0
}

/// A usual moment of the run called `mode`, as its record would have it: the one the figures' own
/// pictures show. `chirp_voice` is Chirp with a voice and no key.
pub(crate) fn typical(mode: &str) -> Reading {
    moment(mode, State::Typical)
}

/// The fullest moment there is, the same way.
pub(crate) fn fullest(mode: &str) -> Reading {
    moment(mode, State::Extreme)
}

fn moment(mode: &str, at: State) -> Reading {
    let name = mode.trim_end_matches("_voice").to_uppercase();
    match state(&name, at) {
        Look::Sing(l) => ticks(|age| {
            let voice = came(l.voice.as_ref().unwrap(), age, note);
            Figure::Sing(SingTick { note: l.turn.map(note), sounds: true, chosen: l.chosen, out: l.out, bracket: l.bracket.map(|(a, b)| (note(a), note(b))), voice })
        }),
        Look::Robot(l) => ticks(|age| {
            let voice = came(l.voice.as_ref().unwrap(), age, note);
            Figure::Robot(RobotTick { note: l.note, sounds: true, chosen: l.chosen, bracket: l.bracket.map(|(a, b)| (note(a), note(b))), far: l.line.map(|line| line.far), by_keys: false, voice })
        }),
        Look::Chirp(_) if mode == "chirp_voice" => {
            let l = chirp_by_voice();
            ticks(|age| {
                let voice = came(l.voice.as_ref().unwrap(), age, |note| note);
                Figure::Chirp(ChirpTick { note: l.note, sounds: true, level: l.level, swing: l.swing, bracket: l.bracket, key: None, energy: None, voice })
            })
        }
        Look::Chirp(l) => {
            let of = |note| Figure::Chirp(ChirpTick { note: Some(note), sounds: true, level: l.level, swing: l.swing, bracket: l.bracket, key: l.key, energy: Some(0.62), voice: None });
            Reading::Run(l.path.iter().map(|&(age, note)| (age, of(note))).collect())
        }
        Look::Vocoder(l) => {
            let loud = -20.0;
            let level = Some(loud + l.voice.unwrap().at);
            Reading::Vocoder(vocoder::VocoderLook { bands: l.words.unwrap(), gate: 1.0, level, loud, out: l.out.unwrap() })
        }
        Look::Talkbox(l) => ticks(|_| Figure::Talkbox(TalkboxTick { sent: l.sent.unwrap(), heard: l.heard, sounds: l.sounds, word: l.word })),
        Look::Voice(l) => ticks(|_| Figure::Voice(VoiceTick { sent: l.sent.unwrap(), heard: l.heard, sounds: l.sounds })),
        Look::Match(l) => {
            let pots = l.resonators.unwrap();
            let voice = l.voice.unwrap();
            let sent = MatchSent { bands: l.synth, resonators: std::array::from_fn(|p| std::array::from_fn(|i| pots[3 * p + i])), sounds: l.sounds };
            Reading::Match(voice_match::MatchLook { tick: 1, heard: Some(MatchHeard { voice, answer: voice, error_db: 0.0 }), sent })
        }
        Look::Weird(l) => ticks(|age| {
            let at = (age / STEP_S).round() as usize;
            let knobs = std::array::from_fn(|i| l.knobs[i][at.min(l.knobs[i].len() - 1)]);
            Figure::Weird(WeirdTick { sounds: true, knobs, grown: l.grown, bracket: l.bracket, wild: l.wild, speeds: [Some(0.58), Some(0.31), Some(0.44)] })
        }),
    }
}

/// How much there is to see in a look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Seen {
    /// Nothing is heard and nothing sounds.
    Rest,
    /// The voice is there and the synth is silent.
    Voice,
    /// The synth sounds.
    Sound,
}

/// What `look` shows of the voice and the synth. VOCODER's voice counts from its gate: a room's own
/// noise stands under it.
pub(super) fn seen(look: &Look) -> Seen {
    let (heard, sounds) = match look {
        Look::Sing(l) => (l.voice.is_some(), l.sounds),
        Look::Robot(l) => (l.voice.is_some(), l.sounds),
        Look::Chirp(l) => (l.voice.is_some(), l.sounds),
        Look::Vocoder(l) => (l.voice.as_ref().is_some_and(|v| v.at >= l.gate), l.sounds),
        Look::Talkbox(l) => (l.heard.iter().any(Option::is_some), l.sounds),
        Look::Voice(l) => (l.heard.iter().any(Option::is_some), l.sounds.contains(&true)),
        Look::Match(l) => (l.voice.is_some(), l.sounds),
        Look::Weird(l) => (false, l.sounds),
    };
    if sounds { Seen::Sound } else if heard { Seen::Voice } else { Seen::Rest }
}

/// `reading` with its voice gone and its synth silent, as the run leaves it: the bars stand.
pub(crate) fn hushed(reading: Reading) -> Reading {
    match reading {
        Reading::Run(ticks) => {
            let hush = |f: Figure| match f {
                Figure::None => Figure::None,
                Figure::Sing(t) => Figure::Sing(SingTick { sounds: false, chosen: [false; 12], bracket: None, voice: None, ..t }),
                Figure::Robot(t) => Figure::Robot(RobotTick { sounds: false, chosen: [false; 12], bracket: None, voice: None, ..t }),
                Figure::Talkbox(t) => Figure::Talkbox(TalkboxTick { heard: [None; 3], sounds: false, word: None, ..t }),
                Figure::Voice(t) => Figure::Voice(VoiceTick { heard: [None; 3], sounds: [false; 3], ..t }),
                Figure::Chirp(t) => Figure::Chirp(ChirpTick { sounds: false, level: 0.0, swing: 0.0, bracket: None, key: None, energy: None, voice: None, ..t }),
                Figure::Weird(t) => Figure::Weird(WeirdTick { sounds: false, grown: [0.0; 9], bracket: None, wild: 0.0, speeds: [None; 3], ..t }),
            };
            let still = ticks[0].1;
            Reading::Run(ticks.into_iter().map(|(age, _)| (age, hush(still))).collect())
        }
        Reading::Vocoder(v) => Reading::Vocoder(vocoder::VocoderLook { bands: [0.0; 12], gate: 0.0, level: None, out: -120.0, ..v }),
        Reading::Match(m) => Reading::Match(voice_match::MatchLook { heard: None, sent: MatchSent { sounds: false, ..m.sent }, ..m }),
    }
}

const RUNS: [(&str, StageMode); 9] = [
    ("sing", StageMode::Sing),
    ("robot", StageMode::Robot),
    ("chirp", StageMode::Chirp),
    ("chirp_voice", StageMode::Chirp),
    ("vocoder", StageMode::Vocoder),
    ("talkbox", StageMode::Talkbox),
    ("voice", StageMode::Voice),
    ("match", StageMode::Match),
    ("weird", StageMode::Weird),
];

/// A mode's record is drawn as that mode's figure, and as nothing while another mode is lit, as in
/// the moment between two. With none lit it is an agent's policy, drawn as what it is.
#[test]
fn a_record_is_drawn_by_its_own_mode_alone() {
    for (name, mode) in RUNS {
        let r = typical(name);
        for (other, lit) in RUNS {
            assert_eq!(r.look(lit).is_some(), lit == mode, "{name} under {other}");
        }
        assert_eq!(r.look(StageMode::Off), r.look(mode), "{name}");
        assert_eq!(seen(&r.look(mode).unwrap()), Seen::Sound, "{name}");
        assert_eq!(seen(&hushed(r).look(mode).unwrap()), Seen::Rest, "{name}, hushed");
    }
    assert_eq!(ticks(|_| Figure::None).look(StageMode::Off), None);
    assert_eq!(Reading::Run(Vec::new()).look(StageMode::Off), None);
}

/// The bar and the lamp are the newest tick's. The trail is where the voice stood 0.11, 0.22 and
/// 0.33 s before it, oldest first, cooling to nothing at 0.45 s, and it stops where the voice did.
#[test]
fn one_tick_gives_the_bar_and_the_lamp_and_the_ring_gives_the_trail() {
    let sing = |note, voice: Option<f32>| {
        Figure::Sing(SingTick {
            note: Some(note),
            sounds: true,
            chosen: [false; 12],
            out: [false; 12],
            bracket: Some((59.0, 62.0)),
            voice: voice.map(|note| Voice { note, level: Some(0.5) }),
        })
    };
    // Twenty semitones a second, so each tick stands 6 degrees on; the bar 30 degrees behind.
    let r = ticks(|age| sing(60.0 - 20.0 * age, Some(61.0 - 20.0 * age)));
    let Some(Look::Sing(l)) = r.look(StageMode::Sing) else { panic!("{r:?}") };
    assert_eq!((l.turn, l.bracket), (Some(0.0), Some((-30.0, 60.0))));
    let voice = l.voice.unwrap();
    assert_eq!((voice.at, voice.level, voice.trail.len()), (30.0, 0.5, 3));
    for ((at, level), back) in voice.trail.iter().zip([0.33, 0.22, 0.11]) {
        // The first tick that is at least as old, so up to a tick older, and warm by its own age.
        let age = 0.45 * (1.0 - level);
        assert!((back - 1e-4..back + 0.0101).contains(&age) && (at - (30.0 - 600.0 * age)).abs() < 0.01, "{:?}", voice.trail);
    }
    // The voice began 0.15 s ago.
    let r = ticks(|age| sing(60.0, (age < 0.15).then_some(61.0)));
    let Some(Look::Sing(l)) = r.look(StageMode::Sing) else { panic!("{r:?}") };
    assert_eq!(l.voice.unwrap().trail.len(), 1);
    // It has stopped: what it did before lights nothing.
    let r = ticks(|age| sing(60.0, (age > 0.0).then_some(61.0)));
    let Some(Look::Sing(l)) = r.look(StageMode::Sing) else { panic!("{r:?}") };
    assert_eq!((l.voice, l.turn), (None, Some(0.0)));
}

/// What a record has no value for is not there in the look, and is never a 0.
#[test]
fn what_is_absent_stays_absent() {
    let r = ticks(|_| Figure::Talkbox(TalkboxTick { sent: [500.0, 1500.0, 2500.0], heard: [Some(700.0), None, Some(2400.0)], sounds: true, word: None }));
    let Some(Look::Talkbox(l)) = r.look(StageMode::Talkbox) else { panic!("{r:?}") };
    assert_eq!((l.heard, l.word), ([Some(700.0), None, Some(2400.0)], None));
    let before = SingTick { note: None, sounds: false, chosen: [false; 12], out: [false; 12], bracket: None, voice: None };
    let r = ticks(|_| Figure::Sing(before));
    let Some(Look::Sing(l)) = r.look(StageMode::Sing) else { panic!("{r:?}") };
    assert_eq!(l, SingLook::default(), "before the first note");
    let chirp = ChirpTick { note: None, sounds: false, level: 0.0, swing: 0.0, bracket: None, key: None, energy: None, voice: None };
    let r = ticks(|_| Figure::Chirp(chirp));
    let Some(Look::Chirp(l)) = r.look(StageMode::Chirp) else { panic!("{r:?}") };
    assert_eq!((l.note, l.path.len(), l.voice, r.energy(), r.speeds()), (None, 0, None, None, [None; 3]));
    let none = MatchSent { bands: None, resonators: [[0.5; 3]; 3], sounds: false };
    let r = Reading::Match(voice_match::MatchLook { tick: 3, heard: None, sent: none });
    let Some(Look::Match(l)) = r.look(StageMode::Match) else { panic!("{r:?}") };
    assert_eq!((l.synth, l.voice), (None, None));
    // A microphone that gives nothing, and one with a room's hiss 70 dB under the voice.
    for level in [None, Some(-90.0)] {
        let r = Reading::Vocoder(vocoder::VocoderLook { bands: [0.0; 12], gate: 0.0, level, loud: -20.0, out: -120.0 });
        let Some(Look::Vocoder(l)) = r.look(StageMode::Vocoder) else { panic!("{r:?}") };
        assert_eq!((l.voice.clone(), l.sounds, seen(&Look::Vocoder(l))), (None, false, Seen::Rest), "{level:?}");
    }
}

/// The dials have their values from the tick the figure is drawn from.
#[test]
fn the_dials_read_the_same_tick() {
    let chirp = |energy| Figure::Chirp(ChirpTick { note: Some(80.0), sounds: true, level: 1.0, swing: 0.0, bracket: None, key: Some(80), energy, voice: None });
    let r = ticks(|age| chirp(Some(0.25 + age)));
    assert_eq!((r.energy(), r.speeds()), (Some(0.25), [None; 3]));
    let speeds = [Some(0.2), None, Some(0.9)];
    let weird = WeirdTick { sounds: true, knobs: [0.5; 9], grown: [0.0; 9], bracket: None, wild: 0.0, speeds };
    let r = ticks(|age| Figure::Weird(if age == 0.0 { weird } else { WeirdTick { speeds: [None; 3], ..weird } }));
    assert_eq!((r.energy(), r.speeds()), (None, speeds));
}

fn offline() -> Arc<Engine> {
    Engine::start(EngineConfig { midi_enabled: false, ..Default::default() })
}

/// A record is held for the source asked for and for no other, and let go when none is, when the page
/// closes and when it has not been drawn for two seconds.
#[test]
fn a_record_is_held_only_while_it_is_read() {
    let (engine, hub) = (offline(), Arc::new(AudioHub::new()));
    let (ticks, t0) = (engine.run_ticks(), Instant::now());
    let mut live = Live::default();
    assert_eq!(live.close_unseen(t0), None);
    let read = |live: &mut Live, source, at| live.read(source, &engine, &hub, None, at);
    assert_eq!(read(&mut live, Some(Source::Run), t0), None);
    assert!(ticks.watched() && live.open());
    // Vocoder's own, and the run's no longer.
    read(&mut live, Some(Source::Vocoder), t0);
    assert!(!ticks.watched() && live.open());
    read(&mut live, None, t0);
    assert!(!live.open());
    read(&mut live, Some(Source::Run), t0);
    let late = t0 + UNSEEN - Duration::from_millis(1);
    assert_eq!(live.close_unseen(late), Some(Duration::from_millis(1)));
    assert!(ticks.watched());
    assert_eq!(live.close_unseen(t0 + UNSEEN), None);
    assert!(!ticks.watched(), "nobody has seen it for two seconds");
    read(&mut live, Some(Source::Run), t0);
    live.close();
    assert!(!ticks.watched());
    engine.shutdown();
}

/// CHIRP's two seconds are kept over frames, each of which reads only the last 0.45 s: every tick once,
/// at its own age, and none older than the scale. A rest is a gap, ticks no frame read are one too, and
/// another run begins again.
#[test]
fn what_chirp_sang_is_kept_for_two_seconds() {
    let chirp = |note: f32| ChirpTick { note: Some(note), sounds: true, level: 1.0, swing: 0.0, bracket: None, key: Some(80), energy: None, voice: None };
    // The note is the time it was sung at; it rests from 1.0 to 1.2 s.
    let sings = |t: f32| Figure::Chirp(ChirpTick { sounds: !(0.995..1.195).contains(&t), ..chirp(t) });
    // A tick stands at each hundredth of the run, whenever a frame reads them.
    let frame = |sung: &mut Sung, now: f32| {
        let newest = (now * 100.0).round() / 100.0;
        sung.hear(Some(&ticks(|age| sings(newest - age))), f64::from(newest), 0.004);
    };
    let mut sung = Sung::default();
    // From 0.5 s to 3.0 s, sixty frames a second.
    for i in 0..=150 {
        frame(&mut sung, 0.5 + i as f32 / 60.0);
    }
    let last = sung.shown.last().unwrap().0;
    assert!((SUNG_S - 0.02..=SUNG_S).contains(&last), "{last}");
    assert!((190..=210).contains(&sung.shown.len()), "a tick each 10 ms, once: {}", sung.shown.len());
    assert!(sung.shown.windows(2).all(|w| w[0].0 < w[1].0), "newest first");
    for (ago, note) in &sung.shown {
        let at = 3.0 + 0.004 - ago;
        assert_eq!(note.is_some(), !(0.995..1.195).contains(&at), "{at}");
        assert!(note.is_none_or(|n| (n - at).abs() < 0.001), "{note:?} at {at}");
    }
    // No frame came for a second: the line does not go on over it.
    frame(&mut sung, 4.0);
    assert_eq!(sung.shown.iter().filter(|(ago, note)| *ago < 0.5 && note.is_none()).count(), 1);
    // Another run counts from its own beginning.
    frame(&mut sung, 0.45);
    assert!(sung.shown.iter().all(|(ago, _)| (0.0..0.47).contains(ago)), "{:?}", sung.shown.last());
    sung.hear(None, 0.0, 0.0);
    assert!(sung.shown.is_empty(), "the run is over");
}

/// The voice crosses the gate many times a second when it stands at it, and stops between two words for
/// longer than between two syllables. Seen failing with the hold at the figures' 200 ms: HEARD had gone
/// out 0.6 s after the word; and with it lit by one reading, by a blip of 100 ms.
#[test]
fn heard_lights_with_a_syllable_and_stands_between_two_words() {
    let (mut live, t0) = (Live::default(), Instant::now());
    let mut hears = |over, ms: u64| live.hears(over, t0 + Duration::from_millis(ms));
    assert!(!hears(-0.1, 0) && !hears(20.0, 100) && !hears(20.0, 200) && !hears(-9.0, 210), "a blip");
    assert!(!hears(0.0, 1000) && !hears(0.0, 1140) && hears(0.0, 1150), "it lights at the gate itself");
    assert!(hears(-2.9, 1300) && hears(-2.9, 1490));
    assert!(hears(-60.0, 1500) && hears(-60.0, 2090) && hears(-60.0, 2480), "a second more");
    assert!(!hears(-2.9, 2495) && !hears(-0.1, 2510));
    assert!(!hears(4.0, 2520) && hears(4.0, 2670));
}

/// What `Calm` shows of a list of looks, one each frame at 60 a second.
fn calmed(looks: impl IntoIterator<Item = Look>) -> Vec<Look> {
    let (mut calm, t0) = (calm::Calm::default(), Instant::now());
    looks.into_iter().enumerate().map(|(i, look)| calm.show(look, true, t0 + FRAME_60 * i as u32)).collect()
}

const FRAME_60: Duration = Duration::from_micros(16_667);

/// How often two neighbours in `of` differ.
fn changes<T: PartialEq>(shown: &[Look], of: impl Fn(&Look) -> T) -> usize {
    shown.windows(2).filter(|w| of(&w[0]) != of(&w[1])).count()
}

/// The four things of a figure that blink with a syllable: lamps, white bars, the line and the names.
fn blinks(look: &Look) -> (Vec<bool>, Vec<bool>, bool, Notes) {
    let none = Notes::default();
    match look {
        Look::Sing(l) => (vec![l.voice.is_some()], vec![l.sounds], false, l.chosen),
        Look::Robot(l) => (vec![l.voice.is_some()], vec![l.sounds], l.line.is_some(), l.chosen),
        Look::Chirp(l) => (vec![l.voice.is_some()], vec![l.sounds], false, none),
        Look::Vocoder(l) => (vec![l.voice.is_some()], vec![l.sounds], false, none),
        Look::Talkbox(l) => (l.heard.map(|h| h.is_some()).to_vec(), vec![l.sounds], false, std::array::from_fn(|i| l.word == Some(i))),
        Look::Voice(l) => (l.heard.map(|h| h.is_some()).to_vec(), l.sounds.to_vec(), false, none),
        Look::Match(l) => (vec![l.voice.is_some()], vec![l.sounds], false, none),
        l => panic!("{l:?}"),
    }
}

/// A stop between two syllables is under 200 ms: nothing on any figure blinks with it. The end of the
/// voice puts everything out, the lamp and the line by fading.
#[test]
fn no_mark_blinks_between_two_syllables() {
    for name in ["sing", "robot", "chirp_voice", "vocoder", "talkbox", "voice", "match"] {
        let on = if name == "robot" { fullest(name) } else { typical(name) };
        let look = |r: &Reading| r.look(StageMode::Off).unwrap();
        let (on, off) = (look(&on), look(&hushed(on)));
        // 0.1 s of voice and 0.15 s without, eight times, then none.
        let speaks = |i: usize| i < 120 && i % 15 < 6;
        let shown = calmed((0..170).map(|i| if speaks(i) { on.clone() } else { off.clone() }));
        assert_eq!(shown[0], on, "{name}: the first is shown as it is");
        assert!(shown[1..118].iter().all(|l| blinks(l) == blinks(&on)), "{name}");
        let (lamps, white, line, names) = blinks(shown.last().unwrap());
        assert!(!lamps.contains(&true) && !white.contains(&true) && !line && names == Notes::default(), "{name}: {:?}", shown.last());
        assert!(changes(&shown, blinks) <= 3, "{name}: each goes once");
        let fades: Vec<f32> = shown.iter().filter_map(|l| match l {
            Look::Sing(SingLook { voice, .. }) | Look::Robot(RobotLook { voice, .. }) | Look::Chirp(ChirpLook { voice, .. }) | Look::Vocoder(VocoderLook { voice, .. }) => voice.as_ref().map(|v| v.gone),
            Look::Talkbox(l) => l.heard[0].map(|_| l.gone[0]),
            Look::Voice(l) => l.heard[0].map(|_| l.gone[0]),
            Look::Match(l) => l.voice.map(|_| l.gone),
            _ => None,
        }).filter(|gone| *gone > 0.0).collect();
        assert!(fades.len() >= 5 && fades.windows(2).all(|w| w[0] < w[1]), "{name}: {fades:?}");
    }
}

/// A chord or a word that lasts a tick or two is not shown, and the one that lasts is, once.
#[test]
fn a_name_shows_once_it_has_lasted() {
    let base = typical("talkbox").look(StageMode::Off).unwrap();
    let word = |w| if let Look::Talkbox(l) = &base { Look::Talkbox(TalkboxLook { word: Some(w), ..l.clone() }) } else { panic!() };
    // On the edge between two vowels, then on the second.
    let shown = calmed((0..60).map(|i| word(if i < 40 { 3 + i / 2 % 2 } else { 4 })));
    let of = |l: &Look| if let Look::Talkbox(l) = l { l.word } else { None };
    assert!(shown[..42].iter().all(|l| of(l) == Some(3)));
    assert_eq!((changes(&shown, of), of(&shown[59])), (1, Some(4)));
    let took = shown.iter().position(|l| of(l) == Some(4)).unwrap() - 40;
    assert!((3..=8).contains(&took), "{took} frames");
    let sing = typical("sing").look(StageMode::Off).unwrap();
    let chord = |n: usize| if let Look::Sing(l) = &sing { Look::Sing(SingLook { chosen: std::array::from_fn(|i| i == n), ..l.clone() }) } else { panic!() };
    let shown = calmed((0..60).map(|i| chord(if i % 10 == 9 { 7 } else { 0 })));
    assert_eq!(changes(&shown, |l| if let Look::Sing(l) = l { l.chosen } else { Notes::default() }), 0);
}

/// The dials' marks come to their places without a jump and get there, and VOICE's bar stands still
/// while its panel is silent.
#[test]
fn a_dial_comes_to_its_place_and_stands_while_silent() {
    let look = |sent: f32, sounds: bool| Look::Voice(VoiceLook { sent: Some([sent; 3]), heard: [Some(sent); 3], gone: [0.0; 3], sounds: [sounds; 3] });
    let at = |l: &Look| if let Look::Voice(l) = l { (l.sent.unwrap()[0], l.heard[0].unwrap()) } else { panic!() };
    let shown = calmed((0..60).map(|i| look(if i < 5 { 0.2 } else { 0.8 }, true)));
    assert!(shown.windows(2).all(|w| (at(&w[1]).0 - at(&w[0]).0).abs() < 0.13), "{:?}", shown.iter().map(at).collect::<Vec<_>>());
    assert!(shown.iter().map(at).all(|(bar, lamp)| bar == lamp), "one tick's marks stay as far apart as they were");
    assert_eq!(at(&shown[59]).0, 0.8);
    // The run opens and shuts the filter of a panel nobody hears.
    let shown = calmed((0..60).map(|i| look(if i % 4 < 2 { 0.1 } else { 0.9 }, false)));
    assert!(shown.iter().all(|l| at(l).0 == 0.1), "{:?}", shown.iter().map(at).collect::<Vec<_>>());
}

/// With no synth a run plays on, and the page shows of it only the voice.
#[test]
fn without_a_synth_nothing_sounds_and_the_voice_is_there() {
    for name in ["sing", "robot", "chirp_voice", "talkbox", "voice", "match", "weird"] {
        let on = fullest(name).look(StageMode::Off).unwrap();
        let on = if seen(&on) == Seen::Sound { on } else { typical(name).look(StageMode::Off).unwrap() };
        let (mut calm, t0) = (calm::Calm::default(), Instant::now());
        // Never there: no bar either.
        let never = calm.show(on.clone(), false, t0);
        calm.over();
        calm.show(on.clone(), true, t0);
        let gone = calm.show(on.clone(), false, t0 + Duration::from_secs(1));
        for look in [&never, &gone] {
            assert_eq!(seen(look), if name == "weird" { Seen::Rest } else { Seen::Voice }, "{name}: {look:?}");
            match look {
                Look::Sing(l) => assert!(l.chosen == Notes::default() && l.bracket.is_none()),
                Look::Robot(l) => assert!(l.chosen == Notes::default() && l.bracket.is_none() && l.line.is_none()),
                Look::Talkbox(l) => assert_eq!(l.word, None),
                _ => {}
            }
        }
        let bar = |l: &Look| match l {
            Look::Sing(l) => l.turn.is_some(),
            Look::Robot(l) => l.note.is_some(),
            Look::Chirp(l) => l.note.is_some(),
            Look::Talkbox(l) => l.sent.is_some(),
            Look::Voice(l) => l.sent.is_some(),
            Look::Match(l) => l.synth.is_some(),
            Look::Weird(l) => !l.knobs[0].is_empty(),
            _ => panic!(),
        };
        assert_eq!((bar(&never), bar(&gone)), (false, true), "{name}: a bar stands where it stood");
    }
}

/// The page moves for a quarter of a second after anything it shows has changed, and the first thing
/// it shows is no change.
#[test]
fn it_moves_only_while_something_shown_changes() {
    let (mut live, t0) = (Live::default(), Instant::now());
    let at = |ms: u64| t0 + Duration::from_millis(ms);
    let shown = Shown { look: typical("sing").look(StageMode::Sing), dials: [None; 3], volumes: [90, 0, 0], keys: [0; 3], heard: true };
    live.shows(shown.clone(), at(0));
    live.shows(shown.clone(), at(100));
    assert!(!live.moves(at(100)));
    let others = [
        Shown { look: hushed(typical("sing")).look(StageMode::Sing), ..shown.clone() },
        Shown { dials: [Some(0.1), None, None], ..shown.clone() },
        Shown { volumes: [91, 0, 0], ..shown.clone() },
        Shown { keys: [0, 1, 0], ..shown.clone() },
        Shown { heard: false, ..shown.clone() },
    ];
    for (i, other) in others.into_iter().enumerate() {
        let now = 1000 * (i as u64 + 1);
        live.shows(shown.clone(), at(now));
        live.shows(other, at(now + 500));
        assert!(live.moves(at(now + 700)) && !live.moves(at(now + 750)), "{i}");
    }
    // Another view in the figure's place, and the figure back in it.
    live.shows(shown.clone(), at(9_000));
    live.shows(Shown { look: None, ..shown.clone() }, at(9_500));
    live.shows(shown, at(9_510));
    assert!(!live.moves(at(9_510)));
}

/// On the page: the record is held open while the figure that reads it stands there, and not under
/// another view, with no mode, off Stage or in a window nobody sees.
#[test]
fn the_page_holds_a_record_open_only_while_it_shows_it() {
    let engine = offline();
    let dir = Dir::new("live-open");
    let mut h = window(engine.clone(), None, &dir);
    let _ends = Ends(engine.clone());
    let ticks = engine.run_ticks();
    h.state_mut().test_open_stage(Arc::new(AudioHub::new()));
    h.run_steps(3);
    assert!(!ticks.watched(), "nothing runs");
    let run = |mode: &str| PolicyStatus {
        guard_job: None,
        name: mode.into(),
        started_ms: 0,
        duration_ms: None,
        pipeline_median_ms: None,
        pipeline_p95_ms: None,
        latency_samples: 0,
        estimate_voice_to_synth_ms: None,
        ccs_sent: 0,
        from_window: true,
        echo: None,
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: None,
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: false,
        panels_off: None,
        phrase: None,
    };
    engine.set_policy_status(Some(run("sing")));
    h.run_steps(2);
    assert!(ticks.watched());
    use super::super::stage_view::View;
    h.state_mut().choose_view(View::Keys);
    h.run_steps(2);
    assert!(!ticks.watched(), "SING has nothing on the page but its figure");
    engine.set_policy_status(Some(run("weird")));
    h.state_mut().choose_view(View::Face);
    h.run_steps(2);
    assert!(ticks.watched());
    h.state_mut().stage = false;
    h.run_steps(2);
    assert!(!ticks.watched(), "off Stage");
    h.state_mut().stage = true;
    h.run_steps(2);
    assert!(ticks.watched());
    // Hidden: eframe looks at the app and draws nothing.
    let (ctx, seen) = (h.ctx.clone(), Arc::new(AtomicBool::new(false)));
    let asked = seen.clone();
    ctx.set_repaint_observer(move |r| {
        if !r.delay.is_zero() {
            asked.store(true, Ordering::SeqCst);
        }
    });
    let mut frame = eframe::Frame::_new_kittest();
    let mut look = |h: &mut egui_kittest::Harness<'static, crate::app::Ps3300App>| {
        let app = h.state_mut();
        let _ = ctx.run_logic(&eframe::egui::RawInput::default(), |ctx| eframe::App::logic(app, ctx, &mut frame));
    };
    look(&mut h);
    assert!(ticks.watched() && seen.load(Ordering::SeqCst), "it asks for the look that lets go");
    std::thread::sleep(UNSEEN + Duration::from_millis(50));
    look(&mut h);
    assert!(!ticks.watched(), "nobody sees it");
    h.run_steps(2);
    assert!(ticks.watched(), "seen again");
}
