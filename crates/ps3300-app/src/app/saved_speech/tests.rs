use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use eframe::egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ps3300_audio::{AudioHub, Role as Input};
use ps3300_core::cc::panel;
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::phrase::{self, LivePhrase, SayTiming};
use ps3300_core::preset::PresetLibrary;
use ps3300_core::profile::NoFreshCalibration;
use ps3300_core::scala::TuningCorrection;
use ps3300_mcp::Ps3300McpServer;
use ps3300_midi::{ConnectionStatus, Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::activity::{AgentNotes, OwnRuns};
use crate::app::stage::tests::window::{Dir, Ends, Mic, feed, key_on_page, wait_until, window};

mod breath;
mod call;
mod kept;
mod late;
mod many;
pub(in crate::app) mod own;

const SR: u32 = 48_000;
const PATIENCE_MS: u64 = 20_000;
/// Frames until a page has its size and its words.
const SETTLE: usize = 8;

/// Each dial rests where the sentence is as it was made, ends where its scale says, and reads back the
/// place it was turned to. BODY's ratio falls as the dial turns up.
#[test]
fn a_dial_rests_in_the_middle_and_comes_back_to_the_place_it_was_turned_to() {
    for d in [MELODY, SPEED, BODY, BREATH] {
        assert_eq!((d.value(0), d.value(HOME), d.value(127)), (d.ends[0], d.rest, d.ends[1]), "{}", d.name);
        for at in 0..=127 {
            assert_eq!(d.place(d.value(at)), at, "{} at {at}", d.name);
        }
    }
    assert!(BODY.value(127) < BODY.value(0));
}

/// Every place of every dial is a value the player takes.
#[test]
fn no_dial_leaves_the_range_a_sentence_can_take() {
    for at in 0..=127 {
        let to = PhraseControls { pitch: MELODY.value(at), speed: SPEED.value(at), tract: BODY.value(at), breath_db: BREATH.value(at), ..Default::default() };
        assert_eq!(to.check(), Ok(()), "{at}");
    }
}

#[test]
fn why_a_sentence_stopped_is_said_without_the_switchs_own_words() {
    assert_eq!(
        in_words("Stage switch: Kept sound stopped: the policy stopped: the speaker saver was turned off").as_deref(),
        Some("Stopped: the speaker saver was turned off")
    );
    assert_eq!(in_words("Stage switch: Kept sound not started: Mute Call first").as_deref(), Some("Not started: Mute Call first"));
    assert_eq!(in_words("Stage switch: Voice stopped: the mic input stopped"), None, "another mode's trouble is not this page's");
}

/// The window over a synth whose sound has knobs between two MIDI steps, with a synth input, no
/// microphone and Call muted, open at Play from the keys.
struct Page {
    h: Harness<'static, Ps3300App>,
    /// A look at what the window's server holds, from beside it.
    server: Ps3300McpServer,
    engine: Arc<Engine>,
    synth: FakeSynth,
    hub: Arc<AudioHub>,
    home: ProgramImage,
    _ends: Ends,
    _return: Mic,
    _dir: Dir,
}

impl Page {
    fn open(tag: &str) -> Self {
        let mut home = ProgramImage::from_patch(&HardwarePatch::default());
        for (p, cc, value) in [(0, panel::SG_FINE, 536), (1, panel::DLPF_CUTOFF, 701), (2, panel::RESO_INT, 333)] {
            assert!(home.set_ten_bit(CcTarget::Panel(p), cc, value));
        }
        let dir = Dir::new(&format!("saved-speech-{tag}"));
        let synth = FakeSynth::with_panel_response(home.clone());
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let heard = feed(&hub, Input::Synth, vec![0.03125; 480], SR, Arc::new(AtomicBool::new(true)));
        let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
        let mut h = window(engine.clone(), Some(server.new_session()), &dir);
        let ends = Ends(engine.clone());
        assert!(wait_until(|| engine.status().mode_detected && engine.image_on_synth().as_ref() == Some(&home), PATIENCE_MS));
        h.run_steps(SETTLE);
        let mut page = Self { h, server, engine, synth, hub, home, _ends: ends, _return: heard, _dir: dir };
        for label in ["Start here", "Transform", "Play from the keys"] {
            page.press(label);
        }
        page
    }

    fn press(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(SETTLE);
    }

    /// Choose `name` in the list of kept sounds, which shows as little as the line of the one that is
    /// chosen, so the player scrolls to it first.
    fn choose(&mut self, name: &str) {
        self.h.get_by_label(name).scroll_to_me();
        self.h.run_steps(SETTLE);
        self.press(name);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let until = Instant::now() + Duration::from_millis(PATIENCE_MS);
        while !done(self) {
            let app = self.h.state();
            assert!(Instant::now() < until, "{what}: {:?} {:?}", app.stage_switch.problem(), app.start.saved.said);
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn live(&self) -> Option<LivePhrase> {
        self.engine.policy_status().and_then(|p| p.phrase)
    }

    fn says(&self, words: &str) -> bool {
        self.h.query_by_label_contains(words).is_some()
    }

    fn note_ons(&self, panel: u8, key: u8) -> usize {
        self.synth.received().iter().filter(|m| m.len() == 3 && m[0] == 0x90 | panel && m[1] == key && m[2] > 0).count()
    }
}

/// From opening the page to the player's own sound, by the buttons and the keys alone. Opening it and
/// choosing a sentence send nothing, and no program is written.
#[test]
fn a_player_hears_a_sentence_plays_it_on_a_key_and_has_the_sound_back() {
    let mut p = Page::open("whole");
    assert!(p.says("Nothing plays until Hear it"));
    let sent = p.synth.received().len();
    p.press("Black cat");
    assert!(p.engine.policy_status().is_none());
    assert_eq!(p.synth.received_since(sent), Vec::<Vec<u8>>::new(), "choosing is silent");

    p.press("Hear it");
    p.until("it says itself", |p| p.live().is_some_and(|l| l.playing));
    assert!(!p.h.state().stage, "the player stays on this page");
    assert!(p.hub.input(Input::Mic).is_none());
    p.until("the strip says it runs", |p| p.says("Stage: KEPT SOUND running"));

    p.synth.play_key(67, true);
    p.until("a key says it there", |p| p.live().is_some_and(|l| l.playing && l.key == Some(67)));
    p.until("the page names the key", |p| p.says("Saying it on G4"));
    p.press("Stop");
    p.until("it asks for the lift", |p| p.says("Release the keys to finish."));
    assert!(p.says("Stage: KEPT SOUND stopped")&& p.h.query_all_by_label("Stop now").count() == 2, "the page and the strip");
    p.synth.play_key(67, false);
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    p.until("to the last bit", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
    assert!(p.synth.program_writes().is_empty() && p.engine.policy_status().is_none());
}

/// The computer's keys and the drawn keyboard say the sentence and not the patch. CENTER is the panel
/// the app plays the voice's key on, and RIGHT makes only the noise.
#[test]
fn a_key_on_the_drawn_keyboard_says_the_sentence_and_does_not_play_the_patch() {
    // The keys that play the patch from this window. The engine's status does not list them.
    let patch = |p: &Page| p.h.state().held.sounding().to_vec();
    let mut p = Page::open("drawn");
    // One held from before the start is no press of the sentence, which says itself on a key of its own.
    p.h.key_down(Key::A);
    p.until("it plays the patch", |p| p.note_ons(2, 60) > 0);
    assert_eq!(patch(&p), [60]);
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    for _ in 0..30 {
        p.h.step();
        assert_ne!(p.live().unwrap().key, Some(60), "the key held from before says it");
        std::thread::sleep(Duration::from_millis(10));
    }
    p.h.key_up(Key::A);
    p.h.run_steps(3);

    let right = p.note_ons(2, 60);
    p.h.key_down(Key::A);
    p.until("the key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(60)));
    assert_eq!(p.note_ons(2, 60), right, "the patch is not played on RIGHT");
    assert!(patch(&p).is_empty(), "nor held by the window under the sentence's key");
    p.h.key_up(Key::A);
    p.until("the lift stops it", |p| p.live().is_some_and(|l| !l.playing && l.key.is_none()));
    assert!(patch(&p).is_empty() && p.h.state().stage_switch.keys_on_screen().is_empty(), "a key is still held after the lift");
}

/// The page says in one line whether the next one is put in tune, and of one that runs whether it was. The
/// whole of why stands under Details. With no calibration to go by it says there where to get one, and the
/// buttons it names lead there. Where there has never been one the line has no fault to tell of. Seen failing
/// with that case told as the others are: "Not put in tune: there is no tuning check yet."
///
/// The words that part of a sentence came late take the place of this line after Stop, and a busy Mac brings
/// them, so they are left out here. Seen failing with every sentence taken for late and the words let in.
#[test]
fn the_page_says_whether_what_it_plays_is_put_in_tune() {
    let mut p = Page::open("tuned");
    p.h.state_mut().start.on_a_calm_mac = true;
    p.press("Black cat");
    let steps = [
        (["It will play as the synth is tuned now. See Details.", "It plays as the synth is tuned now. See Details."],"Not put in tune: there is no calibration."),
        (["It will play in tune.", "It plays in tune."], "In tune by the calibration, just made."),
    ];
    for (n, ([next, runs], whole)) in steps.into_iter().enumerate() {
        p.until("it speaks of the next one", |p| p.says(next));
        let to_get_one = ["Create", "Connect an assistant"];
        let how = format!("ask an assistant to measure the tuning: {}.", to_get_one.join(", "));
        assert!(!p.says(whole) && !p.says(&how), "{next}: more than a line of it");
        p.press("Details");
        assert_eq!((p.says(whole), p.says(&how)), (true, n == 0), "{next}");
        p.press("Details");
        if n == 0 {
            for label in to_get_one {
                p.press(label);
            }
            assert!(p.says("Work with a music assistant"));
            for label in ["Transform", "Play from the keys"] {
                p.press(label);
            }
        }
        p.press("Hear it");
        p.until("and of the one that runs", |p| p.live().is_some() && p.says(runs));
        let by = TuningCorrection { table_offset_cents: Some([0.0; 12]), ..Default::default() };
        p.engine.record_session_tuning([Some(by); 3], Instant::now(), None);
        if n == 0 {
            p.until("it says why it is not", |p| p.says("Not put in tune: the tuning check is newer. Press Stop, then Hear it."));
        }
        p.press("Stop");
        p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    }
}

/// "See Details." is kept by one press: why the sound is not in tune, and how to get a check, are inside the
/// window once Details is open, with no scrolling. Seen failing with them under the line on recordings and the
/// page left where it was: both began at the page's lower edge or past it.
#[test]
fn details_shows_why_it_is_not_in_tune_without_scrolling() {
    let mut out = Vec::new();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        for stands in [Stands::Idle, Stands::Runs(Box::new(LivePhrase { in_tune: false, ..*saying() }))] {
            let view = View { stands, sentences: rows::kept(&["Rain", "Wind"]), chosen: Some("Rain struck".into()), ..view(Stands::Idle) };
            let mut h = picture(size, view.clone());
            h.get_by_label_contains("See Details.");
            h.get_by_label("Details").click();
            h.run_steps(60);
            let page = h.ctx.memory(|m| m.area_rect(eframe::egui::Id::unique(Some("Start here")))).unwrap();
            for words in [in_tune_in_words(&view.tuned).as_str(), GET_ONE] {
                let at = h.get_by_label(words).rect();
                if !page.contains_rect(at) {
                    out.push(format!("{size:?}: {words:.40} at {} to {}, the page ends at {}", at.top(), at.bottom(), page.bottom()));
                }
            }
        }
    }
    assert!(out.is_empty(), "{out:#?}");
}

/// What the page is refused stays there in words until the next press, with the button that mends it.
#[test]
fn a_start_with_call_open_says_so_and_mute_call_mends_it() {
    let mut p = Page::open("call");
    p.press("Black cat");
    p.hub.set_call_private(false);
    p.h.run_steps(SETTLE);
    assert!(p.says("Mute Call first, so that nobody on a call hears this."));
    p.press("Hear it");
    assert!(p.engine.policy_status().is_none(), "the button is shut");
    p.press("Mute Call");
    assert!(p.hub.call_private());
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
}

/// A scene would keep the sentence's own patch as the player's.
#[test]
fn a_scene_is_not_saved_from_a_sentence() {
    let mut p = Page::open("scene");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    let why = p.h.state().scene_to_save("Verse").unwrap_err();
    assert!(why.contains("kept sound that plays is temporary"), "{why}");
}

/// A scene pressed while a key still holds a stopped sentence loads at the lift, and is not given up
/// after the 2 s another mode has to stop.
#[test]
fn a_scene_pressed_over_a_held_sentence_loads_at_the_lift() {
    let mut p = Page::open("recall");
    let mut scene = p.h.state().test_scene();
    scene.name = "Verse".into();
    scene.patch.set(CcTarget::Panel(0), panel::RESO_1, 20);
    p.press("Black cat");
    p.press("Hear it");
    p.synth.play_key(60, true);
    p.until("the key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(60)));
    p.h.state_mut().person_change(Ok(scene));
    let until = Instant::now() + stage_switch::SWITCH_WAIT + Duration::from_millis(500);
    while Instant::now() < until {
        p.h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(p.live().is_some_and(|l| l.waits_for_the_lift));
    p.synth.play_key(60, false);
    p.until("the scene is loaded", |p| p.engine.policy_status().is_none() && p.engine.live_patch().get(CcTarget::Panel(0), panel::RESO_1) == 20);
}

/// A key held in the window is let go for the scene as it is for a mode. The run would wait 1.5 s for
/// one it is told nothing of (`WINDOW_KEYS_LAST` in `policy_tools`), so none that does ends sooner.
#[test]
fn a_scene_pressed_over_a_key_on_screen_does_not_wait_for_it_to_time_out() {
    let mut p = Page::open("recall-drawn");
    let mut scene = p.h.state().test_scene();
    scene.name = "Verse".into();
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    p.h.key_down(Key::A);
    p.until("the key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(60)));
    let from = Instant::now();
    p.h.state_mut().person_change(Ok(scene));
    p.until("the sentence is over", |p| p.engine.policy_status().is_none());
    assert!(from.elapsed() < Duration::from_millis(1_500), "{:?}", from.elapsed());
}

/// The refusals name a control as the window does, and the saver is where they say. That Settings has a
/// "Synth audio input" is checked by its own tests, since this window is built without Settings.
#[test]
fn what_a_refusal_sends_the_player_to_is_there_by_that_name() {
    let mut p = Page::open("names");
    p.engine.write(|s| s.limiter.speaker_saver = false);
    p.h.run_steps(SETTLE);
    assert!(p.says("Turn on Speaker saver at the top of the window."));
    let saver = p.h.get_by_label("Speaker saver").rect();
    assert!(saver.bottom() < 100.0, "{saver:?}");
    p.engine.write(|s| s.limiter.speaker_saver = true);
    p.hub.close(Input::Synth);
    p.h.run_steps(SETTLE);
    assert!(p.says("Choose the Synth audio input in Settings."));
}

/// Stopped on Stage with a key down, it asks for the lift there too. The run holds the panels shut, so
/// none is called turned down. PATCH pressed again leaves it alone, where a PANIC would cost the exact
/// return.
#[test]
fn stage_asks_for_the_lift_and_patch_pressed_again_keeps_the_exact_return() {
    let mut p = Page::open("stage-lift");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    p.h.state_mut().stage = true;
    p.synth.play_key(67, true);
    // Not that it plays: it is over in 1.7 s, and one frame of Stage can take longer on a busy machine.
    p.until("the key says it", |p| p.live().is_some_and(|l| l.key == Some(67)));
    p.press("MODE PATCH");
    p.until("it waits", |p| p.live().is_some_and(|l| l.waits_for_the_lift));
    let panics = p.engine.panic_count();
    // Why a panel is shut is printed once it has stood for a second.
    let until = Instant::now() + Duration::from_millis(1_400);
    while Instant::now() < until {
        p.h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let at = p.h.state().stage_page.test_player();
    let (rows, shut) = (stage_play::words::rows(at), at.shut.map(|why| why.map(|why| why.says(true))));
    p.press("MODE PATCH");
    let again = p.engine.panic_count() - panics;
    assert_eq!((rows[0].text.as_str(), shut, again), ("RELEASE THE KEYS", [Some("release the keys"); 3], 0));
    p.synth.play_key(67, false);
    p.until("it is known what came back", |p| p.h.state().stage_switch.sentence_came_back().is_some());
    assert_eq!(p.h.state().stage_switch.sentence_came_back(), Some((CameBack::Exactly, false)));
    p.until("to the last bit", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
}

/// Stage's own keyboard says it too, and while it waits for the lift no key there sounds the patch.
#[test]
fn the_keys_on_stage_say_it_and_none_sounds_the_patch_while_it_ends() {
    let mut p = Page::open("stage");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    p.h.state_mut().stage = true;
    p.h.run_steps(SETTLE);
    let at = key_on_page(&p.h, 60);
    let hold = |p: &mut Page| {
        p.h.hover_at(at);
        p.h.step();
        p.h.drag_at(at);
        p.h.step();
    };
    hold(&mut p);
    p.until("Stage's key says it", |p| p.live().is_some_and(|l| l.key == Some(60)));
    p.h.drop_at(at);
    p.synth.play_key(67, true);
    p.until("the synth's key says it", |p| p.live().is_some_and(|l| l.key == Some(67)));
    p.h.state_mut().set_stage_by_hand(StageMode::Off);
    p.until("it waits", |p| p.live().is_some_and(|l| l.waits_for_the_lift));
    let right = p.note_ons(2, 60);
    hold(&mut p);
    for _ in 0..30 {
        p.h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(p.note_ons(2, 60), right, "the patch sounded under the key");
    p.h.drop_at(at);
    p.h.step();
    p.synth.play_key(67, false);
    p.until("the synth holds its own sound", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
}

/// A dial turned on the page reaches the sentence that runs.
#[test]
fn a_dial_dragged_on_the_page_moves_the_sentence() {
    let mut p = Page::open("dial");
    p.press("Black cat");
    p.press("Hear it");
    p.until("it runs", |p| p.live().is_some());
    let at = p.h.get_by_label("Speed").rect().center();
    p.h.hover_at(at);
    p.h.step();
    p.h.drag_at(at);
    p.h.step();
    p.h.hover_at(at + Vec2::new(0.0, 40.0));
    p.h.step();
    p.h.drop_at(at + Vec2::new(0.0, 40.0));
    p.h.step();
    let to = p.h.state().stage_switch.sentence_dials();
    assert!(to.speed < 0.9 && (to.pitch, to.tract, to.breath_db) == (1.0, 1.0, 0.0), "{to:?}");
    // With no character the run stands at none of it, whatever How much says.
    let run = PhraseControls { amount: 0.0, ..to };
    p.until("the run has it", |p| p.live().is_some_and(|l| l.controls == run));
}

/// XY Morph open beside the page, no corner captured: a drag over it under a sentence changes no
/// control. The sentence goes on, no undo step holds a moment of it, and the sound comes back whole.
#[test]
fn a_drag_over_an_empty_xy_pad_leaves_the_sentence_going() {
    let mut p = Page::open("pad");
    p.press("Black cat");
    p.press("Hear it");
    p.h.state_mut().test_ui(true, false, None);
    p.h.run_steps(SETTLE);
    p.synth.play_key(60, true);
    p.until("the key says it", |p| p.live().is_some_and(|l| l.playing && l.key == Some(60)));
    let steps = p.engine.read(|s| s.history.len());
    let pad = |p: &Page, x: f32| p.h.get_by_label("Drag to morph between the four corner patches.").rect().left_bottom() + Vec2::new(x, 110.0);
    p.h.drag_at(pad(&p, 110.0));
    for x in [110.0, 70.0, 40.0] {
        p.h.hover_at(pad(&p, x));
        p.h.run_steps(2);
    }
    p.h.drop_at(pad(&p, 40.0));
    p.h.run_steps(SETTLE);
    assert!(p.h.state().xy.x < 0.4, "the pad was dragged");
    assert!(p.live().is_some(), "it goes on: {:?}", p.h.state().stage_switch.problem());
    assert_eq!(p.engine.read(|s| s.history.len()), steps);
    p.press("Stop");
    p.synth.play_key(60, false);
    p.until("the sound is back", |p| p.says("Your own sound is back, exactly as it was."));
    p.until("to the last bit", |p| p.synth.edit_buffer().as_ref() == Some(&p.home));
}

fn view(stands: Stands) -> View {
    View {
        sentences: phrase::listed(None),
        chosen: Some("Black cat".into()),
        weaves: false,
        dials: PhraseControls::default(),
        movements: [("Rising hum", 2, false), ("Breathe", 0, true)]
            .map(|(name, again, repeats)| Movement { name: name.into(), does: Ok("The sound gets louder and softer.".into()), again, repeats })
            .into(),
        movement: None,
        depth: 1.0,
        wav: FromWav::Rests,
        stands,
        ready: Ok(()),
        problem: None,
        held_down: Vec::new(),
        kept: Vec::new(),
        came_back: None,
        tuned: Err(NoFreshCalibration::Old(10 * 24 * 3600)),
        timing: None,
        call: stage_switch::Call::Muted,
    }
}

fn saying() -> Box<LivePhrase> {
    Box::new(LivePhrase {
        name: "Black cat".into(),
        says: String::new(),
        playing: true,
        waits_for_the_lift: false,
        ends: None,
        key: Some(60),
        progress: 0.4,
        controls: PhraseControls::default(),
        phrases: 2,
        late_ticks: 0,
        frames_passed_over: 0,
        turned: Vec::new(),
        in_tune: true,
        timing: SayTiming::default(),
    })
}

/// A window that shows the page in one state, over a fake synth that is on and heard.
struct Still {
    h: Harness<'static, Ps3300App>,
    _ends: Ends,
    _return: Mic,
    _dir: Dir,
}

impl std::ops::Deref for Still {
    type Target = Harness<'static, Ps3300App>;

    fn deref(&self) -> &Self::Target {
        &self.h
    }
}

impl std::ops::DerefMut for Still {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.h
    }
}

/// The page over the front panel in a window of `size`, showing `view`.
fn picture(size: [f32; 2], view: View) -> Still {
    let dir = Dir::new("saved-speech-pictures");
    let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth), ..Default::default() });
    let ends = Ends(engine.clone());
    let hub = Arc::new(AudioHub::new());
    hub.set_call_private(true);
    let heard = feed(&hub, Input::Synth, vec![0.03125; 480], SR, Arc::new(AtomicBool::new(true)));
    let library = || PresetLibrary::new(dir.0.join("presets"));
    let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), library(), hub).window_session();
    assert!(wait_until(|| engine.status().mode_detected && engine.has_edit_buffer(), PATIENCE_MS));
    let mut status = engine.status();
    status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
    status.midi_enabled = true;
    let lib = library();
    let mut h = Harness::builder()
        .with_size((size[0], size[1]))
        .with_pixels_per_point(1.0)
        .wgpu()
        .build_eframe(move |cc| Ps3300App::new(None, cc, engine, lib, 3300, true).with_stage_server(server));
    h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
    h.state_mut().start.saved.shown = Some(view);
    h.run_steps(SETTLE);
    for label in ["Start here", "Transform", "Play from the keys"] {
        h.get_by_label(label).click();
        h.run_steps(SETTLE);
    }
    h.remove_cursor();
    h.run_steps(SETTLE);
    Still { h, _ends: ends, _return: heard, _dir: dir }
}

/// The heading, the line beside Details and the toolbar speak of one synth. Seen failing with an engine that
/// has none under the pictures: "synth not connected" under "PS-3300 connected".
#[test]
fn a_picture_of_the_page_says_the_same_of_the_synth_everywhere() {
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let h = picture(size, view(Stands::Idle));
        assert!(h.query_by_label("PS-3300 connected").is_some());
        for wrong in ["not connected", "not confirmed", "no input chosen", "not read yet"] {
            assert!(h.query_by_label_contains(wrong).is_none(), "{size:?}: {wrong}");
        }
        all_inside(&h, &["Say a recording"]);
    }
}

/// Whether the button named `label` is drawn in another color than the page beside it.
fn is_raised(h: &mut Harness<'static, Ps3300App>, label: &str) -> bool {
    let (at, image) = (h.get_by_label(label).rect(), h.render().unwrap());
    let y = at.center().y as u32;
    image.get_pixel((at.left() + 3.0) as u32, y) != image.get_pixel((at.left() - 2.0) as u32, y)
}

/// Before anything is chosen each sentence looks like what to press, and the grey Hear it says what comes
/// first. Seen failing with the buttons drawn as plain words, and with no words beside Hear it.
#[test]
fn with_nothing_chosen_the_sentences_are_buttons_and_hear_it_says_what_comes_first() {
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        let mut wrong = Vec::new();
        for (chosen, raised) in [(None, true), (Some("Black cat".to_owned()), false)] {
            let mut h = picture(size, View { chosen, ..view(Stands::Idle) });
            for label in ["Fresh bread", "Row your boat", "Wash the cup"] {
                if is_raised(&mut h, label) != raised {
                    wrong.push(format!("{label} raised: {}", !raised));
                }
            }
            if h.query_by_label("Choose a sentence first.").is_some() != raised {
                wrong.push(format!("the words beside Hear it, with one chosen: {}", !raised));
            }
        }
        assert!(wrong.is_empty(), "{size:?}: {wrong:#?}");
    }
    let says = |view: View| now(&view).map(|(says, _)| says);
    let none = View { chosen: None, ..view(Stands::Idle) };
    assert_eq!(says(View { sentences: rows::kept(&["Glass"]), ..none.clone() }).as_deref(), Some("Choose a sentence or a sound first."));
    let no = NotReady { why: "Choose the Synth audio input in Settings.".into(), ..Default::default() };
    assert_eq!(says(View { ready: Err(no), ..none }).as_deref(), Some("Choose the Synth audio input in Settings."), "what is in the way comes first");
}

#[test]
fn the_page_idle_playing_and_waiting_at_both_sizes() {
    let turned = PhraseControls { pitch: 0.0, speed: 0.8, tract: 0.93, breath_db: 4.0, ..Default::default() };
    let states = [
        // As a person meets it who has made no tuning check.
        ("saved_speech", View { chosen: None, tuned: Err(NoFreshCalibration::None), ..view(Stands::Idle) }),
        ("saved_speech_says", View { dials: turned, ..view(Stands::Runs(saying())) }),
        ("saved_speech_waits", View { dials: turned, ..view(Stands::Rests { keys: true }) }),
        // Its words take two lines.
        ("saved_speech_rhyme", View { chosen: Some("Row your boat".into()), ..view(Stands::Idle) }),
    ];
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (size, tail) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        for (name, view) in &states {
            let mut h = picture(size, view.clone());
            h.snapshot(format!("{name}{tail}"));
            snapshots.extend(h.take_snapshot_results());
        }
    }
}

/// Each of `labels` is drawn whole inside the page's own window: none is cut or scrolled away.
fn all_inside(h: &Harness<'static, Ps3300App>, labels: &[&str]) {
    // The window's id is made from its title, which may be none.
    let page = h.ctx.memory(|m| m.area_rect(eframe::egui::Id::unique(Some("Start here")))).expect("the page is open");
    for label in labels {
        let at = h.get_by_label(label).rect();
        assert!(page.contains_rect(at), "{label} at {at:?} is outside {page:?}");
    }
}

/// With every line it can have at once and more sounds than fit, the buttons, the four dials and the two
/// rows under them are still inside the window at its least size, with no scrolling.
#[test]
fn the_fullest_page_keeps_its_buttons_and_dials_in_the_least_window() {
    let size = crate::app::MIN_WINDOW;
    let refused = NotReady { why: "Mute Call first, so that nobody on a call hears this.".into(), mute_call: true, ..Default::default() };
    let sounds: Vec<String> = (1..=20).map(|n| format!("Recording {n}")).collect();
    let full = View {
        sentences: rows::kept(&sounds.iter().map(String::as_str).collect::<Vec<_>>()),
        ready: Err(refused),
        problem: Some("Stopped: the synth went away. Connect it and press Hear it again".into()),
        came_back: Some((CameBack::Rounded, true)),
        timing: Some(late::BUSY),
        ..view(Stands::Idle)
    };
    // One of many sounds, and the rhyme, which has two lines of words.
    for chosen in ["Recording 1 struck", "Row your boat"] {
        let page = picture(size, View { chosen: Some(chosen.into()), ..full.clone() });
        all_inside(&page, &["Hear it", "Mute Call", "Melody", "Speed", "Body size", "Breath", "Plain", "None"]);
    }
}

mod rows;
