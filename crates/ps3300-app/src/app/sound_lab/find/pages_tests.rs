//! What the pages of Find a Sound and Sound Lab show a person: paths, panel colors, tabs, words and refusals.
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_core::preset::PresetLibrary;
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::stage::tests::window::Dir;
use crate::app::{DEFAULT_WINDOW, MIN_WINDOW};

const SETTLE: usize = 8;

type Window = Harness<'static, Ps3300App>;

fn window([w, h]: [f32; 2], tag: &str) -> (Window, Dir) {
    let dir = Dir::new(&format!("pages-{tag}"));
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let library = PresetLibrary::new(dir.0.clone());
    let mut h = Harness::builder().with_size((w, h)).build_eframe(move |cc| Ps3300App::new(None, cc, engine, library, 3300, true));
    h.run_steps(SETTLE);
    (h, dir)
}

/// Every text that is drawn, a piece of one color at a time.
fn drawn(h: &Window) -> Vec<(String, egui::Color32)> {
    fn read(shape: &egui::Shape, into: &mut Vec<(String, egui::Color32)>) {
        match shape {
            egui::Shape::Vec(all) => all.iter().for_each(|s| read(s, into)),
            egui::Shape::Text(t) => into.extend(t.galley.job.sections.iter().map(|s| {
                let ink = if s.format.color == egui::Color32::PLACEHOLDER { t.fallback_color } else { s.format.color };
                let text = &t.galley.job.text;
                (text[s.byte_range.start.0..s.byte_range.end.0].to_owned(), t.override_text_color.unwrap_or(ink))
            })),
            _ => {}
        }
    }
    let mut all = Vec::new();
    h.output().shapes.iter().for_each(|s| read(&s.shape, &mut all));
    all
}

fn open(h: &mut Window, goal: Goal) {
    h.state_mut().open_goal(goal);
    h.run_steps(SETTLE);
}

fn press(h: &mut Window, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(SETTLE);
}

fn home() -> String {
    std::env::home_dir().unwrap().to_str().unwrap().to_owned()
}

fn no_home_on_screen(h: &Window, when: &str) {
    for (text, _) in drawn(h) {
        assert!(!text.contains(&home()), "{when}: the home folder is on screen");
    }
}

fn field(h: &Window) -> String {
    h.get_by_label("Reference WAV path").accesskit_node().value().unwrap_or_default()
}

/// The file is not there, so that every way of saying so is on the page.
#[test]
fn a_recording_in_the_home_folder_is_shown_without_its_name() {
    let (mut h, _dir) = window(DEFAULT_WINDOW, "home");
    let whole = format!("{}/Music/Glass tap.wav", home());
    h.state_mut().test_reference_path(whole.as_ref());
    h.run_steps(SETTLE);
    assert_eq!(field(&h), "~/Music/Glass tap.wav");
    no_home_on_screen(&h, "chosen");
    h.get_by_label("Reference WAV path").hover();
    h.run_steps(SETTLE * 4);
    assert!(h.query_by_label(&whole).is_some(), "the hover text has the whole path");

    // Pasted whole over another one: it is short in the first frame that is drawn. The rest of the page
    // stays as it was, so that nothing else has the frame drawn again.
    open(&mut h, Goal::Describe);
    open(&mut h, Goal::Recording);
    h.state_mut().lab.finder.reference.path = "/tmp/Other.wav".into();
    h.run_steps(SETTLE);
    h.get_by_label("Reference WAV path").click();
    h.run_steps(SETTLE);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(SETTLE);
    h.event(egui::Event::Paste(whole.clone()));
    h.step();
    no_home_on_screen(&h, "pasted");
    assert!(drawn(&h).iter().any(|(text, _)| text == "~/Music/Glass tap.wav"), "the field is drawn");
    assert_eq!(h.state().lab.finder.reference.path, whole, "the app goes on with the whole path");
    h.run_steps(SETTLE);
    assert_eq!(field(&h), "~/Music/Glass tap.wav");
    // Typing goes on at the end of it.
    h.event(egui::Event::Text("x".into()));
    h.run_steps(SETTLE);
    assert_eq!(h.state().lab.finder.reference.path, format!("{whole}x"));

    h.state_mut().lab.finder.reference.error = Some(ReferenceError::Message(format!("{whole}: the header is damaged")));
    h.run_steps(SETTLE);
    assert!(h.query_by_label("~/Music/Glass tap.wav: the header is damaged").is_some());
    no_home_on_screen(&h, "refused");
}

#[test]
fn takes_in_the_home_folder_are_listed_without_its_name() {
    let takes = format!("{0}/Music/a.wav\n{0}/Music/b.wav", home());
    let mut h = Harness::builder().with_size((500.0, 400.0)).build_ui_state(
        |ui, takes: &mut returns::Comparison| takes.test_paste_box(ui),
        returns::Comparison::default(),
    );
    h.run_steps(SETTLE);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput).click();
    h.run_steps(SETTLE);
    h.event(egui::Event::Paste(takes.clone()));
    h.run_steps(SETTLE);
    let shown = h.get_by_role(egui::accesskit::Role::MultilineTextInput).accesskit_node().value().unwrap();
    assert_eq!(shown, "~/Music/a.wav\n~/Music/b.wav");
    assert_eq!(h.state().test_pasted(), takes);
}

/// What the pages hold in the home folder can fail to open, and the reason names the file.
#[test]
fn a_reason_with_a_path_in_the_home_folder_is_shown_without_its_name() {
    let (mut h, dir) = window(DEFAULT_WINDOW, "reasons");
    h.state_mut().lab.bind_atlas(AtlasStore::new(Some(dir.0.join("atlas"))));
    let why = format!("{}/atlas.jsonl: it could not be read", home());
    let mut on_screen = Vec::new();
    let mut check = |h: &Window, page: &str| {
        let words = drawn(h);
        assert!(words.iter().any(|(t, _)| t.contains("atlas.jsonl")), "{page}: the reason is not on the page");
        if words.iter().any(|(t, _)| t.contains(&home())) {
            on_screen.push(page.to_owned());
        }
    };
    for (goal, page) in [(Goal::Ratings, "Discover"), (Goal::Motion, "Play")] {
        open(&mut h, goal);
        until(&mut h, |h| h.state().lab.pending.is_none());
        h.state_mut().lab.error = Some(why.clone());
        h.run_steps(SETTLE);
        check(&h, page);
    }
    open(&mut h, Goal::Measure);
    h.state_mut().lab.sweep.test_message(&why);
    h.run_steps(SETTLE);
    check(&h, "Measure");
    h.state_mut().test_missing_survey(&dir.0.join("none.json"));
    h.state_mut().lab.finder.individual.test_folder_error(&why);
    h.run_steps(SETTLE);
    check(&h, "WAV");
    assert!(on_screen.is_empty(), "the home folder is on screen: {on_screen:?}");
}

/// The page shows the path short, so the log is where it stands whole. Each reading that can fail with one.
#[test]
fn a_reading_that_failed_is_in_the_log_with_its_whole_path() {
    use crate::app::saved_speech::tests::own::logged;
    let why = |name: &str| format!("{}/{name}: it could not be read", home());
    let (mut h, dir) = window(DEFAULT_WINDOW, "log");
    // A folder in the file's place cannot be read.
    let atlas = dir.0.join("atlas");
    let file = atlas.join(ps3300_core::atlas::DEFAULT_ATLAS);
    std::fs::create_dir_all(&file).unwrap();
    h.state_mut().lab.bind_atlas(AtlasStore::new(Some(atlas)));
    let mut missing = Vec::new();
    let mut check = |name: &str, whole: &str, log: String| {
        if !log.contains(whole) {
            missing.push(format!("{name}: {log:?}"));
        }
    };
    for (goal, name) in [(Goal::Map, "saved takes"), (Goal::Instrument, "instrument")] {
        let ((), log) = logged(|| {
            open(&mut h, goal);
            until(&mut h, |h| h.query_by_label_contains(ps3300_core::atlas::DEFAULT_ATLAS).is_some());
        });
        check(name, file.to_str().unwrap(), log);
    }

    let mut status = h.state().engine.status();
    status.capabilities = Some(ps3300_midi::Capabilities {
        identity: "Korg PS-3300".into(),
        is_ps3300: true,
        manufacturer: vec![0x42],
        family: 1,
        member: 1,
        version: [0; 4],
        raw_reply: vec![],
        midi_mode: None,
        read_ms: 0,
    });
    let (to, from) = mpsc::channel();
    to.send(Err(why("drift.jsonl"))).unwrap();
    let lab = Lab { profile: Some((1, from)), ..Default::default() };
    let ((), log) = logged(|| {
        let mut page = Harness::new_ui_state(|ui, lab: &mut Lab| lab.profile_view(ui, 1, &status), lab);
        page.run_steps(SETTLE);
        assert!(page.query_by_label_contains("drift.jsonl").is_some());
    });
    check("tuning history", &why("drift.jsonl"), log);

    let mut tracker = drift::Drift::default();
    let ((), log) = logged(|| tracker.test_refused(&why("tuning.json")));
    check("tuning check", &why("tuning.json"), log);
    assert!(missing.is_empty(), "{missing:#?}");
}

fn until(h: &mut Window, ready: impl Fn(&Window) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(4);
    while !ready(h) {
        assert!(std::time::Instant::now() < end, "the page did not get ready");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(SETTLE);
    }
}

/// Each text that opens with a panel's name, with the panel and whether it is in that panel's color. The
/// ones in no color, and a chosen one, are left out.
fn named_panels(h: &Window) -> Vec<(usize, String, bool)> {
    let mut all = Vec::new();
    for (text, ink) in drawn(h) {
        // The front panel is drawn as the instrument is, with its own ink. A line can name all three.
        let words = Some(text.trim_start_matches("· ")).filter(|t| !t.contains(" CH ") && !t.contains('→'));
        let Some(i) = words.and_then(|t| UNITS.iter().position(|u| t.split_whitespace().next() == Some(u))) else { continue };
        let [r, g, b, _] = ink.to_array();
        let gray = r.max(g).max(b) - r.min(g).min(b) < 24;
        // The one that is chosen has the color every chosen thing has.
        let chosen = ink == h.ctx.global_style().visuals.selection.stroke.color;
        if !gray && !chosen {
            all.push((i, format!("{text:?} in {ink:?}"), ink == PANEL_COLORS[i]));
        }
    }
    all
}

/// The pages that need a recording, saved takes or a saved session before they name a panel.
#[test]
fn a_panel_keeps_its_color_where_something_was_read() {
    use ps3300_core::atlas::{AtlasEntry, Descriptors, Explored};
    use ps3300_core::codec::{Codec, OctaveFootage, ParamValue};
    let (mut h, dir) = window([1560.0, 2400.0], "read");
    let atlas = dir.0.join("atlas");
    let store = AtlasStore::new(Some(atlas.clone()));
    for take in 1..=3 {
        let mut knobs = SemanticPatch::default();
        let cutoff = 0.25 * take as f32;
        knobs.panels[1].cutoff = cutoff;
        let point = Explored {
            region: "Glass".into(),
            run_started_unix_ms: 1,
            take,
            key: 60,
            hold_ms: 500,
            moved: [("panel_2.cutoff".into(), f64::from(cutoff))].into(),
            descriptors: Descriptors {
                verdict: "ok".into(),
                centroid_hz: Some(700. + 100. * take as f32),
                attack_ms: Some(60.),
                ..Default::default()
            },
        };
        let mut entry = AtlasEntry::explored(point, "Pad", knobs, None, [None; 3], 1).unwrap();
        store.append(None, &mut entry, 1).unwrap();
    }
    let take = |hz: f64| serde_json::json!({"cents_off": 0., "measured_hz": hz, "level_dbfs": -30., "attack_ms": 130.});
    let pair = |midi: f64, hz: f64| serde_json::json!({"midi": midi, "takes": [take(hz), take(hz)]});
    let panel = serde_json::json!([pair(60., 261.63), pair(72., 523.25)]);
    let session = serde_json::json!({"version": 1, "date": "today", "patch": "Pad", "panels": [panel, panel, panel]});
    std::fs::write(atlas.join("my-instrument-v1.json"), session.to_string()).unwrap();
    h.state_mut().lab.bind_atlas(store);

    let mut wrong = Vec::new();
    let mut check = |h: &Window, page: &str, least: usize| {
        let named = named_panels(h);
        assert!(named.len() >= least, "{page}: {named:?}");
        wrong.extend(named.into_iter().filter(|(.., own)| !own).map(|(_, text, _)| format!("{page}: {text}")));
    };
    open(&mut h, Goal::Describe);
    for name in ["Bloom", "Choir"] {
        press(&mut h, name);
        check(&h, name, 1);
    }
    press(&mut h, "Allow all three panels for review");
    check(&h, "Choir, three panels", 3);
    press(&mut h, "Show three ideas");
    press(&mut h, "Compare three ideas");
    check(&h, "Compare three ideas", 6);

    // At these octaves each panel has a key for the note of the recording.
    let mut patch = HardwarePatch::default();
    for (panel, scale) in patch.panels.iter_mut().zip([OctaveFootage::Ft4, OctaveFootage::Ft8, OctaveFootage::Ft4]) {
        panel[pn::SG_SCALE as usize] = scale.encode(Codec::Selector(4));
    }
    h.state().engine.write(|s| s.load_patch("three octaves", patch));
    h.state_mut().test_pitch_reference();
    h.state_mut().lab.finder.protect = [false; 3];
    h.run_steps(SETTLE);
    press(&mut h, "3   Review sound • silent");
    let words = drawn(&h);
    assert!(words.iter().any(|(t, _)| t.starts_with("RIGHT ") && t.ends_with(')')), "no key for RIGHT: {words:?}");
    check(&h, "WAV", 9);

    open(&mut h, Goal::Ratings);
    until(&mut h, |h| h.query_all_by_label("Hear").count() == 3);
    check(&h, "Discover", 3);

    open(&mut h, Goal::Map);
    until(&mut h, |h| h.state().lab.pending.is_none());
    h.get_by_label_contains("Glass  ·  1  ·").hover();
    h.run_steps(SETTLE * 4);
    check(&h, "Sound map", 1);

    open(&mut h, Goal::Instrument);
    until(&mut h, |h| h.query_by_label_contains("12 readings").is_some());
    check(&h, "Pitch", 3);

    h.state().engine.write(|s| {
        let mut patch = HardwarePatch::default();
        patch.mixer[ps3300_core::cc::mixer::CH_ON[1] as usize] = 0;
        s.load_patch("CENTER off", patch);
    });
    open(&mut h, Goal::Teach);
    press(&mut h, "Mark A");
    press(&mut h, "Sketch B");
    h.get_all_by_label("Follow").next().unwrap().click();
    h.run_steps(SETTLE);
    assert!(h.query_by_label_contains("CENTER off").is_some());
    check(&h, "Teach a dial", 2);

    h.state_mut().lab.idea_source = Some([Envelope::Keep; 3]);
    h.state_mut().lab.page = Page::Panels;
    h.run_steps(SETTLE);
    check(&h, "Panels", 3);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A panel's name is in the one color of that panel, or in none.
#[test]
fn a_panel_has_one_color_on_every_page() {
    let (mut h, _dir) = window(DEFAULT_WINDOW, "colors");
    h.state_mut().test_paired_survey();
    let mut seen = [0; 3];
    let mut check = |h: &Window, page: &str| {
        for (i, text, own) in named_panels(h) {
            assert!(own, "{page}: {text}");
            seen[i] += 1;
        }
    };
    open(&mut h, Goal::Describe);
    check(&h, "Describe");
    for name in ["Linger", "Pressure Lock", "Vowel Sieve"] {
        press(&mut h, name);
        check(&h, name);
        for view in ["Signal paths", "Examples", "Resonator 2"] {
            if h.query_by_label(view).is_some() {
                press(&mut h, view);
                check(&h, view);
            }
        }
    }
    open(&mut h, Goal::Survey);
    for (tab, _) in individual::TABS {
        press(&mut h, tab);
        check(&h, tab);
    }
    for goal in [Goal::Motion, Goal::Teach, Goal::Assistant, Goal::Instrument] {
        open(&mut h, goal);
        check(&h, &format!("{goal:?}"));
    }
    assert!(seen.iter().all(|n| *n >= 10), "{seen:?}");
}

#[test]
fn the_tabs_stand_together_and_what_leaves_the_page_stands_after_them() {
    for size in [DEFAULT_WINDOW, MIN_WINDOW] {
        let (mut h, _dir) = window(size, "tabs");
        open(&mut h, Goal::Describe);
        let row = ["Describe", "One dial", "WAV", "My synth", "Sing & talk", "Call"].map(|label| h.get_by_label(label).rect());
        assert!(row.is_sorted_by(|a, b| a.right() < b.left()), "{size:?}: {row:?}");
        assert!(row.iter().all(|r| r.center().y == row[0].center().y), "{size:?}: all on one row, {row:?}");
        assert!(row[4].left() - row[3].right() > row[3].left() - row[2].right(), "{size:?}: apart, {row:?}");
    }
}

/// Each name that does not say what it is says it on hover.
#[test]
fn the_named_pages_say_what_they_are_on_hover() {
    let (mut h, _dir) = window(DEFAULT_WINDOW, "hover");
    h.state_mut().test_paired_survey();
    let says = |h: &mut Window, (name, what): (&str, &str)| {
        h.get_by_label(name).hover();
        h.run_steps(SETTLE * 4);
        assert!(h.query_all_by_label(what).next().is_some(), "{name} does not say {what:?}");
        h.remove_cursor();
        h.run_steps(SETTLE);
    };
    open(&mut h, Goal::Describe);
    QUICK_CHOICES.into_iter().for_each(|choice| says(&mut h, choice));
    open(&mut h, Goal::Survey);
    individual::TABS.into_iter().skip(3).for_each(|tab| says(&mut h, tab));
}

/// The first line of each page of measurements is what it is about, at the size of the rest.
#[test]
fn a_page_of_measurements_opens_with_what_it_shows() {
    let (mut h, _dir) = window(DEFAULT_WINDOW, "sentence");
    h.state_mut().test_paired_survey();
    open(&mut h, Goal::Survey);
    for (tab, what) in individual::TABS.into_iter().take(4) {
        press(&mut h, tab);
        h.remove_cursor();
        h.run_steps(SETTLE);
        let line = h.get_by_label(what).rect();
        let tab = h.get_by_label(tab).rect();
        let small = h.ctx.global_style().text_styles[&egui::TextStyle::Small].size;
        assert!(line.height() > small * 1.5, "{what:?} is in small print: {line:?}");
        assert!(line.top() > tab.top() && line.top() < tab.bottom() + 40.0, "{what:?} at {line:?} under {tab:?}");
    }
}

/// A sound that moves is a movement here, on the buttons that save one too.
#[test]
fn a_sound_that_moves_is_called_a_movement() {
    let (mut h, _dir) = window(DEFAULT_WINDOW, "movement");
    for goal in [Goal::Motion, Goal::Teach] {
        open(&mut h, goal);
        let words = drawn(&h);
        for (text, _) in &words {
            let low = text.to_lowercase();
            let other = ["motion", "gesture", "trajectory"].into_iter().find(|w| low.contains(w));
            assert!(other.is_none(), "{goal:?}: {text:?}");
        }
        assert!(words.iter().any(|(t, _)| t.to_lowercase().contains("movement")), "{goal:?}");
    }
}

/// Without the part of the app that watches the level, and without the synth's own sound read.
#[test]
fn a_refusal_to_play_says_what_to_do() {
    let (h, dir) = window(DEFAULT_WINDOW, "refusal");
    let unread = h.state().sound_on_synth().err();
    assert_eq!(unread, Some("The app has not read your sound from the synth yet. Wait a moment, or press PULL."));

    let fake = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
    let end = std::time::Instant::now() + Duration::from_secs(4);
    while !engine.status().mode_detected || engine.status().capabilities.is_none() {
        assert!(std::time::Instant::now() < end, "the synth did not answer");
        std::thread::sleep(Duration::from_millis(10));
    }
    let (of_window, library) = (engine.clone(), PresetLibrary::new(dir.0.clone()));
    let mut h = Harness::builder().build_eframe(move |cc| Ps3300App::new(None, cc, of_window, library, 3300, true));
    h.run_steps(SETTLE);
    let live = engine.live_patch();
    let file = discovery::hear(&live, &live, [true; 3], "Original").unwrap();
    let why = h.state_mut().perform_motion(&live, file).unwrap_err();
    assert_eq!(why, "The app could not start this. Quit it and open it again.");
}
