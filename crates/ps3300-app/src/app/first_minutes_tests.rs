//! `docs/first-five-minutes.md`, walked by clicks over a fake synth: from the first look at the window
//! to a second start of the app. Then Make it breathe in `docs/find-a-sound.md`, the first page it leads to.
//!
//! The page prints in bold what a person presses and in quotes what the window says. The walk takes
//! those words from the page, in its order. So it fails when a button gets another name, when one is
//! shut or not there as its turn comes, and when the page leaves a step out. What a step says after
//! "If" is for when something is wrong: every word there has to stand in the app's source, and the
//! likeliest is tried.
//!
//! A fake synth makes no sound. What stands in for hearing is the run: whether it speaks, on which key
//! and with which dials. For Make it breathe it is what the synth is sent.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::Role as Input;
use ps3300_core::cc::mixer;
use ps3300_core::phrase::{LivePhrase, PhraseControls};
use ps3300_core::settings;
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};
use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::activity::{AgentNotes, OwnRuns};
use crate::app::saved_speech::own::Own;
use crate::app::saved_speech::tests::own::hum;
use crate::app::heard_return::tests::listen_to;
use crate::app::stage::tests::window::{Dir, Ends, feed, wait_until};

mod own_sound;

const PAGE: &str = include_str!("../../../../docs/first-five-minutes.md");
const STEPS: usize = 7;
/// The page that has Make it breathe.
const SOUNDS: &str = include_str!("../../../../docs/find-a-sound.md");
const PATIENCE: Duration = Duration::from_secs(20);
/// Frames until a page has its size and its words.
const SETTLE: usize = 8;
/// The second C from the left of the synth's 49 keys, which begin on a C.
const SECOND_C: u8 = ps3300_core::cc::NOTE_MIN + 12;

/// A word of the window that the page shows.
#[derive(Debug, Clone, PartialEq)]
enum Word {
    /// In bold: something to press.
    Bold(String),
    /// In quotes: what the window says, or a name to type.
    Said(String),
}

/// The words `text` shows, in their order.
fn words(text: &str) -> VecDeque<Word> {
    let mut found = VecDeque::new();
    let mut rest = text;
    while let Some(at) = rest.find(['*', '"']) {
        let mark = if rest[at..].starts_with("**") { "**" } else { &rest[at..=at] };
        let (word, after) = rest[at + mark.len()..].split_once(mark).expect("the page opens a mark that it does not close");
        let word = word.split_whitespace().collect::<Vec<_>>().join(" ");
        match mark {
            "**" => found.push_back(Word::Bold(word)),
            "\"" => found.push_back(Word::Said(word)),
            _ => {}
        }
        rest = after;
    }
    found
}

/// What `page` has under `heading`: what to do, and what to do when something is wrong.
fn part(page: &'static str, heading: &str) -> [&'static str; 2] {
    let (_, from) = page.split_once(&format!("\n{heading}")).unwrap_or_else(|| panic!("the page has no {heading:?}"));
    let text = from.split("\n## ").next().unwrap();
    let (walk, wrong) = text.split_once("\nIf ").unwrap_or((text, ""));
    [walk, wrong]
}

/// Step `n` of the page.
fn step(n: usize) -> [&'static str; 2] {
    part(PAGE, &format!("## {n}. "))
}

fn make_it_breathe() -> [&'static str; 2] {
    part(SOUNDS, "### Make it breathe\n")
}

/// What a key that was held had the synth do.
#[derive(Debug)]
struct Held {
    /// How often the sound was struck.
    strikes: u64,
    /// The notes CENTER and RIGHT played.
    center: Vec<u8>,
    right: Vec<u8>,
    /// How far LEFT's pitch went from where it stood, in steps of COARSE, and whether it was back there
    /// before the key came up.
    bent: u8,
    back: bool,
    /// How loud RIGHT was then, which plays the breath.
    breath: u8,
}

/// The app at its opening size over the folder `dir`, on a synth that is on.
struct Walk {
    /// First, so that a check that fails ends the run before the window goes. The window waits for a
    /// kept performance's run as it is dropped, and only its close ends that one.
    _ends: Ends,
    h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    synth: FakeSynth,
    /// What is left of the step's words.
    words: VecDeque<Word>,
    _return: Unplugs,
}

/// The synth's sound stops coming in with the walk.
struct Unplugs(Arc<AtomicBool>);

impl Drop for Unplugs {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Walk {
    /// `heard` says whether the synth's sound reaches the computer.
    fn start(dir: &Dir, synth: &FakeSynth, heard: bool) -> Self {
        std::fs::create_dir_all(&dir.0).unwrap();
        let config = EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() };
        let engine = Engine::start(config);
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let sound = Unplugs(Arc::new(AtomicBool::new(false)));
        if heard {
            listen_to(&hub, "Test Synth", 0, synth, [0.1; 3], &sound.0);
        }
        let library = || PresetLibrary::new(dir.0.join("presets"));
        let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), library(), hub).window_session();
        let (e, lib, [w, h]) = (engine.clone(), library(), DEFAULT_WINDOW);
        let mut h = Harness::builder()
            .with_size((w, h))
            .with_pixels_per_point(1.0)
            .wgpu()
            .build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true).with_stage_server(server));
        // Whether part of a sentence came late is this Mac's doing. A line of it would be in the pictures,
        // and would move the dials between a look at them and a drag.
        h.state_mut().start.on_a_calm_mac = true;
        let ends = Ends(engine.clone());
        assert!(wait_until(|| engine.status().mode_detected && engine.has_edit_buffer(), PATIENCE.as_millis() as u64));
        h.run_steps(SETTLE);
        Self { h, engine, synth: synth.clone(), words: VecDeque::new(), _ends: ends, _return: sound }
    }

    /// The app is quit as a person quits it.
    fn quit(mut self) {
        assert!(self.words.is_empty(), "the page shows more in this step: {:?}", self.words);
        eframe::App::on_exit(self.h.state_mut(), None);
    }

    /// On to step `n`, with every word of the one before used.
    fn step(&mut self, n: usize) {
        assert!(self.words.is_empty(), "the page shows more in the step before {n}: {:?}", self.words);
        self.words = words(step(n)[0]);
    }

    /// The next word the page shows is `label`, in bold.
    fn bold(&mut self, label: &str) {
        assert_eq!(self.words.pop_front(), Some(Word::Bold(label.into())), "the page's next word");
    }

    /// The next word the page shows is `text`, in quotes.
    fn quoted(&mut self, text: &str) {
        assert_eq!(self.words.pop_front(), Some(Word::Said(text.into())), "the page's next word");
    }

    /// The page says to press `label`.
    fn press(&mut self, label: &str) {
        self.bold(label);
        self.click(label);
    }

    /// The page says that the window says `text`, and it comes to say so.
    fn says(&mut self, text: &str) {
        self.quoted(text);
        self.until(text, |w| w.draws(text));
    }

    /// `label` is there once and open, and gets a click.
    fn click(&mut self, label: &str) {
        let node = self.h.get_by_label(label);
        assert!(!node.accesskit_node().is_disabled(), "{label} is shut");
        node.click();
        self.h.run_steps(SETTLE);
    }

    /// Whether the window draws `text` where a person can see it.
    fn draws(&self, text: &str) -> bool {
        fn holds(shape: &egui::Shape, clip: Rect, text: &str) -> bool {
            match shape {
                egui::Shape::Vec(all) => all.iter().any(|s| holds(s, clip, text)),
                egui::Shape::Text(t) => t.galley.text().contains(text) && clip.contains(t.visual_bounding_rect().center()),
                _ => false,
            }
        }
        self.h.output().shapes.iter().any(|s| holds(&s.shape, s.clip_rect, text))
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let end = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(Instant::now() < end, "{what}: {:?}, {:?}", self.h.state().stage_switch.problem(), self.live());
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn live(&self) -> Option<LivePhrase> {
        self.engine.policy_status().and_then(|p| p.phrase)
    }

    /// Until the run has begun a sound of its own. A short one can be over before the window is looked at
    /// again, so what it has started tells, and not whether it plays now.
    fn begins(&mut self, what: &str) {
        self.until(what, |w| w.live().is_some_and(|l| l.phrases > 0));
    }

    /// A finger on `key` of the synth, held until the voice speaks on it.
    fn hold(&mut self, key: u8) {
        self.synth.play_key(key, true);
        self.until("the key speaks", |w| w.live().is_some_and(|l| l.playing && l.key == Some(key)));
    }

    /// The finger goes up, and it falls silent, a sound that rings at its end.
    fn lift(&mut self, key: u8) {
        self.synth.play_key(key, false);
        self.until("it is silent", |w| w.live().is_some_and(|l| !l.playing));
    }

    /// The finger presses `key` again and goes up at once, and the sentence stops there. It would go
    /// on to its own end by itself, so how far it came is what tells.
    fn lift_cuts(&mut self, key: u8) {
        self.lift(key);
        self.hold(key);
        self.synth.play_key(key, false);
        let mut came = 0.0;
        while let Some(l) = self.live().filter(|l| l.playing) {
            came = l.progress;
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(came < 0.9, "it went on to {came} of the sentence after the lift");
    }

    fn dials(&self) -> PhraseControls {
        self.h.state().stage_switch.sentence_dials()
    }

    /// `dial` dragged straight down, as far as a hand moves in one go.
    fn drag_down(&mut self, dial: &str) {
        self.drag(self.h.get_by_label(dial).rect().center(), Vec2::new(0.0, 150.0));
    }

    /// The mouse goes down at `at`, moves by `by` and comes up.
    fn drag(&mut self, at: Pos2, by: Vec2) {
        self.h.hover_at(at);
        self.h.step();
        self.h.drag_at(at);
        self.h.step();
        for part in [0.25, 0.5, 0.75, 1.0] {
            self.h.hover_at(at + by * part);
            self.h.step();
        }
        self.h.drop_at(at + by);
        self.h.run_steps(SETTLE);
    }

    /// Two clicks as quick as a person's. The harness lets 0.25 s pass with each frame, so both are in
    /// one.
    fn double_click(&mut self, dial: &str) {
        let pos = self.h.get_by_label(dial).rect().center();
        self.h.hover_at(pos);
        self.h.run_steps(SETTLE);
        for pressed in [true, false, true, false] {
            self.h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
        self.h.run_steps(SETTLE);
    }

    /// Type `name` into the field that asks for one.
    fn name(&mut self, name: &str) {
        self.h.get_by(|n| n.placeholder() == Some("Give it a name")).click();
        self.h.run_steps(SETTLE);
        self.h.event(egui::Event::Text(name.into()));
        self.h.run_steps(SETTLE);
    }

    /// The first half of step 5: the app records a tap, and Start here is there again after it.
    /// SHOW FILES opens the system's window, so it is only seen to be open for a press.
    fn record_a_tap(&mut self, dir: &Dir) {
        let hub = self.h.state().hub.clone();
        let _mic = feed(&hub, Input::Mic, tap(), RATE, Arc::new(AtomicBool::new(true)));
        // The app keeps its settings in a file, and a switch on Stage stays as it was put only with one.
        let presets = dir.0.join("presets");
        let reach = Reach { hub, open: Arc::new(|_, _| unreachable!()), list: Arc::new(Vec::new), presets: Arc::new(move |_| presets.clone()) };
        attach(&self.engine, SettingsHome::load(dir.0.join(settings::FILE_NAME), &settings::Flags::default(), reach));
        self.bold("Settings");
        self.bold("Set up");
        self.quoted("Microphone");
        self.bold("Done");
        for label in ["Talk / Stage", "SET UP", "MIC TRACK", "RECORD"] {
            self.press(label);
        }
        self.until("the take runs", |w| w.h.query_by_label("STOP RECORDING").is_some_and(|n| !n.accesskit_node().is_disabled()));
        std::thread::sleep(Duration::from_millis(300));
        self.bold("STOP REC");
        self.click("STOP RECORDING");
        self.bold("SHOW FILES");
        self.until("the take is kept", |w| w.h.query_by_label("SHOW FILES").is_some_and(|n| !n.accesskit_node().is_disabled()));
        let take = std::fs::read_dir(dir.0.join("recordings/sessions")).unwrap().next().unwrap().unwrap().path();
        for name in ["mic.wav", "synth.wav"] {
            self.quoted(name);
            assert!(take.join(name).is_file(), "{name}");
        }
        assert!(self.h.query_by_label("Create").is_none(), "Start here is not drawn on Stage");
        self.press("LEAVE STAGE");
        assert!(self.h.query_by_label("Create").is_some());
    }

    /// The second half, to the ways there are to play the tap. The path is typed where a person picks the
    /// file, as the dialog is the system's.
    fn ways(&mut self, dir: &Dir) {
        let file = dir.0.join("Glass.wav");
        ps3300_audio::wav::write_mono(&file, &tap(), RATE).unwrap();
        self.press("Create");
        self.press("Match a recording");
        self.bold("Choose WAV…");
        self.h.get_by_label("Reference WAV path").click();
        self.h.run_steps(SETTLE);
        self.h.event(egui::Event::Text(file.display().to_string()));
        self.h.run_steps(SETTLE);
        self.click("Analyze path");
        self.until("the file is read", |w| w.h.query_by_label("Play it from the keys").is_some());
        self.press("Play it from the keys");
        self.press("Start");
        // It says so while it works, which can be over before the next look.
        self.quoted("Listening to it");
        self.until("the ways are there", |w| w.h.query_all_by_label("Play it").next().is_some());
        assert!(self.live().is_none(), "nothing sounds yet");
    }

    /// And the press that chooses the nearest.
    fn make_a_sound(&mut self, dir: &Dir) -> String {
        self.ways(dir);
        self.bold("Play it");
        self.h.query_all_by_label("Play it").next().unwrap().click();
        self.h.run_steps(SETTLE);
        self.h.state().stage_switch.sentence().unwrap().to_owned()
    }

    /// The page says to press From a WAV… and choose `file`. The dialog is the system's, so the button is
    /// only seen to be open for a press, and the file goes where the dialog would send it.
    fn choose_a_wav(&mut self, file: &Path) {
        self.bold("From a WAV…");
        assert!(!self.h.get_by_label("From a WAV…").accesskit_node().is_disabled());
        let (chosen, dialog) = mpsc::channel();
        self.h.state_mut().start.saved.own = Own::Chooses(dialog);
        chosen.send(file.into()).unwrap();
    }

    /// A finger on `key` for `long`, and up again. Gives what the synth was sent for it.
    fn held(&mut self, key: u8, long: Duration) -> Held {
        let on_the_synth = |w: &Self, target, cc| w.synth.edit_buffer().unwrap().cc(target, cc).unwrap();
        let coarse = |w: &Self| on_the_synth(w, CcTarget::Panel(0), pn::SG_COARSE);
        let struck = |w: &Self| w.live().unwrap().phrases;
        let (at_rest, before, from) = (coarse(self), struck(self), Instant::now());
        self.hold(key);
        self.until("the key was held", |_| from.elapsed() > long);
        let (strikes, back, breath) = (struck(self) - before, coarse(self) == at_rest, on_the_synth(self, CcTarget::Mixer, mixer::CH_VOLUME[2]));
        let sent: Vec<Vec<u8>> = self.synth.received_timed().into_iter().filter(|(at, _)| *at >= from).map(|(_, m)| m).collect();
        self.lift(key);
        let notes = |panel: u8| sent.iter().filter(|m| m[0] == 0x90 | panel && m[2] > 0).map(|m| m[1]).collect();
        let bent = sent.iter().filter(|m| m[..2] == [0xb0, pn::SG_COARSE]).map(|m| m[2].abs_diff(at_rest)).max().unwrap_or(0);
        Held { strikes, center: notes(1), right: notes(2), bent, back, breath }
    }

    /// The window as it stands, with the port's name and both clocks held still: the lamps that blink go
    /// by the frame's time, and `at` is later than any frame so far.
    fn picture(&mut self, name: &str, at: f64) {
        let mut status = self.engine.status();
        status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
        status.midi_enabled = true;
        self.h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
        self.h.remove_cursor();
        self.h.run_steps(SETTLE);
        self.h.input_mut().time = Some(at);
        self.h.run_steps(2);
        self.h.snapshot(name);
        self.h.input_mut().time = None;
    }
}

/// A synth that is on, on a sound of the player's own.
fn synth() -> FakeSynth {
    FakeSynth::with_panel_response(players())
}

/// A sound that is not the one the app starts with, with two knobs between the steps MIDI has. A
/// check that the player's sound is back would else pass on the app's own, or on a rounded one.
fn players() -> ProgramImage {
    let mut patch = HardwarePatch::default();
    patch.set(CcTarget::Panel(0), pn::DLPF_PEAK, 31);
    patch.set(CcTarget::Panel(1), pn::RESO_1, 20);
    let mut image = ProgramImage::from_patch(&patch);
    for (p, cc, value) in [(0, pn::SG_FINE, 537), (1, pn::DLPF_CUTOFF, 701)] {
        assert!(image.set_ten_bit(CcTarget::Panel(p), cc, value));
    }
    image
}

const RATE: u32 = 24_000;

/// A tap on a glass, as a person's recording has it.
fn tap() -> Vec<f32> {
    (0..14_400)
        .map(|n| {
            let t = n as f32 / RATE as f32;
            let tone = |hz: f32| (std::f32::consts::TAU * hz * t).sin();
            0.2 * 10f32.powf(-5.0 * t) * (tone(500.0) + tone(1310.0) + tone(2290.0))
        })
        .collect()
}

/// The tap kept as the WAV page keeps the nearest way to play one.
fn keep_a_tap(dir: &Dir) -> String {
    let way = &ps3300_core::play_sound::fit(&tap(), f64::from(RATE), [false; 3]).unwrap().ways[0];
    let name = format!("Glass {}", way.kind.name());
    let store = ps3300_core::phrase::Store::new(dir.0.join("phrases"));
    store.save_new(&name, &way.file).unwrap();
    name
}

/// The whole page in one sitting, each step from the state the one before it left. The synth stays on
/// when the app is quit, as a person's does.
#[test]
fn the_page_is_walked_from_the_first_look_to_the_second_start() {
    let (dir, synth) = (Dir::new("first-minutes"), synth());
    let home = synth.edit_buffer();
    let mut w = Walk::start(&dir, &synth, true);

    w.step(1);
    // Set up is a window of the program around this one. Its words are looked up in its source below.
    w.quoted("Set up");
    w.quoted("The synth's sound");
    w.bold("Done");
    w.press("Start here");
    w.says("PS-3300 connected");
    w.press("Check the sound");
    w.says("The app hears the PS-3300.");
    assert_eq!(synth.edit_buffer(), home, "the check changes nothing");

    w.step(2);
    w.press("Transform");
    w.press("Play from the keys");
    w.press("Black cat");
    w.says("the black cat slept on the chair");
    assert!(w.live().is_none(), "nothing sounds yet");
    w.press("Hear it");
    w.begins("it says itself");
    w.hold(SECOND_C);
    w.says("Saying it on C4.");
    w.lift_cuts(SECOND_C);

    w.step(3);
    w.bold("Melody");
    w.drag_down("Melody");
    w.says("one note");
    assert_eq!(w.dials(), PhraseControls { pitch: 0.0, ..Default::default() });
    w.hold(SECOND_C);
    assert_eq!(w.live().unwrap().controls.pitch, 0.0, "the key speaks on one note");
    w.lift(SECOND_C);

    w.step(4);
    w.bold("Melody");
    w.double_click("Melody");
    w.says("normal");
    assert_eq!(w.dials(), PhraseControls::default());
    w.hold(SECOND_C);
    assert_eq!(w.live().unwrap().controls.pitch, 1.0, "the key speaks as in step 2");
    w.lift(SECOND_C);
    w.press("Stop");
    w.says("Your own sound is back, exactly as it was.");
    assert_eq!(synth.edit_buffer(), home, "and the synth holds it");

    w.step(5);
    w.record_a_tap(&dir);
    let glass = w.make_a_sound(&dir);
    w.press("Hear it");
    w.begins("it sounds by itself");
    w.hold(SECOND_C);
    w.lift(SECOND_C);
    w.press("Stop");
    w.until("the sound is back", |w| w.live().is_none() && !w.engine.policy_return().0);

    w.step(6);
    w.press("Play");
    w.quoted("My glass");
    w.name("My glass");
    w.press("Keep this performance");
    w.says("Kept as My glass. It is here after you quit.");
    w.quit();
    assert_eq!(synth.edit_buffer(), home, "the synth has the sound of step 1");

    let mut w = Walk::start(&dir, &synth, true);
    let own = players().patch();
    assert_eq!(w.engine.live_patch(), own);
    w.step(7);
    w.press("Start here");
    w.says("PS-3300 connected");
    w.quoted("Call muted");
    assert!(w.h.query_by_label("Call muted").is_some());
    w.press("Play");
    w.says("Kept performances");
    w.press("Open");
    w.says("My glass is open. Press a key.");
    assert!(w.live().is_some_and(|l| l.name == glass && !l.playing), "it sounds nothing unasked");
    w.hold(SECOND_C);
    w.lift(SECOND_C);
    w.press("Stop");
    w.until("it has stopped", |w| w.live().is_none());
    assert_eq!(w.engine.live_patch(), own, "the kept knobs stay");
    w.press("Undo");
    assert_eq!(w.engine.live_patch(), own, "Undo leaves the player's sound where the kept one was the same");
    w.quit();
    assert_eq!(synth.edit_buffer().unwrap().patch(), own);
    assert!(synth.program_writes().is_empty(), "no stored sound was written over");
}

/// Make it breathe, by the window alone: a tap gets a breath that goes on for as long as a key is down,
/// another key moves its pitches, a hum of the player's own bends them, and Stop gives the player's sound
/// back to the last bit.
#[test]
fn a_tap_breathes_and_follows_a_hum_by_the_window_alone() {
    let (dir, synth) = (Dir::new("make-it-breathe"), synth());
    let home = synth.edit_buffer();
    let mut w = Walk::start(&dir, &synth, true);
    w.click("Start here");
    w.words = words(step(5)[0].split_once("Now make the sound:").unwrap().1);
    w.ways(&dir);

    w.words = words(make_it_breathe()[0]);
    w.press("Make it breathe");
    w.says("Your sound's strike, then a breath for as long as you hold the key.");
    assert!(w.live().is_none(), "nothing sounds yet");
    w.press("Hear it");
    w.bold("Play from the keys");
    assert!(w.draws("Nothing plays until Hear it."), "its page is open");
    w.until("it has played itself", |w| w.live().is_some_and(|l| l.phrases > 0 && !l.playing && l.name == "Glass woven"));

    // The tap is over in 0.6 s.
    let keys = [SECOND_C, SECOND_C + 7];
    let [low, high] = keys.map(|key| w.held(key, Duration::from_millis(1_500)));
    assert!([&low, &high].iter().all(|h| h.strikes == 1 && h.bent == 0 && h.breath > 0), "{low:?}, {high:?}");
    assert_eq!(high.center, low.center.iter().map(|n| n + 7).collect::<Vec<_>>(), "the pitches go with the key");
    assert!(!low.center.is_empty() && !low.right.is_empty() && high.right == low.right, "the breath stays where it is");

    w.quoted("Movement");
    let file = dir.0.join("Hum.wav");
    ps3300_audio::wav::write_mono(&file, &hum(), RATE).unwrap();
    w.choose_a_wav(&file);
    w.bold("My movement");
    w.until("it is chosen", |w| w.h.state().stage_switch.movement() == Some("My movement"));
    // The hum takes 2.4 s, and the pitch 0.15 s to come back.
    for (key, plain) in keys.into_iter().zip([low, high]) {
        let hummed = w.held(key, Duration::from_millis(3_200));
        assert!(hummed.strikes == 1 && hummed.bent > 40 && hummed.back && hummed.breath > 0, "{plain:?}, then {hummed:?}");
        assert_eq!((hummed.center, hummed.right), (plain.center, plain.right), "on the notes it has without the hum");
    }
    w.picture("make_it_breathe", 10_000.0);

    w.bold("Depth");
    w.drag(w.h.get_by_role_and_label(Role::Slider, "Depth").rect().center(), Vec2::new(-200.0, 0.0));
    let still = w.held(SECOND_C, Duration::from_millis(2_000));
    assert!(still.bent == 0 && still.breath > 0, "{still:?}");
    w.press("Stop");
    w.says("Your own sound is back, exactly as it was.");
    assert_eq!(synth.edit_buffer(), home, "and the synth holds it");
    w.quit();
    assert!(synth.program_writes().is_empty(), "no stored sound was written over");
}

/// Step 7 with another sound on the synth than the one that was kept: one Undo brings it back.
#[test]
fn one_undo_takes_back_an_opening_over_another_sound() {
    let (dir, synth) = (Dir::new("first-minutes-other"), synth());
    let mut w = Walk::start(&dir, &synth, true);
    for label in ["Start here", "Transform", "Play from the keys", "Black cat", "Hear it"] {
        w.click(label);
    }
    w.begins("it says itself");
    w.click("Play");
    w.name("Cat");
    w.click("Keep this performance");
    w.quit();

    let other = HardwarePatch::default();
    synth.set_edit_buffer(ProgramImage::from_patch(&other));
    let mut w = Walk::start(&dir, &synth, true);
    assert_eq!(w.engine.live_patch(), other);
    for label in ["Start here", "Play", "Open"] {
        w.click(label);
    }
    w.until("it is open", |w| w.live().is_some());
    w.click("Stop");
    w.until("it has stopped", |w| w.live().is_none());
    assert_eq!(w.engine.live_patch(), players().patch(), "the kept knobs stay");
    w.click("Undo");
    assert_eq!(w.engine.live_patch(), other, "the sound from before is back");
    w.quit();
}

/// Quit without Stop, which the page does not tell anyone to do: the sentence ends, and the synth has
/// every value back as it was, those between two MIDI steps too.
#[test]
fn quitting_with_a_sentence_on_gives_every_value_back() {
    let (dir, synth) = (Dir::new("first-minutes-quit"), synth());
    let mut w = Walk::start(&dir, &synth, true);
    for label in ["Start here", "Transform", "Play from the keys", "Black cat", "Hear it"] {
        w.click(label);
    }
    w.until("it has said itself", |w| w.live().is_some_and(|l| l.phrases > 0 && !l.playing));
    let engine = w.engine.clone();
    w.quit();
    assert_eq!(engine.policy_return(), (false, 0), "no exact return was dropped");
    assert_eq!(synth.edit_buffer(), Some(players()));
}

/// Save pressed while the sentence speaks files the player's own sound, and that is the stored one from
/// then on. The sentence goes on. Seen failing with Save reading what sounds, and with the stored sound
/// taken from what sounds.
#[test]
fn save_while_it_speaks_files_the_players_sound() {
    let (dir, synth) = (Dir::new("first-minutes-save"), synth());
    let mut w = Walk::start(&dir, &synth, true);
    for label in ["Start here", "Transform", "Play from the keys", "Black cat", "Hear it"] {
        w.click(label);
    }
    w.begins("it says itself");
    w.click("Save");
    let own = players().patch();
    let off = |patch: &HardwarePatch| patch.diff(&own).count();
    let filed = PresetLibrary::new(dir.0.join("presets")).load("My Patch").unwrap().to_hardware();
    let (sounds, stored) = w.engine.read(|s| (off(&s.live_patch), off(&s.stored_patch)));
    assert!(sounds > 0 && w.live().is_some(), "the sentence's sound is still on");
    assert_eq!((off(&filed), stored), (0, 0), "controls that are not the player's, in the file and in the stored sound");
    w.quit();
}

/// What a step and Make it breathe say after "If", and what step 1 says of Set up, stands in the source
/// of the windows they go through.
#[test]
fn the_words_for_when_something_is_wrong_are_the_app_s() {
    let app = [
        include_str!("../app.rs"),
        include_str!("breath.rs"),
        include_str!("start.rs"),
        include_str!("heard_return.rs"),
        include_str!("../../../ps3300-mcp/src/heard.rs"),
        include_str!("saved_speech.rs"),
        include_str!("saved_speech/own.rs"),
        include_str!("saved_speech/rows.rs"),
        include_str!("stage_switch/sentence.rs"),
        include_str!("performances.rs"),
        include_str!("settings_ui.rs"),
        include_str!("setup_ui.rs"),
        include_str!("sound_lab/find/keys.rs"),
        include_str!("../../../ps3300-core/src/performance.rs"),
        include_str!("../../../ps3300-core/src/weave.rs"),
        include_str!("../../../ps3300-mcp/src/performance_tools.rs"),
    ]
    .concat();
    for text in (1..=STEPS).map(|n| step(n)[1]).chain([step(1)[0], make_it_breathe()[1]]) {
        for word in words(text) {
            let (Word::Bold(word) | Word::Said(word)) = word;
            assert!(app.contains(&word), "the page shows {word:?}, and no window says it");
        }
    }
}

/// The likeliest thing to be missing: the synth is there and its sound is not in the computer. The
/// window then says why nothing can be pressed, in words the page prints with what to do.
#[test]
fn without_the_synth_s_sound_the_window_says_what_the_page_explains() {
    let (dir, synth) = (Dir::new("first-minutes-silent"), synth());
    let mut w = Walk::start(&dir, &synth, false);
    for label in ["Start here", "Transform", "Play from the keys", "Black cat"] {
        w.click(label);
    }
    assert!(w.h.get_by_label("Hear it").accesskit_node().is_disabled());
    let says = "Choose the Synth audio input in Settings.";
    assert!(w.draws(says) && words(step(2)[1]).contains(&Word::Said(says.into())));
}

/// With no synth found Start here is there all the same, and what it says then step 1 explains. Seen
/// failing with the button held back until a synth is connected.
#[test]
fn without_a_synth_start_here_says_so_as_the_page_says() {
    let (dir, synth) = (Dir::new("first-minutes-no-synth"), synth());
    let mut w = Walk::start(&dir, &synth, true);
    let status = EngineStatus { connection: ConnectionStatus::Disconnected, ..w.engine.status() };
    w.h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
    w.h.run_steps(SETTLE);
    w.click("Start here");
    let says = "Check MIDI connection";
    assert!(w.draws(says) && step(1)[1].contains(&format!("it says \"{says}\", the app has not found the synth.")));
}

/// Every page and picture that this one and Make it breathe point to is in the folder, and a page has the
/// heading that a link names.
#[test]
fn what_the_page_points_to_is_there() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let anchor = |heading: &str| -> String {
        let plain = heading.trim_start_matches('#').trim().to_lowercase();
        plain.replace(' ', "-").chars().filter(|c| c.is_alphanumeric() || "-_".contains(*c)).collect()
    };
    for (text, least) in [(PAGE.to_owned(), STEPS + 1), (make_it_breathe().concat(), 3)] {
        let links: Vec<&str> = text.split("](").skip(1).filter_map(|l| l.split(')').next()).collect();
        assert!(links.len() >= least, "{links:?}");
        for link in links {
            let (page, heading) = link.split_once('#').unwrap_or((link, ""));
            assert!(docs.join(page).is_file(), "{link}");
            if !heading.is_empty() {
                let page = std::fs::read_to_string(docs.join(page)).unwrap();
                assert!(page.lines().any(|l| l.starts_with('#') && anchor(l) == heading), "{link} names no heading");
            }
        }
    }
}

/// The steps no other test draws, at the window's opening size.
#[test]
fn the_steps_no_other_test_draws() {
    let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    let dir = Dir::new("first-minutes-pictures");
    let glass = keep_a_tap(&dir);
    let mut snapshots = egui_kittest::SnapshotResults::new();
    let mut w = Walk::start(&dir, &synth, true);
    for label in ["Start here", "Transform", "Play from the keys", "Black cat", "Hear it"] {
        w.click(label);
    }
    let said = |w: &Walk| w.live().is_some_and(|l| l.phrases > 0 && !l.playing);
    w.until("it has said itself", said);
    w.drag_down("Melody");
    w.picture("first_melody", 10_000.0);
    w.click("Stop");
    w.until("the sound is back", |w| w.live().is_none());
    w.click(&glass);
    w.click("Hear it");
    w.until("it has sounded", said);
    w.click("Play");
    w.name("My glass");
    w.click("Keep this performance");
    w.picture("first_kept", 20_000.0);
    snapshots.extend(w.h.take_snapshot_results());
    w.quit();

    let mut w = Walk::start(&dir, &synth, true);
    for label in ["Start here", "Play", "Open"] {
        w.click(label);
    }
    w.until("it is open", |w| w.live().is_some());
    w.picture("first_open", 10_000.0);
    snapshots.extend(w.h.take_snapshot_results());
}
