use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::consent::{self, Source};
use ps3300_audio::{Role as Input, wav};
use ps3300_core::phrase::{self, LivePhrase, PhraseControls};
use ps3300_mcp::plan_tools::{Planner, Unplanned};
use ps3300_midi::{EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::activity::{AgentNotes, OwnRuns};
use crate::app::saved_speech::View;
use crate::app::saved_speech::own::FromWav;
use crate::app::stage::tests::window::{Dir, Ends, Mic, feed, wait_until, window};

const RATE: u32 = 48_000;
const PATIENCE_MS: u64 = 40_000;
/// Frames until a page has its size and its words.
const SETTLE: usize = 8;

/// "Black cat" with the words it is given.
fn plan(says: &str, made_by: &str) -> Result<String, Unplanned> {
    let mut file = phrase::find("Black cat", None).unwrap().file().clone();
    (file.says, file.made_by) = (says.into(), made_by.into());
    Ok(serde_json::to_string(&file).unwrap())
}

/// A planner that stands at 43% until it is let go on. It refuses a sentence that says "too quiet".
#[derive(Clone, Default)]
struct Gate {
    open: Arc<AtomicBool>,
    /// How many samples it was given, one entry for each time it was asked.
    heard: Arc<Mutex<Vec<usize>>>,
    /// How many times it was told to stop.
    stopped: Arc<Mutex<usize>>,
}

impl Gate {
    fn opened() -> Self {
        let gate = Self::default();
        gate.open.store(true, Ordering::SeqCst);
        gate
    }

    fn planner(&self) -> Arc<Planner> {
        let gate = self.clone();
        Arc::new(move |samples, says, made_by, go_on| {
            gate.heard.lock().unwrap().push(samples.len());
            while !gate.open.load(Ordering::SeqCst) {
                if !go_on("Working out the voice", 0.43) {
                    *gate.stopped.lock().unwrap() += 1;
                    return Err(Unplanned::Stopped);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            if says == "too quiet" {
                return Err(Unplanned::Why("This recording is too quiet: choose a louder part.".into()));
            }
            plan(says, made_by)
        })
    }
}

/// Speech as far as its level goes: a buzz in words of a third to a half second, with pauses.
fn speech(seconds: f64) -> Vec<f32> {
    let at = |i: usize| i as f64 / f64::from(RATE);
    (0..(seconds * f64::from(RATE)) as usize)
        .map(|i| {
            let t = at(i);
            let word = (t * 2.3).fract();
            let loud = if word < 0.75 { (word / 0.75 * std::f64::consts::PI).sin() } else { 0.0 };
            let sentence = 0.25 + 0.75 * (t * 0.37).sin().powi(2);
            (0.5 * loud * sentence * ((t * 110.0).fract() - 0.5)) as f32
        })
        .collect()
}

/// A recording in the file `name` of `dir`, last changed `age` seconds ago.
fn put(dir: &Dir, name: &str, seconds: f64, source: Source, age: u64) -> PathBuf {
    let path = dir.0.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    wav::write_recording(&path, &speech(seconds), RATE, &consent::Recording::local(source)).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
    path
}

fn server(dir: &Dir, engine: &Arc<Engine>, hub: &Arc<AudioHub>, gate: &Gate) -> Ps3300McpServer {
    std::fs::create_dir_all(dir.0.join("shared")).unwrap();
    hub.set_agent_input_from_window(Some(&dir.0.join("shared"))).unwrap();
    Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone()).with_planner(gate.planner())
}

/// The window over a fake synth, open at Play from the keys, with one recording of 2.5 s to choose.
struct Page {
    h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    synth: FakeSynth,
    dir: Dir,
    _ends: Ends,
    _return: Mic,
}

impl Page {
    fn open(tag: &str, gate: &Gate) -> Self {
        let dir = Dir::new(&format!("say-recording-{tag}"));
        put(&dir, "shared/greeting.wav", 2.5, Source::Unclassified, 0);
        let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let heard = feed(&hub, Input::Synth, vec![0.03125; 480], RATE, Arc::new(AtomicBool::new(true)));
        let mut h = window(engine.clone(), Some(server(&dir, &engine, &hub, gate)), &dir);
        let ends = Ends(engine.clone());
        assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().is_some(), PATIENCE_MS));
        h.run_steps(SETTLE);
        let mut page = Self { h, engine, synth, dir, _ends: ends, _return: heard };
        for label in ["Start here", "Transform", "Play from the keys"] {
            page.press(label);
        }
        page
    }

    fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(SETTLE);
    }

    /// Open the page and choose the recording whose row begins with `name`.
    fn choose(&mut self, name: &str) {
        if !self.h.state().start.recording.open {
            self.press("Say a recording");
        }
        self.until("the recording is listed", |p| p.says(name));
        self.h.get_all_by_label_contains(name).next().unwrap().click();
        self.until("it is read", |p| p.h.state().start.recording.heard.is_some());
        self.h.run_steps(SETTLE);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let until = Instant::now() + Duration::from_millis(PATIENCE_MS);
        while !done(self) {
            let page = &self.h.state().start.recording;
            assert!(Instant::now() < until, "{what}: {:?}, {:?}", page.problem, self.h.state().stage_switch.problem());
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn says(&self, words: &str) -> bool {
        self.h.query_all_by_label_contains(words).next().is_some()
    }

    fn live(&self) -> Option<LivePhrase> {
        self.engine.policy_status().and_then(|p| p.phrase)
    }

    fn kept(&self) -> Vec<String> {
        std::fs::read_dir(self.dir.0.join("phrases")).into_iter().flatten().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }
}

#[test]
fn a_name_is_the_files_own_and_free() {
    let dir = Dir::new("say-recording-names");
    let store = Store::new(dir.0.clone());
    let of = |path: &str| proposed(Path::new(path), &store);
    assert_eq!([of("/a/take 3.wav"), of("/a/Zoé (final).mix.wav"), of("/a/«».wav")], ["take 3", "Zo final mix", "Sentence"]);
    assert_eq!(of("/a/Black cat.wav"), "Black cat 2", "it comes with the app");
    let long = of(&format!("/a/{}.wav", "word ".repeat(12)));
    assert!(long.len() <= NAME_MAX && phrase::check_name(&long).is_ok(), "{long:?}");
    store.save_new("take 3", phrase::find("Black cat", None).unwrap().file()).unwrap();
    assert_eq!(of("take 3.wav"), "take 3 2");
}

#[test]
fn a_part_stays_in_the_recording_and_under_four_seconds() {
    assert_eq!(marked([1.0, 3.0], 9.0), [1.0, 3.0]);
    assert_eq!(marked([1.0, 8.0], 9.0), [1.0, 5.0]);
    assert_eq!(marked([-2.0, 1.0], 9.0), [0.0, 3.0]);
    assert_eq!(marked([8.0, 11.0], 9.0), [6.0, 9.0]);
    assert_eq!(marked([5.0, 2.0], 9.0), [5.0, 5.0 + LEAST]);
    assert_eq!(marked([0.0, 1.0], 0.05), [0.0, 0.05]);
    assert_eq!([dragged(3.0, 4.5), dragged(3.0, 9.0), dragged(6.0, 1.0)], [[3.0, 4.5], [3.0, 7.0], [2.0, 6.0]]);
    assert_eq!([0.04, 59.4, 59.96, 200.3].map(length), ["0.0 s", "59.4 s", "1:00 min", "3:20 min"]);
}

/// From the button to the synth, by the buttons and the keys alone. Nothing is sent before Hear it, and
/// a take of the microphone is nowhere on the page.
#[test]
fn a_player_makes_a_sentence_of_a_recording_and_the_synth_says_it() {
    let gate = Gate::default();
    let mut p = Page::open("whole", &gate);
    put(&p.dir, "recordings/singing.wav", 1.0, Source::Microphone, 0);
    put(&p.dir, "shared/humming.wav", 1.0, Source::Microphone, 0);
    put(&p.dir, "recordings/robot.wav", 1.2, Source::Synth, 9);
    let sent = p.synth.received().len();
    p.choose("greeting");
    assert!(p.says("robot from the synth, 1.2 s") && p.says("greeting 2.5 s") && !p.says("singing") && !p.says("humming"));
    assert!(p.says("Level of the recording, with 0.00 to 2.50 s marked"), "all of a short one is marked");
    // The recording goes nowhere. What it is called and says does, to a program that asks what is playing.
    assert!(p.says("the app neither keeps nor sends the recording") && !p.says("stays on this Mac"));
    assert!(p.says("Programs connected to the app, such as an assistant, can read its name and what it says."));
    // Its place on the Mac does too, in the file of a performance that plays the sentence (`take`).
    assert!(p.says("A performance you save with it holds the recording's path."));
    let page = &mut p.h.state_mut().start.recording;
    assert_eq!(page.name, "greeting");
    (page.name, page.says) = ("Hello".into(), "hello there".into());
    p.h.run_steps(SETTLE);
    p.press("Learn it");
    p.until("it says where it is", |p| p.says("Working out the voice, 43%"));
    assert!(p.says("Learning “Hello”") && p.kept().is_empty());
    gate.open.store(true, Ordering::SeqCst);

    p.until("the page says it is there", |p| p.says("“Hello” is learned and chosen. Press Hear it."));
    assert_eq!((p.kept(), p.h.state().stage_switch.sentence()), (vec!["Hello.phrase.json".to_owned()], Some("Hello")));
    assert!(p.h.query_by_label("Hello").is_some() && p.says("“hello there”"), "it is in the list, and what it says is shown");
    assert_eq!(p.synth.received_since(sent), Vec::<Vec<u8>>::new(), "learning is silent");
    assert_eq!(*gate.heard.lock().unwrap(), [120_000]);

    p.press("Hear it");
    p.until("the synth says it", |p| p.live().is_some_and(|l| l.playing && l.name == "Hello"));
    p.until("the news has gone", |p| !p.says("is learned"));
    p.synth.play_key(67, true);
    p.until("a key says it there", |p| p.live().is_some_and(|l| l.playing && l.key == Some(67)));
}

#[test]
fn cancel_says_what_it_does_and_leaves_the_form_as_it_was() {
    let gate = Gate::default();
    let mut p = Page::open("cancel", &gate);
    p.choose("greeting");
    p.press("Learn it");
    p.until("it works", |p| p.says("Working out the voice"));
    p.press("Cancel");
    p.until("it has stopped", |p| p.says("Stopped. Nothing was kept."));
    assert_eq!((p.kept().len(), *gate.stopped.lock().unwrap()), (0, 1));
    let page = &p.h.state().start.recording;
    assert_eq!((page.name.as_str(), page.part), ("greeting", [0.0, 2.5]));
    // And it can be learned after all.
    gate.open.store(true, Ordering::SeqCst);
    p.press("Learn it");
    p.until("it is there", |p| p.says("“greeting” is learned and chosen."));
}

/// The page says where the player's own lie once there is one, and what is done to the file there is done
/// to the sentence.
#[test]
fn a_sentence_is_renamed_and_removed_as_its_file() {
    let mut p = Page::open("files", &Gate::opened());
    p.press("Details");
    let shown = |p: &Page| (p.says("Rename the file to rename it here, or delete the file to remove it."), p.h.query_by_label("Show files").is_some());
    assert_eq!(shown(&p), (false, false), "the sentences that come with the app are no files");
    p.choose("greeting");
    p.press("Learn it");
    p.until("it is there", |p| p.says("“greeting” is learned and chosen."));
    assert_eq!(shown(&p), (true, true));
    let file = |p: &Page, name: &str| p.dir.0.join("phrases").join(format!("{name}.phrase.json"));
    std::fs::rename(file(&p, "greeting"), file(&p, "Good day")).unwrap();
    p.until("it has the new name", |p| p.h.query_by_label("Good day").is_some() && p.h.query_by_label("greeting").is_none());
    std::fs::remove_file(file(&p, "Good day")).unwrap();
    p.until("it is gone", |p| p.h.query_by_label("Good day").is_none());
    assert_eq!(shown(&p), (false, false));
}

/// Back leaves it at work. How it went is on Play from the keys, with the form still filled in if it failed.
#[test]
fn it_goes_on_behind_another_page_and_says_how_it_went() {
    let gate = Gate::default();
    let mut p = Page::open("behind", &gate);
    p.choose("greeting");
    p.h.state_mut().start.recording.says = "too quiet".into();
    p.press("Learn it");
    p.press("Back");
    p.until("the way in says how far it is", |p| p.says("Learning, 43%"));
    p.press("Sing or speak");
    p.press("Close window");
    gate.open.store(true, Ordering::SeqCst);
    p.press("Start here");
    p.press("Play from the keys");
    p.until("it says why", |p| p.says("“greeting” was not learned. This recording is too quiet: choose a louder part."));
    p.press("Say a recording");
    assert!(p.says("Learn it") && p.says("This recording is too quiet: choose a louder part."));

    let page = &mut p.h.state_mut().start.recording;
    page.says = "hello".into();
    gate.open.store(false, Ordering::SeqCst);
    p.press("Learn it");
    p.press("Back");
    gate.open.store(true, Ordering::SeqCst);
    p.until("it is there and chosen", |p| p.says("“greeting” is learned and chosen."));
    // Another choice is the player's own, and the line is of no more use.
    p.press("Black cat");
    assert!(!p.says("is learned") && p.h.state().stage_switch.sentence() == Some("Black cat"));
}

/// The player's own run keeps the sentence it says until the player asks for the new one.
#[test]
fn a_sentence_being_said_is_not_taken_away_by_a_new_one() {
    let gate = Gate::default();
    let mut p = Page::open("running", &gate);
    p.choose("greeting");
    p.press("Learn it");
    p.press("Back");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    gate.open.store(true, Ordering::SeqCst);
    p.until("it waits to be chosen", |p| p.says("“greeting” is learned."));
    for _ in 0..20 {
        p.h.step();
        assert_eq!(p.live().unwrap().name, "Black cat");
    }
    p.press("Choose it");
    p.until("the run has it", |p| p.live().is_some_and(|l| l.name == "greeting"));
    p.until("the line has gone", |p| !p.says("is learned"));
}

#[test]
fn closing_the_window_ends_the_work_and_keeps_nothing() {
    let gate = Gate::default();
    let mut p = Page::open("closing", &gate);
    p.choose("greeting");
    p.press("Learn it");
    p.until("it works", |p| p.says("Working out the voice"));
    let phrases = p.dir.0.join("phrases");
    drop(p.h);
    assert!(wait_until(|| *gate.stopped.lock().unwrap() == 1, PATIENCE_MS), "the planner goes on without a window");
    assert_eq!(std::fs::read_dir(phrases).into_iter().flatten().count(), 0);
}

/// The picture takes a drag for the part, and the part is what the planner gets.
#[test]
fn a_part_of_a_long_recording_is_marked_on_its_picture() {
    let gate = Gate::opened();
    let mut p = Page::open("long", &gate);
    put(&p.dir, "shared/long talk.wav", 20.0, Source::Unclassified, 5);
    p.choose("long talk");
    let part = |p: &Page| p.h.state().start.recording.part;
    let [from, to] = part(&p);
    assert!((to - from - MOST_S).abs() < 1e-9, "the loudest 4 s are marked at first: {from} to {to}");
    let rect = p.h.get_by_label_contains("Level of the recording").rect();
    let at = |s: f32| Pos2::new(rect.left() + rect.width() * s / 20.0, rect.center().y);
    let drag = |p: &mut Page, a: f32, b: f32| {
        p.h.hover_at(at(a));
        p.h.step();
        p.h.drag_at(at(a));
        p.h.step();
        for i in 1..=4 {
            p.h.hover_at(at(a + (b - a) * i as f32 / 4.0));
            p.h.step();
        }
        p.h.drop_at(at(b));
        p.h.run_steps(SETTLE);
    };
    let near = |[a, b]: [f64; 2], [c, d]: [f64; 2]| (a - c).abs() < 0.1 && (b - d).abs() < 0.1;
    drag(&mut p, 12.0, 17.5);
    assert!(near(part(&p), [12.0, 16.0]), "it goes no further than 4 s: {:?}", part(&p));
    drag(&mut p, 9.0, 7.0);
    assert!(near(part(&p), [7.0, 9.0]), "{:?}", part(&p));
    // A click brings the part there.
    p.h.hover_at(at(15.0));
    p.h.step();
    p.h.drag_at(at(15.0));
    p.h.step();
    p.h.drop_at(at(15.0));
    p.h.run_steps(SETTLE);
    let marked = part(&p);
    assert!(near(marked, [14.0, 16.0]), "{marked:?}");
    p.press("Learn it");
    p.until("it is there", |p| p.says("“long talk” is learned and chosen."));
    let heard = gate.heard.lock().unwrap()[0] as f64 / f64::from(RATE);
    assert!((heard - (marked[1] - marked[0])).abs() < 0.001, "{heard} s of {marked:?}");
}

/// What the player reads when something is in the way, with the button shut or the reason beside it.
#[test]
fn what_is_in_the_way_is_said_with_what_to_do() {
    let gate = Gate::opened();
    let mut p = Page::open("in-the-way", &gate);
    p.choose("greeting");
    p.h.state_mut().start.recording.name = "Black cat".into();
    p.press("Learn it");
    assert!(p.says("There is a sentence called “Black cat” already: choose another name.") && gate.heard.lock().unwrap().is_empty());
    assert!(p.h.get_by_label("Learn it").accesskit_node().is_disabled());
    // It went away between the look and the choice.
    let gone = put(&p.dir, "shared/gone soon.wav", 1.0, Source::Unclassified, 3);
    p.until("it is listed", |p| p.says("gone soon"));
    std::fs::remove_file(gone).unwrap();
    p.h.get_by_label_contains("gone soon").click();
    p.until("it says so", |p| p.says("The app cannot find this recording any more: choose another."));
    p.until("it is out of the list", |p| !p.says("gone soon"));
    assert_eq!(p.h.state().start.recording.name, "Black cat", "another recording took the player's own word for it");
    // With no input folder there are the app's own, and the way to one of the player's.
    p.h.state().hub.set_agent_input_from_window(None).unwrap();
    p.press("Back");
    p.press("Say a recording");
    p.until("it says how to choose one", |p| p.says("There is no recording to choose yet. Press Choose a WAV… for one of your own."));
}

/// It is read wherever it lies, and no folder has to be opened to the programs that are connected for it.
/// A take from the microphone stays private here too.
#[test]
fn a_wav_from_the_dialog_is_read_where_it_lies() {
    let gate = Gate::opened();
    let mut p = Page::open("dialog", &gate);
    p.h.state().hub.set_agent_input_from_window(None).unwrap();
    let mine = put(&p.dir, "desk/my words.wav", 1.5, Source::Unclassified, 0);
    let sung = put(&p.dir, "desk/sung.wav", 1.0, Source::Microphone, 0);
    p.press("Say a recording");
    // The system opens a dialog on the main thread only, and a test runs on another.
    p.press("Choose a WAV…");
    assert!(p.says("The app could not open the dialog to choose a file in."));
    let answer = |p: &mut Page, chosen: Option<&PathBuf>| {
        let (tell, picks) = mpsc::channel();
        p.h.state_mut().start.recording.picks = Some(picks);
        p.h.run_steps(SETTLE);
        assert!(p.h.get_by_label("Choose a WAV…").accesskit_node().is_disabled(), "a second dialog over the first");
        chosen.into_iter().for_each(|path| tell.send(path.clone()).unwrap());
    };
    answer(&mut p, Some(&sung));
    p.until("it is refused", |p| p.says("This is a private recording from the microphone: choose another."));
    answer(&mut p, Some(&mine));
    p.until("it is read", |p| p.h.state().start.recording.heard.is_some());
    answer(&mut p, None);
    p.until("the dialog has gone", |p| p.h.state().start.recording.picks.is_none());
    p.h.run_steps(SETTLE);
    let page = &p.h.state().start.recording;
    assert_eq!((page.name.as_str(), page.part, page.problem.as_str()), ("my words", [0.0, 1.5], ""), "a cancelled dialog changes nothing");
    let chosen = |row: egui_kittest::Node<'_>| row.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
    assert!(p.h.query_all_by_label_contains("my words").any(chosen), "it is in the list, and chosen");
    p.press("Learn it");
    p.until("it is there", |p| p.says("“my words” is learned and chosen."));
    assert_eq!((gate.heard.lock().unwrap().as_slice(), p.h.state().hub.agent_input_folder()), (&[72_000][..], None));
}

/// Where the folder of Settings is the one way, the player is told who else reads what is in it.
#[test]
fn a_folder_is_asked_for_only_without_a_dialog_and_with_a_warning() {
    for empty in [false, true] {
        let [asks, dialog] = [false, true].map(|dialog| none_of_ones_own(empty, false, dialog).unwrap());
        assert!(asks.contains("put the WAV in a new folder by itself"), "{asks}");
        assert!(asks.ends_with("Until you quit, any program connected to the app can read what is in it."), "{asks}");
        assert!(!dialog.contains("folder") && dialog.ends_with("Press Choose a WAV… for one of your own."), "{dialog}");
    }
    assert_eq!([false, true].map(|dialog| none_of_ones_own(false, true, dialog)), [None, None], "there are some of the player's own");
    assert!(none_of_ones_own(true, true, false).unwrap().contains("Put one there"));
}

/// What a picture's window needs until it is dropped.
struct Kept {
    dir: Dir,
    _ends: Ends,
    _return: Mic,
}

/// The window at Say a recording in `size`, over a fake synth that is on and heard, and nothing that moves.
fn still(size: [f32; 2], tag: &str, gate: &Gate, files: impl Fn(&Dir)) -> (Harness<'static, Ps3300App>, Kept) {
    let dir = Dir::new(&format!("say-recording-picture-{tag}-{}", size[0]));
    files(&dir);
    let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth), ..Default::default() });
    let ends = Ends(engine.clone());
    let (hub, library) = (Arc::new(AudioHub::new()), PresetLibrary::new(dir.0.join("presets")));
    hub.set_call_private(true);
    let heard = feed(&hub, Input::Synth, vec![0.03125; 480], RATE, Arc::new(AtomicBool::new(true)));
    let server = server(&dir, &engine, &hub, gate);
    assert!(wait_until(|| engine.status().mode_detected && engine.has_edit_buffer(), PATIENCE_MS));
    let mut status = engine.status();
    status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
    status.midi_enabled = true;
    let mut h = Harness::builder()
        .with_size((size[0], size[1]))
        .with_pixels_per_point(1.0)
        .wgpu()
        .build_eframe(move |cc| Ps3300App::new(None, cc, engine, library, 3300, true).with_stage_server(server));
    h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
    // The lamps on the panels blink by this clock, and how many frames a wait takes is not to be seen.
    h.input_mut().time = Some(60.0);
    h.run_steps(SETTLE);
    for label in ["Start here", "Transform", "Play from the keys", "Say a recording"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE);
    }
    frames(&mut h, |h| h.state().start.recording.offered.is_some());
    (h, Kept { dir, _ends: ends, _return: heard })
}

/// Seen failing with an engine that has no synth under the pictures: "The PS-3300 is not connected." under
/// "PS-3300 connected".
#[test]
fn a_picture_of_the_page_says_the_same_of_the_synth_everywhere() {
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let (h, _kept) = still(size, "one-synth", &Gate::default(), a_few);
        assert!(h.query_by_label("PS-3300 connected").is_some());
        for wrong in ["not connected", "not confirmed", "not listening", "no input chosen"] {
            assert!(h.query_by_label_contains(wrong).is_none(), "{size:?}: {wrong}");
        }
    }
}

fn frames(h: &mut Harness<'static, Ps3300App>, done: impl Fn(&Harness<'static, Ps3300App>) -> bool) {
    let until = Instant::now() + Duration::from_millis(PATIENCE_MS);
    while !done(h) {
        assert!(Instant::now() < until, "{:?}", h.state().start.recording.problem);
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    h.remove_cursor();
    h.run_steps(SETTLE);
}

fn a_few(dir: &Dir) {
    for (name, seconds, source, age) in [
        ("shared/interview at the harbor.wav", 12.3, Source::Unclassified, 10),
        ("shared/good morning.wav", 1.4, Source::Unclassified, 20),
        ("recordings/vocoder line.wav", 3.2, Source::Synth, 30),
        ("shared/readings/the long one, chapter 1.wav", 75.0, Source::Unclassified, 40),
        ("shared/readings/counting to ten.wav", 6.0, Source::Unclassified, 50),
    ] {
        put(dir, name, seconds, source, age);
    }
}

/// The page with a part of a long recording marked.
fn with_a_part(size: [f32; 2], tag: &str, gate: &Gate) -> (Harness<'static, Ps3300App>, Kept) {
    let (mut h, kept) = still(size, tag, gate, a_few);
    h.get_by_label_contains("interview").click();
    frames(&mut h, |h| h.state().start.recording.heard.is_some());
    let page = &mut h.state_mut().start.recording;
    (page.part, page.name, page.says) = ([5.4, 7.55], "Come in".into(), "Come in, the kettle is on".into());
    h.run_steps(SETTLE);
    (h, kept)
}

#[test]
fn the_page_at_both_sizes() {
    let mut snapshots = egui_kittest::SnapshotResults::new();
    let mut take = |h: &mut Harness<'static, Ps3300App>, name: &str, tail: &str| {
        h.snapshot(format!("say_recording_{name}{tail}"));
        snapshots.extend(h.take_snapshot_results());
    };
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        let gate = Gate::default();
        let (mut h, kept) = with_a_part(size, "part", &gate);
        take(&mut h, "part", tail);

        h.get_by_label("Learn it").click();
        frames(&mut h, |h| h.query_by_label_contains("43%").is_some());
        take(&mut h, "learns", tail);

        // Play from the keys with nothing in it that the clock of this computer decides.
        gate.open.store(true, Ordering::SeqCst);
        frames(&mut h, |h| h.state().stage_switch.sentence() == Some("Come in"));
        h.state_mut().start.saved.shown = Some(View {
            sentences: phrase::listed(Some(&Store::new(kept.dir.0.join("phrases")))),
            chosen: Some("Come in".into()),
            weaves: false,
            dials: PhraseControls::default(),
            movements: Vec::new(),
            movement: None,
            depth: 1.0,
            wav: FromWav::Rests,
            stands: Stands::Idle,
            ready: Ok(()),
            problem: None,
            held_down: Vec::new(),
            kept: Vec::new(),
            came_back: None,
            tuned: Err(ps3300_core::profile::NoFreshCalibration::None),
            timing: None,
            call: stage_switch::Call::Muted,
        });
        h.run_steps(SETTLE);
        take(&mut h, "learned", tail);

        let (mut h, _dir) = still(size, "none", &gate, |_| {});
        h.state().hub.set_agent_input_from_window(None).unwrap();
        frames(&mut h, |h| h.query_by_label_contains("There is no recording to choose yet.").is_some());
        take(&mut h, "none", tail);
    }
}

/// In the least window nothing of the form has to be scrolled to, with either thing that can be wrong.
#[test]
fn the_whole_form_is_in_sight_in_the_least_window() {
    let (mut h, _dir) = with_a_part(crate::app::MIN_WINDOW, "least", &Gate::default());
    let long = "This recording is distorted, with its peaks cut off: record it again at a lower level, or choose another part.";
    for (name, problem) in [("Come in", long), ("Black cat", "")] {
        let page = &mut h.state_mut().start.recording;
        (page.name, page.problem) = (name.into(), problem.into());
        h.run_steps(SETTLE);
        let start = h.get_by_role_and_label(Role::Window, "Start here").rect();
        let wrong = if problem.is_empty() { "There is a sentence called" } else { problem };
        for label in [
            "Say a recording", "Back", "interview", "Choose a WAV…", "Level of the recording", "Name", "What it says", "Learn it", "Programs connected", wrong,
        ] {
            let at = h.get_all_by_label_contains(label).next().unwrap().rect();
            assert!(start.shrink(6.0).contains_rect(at), "{label} at {at:?} of {start:?}");
        }
    }
}
