//! Each mode run from end to end under its figure: a made-up voice goes in, a fake synth takes what
//! comes out, and the figure on the page is held against both. The lamp must stand where the voice
//! was fed, the bar where the messages the fake synth took put it, by this file's own reading of
//! them, and both must leave when the voice stops.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::call::{CallDevices, CallOutput};
use ps3300_audio::looper::LoopHear;
use ps3300_audio::vocoder::Hear;
use ps3300_audio::voice::synthetic;
use ps3300_audio::{Role, looper::LoopState};
use ps3300_core::cc::{mixer, panel};
use ps3300_core::curves;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::policy::VOICE_BANDS_HZ;
use ps3300_core::preset::PresetLibrary;
use ps3300_core::run_tick::WEIRD_KNOBS;
use ps3300_core::settings::{SingKey, SingScale, Tonic};
use ps3300_midi::{EngineConfig, FakeSynth, ProgramImage};

use super::super::activity::PANEL_NAMES;
use super::super::stage::tests::window::{Dir, Ends, Mic, feed, frames_until, wait_until, window};
use super::super::stage_play::words::rows;
use super::super::stage_view::View;
use super::tests::{Seen, seen};
use super::*;
use crate::app::{FRAME, Ps3300App};

const SR: u32 = 48_000;
const PATIENCE_MS: u64 = 20_000;

/// A window on Stage over a fake synth, with a voice coming in while `voiced` is set. The run ends
/// before the window goes, so the fields drop in this order.
struct Rig {
    _ends: Ends,
    h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    fake: FakeSynth,
    hub: Arc<AudioHub>,
    voiced: Arc<AtomicBool>,
    /// The patch before the run: what a knob holds until something is sent for it.
    before: HardwarePatch,
    fed: Vec<Mic>,
    _dir: Dir,
}

/// The synth as the messages up to one of them left it: the patch, and the notes on each panel.
struct Held {
    patch: HardwarePatch,
    notes: [u128; 3],
}

impl Held {
    fn unit(&self, p: usize, cc: u8) -> f32 {
        f32::from(self.patch.get(CcTarget::Panel(p as u8), cc)) / 127.0
    }

    fn open(&self, p: usize) -> bool {
        self.patch.get(CcTarget::Mixer, mixer::CH_ON[p]) >= 64 && self.patch.get(CcTarget::Mixer, mixer::CH_VOLUME[p]) > 0
    }

    /// Where `key` sounds on panel `p`, MIDI: 4' plays a key at its own pitch, COARSE turns it 7
    /// semitones each way and FINE 100 cents.
    fn pitch(&self, p: usize, key: u8) -> f32 {
        self.unbent(p, key) + self.turned(p, panel::SG_FINE)
    }

    /// The same with FINE in the middle: the note `key` is, whatever bends it.
    fn unbent(&self, p: usize, key: u8) -> f32 {
        let octave = 12.0 * (f32::from(self.patch.get(CcTarget::Panel(p as u8), panel::SG_SCALE) / 32) - 2.0);
        f32::from(key) + octave + 7.0 * self.turned(p, panel::SG_COARSE)
    }

    /// A pot with its zero in the middle, -1 to 1.
    fn turned(&self, p: usize, cc: u8) -> f32 {
        let off = f32::from(self.patch.get(CcTarget::Panel(p as u8), cc)) - 64.0;
        off / if off <= 0.0 { 64.0 } else { 63.0 }
    }

    fn keys(&self, p: usize) -> impl Iterator<Item = u8> {
        let notes = self.notes[p];
        (0..128u8).filter(move |k| notes >> k & 1 == 1)
    }

    /// Where RESONATOR `band` of panel `p` peaks, Hz.
    fn peak(&self, p: usize, band: usize) -> f32 {
        let knob = self.unit(p, [panel::RESO_1, panel::RESO_2, panel::RESO_3][band]);
        curves::RESO[band].forward(f64::from(knob)).value as f32
    }
}

/// `midi` sung on `vowel`, over four seconds that begin again without a step: a whole number of
/// periods.
fn sung(midi: f32, vowel: [(f32, f32); 3]) -> (Vec<f32>, f32) {
    let hz = (4.0 * 440.0 * ((midi - 69.0) / 12.0).exp2()).round() / 4.0;
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    (synthetic::voice(SR, 4.0, |_| Some(midi), |_| 0.8, |_| vowel.to_vec(), None), midi)
}

impl Rig {
    fn new(tag: &str, voice: Vec<f32>) -> Self {
        let fake = FakeSynth::new();
        // Sing's pots go in a dump, which is built on the synth's own edit buffer.
        fake.set_edit_buffer(ProgramImage::from_patch(&HardwarePatch::default()));
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let dir = Dir::new(&format!("live-{tag}"));
        let (hub, voiced) = (Arc::new(AudioHub::new()), Arc::new(AtomicBool::new(true)));
        let mic = feed(&hub, Role::Mic, voice, SR, voiced.clone());
        let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
        assert!(wait_until(|| engine.status().connection.is_connected(), PATIENCE_MS), "the fake synth is on the port");
        engine.request_current_dump();
        assert!(wait_until(|| engine.has_edit_buffer(), PATIENCE_MS), "its edit buffer is read");
        let mut h = window(engine.clone(), Some(server), &dir);
        h.state_mut().test_open_stage(hub.clone());
        h.run_steps(3);
        let before = engine.live_patch();
        Self { _ends: Ends(engine.clone()), h, engine, fake, hub, voiced, before, fed: vec![mic], _dir: dir }
    }

    fn start(&mut self, mode: StageMode) {
        self.h.state_mut().choose_stage_mode(mode);
        let runs = frames_until(&mut self.h, |h| h.state().stage_switch.run().is_some(), PATIENCE_MS);
        assert!(runs, "{mode:?} runs: {:?}", self.h.state().stage_switch.problem());
    }

    /// What the record said in the last frame, which is one tick's and is held against the messages.
    fn look(h: &Harness<'static, Ps3300App>) -> Option<Look> {
        h.state().stage_page.live.record.clone()
    }

    /// What the page drew of it.
    fn drawn(h: &Harness<'static, Ps3300App>) -> Option<Look> {
        h.state().stage_page.live.shown.as_ref()?.look.clone()
    }

    /// The next `n` frames' looks that `take` has something of.
    fn looks<T>(&mut self, n: usize, take: impl Fn(&Look) -> Option<T>) -> Vec<T> {
        let mut all = Vec::new();
        let done = frames_until(
            &mut self.h,
            |h| {
                all.extend(Self::look(h).as_ref().and_then(&take));
                all.len() >= n
            },
            PATIENCE_MS,
        );
        assert!(done, "{} of {n} looks, the last {:?}, {:?}", all.len(), Self::look(&self.h), self.h.state().stage_switch.problem());
        all
    }

    /// Whether the synth stood as `is` says after any one of the messages it took.
    fn stood(&self, is: impl Fn(&Held) -> bool) -> bool {
        let mut held = Held { patch: self.before.clone(), notes: [0; 3] };
        is(&held)
            || self.fake.received().iter().any(|m| {
                if let Ok((None, image)) = ProgramImage::from_dump(m) {
                    held.patch = image.patch();
                }
                match m[..] {
                    [s, cc, v] if s & 0xF0 == 0xB0 && mixer::ALL.contains(&cc) => held.patch.set(CcTarget::Mixer, cc, v),
                    [s, cc, v] if s & 0xF0 == 0xB0 && s & 0x0F < 3 => held.patch.set(CcTarget::Panel(s & 0x0F), cc, v),
                    [s, k, v] if matches!(s & 0xF0, 0x80 | 0x90) && s & 0x0F < 3 => {
                        let (notes, bit) = (&mut held.notes[usize::from(s & 0x0F)], 1u128 << k);
                        *notes = if s & 0xF0 == 0x90 && v > 0 { *notes | bit } else { *notes & !bit };
                    }
                    _ => {}
                };
                is(&held)
            })
    }

    /// The voice stops with `key` held: the key speaks in its place and the figure goes on. Then
    /// the key is let go.
    fn goes_on_from(&mut self, key: u8) {
        self.voiced.store(false, Ordering::SeqCst);
        // Well past the time the voice keeps the lead after its last word.
        let quiet = Instant::now() + Duration::from_secs(2);
        assert!(frames_until(&mut self.h, |_| Instant::now() >= quiet, PATIENCE_MS));
        let sounds = |h: &Harness<'static, Ps3300App>| Self::drawn(h).is_some_and(|l| seen(&l) == Seen::Sound);
        assert!(frames_until(&mut self.h, sounds, PATIENCE_MS), "the key does not go on: {:?}", Self::drawn(&self.h));
        self.fake.play_key(key, false);
    }

    /// No voice and no key: the lamp goes, the bar is at rest, and the page has its two orders again.
    fn hushes(&mut self) {
        self.voiced.store(false, Ordering::SeqCst);
        let rests = |h: &Harness<'static, Ps3300App>| {
            let at = h.state().stage_page.test_player();
            let voice = if at.mode == StageMode::Sing { "SING" } else { "TALK" };
            let rows = rows(at);
            let orders = rows.len() == 2 && (rows[0].text == "PRESS A KEY") == at.held.is_empty() && rows[1].text == voice;
            Self::drawn(h).is_some_and(|l| seen(&l) == Seen::Rest) && orders
        };
        assert!(frames_until(&mut self.h, rests, PATIENCE_MS), "{:?}, {:?}", Self::drawn(&self.h), rows(self.h.state().stage_page.test_player()));
    }

    /// The frames come at the full rate while the voice moves the figure, and at the page's rest once
    /// it has gone, though the mode runs on.
    fn moves(&mut self, on: bool) {
        let engine = self.engine.clone();
        let rate = |h: &Harness<'static, Ps3300App>| h.state().stage_frame(&engine.status()) == FRAME;
        assert!(frames_until(&mut self.h, |h| rate(h) == on, PATIENCE_MS), "the full rate: {on}");
    }

    fn ends(mut self) {
        self.h.state_mut().choose_stage_mode(StageMode::Off);
        assert!(frames_until(&mut self.h, |h| h.state().stage_switch.run().is_none(), PATIENCE_MS), "the run stops");
        self.h.run_steps(2);
        assert_eq!(Self::drawn(&self.h), None, "nothing is drawn from a record once nothing runs");
    }
}

/// Every lamp stands within a third of a semitone of the note fed, in whatever octave the figure
/// has it. The first reading of a note, out of a window half filled, may stand off, so the looks
/// are taken once the voice has been there a while.
fn is_sung(at: &[f32], midi: f32) {
    let off = |at: f32| (at - midi + 6.0).rem_euclid(12.0) - 6.0;
    assert!(at.iter().all(|at| off(*at).abs() < 0.33), "{midi} was fed: {at:?}");
}

/// The voice is held over half a semitone off a note of the key, so FINE bends the chord that far: the
/// bar goes with it and the names do not.
#[test]
fn sing_shows_the_voice_fed_and_the_note_sent() {
    let (voice, midi) = sung(57.6, synthetic::AH);
    let mut rig = Rig::new("sing", voice);
    rig.h.state_mut().stage_switch.set_key(SingKey { tonic: Tonic::C, scale: SingScale::Major });
    // This window has no settings to keep it in, and says so until it is dismissed.
    assert!(frames_until(&mut rig.h, |h| h.query_by_label("DISMISS").is_some(), PATIENCE_MS), "the key is not kept");
    rig.h.get_by_label("DISMISS").click();
    assert!(frames_until(&mut rig.h, |h| h.query_by_label("DISMISS").is_none(), PATIENCE_MS), "read");
    rig.start(StageMode::Sing);
    let take = |l: &Look| if let Look::Sing(l) = l { l.voice.clone().filter(|v| l.sounds && v.trail.len() == 3).map(|v| (l.turn, v.at, l.chosen)) } else { None };
    let looks = rig.looks(40, take);
    is_sung(&looks.iter().map(|l| note(l.1)).collect::<Vec<_>>(), midi);
    for (turn, _, chosen) in &looks {
        let turn = turn.expect("a note sounds");
        let sent = |s: &Held| {
            let bar = s.open(0) && s.keys(0).any(|k| (degrees(s.pitch(0, k)) - turn).abs() < 0.05);
            let mut classes = [false; 12];
            (0..3).filter(|p| s.open(*p)).for_each(|p| s.keys(p).for_each(|k| classes[s.unbent(p, k).round() as usize % 12] = true));
            bar && classes == *chosen
        };
        assert!(rig.stood(sent), "the synth never stood at {turn} with {chosen:?}");
    }
    rig.hushes();
    rig.moves(false);
    // The bar stands where the last note was.
    let Some(Look::Sing(l)) = Rig::look(&rig.h) else { panic!("{:?}", Rig::look(&rig.h)) };
    assert!(l.turn.is_some() && l.voice.is_none() && !l.sounds && l.chosen == [false; 12], "{l:?}");
    rig.voiced.store(true, Ordering::SeqCst);
    rig.moves(true);
    rig.ends();
}

fn note(degrees: f32) -> f32 {
    60.0 + degrees / 30.0
}

#[test]
fn robot_shows_the_voice_fed_and_the_note_sent() {
    let (voice, midi) = sung(55.1, synthetic::AH);
    let mut rig = Rig::new("robot", voice);
    rig.start(StageMode::Robot);
    let looks = rig.looks(40, |l| if let Look::Robot(l) = l { l.voice.clone().filter(|v| l.sounds && v.trail.len() == 3).map(|v| (l.note, v.at)) } else { None });
    is_sung(&looks.iter().map(|l| note(l.1)).collect::<Vec<_>>(), midi);
    for (class, _) in looks {
        let class = class.expect("a note sounds");
        assert!(rig.stood(|s| s.open(0) && s.keys(0).any(|k| s.unbent(0, k).round() as usize % 12 == class)), "LEFT never had {class}");
    }
    rig.hushes();
    rig.ends();
}

/// How far `heard` may stand from a formant fed, as a share of it.
const FORMANT_OFF: f32 = 0.12;

#[test]
fn talkbox_shows_the_formants_fed_and_the_resonators_sent() {
    let (voice, _) = sung(45.0, synthetic::AH);
    let mut rig = Rig::new("talkbox", voice);
    rig.start(StageMode::Talkbox);
    // The voice is there before the key, or the key speaks until the voice has been told from it.
    let _ = rig.looks(20, |l| if let Look::Talkbox(l) = l { l.heard[0] } else { None });
    rig.fake.play_key(60, true);
    let looks = rig.looks(40, |l| if let Look::Talkbox(l) = l { l.sent.filter(|_| l.sounds && l.heard.iter().all(Option::is_some)).map(|sent| (sent, l.heard)) } else { None });
    for (sent, heard) in looks {
        for (band, (hz, _)) in synthetic::AH.iter().enumerate() {
            let at = heard[band].expect("all three are there");
            assert!((at / hz - 1.0).abs() < FORMANT_OFF, "F{} is {hz}: {heard:?}", band + 1);
        }
        let is = |s: &Held| {
            let open: Vec<usize> = (0..3).filter(|p| s.open(*p)).collect();
            let mean = |band: usize| (open.iter().map(|&p| s.peak(p, band).ln()).sum::<f32>() / open.len() as f32).exp();
            !open.is_empty() && (0..3).all(|band| (mean(band) / sent[band] - 1.0).abs() < 1e-3)
        };
        assert!(rig.stood(is), "the synth never stood at {sent:?}");
    }
    rig.goes_on_from(60);
    rig.hushes();
    let Some(Look::Talkbox(l)) = Rig::look(&rig.h) else { panic!() };
    assert_eq!((l.heard, l.word), ([None; 3], None));
    // A voice and no key: the marks are there, and the page asks for the key.
    rig.voiced.store(true, Ordering::SeqCst);
    let waits = |h: &Harness<'static, Ps3300App>| Rig::drawn(h).is_some_and(|l| seen(&l) == Seen::Voice) && h.query_by_label("HEARD").is_some() && h.query_by_label("PRESS A KEY").is_some();
    assert!(frames_until(&mut rig.h, waits, PATIENCE_MS), "{:?}", Rig::look(&rig.h));
    rig.ends();
}

#[test]
fn voice_shows_the_formants_fed_and_the_resonators_sent() {
    let (voice, _) = sung(45.0, synthetic::AH);
    let mut rig = Rig::new("voice", voice);
    rig.start(StageMode::Voice);
    // As in Talkbox, the voice is there before the key.
    let _ = rig.looks(20, |l| if let Look::Voice(l) = l { l.heard[0] } else { None });
    rig.fake.play_key(60, true);
    let looks = rig.looks(40, |l| if let Look::Voice(l) = l { l.sent.filter(|_| l.sounds[0] && l.heard[0].is_some() && l.heard[1].is_some()).map(|sent| (sent, l.heard)) } else { None });
    let share = |hz: f32, [low, high]: [f32; 2]| (hz / low).ln() / (high / low).ln();
    for (sent, heard) in looks {
        for band in 0..2 {
            let (at, fed) = (heard[band].expect("both are there"), share(synthetic::AH[band].0, VOICE_BANDS_HZ[band]));
            assert!((at - fed).abs() < 0.12, "dial {band} was fed {fed}: {heard:?}");
        }
        assert_eq!(heard[2], None, "nothing hissed");
        let is = |s: &Held| (0..2).all(|p| (share(s.peak(p, 1), VOICE_BANDS_HZ[p]) - sent[p]).abs() < 1e-3);
        assert!(rig.stood(is), "the synth never stood at {sent:?}");
    }
    rig.goes_on_from(60);
    rig.hushes();
    rig.ends();
}

#[test]
fn match_shows_the_voice_fed_and_the_resonators_sent() {
    let (voice, _) = sung(50.0, synthetic::AH);
    let mut rig = Rig::new("match", voice);
    rig.start(StageMode::Match);
    rig.fake.play_key(60, true);
    let take = |l: &Look| if let Look::Match(l) = l { l.synth.zip(l.voice).zip(l.resonators).filter(|_| l.sounds) } else { None };
    // The search takes a moment to arrive.
    let _ = rig.looks(60, take);
    for ((synth, voice), resonators) in rig.looks(40, take) {
        // "ah" is loud below 1 kHz and falls from there.
        assert!(voice[0] > voice[2] && synth[0] > synth[2], "{voice:?}, {synth:?}");
        let is = |s: &Held| (0..9).all(|i| (s.unit(i / 3, [panel::RESO_1, panel::RESO_2, panel::RESO_3][i % 3]) - resonators[i]).abs() < 1e-4);
        assert!(rig.stood(is), "the synth never stood at {resonators:?}");
    }
    rig.goes_on_from(60);
    rig.hushes();
    let Some(Look::Match(l)) = Rig::look(&rig.h) else { panic!() };
    assert!(l.voice.is_none() && l.resonators.is_some(), "{l:?}");
    rig.ends();
}

#[test]
fn chirp_shows_the_voice_fed_then_the_key_held() {
    let (voice, midi) = sung(52.1, synthetic::AH);
    let mut rig = Rig::new("chirp", voice);
    rig.start(StageMode::Chirp);
    let looks = rig.looks(40, |l| if let Look::Chirp(l) = l { l.voice.clone().filter(|v| l.sounds && v.trail.len() == 3).map(|v| (l.note, v.at)) } else { None });
    is_sung(&looks.iter().map(|l| l.1).collect::<Vec<_>>(), midi);
    for (note, _) in looks {
        let note = note.expect("a note sounds");
        assert!(rig.stood(|s| s.open(0) && s.keys(0).any(|k| (s.pitch(0, k) - note).abs() < 2e-3)), "LEFT never stood at {note}");
    }
    assert!(rig.h.query_by_label("ENERGY: no key performs").is_some());
    rig.hushes();
    // A key performs the character, with no voice.
    rig.fake.play_key(90, true);
    let looks = rig.looks(40, |l| if let Look::Chirp(l) = l { l.note.filter(|_| l.sounds && l.key == Some(90)).map(|n| (n, l.path.len(), l.voice.is_none())) } else { None });
    for (note, path, no_lamp) in looks {
        let shaken = |s: &Held| {
            let on = s.patch.get(CcTarget::Panel(0), panel::SG_MOD_ON) >= 64;
            s.pitch(0, 90) + ps3300_core::character::shift_st(if on { s.unit(0, panel::SG_MOD_MG1) } else { 0.0 })
        };
        assert!(path > 0 && no_lamp && rig.stood(|s| (shaken(s) - note).abs() < 2e-3), "LEFT never stood at {note}");
    }
    let energy = |h: &Harness<'static, Ps3300App>| h.state().stage_page.live.shown.as_ref().and_then(|s| s.dials[0]);
    let said = energy(&rig.h).expect("a character performs");
    assert!((0.0..=1.0).contains(&said) && rig.h.query_by_label(&format!("ENERGY {:.0}%", 100.0 * said)).is_some(), "{said}");
    rig.fake.play_key(90, false);
    let gone = |h: &Harness<'static, Ps3300App>| energy(h).is_none() && h.query_by_label("ENERGY: no key performs").is_some() && h.query_by_label("PRESS A KEY").is_some();
    assert!(frames_until(&mut rig.h, gone, PATIENCE_MS), "{:?}", Rig::look(&rig.h));
    rig.ends();
}

#[test]
fn weird_shows_the_knobs_sent_and_what_sets_the_speed() {
    let (voice, _) = sung(45.0, synthetic::AH);
    let mut rig = Rig::new("weird", voice);
    rig.start(StageMode::Weird);
    rig.fake.play_key(72, true);
    let looks = rig.looks(40, |l| if let Look::Weird(l) = l { l.sounds.then(|| l.knobs.clone().map(|trail| trail[0])) } else { None });
    for knobs in &looks {
        assert!(rig.stood(|s| (0..9).all(|i| (s.unit(0, WEIRD_KNOBS[i]) - knobs[i]).abs() < 1e-4)), "LEFT never stood at {knobs:?}");
    }
    assert!(looks.iter().any(|k| *k != looks[0]), "nothing moves");
    let dials = |h: &Harness<'static, Ps3300App>| h.state().stage_page.live.shown.as_ref().map_or([None; 3], |s| s.dials);
    assert!(frames_until(&mut rig.h, |h| dials(h).iter().all(Option::is_some), PATIENCE_MS), "{:?}", dials(&rig.h));
    let [jaw, _, keys] = dials(&rig.h);
    for (name, at) in [("JAW", jaw), ("KEYS", keys)] {
        let says = format!("{name} {:.1} of 10", 10.0 * at.expect("it is there"));
        assert!(rig.h.query_by_label(&says).is_some(), "{says}");
    }
    // The voice goes and the key stays, then the key goes too.
    rig.voiced.store(false, Ordering::SeqCst);
    assert!(frames_until(&mut rig.h, |h| matches!(dials(h), [None, None, Some(_)]), PATIENCE_MS), "{:?}", dials(&rig.h));
    assert!(rig.h.query_by_label("JAW: no voice").is_some());
    rig.fake.play_key(72, false);
    rig.hushes();
    assert!(frames_until(&mut rig.h, |h| dials(h) == [None; 3], PATIENCE_MS), "{:?}", dials(&rig.h));
    rig.ends();
}

/// The synth is taken away while a mode plays it. The page names the mode still, says what is missing,
/// and has its face at rest; the synth back, the mode sounds again. Taken away once more, PATCH ends
/// the wait.
#[test]
fn a_synth_that_goes_away_sounds_no_more() {
    for mode in [StageMode::Sing, StageMode::Match] {
        let mut rig = Rig::new(&format!("link-{}", mode.label()), sung(57.2, synthetic::AH).0);
        // The demo's synth is one that can be taken away.
        let synth = FakeSynth::demo(ProgramImage::from_patch(&HardwarePatch::default()));
        rig.engine.set_demo(Some(synth.clone())).unwrap();
        rig.start(mode);
        if mode == StageMode::Match {
            synth.play_key(60, true);
        }
        let sounds = |h: &Harness<'static, Ps3300App>| Rig::drawn(h).is_some_and(|l| seen(&l) == Seen::Sound);
        assert!(frames_until(&mut rig.h, sounds, PATIENCE_MS), "{mode:?}: {:?}", Rig::drawn(&rig.h));
        rig.engine.set_demo(None).unwrap();
        let starts = format!("{} starts when it is on", mode.label().to_uppercase());
        let says = |h: &Harness<'static, Ps3300App>| h.query_by_label("NO SYNTH").is_some() && h.query_by_label(&starts).is_some();
        assert!(frames_until(&mut rig.h, says, PATIENCE_MS), "{mode:?}: {:?}", Rig::drawn(&rig.h));
        assert!(frames_until(&mut rig.h, |h| h.state().stage_switch.run().is_none(), PATIENCE_MS), "{mode:?} ends");
        rig.h.run_steps(20);
        assert!(says(&rig.h) && rig.h.query_by_label("REFUSED").is_none(), "{mode:?} waits, and nothing was refused");
        assert_eq!(rig.h.state().stage_page.test_player().mode, mode, "the mode is still the one named");
        assert!(Rig::drawn(&rig.h).is_none_or(|l| seen(&l) == Seen::Rest), "{mode:?}");
        rig.engine.set_demo(Some(synth.clone())).unwrap();
        assert!(frames_until(&mut rig.h, |h| h.state().stage_switch.run().is_some(), PATIENCE_MS), "{mode:?} is back: {:?}", rig.h.state().stage_switch.problem());
        if mode == StageMode::Match {
            // The key held was forgotten with the synth.
            synth.play_key(60, true);
        }
        assert!(frames_until(&mut rig.h, |h| sounds(h) && !says(h), PATIENCE_MS), "it sounds again: {:?}", Rig::drawn(&rig.h));
        // PATCH, pressed on the page, ends a wait.
        rig.engine.set_demo(None).unwrap();
        assert!(frames_until(&mut rig.h, |h| says(h) && h.state().stage_switch.run().is_none(), PATIENCE_MS), "{mode:?} waits once more");
        rig.h.get_by_label("MODE PATCH").click();
        assert!(frames_until(&mut rig.h, |h| h.state().stage_page.test_player().mode == StageMode::Off, PATIENCE_MS), "{mode:?}: PATCH ends the wait");
        assert_eq!((rig.h.state().stage_switch.mode(), rig.h.state().stage_switch.waits_for()), (StageMode::Off, None));
        rig.ends();
    }
}

/// The bar is measured on the sound the vocoder makes, so it wants both: with the synth silent it
/// falls and the lamp stays, and with the voice gone both leave.
#[test]
fn vocoder_shows_the_level_fed_and_the_sound_made() {
    let (voice, _) = sung(50.0, synthetic::AH);
    let rms = (voice.iter().map(|x| x * x).sum::<f32>() / voice.len() as f32).sqrt();
    let mut rig = Rig::new("vocoder", voice);
    let plays = Arc::new(AtomicBool::new(true));
    let saw: Vec<f32> = (0..SR as usize).map(|i| 0.4 * ((i as f32 * 110.0 / SR as f32).fract() - 0.5)).collect();
    rig.fed.push(feed(&rig.hub, Role::Synth, saw, SR, plays.clone()));
    rig.start(StageMode::Vocoder);
    let both = |l: &Look| if let Look::Vocoder(l) = l { l.out.zip(l.voice.as_ref()).filter(|_| l.sounds).map(|(out, v)| (out, v.at)) } else { None };
    // The gate opens and the loud level is learned over the first of them.
    let _ = rig.looks(60, both);
    // Judged on the middle reading: on a loaded machine the made voice comes with holes, and the
    // lamp rightly falls in one.
    let (mut over, mut apart) = (Vec::new(), Vec::new());
    for (out, at) in rig.looks(40, both) {
        let Some(Reading::Vocoder(now)) = rig.h.state().stage_page.live.watch.as_ref().and_then(Watch::read).map(|(r, _)| r) else { panic!("the record is open") };
        // The vocoder follows the loudest of its short hops, which for a voice of pulses stands a few
        // dB over the mean of the whole.
        let fed = 20.0 * rms.log10() - now.loud;
        over.push(at - fed);
        apart.push((out - at).abs());
    }
    over.sort_by(f32::total_cmp);
    apart.sort_by(f32::total_cmp);
    let (over, apart) = (over[over.len() / 2], apart[apart.len() / 2]);
    assert!((-0.5..6.0).contains(&over) && apart < 12.0, "the lamp stands {over} dB over what is fed, the bar {apart} dB from the lamp");
    plays.store(false, Ordering::SeqCst);
    let lamp_alone = |h: &Harness<'static, Ps3300App>| matches!(Rig::look(h), Some(Look::Vocoder(l)) if !l.sounds && l.voice.is_some());
    assert!(frames_until(&mut rig.h, lamp_alone, PATIENCE_MS), "{:?}", Rig::look(&rig.h));
    plays.store(true, Ordering::SeqCst);
    let _ = rig.looks(1, both);
    rig.hushes();
    let Some(Look::Vocoder(l)) = Rig::look(&rig.h) else { panic!() };
    assert!(l.voice.is_none() && !l.sounds, "{l:?}");
    rig.ends();
}

/// A key held while Vocoder runs, with a synth whose sound does not come in: the page says so, and
/// stops as the sound comes. Seen failing with the page not asking: the words never came.
#[test]
fn a_key_that_is_not_heard_is_said() {
    let mut rig = Rig::new("unheard", vec![0.0; 480]);
    let plays = Arc::new(AtomicBool::new(false));
    let saw: Vec<f32> = (0..SR as usize).map(|i| 0.4 * ((i as f32 * 110.0 / SR as f32).fract() - 0.5)).collect();
    rig.fed.push(feed(&rig.hub, Role::Synth, saw, SR, plays.clone()));
    rig.start(StageMode::Vocoder);
    let says = |h: &Harness<'static, Ps3300App>| h.query_by_label("CHECK SYNTH AUDIO INPUT AND CABLE").is_some();
    assert!(!says(&rig.h), "no key is held");
    // The feed begins with a short sound. A key struck under it is one that was heard.
    let silent = |h: &Harness<'static, Ps3300App>| h.state().stage_page.test_player().sound.is_some_and(|db| db < -100.0);
    assert!(frames_until(&mut rig.h, silent, PATIENCE_MS), "the synth's input is quiet");
    rig.fake.play_key(60, true);
    assert!(frames_until(&mut rig.h, says, PATIENCE_MS), "{:?}", rig.h.state().stage_page.test_player());
    plays.store(true, Ordering::SeqCst);
    assert!(frames_until(&mut rig.h, |h| !says(h), PATIENCE_MS), "it is heard");
    rig.fake.play_key(60, false);
    rig.ends();
}

/// The loop's figure over a real looper, whose output is made up: a layer's marks stand where the
/// synth sounded, a third of each second, and the bar where the loop is.
#[test]
fn the_loop_shows_where_its_layer_sounds() {
    let mut rig = Rig::new("loop", vec![0.0; 480]);
    let burst: Vec<f32> = (0..SR as usize).map(|i| if i < SR as usize / 3 { 0.4 * (i as f32 * 0.06).sin() } else { 0.0 }).collect();
    rig.fed.push(feed(&rig.hub, Role::Synth, burst, SR, Arc::new(AtomicBool::new(true))));
    let devices = Arc::new(CallDevices {
        list: Box::new(Vec::new),
        open: Box::new(|name, synth, voice, levels| Ok(CallOutput::synthetic(name, synth, voice, levels))),
        default: || Some("Phones".into()),
        installed: || false,
        watch: true,
    });
    let looper = rig.hub.start_looper(LoopHear { hear: Hear::plain(devices, true), level_db: Box::new(|| 0.0), delay_ms: Box::new(|_| 0.0) }).unwrap();
    rig.h.state_mut().choose_view(View::Loop);
    let tape = |h: &Harness<'static, Ps3300App>| h.state().loop_status();
    assert!(wait_until(|| looper.press(Instant::now()).is_ok(), PATIENCE_MS), "the synth's input is read");
    assert!(frames_until(&mut rig.h, |h| tape(h).position_s > 2.0, PATIENCE_MS), "{:?}", tape(&rig.h));
    looper.press(Instant::now()).unwrap();
    assert!(frames_until(&mut rig.h, |h| tape(h).state == LoopState::Playing && tape(h).sounding.len() == 1, PATIENCE_MS), "{:?}", tape(&rig.h));
    let s = tape(&rig.h);
    // `length_s` is whole samples of the loop; a mark's end is no finer than its 20 ms steps.
    let sounded: f32 = s.sounding[0].iter().map(|(from, to)| (to - from) * s.length_s).sum();
    let (whole, rest) = (s.length_s.floor(), s.length_s.fract());
    assert!((whole / 3.0 - 0.1..=whole / 3.0 + rest.min(1.0 / 3.0) + 0.15).contains(&sounded), "{sounded} s of {}: {:?}", s.length_s, s.sounding[0]);
    assert!(s.sounding[0].iter().all(|(from, to)| (to - from) * s.length_s < 0.45), "{:?}", s.sounding[0]);
    let first = s.position_s;
    assert!(frames_until(&mut rig.h, |h| (tape(h).position_s - first).abs() > 0.1, PATIENCE_MS), "the bar moves");
    looper.stop(Instant::now());
    assert!(frames_until(&mut rig.h, |h| tape(h).state == LoopState::Stopped, PATIENCE_MS));
}

/// The KEYS view shows the keys the run holds on the synth and the one held on its own keyboard. The
/// page's order row has only the keys a hand holds.
#[test]
fn the_keys_view_shows_the_keys_on_the_synth() {
    let (voice, _) = sung(57.2, synthetic::AH);
    let mut rig = Rig::new("keys-view", voice);
    rig.h.state_mut().choose_view(View::Keys);
    rig.start(StageMode::Sing);
    // Each panel's keys by the view. A plain label has its words as its value.
    let view = |h: &Harness<'static, Ps3300App>| {
        let field = h.query_all_by_label_contains("Keys held: ").find_map(|n| n.accesskit_node().label().or(n.accesskit_node().value())).expect("the view is there");
        PANEL_NAMES.map(|name| {
            let row = field.split([':', ';']).find_map(|row| row.trim().strip_prefix(name)).unwrap_or_else(|| panic!("no {name} in {field}"));
            row.trim().to_string()
        })
    };
    let mut sang = Vec::new();
    let sings = |h: &Harness<'static, Ps3300App>| {
        sang = view(h).to_vec();
        assert!(h.state().stage_page.test_player().held.is_empty(), "no hand holds a key");
        sang.iter().all(|keys| keys != "none")
    };
    assert!(frames_until(&mut rig.h, sings, PATIENCE_MS), "a chord sounds on all three panels");
    let key = |name: &str| (0..128u8).find(|k| crate::app::stage_play::words::key_name(*k) == name);
    for (p, keys) in sang.iter().enumerate() {
        // The view leaves out the keys under C3 and says so.
        let named: Vec<u8> = keys.split([' ', ',']).filter_map(key).collect();
        assert!(keys.contains("outside") || !named.is_empty(), "{keys}");
        assert!(rig.stood(|s| named.iter().all(|k| s.notes[p] >> k & 1 == 1)), "panel {p} never held {keys}");
    }
    rig.voiced.store(false, Ordering::SeqCst);
    assert!(frames_until(&mut rig.h, |h| view(h).iter().all(|k| k == "none"), PATIENCE_MS), "the chord is let go: {:?}", view(&rig.h));
    rig.fake.play_key(64, true);
    // LEFT has the key itself, and the run plays its fifth and third. The order row names the key alone.
    let chord = |h: &Harness<'static, Ps3300App>| view(h) == ["E4", "B4", "G#5"] && h.query_by_label("E4").is_some();
    assert!(frames_until(&mut rig.h, chord, PATIENCE_MS), "the key held on the synth's own keyboard and its chord: {:?}", view(&rig.h));
    rig.fake.play_key(64, false);
    assert!(frames_until(&mut rig.h, |h| view(h) == ["none"; 3], PATIENCE_MS), "the key and its chord are let go: {:?}", view(&rig.h));
    rig.h.state_mut().choose_view(View::Face);
    rig.ends();
}
