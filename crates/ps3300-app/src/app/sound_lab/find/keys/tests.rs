use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ps3300_audio::{AudioHub, wav};
use ps3300_core::phrase::PhraseControls;
use ps3300_core::play_sound::{ErrorDb, Heard};
use ps3300_core::preset::PresetLibrary;
use ps3300_core::weave;
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::played_sound::Halt;
use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::activity::{AgentNotes, OwnRuns};
use crate::app::saved_speech::tests::own::logged;
use crate::app::stage::tests::window::{Dir, Ends};
use crate::app::{DEFAULT_WINDOW, MIN_WINDOW};

const BREATHE: &str = "Make it breathe";
const RATE: u32 = 16_000;
/// Frames until a page has its size and its words.
const SETTLE: usize = 8;
/// A fit takes seconds in a build that is not optimized.
const PATIENCE: Duration = Duration::from_secs(60);

/// A tap whose three pitches fall 40 dB in 0.4 s.
fn tap(seconds: f32) -> Vec<f32> {
    let tone = |hz: f32, t: f32| (std::f32::consts::TAU * hz * t).sin();
    (0..(seconds * RATE as f32) as usize)
        .map(|i| i as f32 / RATE as f32)
        .map(|t| 0.2 * 10f32.powf(-5.0 * t) * (tone(500.0, t) + tone(1310.0, t) + tone(2290.0, t)))
        .collect()
}

/// Noise, as a door or a machine makes it, with no pitch.
fn hiss(seconds: f32) -> Vec<f32> {
    let mut x = 1u32;
    let mut next = || {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        0.2 * (x as f32 / u32::MAX as f32 - 0.5)
    };
    (0..(seconds * RATE as f32) as usize).map(|_| next()).collect()
}

/// 30 s with a quiet tap at 5 s and a loud one at 21 s.
fn half_a_minute() -> Vec<f32> {
    let mut sound = vec![0.0f32; 30 * RATE as usize];
    for (from, gain) in [(5.0, 0.3), (21.0, 1.0)] {
        let at = (from * RATE as f32) as usize;
        for (x, y) in sound[at..].iter_mut().zip(tap(1.0)) {
            *x += gain * y;
        }
    }
    sound
}

fn window(size: [f32; 2]) -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]))
}

/// The window at the WAV tab with a recording's path in it, and a folder of phrases with nothing in it.
struct Page {
    h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    _ends: Ends,
    dir: Dir,
}

impl Page {
    fn at(size: [f32; 2], tag: &str, file: &str, sound: &[f32], synth: Option<FakeSynth>) -> Self {
        let dir = Dir::new(&format!("play-this-sound-{tag}"));
        std::fs::create_dir_all(dir.0.join("phrases")).unwrap();
        let path = dir.0.join(file);
        wav::write_mono(&path, sound, RATE).unwrap();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: synth, ..Default::default() });
        let library = PresetLibrary::new(dir.0.join("presets"));
        let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), library.clone(), Arc::new(AudioHub::new()));
        let of_window = engine.clone();
        let mut h = Harness::builder()
            .with_size((size[0], size[1]))
            .with_pixels_per_point(1.0)
            .wgpu()
            .build_eframe(move |cc| Ps3300App::new(None, cc, of_window, library, 3300, true).with_stage_server(server));
        let mut status = engine.status();
        status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
        status.midi_enabled = true;
        h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
        h.run_steps(SETTLE);
        h.state_mut().test_reference_path(&path);
        h.run_steps(SETTLE);
        Self { h, _ends: Ends(engine.clone()), engine, dir }
    }

    /// Open on this page, with the recording chosen.
    fn open(tag: &str, file: &str, sound: &[f32]) -> Self {
        let mut p = Self::at(DEFAULT_WINDOW, tag, file, sound, None);
        p.press("Play it from the keys");
        p
    }

    /// Open with an answer on it, and nothing fitted.
    fn answered(size: [f32; 2], tag: &str, kept: Kept) -> Self {
        let mut p = Self::at(size, tag, "Glass tap.wav", &tap(0.1), None);
        p.press("Play it from the keys");
        p.keys_mut().stands = Stands::Ready(kept.into());
        p.h.run_steps(SETTLE);
        p
    }

    /// Open with the answer to a tap that is kept, as the fit left it.
    fn tapped(tag: &str) -> Self {
        let mut p = Self::open(tag, "Glass tap.wav", &tap(0.4));
        p.press("Start");
        p.answer();
        p
    }

    /// Open on half a minute that was refused, with its loudest part on offer.
    fn too_long(tag: &str) -> Self {
        let mut p = Self::open(tag, "take.wav", &half_a_minute());
        p.press("Start");
        p.until("the refusal", |p| p.keys().long.is_some());
        p
    }

    /// Record something else under the same name.
    fn write_over(&self, sound: &[f32]) {
        wav::write_mono(Path::new(&self.keys().path), sound, RATE).unwrap();
    }

    /// Wait for what the fit came to. Gives the names it kept.
    fn answer(&mut self) -> Vec<String> {
        self.until("the answer", |p| !matches!(p.keys().stands, Stands::Listens(_)));
        match &self.keys().stands {
            Stands::Ready(kept) => kept.ways.iter().map(|w| w.name.clone()).collect(),
            _ => panic!("nothing was kept: {}", self.keys().problem),
        }
    }

    /// Wait for what the weave came to. Gives the name it is kept under, if it is.
    fn breath(&mut self) -> Option<String> {
        self.until("the breath", |p| !matches!(p.keys().breath, Breath::Weaves(_)));
        if let Breath::There(woven) = &self.keys().breath { Some(woven.name.clone()) } else { None }
    }

    /// Every file of the folder of phrases with what is in it.
    fn written(&self) -> Vec<(String, Vec<u8>)> {
        let dir = self.dir.0.join("phrases");
        files(&dir).into_iter().map(|name| (name.clone(), std::fs::read(dir.join(name)).unwrap())).collect()
    }

    fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(SETTLE);
    }

    fn says(&self, words: &str) -> bool {
        self.h.query_all_by_label_contains(words).next().is_some()
    }

    fn keys(&self) -> &Keys {
        &self.h.state().lab.finder.reference.keys
    }

    fn keys_mut(&mut self) -> &mut Keys {
        &mut self.h.state_mut().lab.finder.reference.keys
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let until = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(Instant::now() < until, "{what}: {}", self.keys().problem);
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        self.h.run_steps(SETTLE);
    }

    /// The files in the folder of phrases, half-written ones too.
    fn kept(&self) -> Vec<String> {
        files(&self.dir.0.join("phrases"))
    }

    /// Press what starts a fit or a weave, `meanwhile` with it held at its start, then let it go on to its
    /// end. Gives what became of the page.
    fn while_it_works<T>(mut self, start: &str, meanwhile: impl FnOnce(Self) -> T) -> T {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        self.keys_mut().gate = Some(gate.clone());
        self.press(start);
        assert!(self.says(if start == BREATHE { "Adding a breath" } else { "Listening to it" }), "{}", self.keys().problem);
        let left = meanwhile(self);
        // Its thread has the other one until it ends.
        assert_eq!(Arc::strong_count(&gate), 2);
        drop(held);
        let until = Instant::now() + PATIENCE;
        while Arc::strong_count(&gate) > 1 {
            assert!(Instant::now() < until, "it goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
        left
    }
}

fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// From a recording to the page that plays it, by the buttons alone and in silence.
#[test]
fn a_tap_gives_three_ways_and_play_it_opens_one_on_the_page_that_plays_it() {
    let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    let mut p = Page::at(DEFAULT_WINDOW, "tap", "glass tap.wav", &tap(0.4), Some(synth.clone()));
    p.press("Play it from the keys");
    assert_eq!(p.keys().name, "glass tap", "the file's own name");
    let sent = p.engine.status().messages_sent;
    let mut p = p.while_it_works("Start", |p| p);
    let names = p.answer();
    assert_eq!((names.len(), names[0].as_str()), (3, "glass tap struck"));
    assert_eq!(p.h.query_all_by_label("Play it").count(), 3);
    assert!(p.says("each dying away at its own speed"));
    assert_eq!(p.kept().len(), 4, "the three and the one to compare: {:?}", p.kept());
    // A performance that plays one names the recording. Seen failing with the page telling nobody.
    let server = p.h.state().guard_server.clone().unwrap();
    let plays = serde_json::json!({ "name": "tap", "phrase": { "name": names[0] } });
    let files = ps3300_core::policy::Files { phrases: server.phrases(), ..Default::default() };
    let plays = ps3300_core::policy::Policy::from_json_with_files(&plays, files).unwrap();
    assert_eq!(server.take_of(Some(&plays), &HardwarePatch::default()), Some(p.dir.0.join("glass tap.wav")));

    p.h.query_all_by_label("Play it").next().unwrap().click();
    p.h.run_steps(SETTLE);
    assert_eq!(p.h.state().stage_switch.sentence(), Some("glass tap struck"));
    assert!(p.h.state().start.open && p.says("glass tap struck"), "its page is open");
    assert!(p.h.query_all_by_label(TAB).next().is_some(), "the answer sends a player to {TAB:?}, and no tab has that name");
    assert!(p.engine.policy_status().is_none());
    assert_eq!(p.engine.status().messages_sent, sent, "something went to the synth");
    assert!(synth.received().iter().all(|m| m[0] & 0xf0 != 0x90), "it sounded");
}

#[test]
fn a_name_in_use_is_said_before_a_fit_and_the_next_free_one_is_offered() {
    let mut p = Page::at(DEFAULT_WINDOW, "name", "tap.wav", &tap(0.4), None);
    // One of the names a set would take is enough.
    std::fs::write(p.dir.0.join("phrases/tap voiced.phrase.json"), "").unwrap();
    p.press("Play it from the keys");
    assert_eq!(p.keys().name, "tap 2");
    // A fit that started would stand here: it refuses the name too, and the page would soon ask again.
    let gate = Arc::new(Mutex::new(()));
    let held = gate.lock().unwrap();
    p.keys_mut().gate = Some(gate.clone());
    for (name, why) in [("tap", "There is a sound called “tap” already."), ("", "Give it a name."), ("no!", "A name takes up to 31 letters")] {
        p.keys_mut().name = name.into();
        p.h.run_steps(SETTLE);
        assert!(p.says(why), "{name:?}");
        p.press("Start");
        assert!(matches!(p.keys().stands, Stands::Asks), "{name:?} started a fit");
    }
    drop(held);
    assert_eq!(p.kept(), ["tap voiced.phrase.json"]);
}

/// A fit and a weave alike: closed by its own buttons, by another tab or page of Sound Lab, by Stage, and
/// with the whole app.
#[test]
fn work_whose_page_is_closed_leaves_no_file() {
    let mut left = Vec::new();
    for (start, before) in [("Start", 0), (BREATHE, 4)] {
        let ways = ["Close Find", "Describe", "Sound Lab", "Back to the recording", "Cancel", "Stage", "the app"];
        for how in ways.into_iter().chain((start == BREATHE).then_some("Make it again under another name")) {
            let p = if start == BREATHE { Page::tapped("closed") } else { Page::open("closed", "tap.wav", &tap(0.4)) };
            assert_eq!(p.kept().len(), before);
            let ((h, dir), log) = p.while_it_works(start, |mut p| {
                logged(move || {
                    match how {
                        "the app" => {}
                        "Stage" => {
                            p.h.state_mut().stage = true;
                            p.h.run_steps(SETTLE);
                        }
                        button => p.press(button),
                    }
                    let Page { h, engine: _engine, _ends, dir } = p;
                    ((how != "the app").then_some(h), dir)
                })
            });
            let said = log.lines().filter(|l| l.contains("was ended before it")).count();
            if said != 1 {
                left.push(format!("{start}, {how}: {said} lines in the log say it was ended"));
            }
            let files = files(&dir.0.join("phrases")).len();
            let rests = h.is_none_or(|h| {
                let keys = &h.state().lab.finder.reference.keys;
                !matches!(keys.stands, Stands::Listens(_)) && matches!(keys.breath, Breath::None)
            });
            if files != before || !rests {
                left.push(format!("{start}, {how}: {files} files, and the page {}", if rests { "rests" } else { "goes on" }));
            }
        }
    }
    assert!(left.is_empty(), "{left:#?}");
}

/// The tap's strike with the breath under it is one press away, and then hearing it is the one thing to
/// do. What was kept stays as it was.
#[test]
fn make_it_breathe_gives_the_strike_a_breath_and_hear_it_stands_out() {
    let p = Page::tapped("breathe");
    let before = p.written();
    let sent = p.engine.status().messages_sent;
    assert_eq!(p.h.query_all_by_label("Play it").count(), 3);
    assert!(p.h.query_by_label("Hear it").is_none());
    let mut p = p.while_it_works(BREATHE, |p| p);
    assert_eq!(p.breath().as_deref(), Some("Glass tap woven"), "{}", p.keys().problem);
    let after = p.written();
    assert_eq!(after.len(), before.len() + 1, "{:?}", p.kept());
    assert!(before.iter().all(|file| after.contains(file)), "a kept sound was changed");

    let hear = p.h.get_by_label("Hear it").rect();
    assert!(p.h.query_all_by_label("Play it").all(|play| hear.bottom() < play.rect().top()), "it is not the first");
    assert!(p.says("Glass tap woven") && p.says("Your sound's strike, then a breath for as long as you hold the key."));
    assert!(p.h.query_by_label(BREATHE).is_none() && !p.says("Press Hear it there"), "more than one thing to do next");
    assert_eq!(p.engine.status().messages_sent, sent, "something went to the synth");

    // On the page it opens nothing of the last sound is left, and what is in the way is said there once.
    p.h.state_mut().stage_switch.turn_sentence(PhraseControls { speed: 0.5, ..Default::default() });
    p.h.state_mut().stage_switch.choose_movement(Some("Rising hum")).unwrap();
    p.press("Hear it");
    let switch = &p.h.state().stage_switch;
    assert_eq!((switch.sentence(), switch.sentence_dials(), switch.movement()), (Some("Glass tap woven"), PhraseControls::default(), None));
    let why = p.h.state().stage_switch.sentence_ready(false).unwrap_err().why;
    assert!(p.h.state().start.open);
    assert_eq!(p.h.query_all_by_label_contains(&why).count(), 1, "{why}");
}

/// A woven one that is there, made meanwhile for an assistant that was asked, is the one the button plays.
#[test]
fn a_breath_that_is_there_already_is_played_and_no_second_one_is_made() {
    let mut p = Page::tapped("there");
    let store = Store::new(p.dir.0.join("phrases"));
    played_sound::weave_kept(&store, "Glass tap", weave::BREATH, &Halt::default()).unwrap();
    let before = p.written();
    p.press(BREATHE);
    assert_eq!(p.breath().as_deref(), Some("Glass tap woven"), "{}", p.keys().problem);
    assert_eq!(p.h.state().stage_switch.sentence(), Some("Glass tap woven"));
    assert!(p.h.state().start.open, "it was not asked to play");
    assert_eq!(p.written(), before);
}

/// Another recording takes the answer away, and what was kept stays. The tap gets its breath where a kept
/// sound is played, and nothing is fitted a second time for it.
#[test]
fn a_tap_whose_answer_is_gone_gets_its_breath_where_it_is_played() {
    let mut p = Page::tapped("gone");
    let before = p.written();
    let [tap, door] = ["Glass tap.wav", "door.wav"].map(|file| p.dir.0.join(file));
    wav::write_mono(&door, &hiss(0.3), RATE).unwrap();
    for path in [door, tap] {
        p.press("Back to the recording");
        p.h.state_mut().test_reference_path(&path);
        p.h.run_steps(SETTLE);
        p.press("Play it from the keys");
    }
    assert!(matches!(p.keys().stands, Stands::Asks) && p.h.query_by_label(BREATHE).is_none(), "the answer is still there");

    for label in ["Start here", "Transform", TAB, "Glass tap", BREATHE] {
        p.press(label);
    }
    p.until("it breathes", |p| p.h.state().stage_switch.sentence() == Some("Glass tap woven"));
    let after = p.written();
    assert_eq!(after.len(), before.len() + 1, "{:?}", p.kept());
    assert!(before.iter().all(|file| after.contains(file)), "a kept sound was changed");
    assert!(p.says("Your sound's strike, then a breath for as long as you hold the key"));
    assert!(p.h.query_by_label("woven").is_some() && p.h.query_by_label(BREATHE).is_none(), "it is one of its ways now");
}

/// The breath goes under a strike. A sound without one is not offered it, and nothing is said of it.
#[test]
fn only_a_struck_way_is_offered_a_breath() {
    let p = Page::answered(DEFAULT_WINDOW, "struck", made());
    let (breathe, struck) = (p.h.get_by_label(BREATHE).rect(), p.h.get_by_label("Glass tap struck").rect());
    assert!((breathe.center().y - struck.center().y).abs() < 4.0, "it stands at {breathe:?}, and the strike at {struck:?}");
    let mut kept = made();
    kept.ways.retain(|way| way.kind != Kind::Struck);
    kept.not_made.push((Kind::Struck, "it has no pitch".into()));
    let p = Page::answered(DEFAULT_WINDOW, "not-struck", kept);
    assert!(p.says("Glass tap breathed"));
    assert!(p.h.query_by_label(BREATHE).is_none() && !p.says("a breath") && p.h.query_by_label("Hear it").is_none());
}

/// Each says what to do, at the top, where it is seen in the least window. The button stays.
#[test]
fn a_breath_that_was_refused_says_what_to_do() {
    let tapped = Page::tapped("refused-breath");
    let kept = Store::new(tapped.dir.0.join("phrases"));
    let struck = kept.load("Glass tap struck").unwrap().unwrap();
    let refused = |spoil: &dyn Fn(&Path)| {
        let mut p = Page::answered(MIN_WINDOW, "refusals", made());
        let dir = p.dir.0.join("phrases");
        Store::new(dir.clone()).save_new("Glass tap struck", struck.file()).unwrap();
        spoil(&dir);
        let before = p.written();
        p.press(BREATHE);
        assert_eq!(p.breath(), None);
        assert_eq!(p.written(), before, "a kept file was changed");
        let said = p.keys().problem.clone();
        assert!(window(MIN_WINDOW).contains_rect(p.h.get_by_label(&said).rect()), "{said}");
        assert!(p.h.query_by_label(BREATHE).is_some() && !p.h.state().start.open, "{said}");
        said
    };
    let gone = refused(&|dir| std::fs::remove_file(dir.join("Glass tap struck.phrase.json")).unwrap());
    assert_eq!(gone, "The sound “Glass tap struck” is not there any more. Make it again under another name.");
    let damaged = refused(&|dir| std::fs::write(dir.join("Glass tap woven.phrase.json"), "{").unwrap());
    assert_eq!(damaged, "There is a sound called “Glass tap woven” already, and the app cannot read it. Make it again under another name.");
}

/// The path is the same when a file is cut or recorded again, so the page goes by the file.
#[test]
fn a_file_written_over_is_asked_about_as_a_new_one() {
    let mut p = Page::too_long("over");
    p.write_over(&tap(0.4));
    p.press("Back to the recording");
    p.press("Play it from the keys");
    assert!(!p.says("Use this part"), "the part of a recording that is gone");
    p.press("Start");
    assert_eq!(p.answer().len(), 3);
}

/// The same with the page left open: the part that was marked is not one of the new recording.
#[test]
fn a_part_that_was_marked_is_not_taken_from_a_file_written_over() {
    let mut p = Page::too_long("over-open");
    p.write_over(&tap(0.4));
    p.press("Use this part");
    assert_eq!(p.answer().len(), 3);
}

#[test]
fn a_file_that_is_no_wav_and_one_that_is_gone_are_refused_in_words() {
    let mut p = Page::open("no-wav", "song.wav", &tap(0.1));
    let path = p.dir.0.join("song.wav");
    std::fs::write(&path, "an MP3 by another name").unwrap();
    p.press("Start");
    p.until("the refusal", |p| !p.keys().problem.is_empty());
    let no_wav = p.keys().problem.clone();
    std::fs::remove_file(&path).unwrap();
    p.press("Start");
    p.until("the refusal", |p| !p.keys().problem.is_empty());
    assert_eq!(
        [no_wav.as_str(), p.keys().problem.as_str()],
        ["The app cannot read this file. Save it again as a WAV of 16, 24 or 32 bits, up to 256 MB.", "The file is not there any more. Go back and choose the recording again."]
    );
}

/// The page it starts from says so, for a recording its own match can do nothing with.
#[test]
fn a_recording_with_no_pitch_is_sent_on_to_the_keys() {
    let mut p = Page::at(DEFAULT_WINDOW, "hiss", "door.wav", &hiss(1.0), None);
    p.press("Analyze path");
    p.until("the analysis", |p| p.h.state().lab.finder.reference.error.is_some());
    assert!(p.says("No steady pitch to match here. Play it from the keys takes any sound."));
}

/// The page speaks of the sound with the dials at rest and no movement on it, so those of the last one
/// do not stay.
#[test]
fn play_it_puts_the_dials_and_the_movement_at_rest() {
    let mut p = Page::answered(DEFAULT_WINDOW, "dials", made());
    p.h.state_mut().stage_switch.turn_sentence(PhraseControls { speed: 0.5, breath_db: 6.0, ..Default::default() });
    p.h.state_mut().stage_switch.choose_movement(Some("Rising hum")).unwrap();
    p.h.query_all_by_label("Play it").next().unwrap().click();
    p.h.run_steps(SETTLE);
    let switch = &p.h.state().stage_switch;
    assert_eq!((switch.sentence(), switch.sentence_dials(), switch.movement()), (Some("Glass tap struck"), PhraseControls::default(), None));
}

/// No key plays it from this page. It says where one does and under which name, and promises nothing
/// the sound does not do.
#[test]
fn the_answer_says_what_is_kept_where_and_what_a_key_will_do() {
    let mut wrong = Vec::new();
    let mut page = |what: &str, kept: Kept, says: &[&str], not: &[&str]| {
        let p = Page::answered(DEFAULT_WINDOW, "words", kept);
        wrong.extend(says.iter().filter(|w| !p.says(w)).map(|w| format!("{what} does not say {w:?}")));
        wrong.extend(not.iter().filter(|w| p.says(w)).map(|w| format!("{what} says {w:?}")));
    };
    let names = ["Glass tap struck", "Glass tap voiced", "Glass tap breathed", "Glass tap still", TAB];
    page("a sound that rings", made(), &names, &["own pitch", "Nothing has sounded", "Listen to it again"]);
    page("a sound that rings", made(), &["Press Hear it there, then tap a key", "dying away", "Make it again under another name"], &["hold a key"]);
    let mut held = made();
    held.heard.rings = false;
    held.ways.iter_mut().for_each(|w| w.rings = false);
    page("a sound that is held", held, &["Press Hear it there, then hold a key"], &["dying away", "tap a key", "Tap a key"]);
    let mut pitched = made();
    pitched.heard.pitch_hz = Some(523.0);
    page("a sound with a pitch", pitched, &["C4 plays it at its own pitch.", "C4 plays it as recorded."], &[]);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn making_it_again_asks_under_the_next_free_name() {
    let mut p = Page::answered(DEFAULT_WINDOW, "again", made());
    std::fs::write(p.dir.0.join("phrases/Glass tap struck.phrase.json"), "").unwrap();
    p.press("Make it again under another name");
    assert!(p.says("Start") && matches!(p.keys().stands, Stands::Asks));
    assert_eq!(p.keys().name, "Glass tap 2");
}

/// The end of the answer can be out of sight at the least window, and there the button would look dead.
#[test]
fn a_play_it_that_was_refused_is_said_where_it_is_seen() {
    let mut p = Page::answered(MIN_WINDOW, "refused", made());
    p.keys_mut().say("the synth is busy with a job");
    p.h.run_steps(SETTLE);
    let said = p.h.get_by_label("The synth is busy with a job.").rect();
    assert!(window(MIN_WINDOW).contains_rect(said), "{said:?}");
}

#[test]
fn a_silent_file_is_refused_in_words() {
    let mut p = Page::open("silent", "nothing.wav", &vec![0.0; RATE as usize]);
    p.press("Start");
    p.until("the refusal", |p| !p.keys().problem.is_empty());
    assert!(p.says("Nothing sounds in the recording."), "{}", p.keys().problem);
    assert_eq!(p.kept(), Vec::<String>::new());
}

/// Its loudest 4 s are marked on its level, and taken only when the player says so.
#[test]
fn a_30_s_file_is_refused_in_words_and_its_loudest_part_is_offered() {
    let p = Page::too_long("long");
    assert!(p.says("This recording is 30.0 s long. The app takes 4 s of it at most."));
    let from = p.keys().long.as_ref().unwrap().loudest_from_s;
    assert!((18.0..=21.0).contains(&from), "from {from}");
    assert!(p.says(&format!("The loudest 4 s run from {from:.1} to {:.1} s.", from + 4.0)));
    assert_eq!(p.kept(), Vec::<String>::new());
    let mut p = p.while_it_works("Use this part", |mut p| {
        p.press("Cancel");
        p
    });
    assert!(p.says("Stopped. Nothing was kept."));
    assert_eq!(p.kept(), Vec::<String>::new());
    // No more than a minute is read, so past it the page says which minute it speaks of.
    p.keys_mut().long.as_mut().unwrap().seconds = f64::from(MAX_READ_S);
    p.h.run_steps(SETTLE);
    assert!(p.says("This recording is a minute or longer.") && p.says("The loudest 4 s of its first minute run from"));
}

#[test]
fn a_name_comes_from_the_file_and_fits() {
    for (path, name) in [
        ("/a/Glass tap.wav", "Glass tap"),
        ("/a/caf\u{e9}  (take 2).wav", "caf take 2"),
        ("/a/\u{9418}.wav", "Sound"),
        ("/a/a recording with a very long name of its own.wav", "a recording with a very long na"),
    ] {
        assert_eq!(proposed(path, None), name);
        assert_eq!(ps3300_core::phrase::check_name(&format!("{name} breathed")), Ok(()));
    }
}

#[test]
fn how_near_a_way_comes_is_said_in_three_steps() {
    let said = [2.8, 7.7, 14.5].map(nearness);
    assert!(said[0].contains("close") && said[1].contains("differences") && said[2].contains("rough"), "{said:?}");
}

fn way(kind: Kind, all: f64) -> KeptWay {
    let error = ErrorDb { all, attack: all, body: all, movement: all, release: all };
    KeptWay { kind, name: format!("Glass tap {}", kind.name()), error, key: 60, rings: true }
}

fn made() -> Kept {
    Kept {
        heard: Heard { from_s: 0.0, seconds: 0.4, attack_ms: 10.0, release_ms: 380.0, rings: true, movement: None, pitch_hz: None },
        starts_at_s: 0.0,
        ways: vec![way(Kind::Struck, 2.8), way(Kind::Voiced, 7.7), way(Kind::Breathed, 12.0)],
        still: Some(way(Kind::Still, 14.5)),
        woven: None,
        not_made: Vec::new(),
        made_by: Vec::new(),
    }
}

fn long() -> TooLong {
    let level = (0..200).map(|i| if (140..160).contains(&i) { 1.0 - (i - 140) as f32 / 25.0 } else { 0.08 + 0.05 * (i as f32 * 0.7).sin() });
    TooLong { seconds: 30.0, loudest_from_s: 20.6, level: level.collect() }
}

/// The page works on a file, so nothing under the panels says what may change on them. The room has the
/// page's three steps, all of them inside it, with the one it is at in color.
#[test]
fn the_steps_stand_under_the_panels_in_place_of_what_may_change_on_them() {
    for (size, tail) in [(DEFAULT_WINDOW, ""), (MIN_WINDOW, "-min")] {
        let mut p = Page::at(size, &format!("steps{tail}"), "Glass tap.wav", &tap(0.1), None);
        for at in [None, Some(0), Some(2)] {
            if at == Some(0) {
                p.press("Play it from the keys");
                assert!(p.says("up to three ways"));
            } else if at == Some(2) {
                p.keys_mut().stands = Stands::Ready(made().into());
                p.h.run_steps(SETTLE);
            }
            let texts: Vec<_> = p.h.output().shapes.iter().filter_map(|s| {
                let egui::Shape::Text(t) = &s.shape else { return None };
                Some((t.galley.text().to_owned(), t.galley.job.sections[0].format.color, t.visual_bounding_rect()))
            }).collect();
            let panels = texts.iter().any(|(text, ..)| ["Available", "Protected"].contains(&text.as_str()));
            assert_eq!(panels, at.is_none(), "{size:?} {at:?}");
            for (i, (name, says)) in STEPS.into_iter().enumerate() {
                let title = texts.iter().find(|(text, ..)| *text == format!("{}   {name}", i + 1));
                assert_eq!(title.is_some(), at.is_some(), "{size:?} {at:?}: {name}");
                let Some((_, ink, _)) = title else { continue };
                assert_eq!(*ink == VFD_CYAN, at == Some(i), "{size:?} {at:?}: {name}");
                let (_, _, rect) = texts.iter().find(|(text, ..)| text == says).expect(says);
                assert!(window(size).contains_rect(*rect), "{size:?}: {name} at {rect:?}");
            }
        }
    }
}

/// The buttons that go on and the last line of an answer are inside the window at its least size, with
/// no scrolling.
#[test]
fn the_page_asking_answering_and_with_a_long_file_at_both_sizes() {
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(DEFAULT_WINDOW, ""), (MIN_WINDOW, "_min")] {
        for (state, press) in [("asks", "Start"), ("ready", BREATHE), ("woven", "Hear it"), ("long", "Use this part")] {
            let last = if ["ready", "woven"].contains(&state) { "Glass tap still is one steady tone color, to compare." } else { press };
            let mut p = Page::at(size, &format!("picture-{state}{tail}"), "Glass tap.wav", &tap(0.1), None);
            p.press("Play it from the keys");
            match state {
                "ready" => p.keys_mut().stands = Stands::Ready(made().into()),
                "woven" => {
                    p.keys_mut().stands = Stands::Ready(made().into());
                    let says = "Your sound's strike, then a breath for as long as you hold the key".into();
                    p.keys_mut().breath = Breath::There(Woven { name: "Glass tap woven".into(), says, made_before: false });
                }
                "long" => p.keys_mut().long = Some(long()),
                _ => {}
            }
            p.h.remove_cursor();
            p.h.run_steps(SETTLE);
            p.h.snapshot(format!("play_this_sound_{state}{tail}"));
            snapshots.extend(p.h.take_snapshot_results());
            assert!(p.says(last), "{state}{tail} does not say {last:?}");
            for label in [press, last, "Play it", "Make it again under another name"] {
                for seen in p.h.query_all_by_label(label) {
                    assert!(window(size).contains_rect(seen.rect()), "{state}{tail}: {label} at {:?}", seen.rect());
                }
            }
        }
    }
}
