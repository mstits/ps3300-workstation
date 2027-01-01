//! What the page is drawn from and where its asks go, in the real window over a fake synth.

use std::sync::atomic::{AtomicBool, Ordering};

use eframe::App;
use eframe::egui::{Event, Pos2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ps3300_audio::AudioHub;
use ps3300_audio::call::{CallDevices, CallOutput, OutputDevice};
use ps3300_audio::hub::InputDevice;
use ps3300_core::preset::PresetLibrary;
use ps3300_core::settings;
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::settings_tools::{Reach, attach};
use ps3300_midi::{Claimant, Engine, EngineConfig, FakeSynth, ProgramImage};

use super::super::front_panel::{KEY_HOLD_MS, KEY_VELOCITY};
use super::super::stage::tests::window::{Dir, Ends, Mic, feed, frames_until, key_on_page, wait_until, window};
use super::*;

pub(super) const SR: u32 = 48_000;
const PATIENCE_MS: u64 = 20_000;
/// The synth's own interface, which [`feed`] names so.
const INTERFACE: &str = "Test Synth";

/// The window on Stage over a fake synth, with settings of its own, a computer with two outputs, the
/// synth's input open and, where a voice is given, a microphone. The run ends before the window goes, so
/// the fields drop in this order.
pub(super) struct Rig {
    _ends: Ends,
    pub h: Harness<'static, Ps3300App>,
    engine: Arc<Engine>,
    pub fake: FakeSynth,
    home: Arc<SettingsHome>,
    /// The voice comes in, and the synth sounds, while these are set.
    pub voiced: Arc<AtomicBool>,
    pub plays: Arc<AtomicBool>,
    _fed: Vec<Mic>,
    _dir: Dir,
}

impl Rig {
    pub fn new(tag: &str, voice: Option<Vec<f32>>) -> Self {
        Self::with(tag, voice, true, |_, _| Err("this test opens no device".into()))
    }

    /// [`Self::new`], with the fake synth on its port or in no window yet ([`Engine::set_demo`] puts it
    /// there), and with an input opened by `open`.
    fn with(tag: &str, voice: Option<Vec<f32>>, plugged: bool, open: impl Fn(Option<&str>, u16) -> Result<Arc<HubInput>, String> + Send + Sync + 'static) -> Self {
        let first = ProgramImage::from_patch(&HardwarePatch::default());
        let fake = if plugged { FakeSynth::new() } else { FakeSynth::demo(first.clone()) };
        // SING's pots go in a dump, which is built on the synth's own edit buffer.
        fake.set_edit_buffer(first);
        Self::with_instrument(tag, voice, plugged, fake, open)
    }

    fn with_instrument(tag: &str, voice: Option<Vec<f32>>, plugged: bool, fake: FakeSynth,
                       open: impl Fn(Option<&str>, u16) -> Result<Arc<HubInput>, String> + Send + Sync + 'static) -> Self {
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: plugged.then(|| fake.clone()), ..Default::default() });
        let dir = Dir::new(&format!("view-{tag}"));
        let hub = Arc::new(AudioHub::new());
        let (voiced, plays) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let saw = (0..SR as usize).map(|i| 0.4 * ((i as f32 * 110.0 / SR as f32).fract() - 0.5)).collect();
        let mut fed = vec![feed(&hub, Role::Synth, saw, SR, plays.clone())];
        fed.extend(voice.map(|v| feed(&hub, Role::Mic, v, SR, voiced.clone())));
        let presets = dir.0.join("presets");
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(open),
            list: Arc::new(|| vec![InputDevice { name: "SM7dB".into(), channels: 1 }]),
            presets: Arc::new(move |_| presets.clone()),
        };
        let home = SettingsHome::load(dir.0.join(settings::FILE_NAME), &settings::Flags::default(), reach);
        home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(|| ["MacBook Pro Speakers", "Phones", INTERFACE].map(|n| OutputDevice { name: n.into(), channels: 2 }).into()),
            open: Box::new(|name, synth, voice, levels| Ok(CallOutput::synthetic(name, synth, voice, levels))),
            default: || Some("MacBook Pro Speakers".into()),
            installed: || false,
            watch: false,
        }));
        attach(&engine, home.clone());
        let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
        if plugged {
            assert!(wait_until(|| engine.status().connection.is_connected(), PATIENCE_MS), "the fake synth is on the port");
            engine.request_current_dump();
            assert!(wait_until(|| engine.has_edit_buffer(), PATIENCE_MS), "its edit buffer is read");
        }
        let mut h = window(engine.clone(), Some(server), &dir);
        h.state_mut().test_open_stage(hub);
        h.run_steps(3);
        let mut rig = Self { _ends: Ends(engine.clone()), h, engine, fake, home, voiced, plays, _fed: fed, _dir: dir };
        // Each feed begins with a short sound.
        rig.until(|h| h.state().stage_page.test_player().sound.is_some_and(|db| db < -100.0), "the synth's input is quiet");
        rig
    }

    pub fn until(&mut self, done: impl Fn(&Harness<'static, Ps3300App>) -> bool, what: &str) {
        let came = frames_until(&mut self.h, done, PATIENCE_MS);
        assert!(came, "{what}: {:?}", self.player());
    }

    pub fn player(&self) -> &Player {
        self.h.state().stage_page.test_player()
    }

    fn start(&mut self, mode: StageMode) {
        self.h.state_mut().choose_stage_mode(mode);
        self.until(|h| h.state().stage_switch.run().is_some(), "the mode runs");
    }

    /// The frames of the next `ms`, each given to `look`.
    fn goes_on(&mut self, ms: u64, mut look: impl FnMut(&Player)) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            self.h.step();
            look(self.player());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// What the first order row prints, and the line under it.
    fn keys_row(&self) -> (String, String) {
        let row = words::rows(self.player()).remove(0);
        (row.text, row.line)
    }

    fn click(&mut self, label: &str) {
        self.h.get_by_label(label).click();
        self.h.run_steps(2);
    }

    fn at_key(&self, key: u8) -> Pos2 {
        key_on_page(&self.h, key)
    }

    /// The pointer goes down on `key`. Gives where the messages of it begin.
    fn press(&mut self, key: u8) -> usize {
        let (at, from) = (self.at_key(key), self.fake.received().len());
        self.h.drag_at(at);
        self.h.run_steps(2);
        from
    }

    fn let_go(&mut self) {
        let at = self.at_key(48);
        self.h.drop_at(at);
        self.h.run_steps(2);
    }

    /// The notes the synth has been sent since message `from`, as (channel, key, struck), in order.
    fn notes(&self, from: usize) -> Vec<(u8, u8, bool)> {
        let note = |m: &Vec<u8>| match m[..] {
            [s, k, v] if matches!(s & 0xF0, 0x80 | 0x90) => Some((s & 0x0F, k, s & 0xF0 == 0x90 && v > 0)),
            _ => None,
        };
        self.fake.received_since(from).iter().filter_map(note).collect()
    }

    /// The keys struck since message `from`, whoever played them, are all up again.
    fn all_up(&self, from: usize) -> bool {
        let keys = struck(&self.fake, from);
        !keys.is_empty() && keys.iter().all(|(_, k)| self.released(from, *k))
    }

    /// The synth has let go of `key` on every channel since `from`.
    fn released(&self, from: usize, key: u8) -> bool {
        let notes = self.notes(from);
        let last = |c: u8| notes.iter().rfind(|(ch, k, _)| (*ch, *k) == (c, key)).map(|(.., on)| *on);
        let mut struck = notes.iter().filter(|(_, k, on)| *k == key && *on).peekable();
        struck.peek().is_some() && struck.all(|(c, ..)| last(*c) == Some(false))
    }
}

// This hold belongs to the engine. Letting go of the window's own keys cannot end it.
fn external_hold(rig: &Rig) -> usize {
    rig.engine.sustain(&[(60, Some(0))], 90, 10_000).unwrap();
    assert!(wait_until(|| rig.fake.received().iter().any(|m| m[..] == [0x90, 60, 90]), PATIENCE_MS));
    rig.fake.received().len()
}

fn assert_window_stopped(rig: &Rig, from: usize) {
    let sent = rig.fake.received_since(from);
    for msg in [[0x80, 60, 0], [0xb0, 123, 0], [0xb0, 120, 0]] {
        assert!(sent.iter().any(|m| m[..] == msg), "missing {msg:?} at window exit in {sent:?}");
    }
    assert!(!rig.engine.worker_status().alive);
    assert!(rig.engine.sustain(&[(60, Some(0))], 90, 1_000).is_err());
}

#[test]
fn window_stop_on_quit_releases_only_this_engine_before_returning() {
    let mut rig = Rig::new("quit-held", None);
    let other = Rig::new("quit-neighbour", None);
    let from = external_hold(&rig);
    let other_from = external_hold(&other);
    let ct = crate::CancellationToken::new();
    let engine = rig.engine.clone();
    crate::with_window_engine(&engine, ct.clone(), |_| {
        rig.h.state_mut().on_exit(None);
        // On macOS Quit can end the process here, without returning from the event loop.
        assert_window_stopped(&rig, from);
        assert!(other.engine.worker_status().alive);
        assert!(other.notes(other_from).is_empty());
    });
    assert!(ct.is_cancelled());
    assert_eq!(rig.engine.panic_count(), 1, "event loop return repeated the stop");
}

#[test]
fn window_stop_on_unwind_even_when_the_server_still_owns_the_engine() {
    let rig = Rig::new("unwind-held", None);
    let from = external_hold(&rig);
    let ct = crate::CancellationToken::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::with_window_engine(&rig.engine, ct.clone(), |_| panic!("window failure"));
    }));
    assert!(result.is_err());
    assert_window_stopped(&rig, from);
    assert!(ct.is_cancelled());
}

/// A key pressed on the page in PATCH sends what the same key on the main window's keyboard sends, a drag
/// goes on to the next key, and the page has the key as its notes. Seen failing with `page_keys` giving
/// `hold_keys` nothing.
#[test]
fn a_key_on_the_page_plays_the_patch_as_the_main_keyboard_does() {
    let mut rig = Rig::new("keys", None);
    let from = rig.fake.received().len();
    rig.h.state_mut().hold_keys(vec![60]);
    let struck = |rig: &Rig, from: usize, key: u8| rig.fake.received_since(from).iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[1..] == [key, KEY_VELOCITY]).cloned().collect::<Vec<_>>();
    assert!(wait_until(|| struck(&rig, from, 60).len() == 3, PATIENCE_MS), "a panel each");
    let main = struck(&rig, from, 60);
    rig.h.run_steps(2);
    assert!(wait_until(|| rig.released(from, 60), PATIENCE_MS), "nothing on the page holds it");

    let from = rig.press(60);
    assert!(wait_until(|| struck(&rig, from, 60).len() == main.len(), PATIENCE_MS));
    assert_eq!(struck(&rig, from, 60), main);
    rig.h.run_steps(1);
    assert_eq!(rig.player().held, [60]);
    let next = rig.at_key(62);
    rig.h.hover_at(next);
    rig.h.run_steps(2);
    assert!(wait_until(|| rig.released(from, 60) && struck(&rig, from, 62).len() == main.len(), PATIENCE_MS), "{:?}", rig.notes(from));
    rig.let_go();
    assert!(wait_until(|| rig.released(from, 62), PATIENCE_MS));
    rig.h.run_steps(1);
    assert_eq!(rig.player().held, [0u8; 0]);
}

/// What ends a key held on the page, in PATCH and in a mode, one by one, each long before the key's hold
/// would run out by itself, and none strikes it again while the finger stays where it is. Seen failing
/// in PATCH with each way taken out:
/// the focus not looked at in `keyboard`, `start_stage_mode` without its `let_go_keys` and with a plain
/// `hold_keys` there (a mode that does not start had the key struck by itself), the key not dropped
/// where Stage is left, `HeldKeys::plan` forgetting its muted keys, and `on_exit` without its `hold_keys`.
/// And over Chirp with the switch's `let_go_keys` left out where the focus is lost and where Stage is
/// left (the note ran on past 1.5 s), with `played_elsewhere` left out (PATCH: struck again), and with a
/// finger that was down before the keyboard played taken for a press (PANIC: struck again), and with that
/// finger left unsaid (`Ask::Resting` dropped: the page asked for a key while one was down).
#[test]
fn a_key_held_on_the_page_ends_with_whatever_ends_it() {
    type End = fn(&mut Rig);
    let ends: [(&str, End); 9] = [
        ("the finger lifts", |r| r.let_go()),
        ("the pointer leaves the window", |r| {
            r.h.event(Event::PointerGone);
            r.h.run_steps(1);
        }),
        ("another window has the focus", |r| {
            r.h.input_mut().focused = false;
            r.h.event(Event::WindowFocused(false));
            r.h.run_steps(1);
        }),
        ("a mode is chosen", |r| r.h.state_mut().start_stage_mode(StageMode::Weird)),
        ("PATCH is chosen", |r| r.h.state_mut().start_stage_mode(StageMode::Off)),
        ("Stage is left", |r| {
            r.h.state_mut().stage = false;
            r.h.run_steps(1);
        }),
        ("PANIC", |r| {
            r.engine.stop_and_panic();
            r.h.run_steps(1);
        }),
        ("the window's PANIC", |r| {
            r.h.state_mut().panic();
            r.h.run_steps(1);
        }),
        ("the window closes", |r| r.h.state_mut().on_exit(None)),
    ];
    let everywhere = [StageMode::Off, StageMode::Chirp, StageMode::Weird].into_iter().flat_map(|mode| ends.map(|(what, end)| (mode, what, end)));
    for (n, (mode, by, end)) in everywhere.enumerate() {
        let mut rig = Rig::new(&format!("ends-{n}"), None);
        if mode != StageMode::Off {
            rig.start(mode);
            rig.until(|h| h.state().stage_page.test_player().plays_here, "the keyboard is lit");
        }
        let what = format!("{by}, over {mode:?}");
        let from = rig.press(60);
        assert!(frames_until(&mut rig.h, |_| !struck(&rig.fake, from).is_empty(), PATIENCE_MS), "{what}: it sounds first");
        let at = Instant::now();
        end(&mut rig);
        let gone = wait_until(|| rig.all_up(from) || rig.fake.received_since(from).iter().any(|m| matches!(m[..], [s, 120 | 123, _] if s & 0xF0 == 0xB0)), PATIENCE_MS);
        assert!(gone && at.elapsed() < Duration::from_millis(KEY_HOLD_MS - 300), "{what}: after {:?}, {:?}", at.elapsed(), rig.notes(from));
        if by == "the window closes" {
            continue;
        }
        let since = rig.fake.received().len();
        let rest = Instant::now() + Duration::from_millis(400);
        frames_until(&mut rig.h, |_| Instant::now() >= rest, PATIENCE_MS);
        assert!(struck(&rig.fake, since).is_empty(), "{what}: struck again: {:?}", rig.notes(since));
        // Also under a finger that was there before the mode chosen could play it, or while one stopped.
        if by.contains("PANIC") || by == "a mode is chosen" {
            rig.until(|h| h.state().stage_page.test_player().forgotten && h.query_by_label("PRESS IT AGAIN").is_some(), &format!("{what}: it says why nothing sounds"));
        }
    }
}

/// A key pressed on the page plays in every mode, as itself: a note goes out, the page has the key as its
/// notes, and a synth that is not heard under it is said so. Let go, every note it sounded is released.
/// Seen failing with `page_keys` not telling the switch: "Vocoder: nothing was struck"; and with the
/// switch's keys left out of the page's: the note sounded and stood nowhere on the page.
#[test]
fn a_key_on_the_page_plays_in_every_mode() {
    for mode in words::WORDS.iter().map(|w| w.mode).filter(|m| *m != StageMode::Off) {
        let mut rig = Rig::new(&format!("plays-{}", mode.name()), Some(vec![0.0; 480]));
        rig.start(mode);
        rig.until(|h| h.state().stage_page.test_player().plays_here, "the keyboard is lit");
        let from = rig.press(60);
        assert!(frames_until(&mut rig.h, |_| !struck(&rig.fake, from).is_empty(), PATIENCE_MS), "{mode:?}: nothing was struck");
        rig.until(|h| h.state().stage_page.test_player().held == [60], "the page has it as its notes");
        rig.until(|h| h.state().stage_page.test_player().quiet, "nothing is heard of it");
        assert_eq!(rig.keys_row(), ("C4".into(), "CHECK SYNTH AUDIO INPUT AND CABLE".into()), "{mode:?}");
        rig.let_go();
        rig.until(|h| h.state().stage_page.test_player().held.is_empty(), "it is up");
        // VOICE holds RIGHT's hiss for as long as it runs.
        let up = |rig: &Rig| if mode == StageMode::Voice { rig.released(from, 60) } else { rig.all_up(from) };
        assert!(wait_until(|| up(&rig), PATIENCE_MS), "{mode:?}: {:?}", rig.notes(from));
    }
}

/// The notes struck since message `from`, as (channel, key).
fn struck(fake: &FakeSynth, from: usize) -> Vec<(u8, u8)> {
    fake.received_since(from).iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0x90 && m[2] > 0).map(|m| (m[0] & 0x0F, m[1])).collect()
}

/// With no key held the sung note reaches the fake synth. The KEYS
/// speed, keyboard lamp and key prompt must still describe the hand.
#[test]
fn weird_follows_a_voice_before_a_key_and_after_release() {
    use ps3300_audio::voice::synthetic;
    let vowel = synthetic::voice(SR, 2.0, |_| Some(45.0), |_| 0.8, |_| synthetic::AH.to_vec(), None);
    for (name, size) in [("weird-voice", crate::app::DEFAULT_WINDOW), ("weird-voice-min", crate::app::MIN_WINDOW)] {
        let mut rig = Rig::new(name, Some(vowel.clone()));
        rig.h.set_size(size.into());
        rig.start(StageMode::Weird);
        let dials = |h: &Harness<'static, Ps3300App>| {
            matches!(&h.state().stage_page.test_player().look, Some(Look::Weird(l)) if l.knobs.iter().all(|k| !k.is_empty()))
        };
        rig.until(|h| dials(h) && h.query_by_label("TALK").is_some(), "nine readings before a sound");
        let from = rig.fake.received().len();
        rig.voiced.store(true, Ordering::SeqCst);
        let singing = |h: &Harness<'static, Ps3300App>| {
            dials(h) && h.state().stage_page.test_player().held.is_empty()
                && h.query_by_label("HEARD").is_some() && h.query_by_label("KEYS: no key").is_some()
        };
        rig.until(singing, "voice alone");
        assert!(wait_until(|| !struck(&rig.fake, from).is_empty(), PATIENCE_MS), "the voice played a note");
        assert!(rig.player().held.is_empty());
        assert!(rig.h.query_by_label("OPTIONAL KEY").is_some(), "{name} {:?}", rig.keys_row());
        rig.fake.play_key(60, true);
        rig.until(|h| {
            let at = h.state().stage_page.test_player();
            at.held == [60] && at.speeds[2].is_some() && h.query_by_label("C4").is_some()
        }, "key takes over");
        let release = rig.fake.received().len();
        rig.fake.play_key(60, false);
        rig.until(singing, "back to voice alone");
        assert!(wait_until(|| !struck(&rig.fake, release).is_empty(), PATIENCE_MS), "the voice resumed");
        assert_eq!(rig.keys_row().0, "OPTIONAL KEY");
        rig.voiced.store(false, Ordering::SeqCst);
        rig.until(|h| dials(h) && h.query_by_label("TALK").is_some(), "nine readings after the voice");
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none(), "run ended");
        assert!(wait_until(|| rig.all_up(from), PATIENCE_MS), "{:?}", rig.notes(from));
        assert!(rig.fake.program_writes().is_empty());
    }
}

/// A mode with no microphone goes on from the keys and says so, with why, in place of the voice's order
/// and at the top of the page; a voice that comes takes both away. It is no refusal: the key's order
/// stands. Seen failing with `no_mic` always `Closed`: the page offered to open a microphone that had
/// just been lost.
#[test]
fn a_mode_with_no_microphone_says_so_and_plays_on() {
    let mut rig = Rig::new("no-mic", Some(vec![0.0; 480]));
    rig.start(StageMode::Talkbox);
    let voice = |h: &Harness<'static, Ps3300App>| words::rows(h.state().stage_page.test_player()).remove(1).text;
    rig.until(|h| voice(h) == "TALK", "it has its microphone");
    rig.h.state().hub.input(Role::Mic).expect("it is open").close();
    rig.until(|h| voice(h) == "NO MICROPHONE", "it says that it has none");
    rig.h.run_steps(2);
    assert!(rig.h.query_by_label_contains("Talkbox plays from the keys alone, with no microphone: ").is_some(), "and why, at the top");
    assert_eq!((&rig.player().trouble, rig.keys_row().0), (&Trouble::None, "PRESS A KEY".into()));
    let from = rig.press(60);
    assert!(frames_until(&mut rig.h, |_| !struck(&rig.fake, from).is_empty(), PATIENCE_MS), "the key plays");
    rig.until(|h| h.state().stage_page.test_player().sent.iter().any(|s| s.volume > 0.0), "and opens a panel");
    rig.let_go();
    assert!(rig.h.state().stage_switch.run().is_some() && rig.h.state().stage_switch.problem().is_none(), "the run goes on");
    let hub = rig.h.state().hub.clone();
    let _mic = feed(&hub, Role::Mic, vec![0.0; 480], SR, Arc::new(AtomicBool::new(true)));
    rig.until(|h| voice(h) == "TALK", "a microphone is there again");
    rig.h.run_steps(2);
    assert!(rig.h.query_by_label_contains("with no microphone").is_none());
}

/// A mode an agent runs takes the synth's keys alone, so the page's keyboard is a display and says so to
/// the hand: nothing is sent, and no order is taken for obeyed. Seen failing with `plays_here` true in
/// every mode.
#[test]
fn in_an_agents_mode_the_page_keyboard_only_shows() {
    let mut rig = Rig::new("display", Some(vec![0.0; 480]));
    rig.engine.set_policy_status(Some(agents("weird")));
    rig.h.run_steps(2);
    assert_eq!((rig.player().mode, rig.player().plays_here), (StageMode::Weird, false));
    let from = rig.press(60);
    let rest = Instant::now() + Duration::from_millis(300);
    frames_until(&mut rig.h, |_| Instant::now() >= rest, PATIENCE_MS);
    assert!(struck(&rig.fake, from).is_empty(), "{:?}", rig.notes(from));
    assert!(rig.player().held.is_empty());
    // The synth's own key is shown there.
    rig.fake.play_key(64, true);
    rig.until(|h| h.state().stage_page.test_player().held == [64], "the synth's key is shown");
}

/// A custom MCP policy has no button of its own. A click on the dimmed
/// keyboard must not steal control, even if the job ends under the finger.
#[test]
fn custom_agent_waits_for_an_explicit_handoff() {
    for (tag, size) in [("custom", crate::app::DEFAULT_WINDOW), ("custom-min", crate::app::MIN_WINDOW)] {
        let mut rig = Rig::new(tag, None);
        rig.h.set_size(size.into());
        let agent = Claimant { id: 3, label: "Studio".into() };
        rig.engine.claim_control(&agent, true, Duration::ZERO).unwrap();
        rig.engine.set_policy_status(Some(agents("slow_sweep")));
        rig.h.run_steps(4);
        let panics = rig.engine.panic_count();
        let first = rig.press(60);
        assert!(rig.engine.control_status().lease.is_some(), "a screen key took over from the agent");
        assert!(rig.notes(first).is_empty());
        assert!(!rig.player().plays_here);
        assert_eq!(rig.keys_row(), ("AN ASSISTANT IS PLAYING".into(), "press PATCH to take over".into()));
        assert!(rig.h.query_by_label("Waiting for MIDI routing").is_some());
        assert!(rig.h.query_by_label("RIGHT keys idle").is_none());
        assert!(rig.h.query_by_label_contains("PRESS A KEY").is_none());
        assert_eq!(rig.engine.panic_count(), panics);
        rig.engine.set_policy_status(None);
        rig.h.run_steps(4);
        assert!(rig.notes(first).is_empty(), "no surprise strike as the policy ends");
        rig.let_go();
        rig.engine.set_policy_status(Some(agents("slow_sweep")));
        rig.h.run_steps(4);
        rig.click("MODE PATCH");
        rig.until(|h| h.state().engine.panic_count() > panics, "PATCH sends PANIC");
        assert!(rig.engine.control_status().lease.is_none());
        rig.engine.set_policy_status(None);
        rig.h.run_steps(5);
        let key = rig.press(60);
        let fake = rig.fake.clone();
        rig.until(|_| !struck(&fake, key).is_empty(), "the player has the keyboard back");
        rig.let_go();
        assert!(wait_until(|| rig.all_up(key), KEY_HOLD_MS - 300), "{:?}", rig.notes(key));
        assert!(rig.fake.program_writes().is_empty());
    }
}

#[test]
fn custom_agent_shows_keys_per_panel_until_release() {
    for (tag, size) in [("panel-run", crate::app::DEFAULT_WINDOW), ("panel-run-min", crate::app::MIN_WINDOW)] {
        let fake = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
        fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
        let mut rig = Rig::with_instrument(tag, None, true, fake, |_, _| Err("no device".into()));
        assert!(wait_until(|| rig.engine.status().mode_detected, PATIENCE_MS));
        rig.h.set_size(size.into());
        let policy = PolicyStatus { duration_ms: Some(120_000), ccs_sent: 27, ..agents("slow_sweep") };
        rig.engine.set_policy_status(Some(policy.clone()));
        rig.h.run_steps(4);
        let _ = rig.h.get_by_label("27 changes to the sound");
        let _ = rig.h.get_by_label("RIGHT keys idle");
        let sent = rig.engine.sustain(&[(62, Some(1)), (69, Some(2))], 33, 5000).unwrap();
        rig.fake.play_key(60, true);
        rig.until(|h| h.query_by_label("LEFT keys C4").is_some()
            && h.query_by_label("CENTER keys D4").is_some()
            && h.query_by_label("RIGHT keys A4").is_some(), "routed keys");
        rig.engine.set_policy_status(Some(PolicyStatus { ccs_sent: 31, ..policy }));
        rig.engine.release(&sent);
        rig.fake.play_key(60, false);
        rig.until(|h| ["LEFT", "CENTER", "RIGHT"].iter().all(|p| h.query_by_label(&format!("{p} keys idle")).is_some()),
                  "the release clears the panel");
        let _ = rig.h.get_by_label("31 changes to the sound");
        rig.engine.set_policy_status(None);
        rig.h.run_steps(4);
        assert!(rig.h.query_by_label("31 changes to the sound").is_none());
        assert!(rig.h.query_by_label("RIGHT keys idle").is_none());
    }
}

/// PATCH's three volumes go through the speaker saver, as the front panel's do: 88 at most on each of
/// three panels with PEAK and RESONATOR INT at their top. A turn takes control from an agent. Seen failing
/// with the volume set in the live patch past the saver.
#[test]
fn a_volume_on_the_page_stays_under_the_speaker_saver() {
    use ps3300_core::cc::panel;
    let mut rig = Rig::new("volume", None);
    let mut hot = HardwarePatch::default();
    for p in 0..3 {
        hot.set(CcTarget::Panel(p), panel::DLPF_PEAK, 120);
        hot.set(CcTarget::Panel(p), panel::RESO_INT, 120);
    }
    rig.engine.write(|s| s.load_patch("hot", hot));
    let from = rig.fake.received().len();
    let agent = Claimant { id: 3, label: "MCP session 3".into() };
    rig.engine.claim_control(&agent, true, Duration::ZERO).expect("nobody held it");
    let mut sent = [0; 3];
    for v in [0.0, 127.0] {
        for name in PANEL_NAMES {
            rig.h.get_by_label(&format!("{name} VOLUME")).set_value_accesskit(v);
            rig.h.run_steps(3);
        }
        let live = rig.engine.live_patch();
        sent = mixer::CH_VOLUME.map(|cc| live.get(CcTarget::Mixer, cc));
        if v == 0.0 {
            assert_eq!(sent, [0; 3]);
        }
    }
    assert_eq!(sent, [88; 3], "all three are up");
    let highest = || rig.fake.received_since(from).iter().filter(|m| m.len() == 3 && m[0] & 0xF0 == 0xB0 && mixer::CH_VOLUME.contains(&m[1])).map(|m| m[2]).max();
    assert!(wait_until(|| highest() >= Some(88), PATIENCE_MS));
    assert_eq!(highest(), Some(88));
    assert!(rig.engine.control_status().lease.is_none(), "the hand has the synth");
    let shown = rig.player().sent.map(|s| (127.0 * s.volume).round() as u8);
    assert_eq!(shown, sent, "the page shows what went out");
}

#[test]
fn false_witness_drops_a_choice_made_before_a_new_route_or_panic() {
    for route in [false, true] {
        let mut rig = Rig::new(&format!("witness-wait-{route}"), None);
        let now = Instant::now();
        rig.h.state_mut().stage_switch.choose(StageMode::Witness, now);
        if route {
            let old = rig.engine.route_generation();
            rig.engine.select_port(None).unwrap();
            assert!(wait_until(|| old != rig.engine.route_generation(), PATIENCE_MS));
        } else {
            rig.engine.stop_and_panic();
        }
        rig.h.state_mut().stage_switch.poll(now);
        assert_eq!(rig.h.state().stage_switch.mode(), StageMode::Off, "stale request on route change {route}");
        assert!(rig.h.state().stage_switch.run().is_none());
    }
}

#[test]
fn false_witness_stops_mid_fifth_without_rearming() {
    use ps3300_core::{cc::mixer, hardware::CcTarget};
    for stop in ["patch", "panic", "route"] {
        let mut rig = Rig::new(&format!("witness-stop-{stop}"), None);
        let before = rig.engine.live_patch();
        rig.start(StageMode::Witness);
        let from = rig.fake.received().len();
        let level = |r: &Rig| r.engine.live_patch().get(CcTarget::Mixer, mixer::CH2_VOLUME);
        assert!(wait_until(|| level(&rig) == 0, 3000));
        rig.fake.play_key(55, true);
        rig.fake.play_key(62, true);
        assert!(wait_until(|| rig.notes(from).len() == 2, 3000), "{stop} {:?}", rig.notes(from));
        assert_eq!(rig.notes(from), [(1, 58, true), (2, 59, true)]);
        match stop {
            "patch" => rig.click("MODE PATCH"),
            "panic" => rig.click("PANIC"),
            _ => rig.engine.select_port(None).unwrap(),
        }
        rig.until(|h| h.state().stage_switch.run().is_none() && h.state().engine.policy_status().is_none(), "stopped");
        if stop != "route" {
            assert!(wait_until(|| rig.all_up(from), 3000), "{stop}: {:?}", rig.notes(from));
            assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
        }
        let end = rig.fake.received().len();
        rig.fake.play_key(55, false);
        rig.fake.play_key(62, false);
        rig.goes_on(120, |_| {});
        rig.fake.play_key(57, true);
        rig.fake.play_key(64, true);
        rig.goes_on(250, |_| {});
        assert_eq!(rig.h.state().stage_switch.mode(), StageMode::Off, "{stop}");
        assert!(!rig.notes(end).iter().any(|&(_, _, down)| down), "{stop}");
        assert!(!rig.fake.received_since(end).iter().any(|m| matches!(m[..], [s, cc, v] if s & 0xf0 == 0xb0 && mixer::CH_VOLUME[1..].contains(&cc) && v == 64)), "{stop}");
    }
}

#[test]
fn false_witness_follows_a_hand_limit_and_keeps_the_players_mute_on_exit() {
    use ps3300_core::{cc::mixer, hardware::CcTarget, run_mixer::level_under};
    let mut rig = Rig::new("witness-hand", None);
    let initial = rig.engine.live_patch().get(CcTarget::Mixer, mixer::CH3_VOLUME);
    rig.start(StageMode::Witness);
    let from = rig.fake.received().len();
    let level = |r: &Rig, cc| r.engine.live_patch().get(CcTarget::Mixer, cc);
    assert!(wait_until(|| level(&rig, mixer::CH2_VOLUME) == 0, 3000));
    rig.fake.play_key(60, true);
    rig.fake.play_key(67, true);
    assert!(wait_until(|| level(&rig, mixer::CH2_VOLUME) == 64 && rig.notes(from).len() == 2, 3000));
    rig.goes_on(180, |_| {});
    rig.fake.send_cc(0, mixer::CH2_VOLUME, 72);
    assert!(wait_until(|| level(&rig, mixer::CH2_VOLUME) == level_under(64, 72), 3000), "live hand limit");
    rig.fake.send_cc(0, mixer::CH3_ON, 0);
    assert!(wait_until(|| rig.all_up(from), 3000), "a mixer switch releases both generated notes");
    rig.until(|h| !h.state().stage_page.test_player().sent[2].on, "mute shown");
    assert_eq!(rig.keys_row().1, "check panel switches in the mixer");
    rig.click("MODE PATCH");
    rig.until(|h| h.state().stage_switch.run().is_none(), "stopped");
    assert_eq!(level(&rig, mixer::CH2_VOLUME), 72);
    assert_eq!(level(&rig, mixer::CH3_ON), 0);
    assert_eq!(level(&rig, mixer::CH3_VOLUME), initial);
}

#[test]
fn chirp_lower_keys_shape_a_single_phrase_and_keep_their_own_releases() {
    for (tag, size, name) in [
        ("lead-min", crate::app::MIN_WINDOW, "Bright"),
        ("lead-full", crate::app::DEFAULT_WINDOW, "Low"),
    ] {
        let mut rig = Rig::new(tag, None);
        rig.h.set_size(size.into());
        rig.h.state().hub.set_call_private(true);
        let before = rig.engine.live_patch();
        let from = rig.fake.received().len();
        rig.start(StageMode::Chirp);
        rig.until(|h| h.query_by_label("CHANGE CHARACTER").is_some(), "Chirp owns Stage");
        rig.click("CHANGE CHARACTER");
        if name == "Low" { rig.click("CHANGE CHARACTER"); }
        rig.click("GESTURE");
        let id = rig.h.state().stage_switch.run().unwrap().to_owned();
        let observer = rig.h.state().guard_server.as_ref().unwrap().new_session();
        let character = || observer.job_json(&id).unwrap()["live"]["character"].clone();
        rig.until(|_| character()["name"] == name && character()["steering"] == "chord_size", "gesture active");
        rig.plays.store(true, Ordering::SeqCst);
        let mut cues = vec![rig.keys_row().1];
        assert!(rig.notes(from).is_empty());
        let shown = |h: &Harness<'static, Ps3300App>| {
            let c = character();
            h.query_by_label(&format!("Phrase {} · syllable {}", c["phrases"], c["syllables"])).is_some()
        };
        rig.fake.play_key(84, true);
        rig.until(|_| character()["key"] == 84, "C6 leads");
        rig.until(shown, "the player's phrase and syllable agree with the runner");
        cues.push(rig.keys_row().1);
        let lead = character();
        rig.fake.play_key(81, true);
        rig.until(|h| character()["held_keys"] == 2 && h.state().stage_page.test_player().held == [81, 84], "one lower key");
        cues.push(rig.keys_row().1);
        rig.press(77);
        rig.until(|_| {
            let c = character();
            c["held_keys"] == 3 && c["energy"].as_f64().is_some_and(|v| v > 0.85)
        }, "two lower keys, high energy");
        let chord = character();
        assert_eq!(chord["key"], 84);
        assert_eq!(chord["phrases"], lead["phrases"], "{name} restarted on a lower key");
        assert!(chord["syllables"].as_u64() >= lead["syllables"].as_u64());
        assert_eq!(chord["hold_phrase"], true);
        rig.until(shown, "the same phrase continues on the face");
        cues.push(rig.keys_row().1);
        rig.let_go();
        rig.until(|h| h.state().stage_page.test_player().held == [81, 84], "lifted F5 on the screen");
        // A quick, unrelated tap on the same channel between paints must
        // leave both closing instructions on the keys that stayed down.
        let tap_between_paints = |rig: &mut Rig| {
            let before = rig.engine.status().keyboard_notes_seen.note_offs;
            rig.fake.play_key(72, true);
            rig.fake.play_key(72, false);
            assert!(wait_until(|| rig.engine.status().keyboard_notes_seen.note_offs != before, PATIENCE_MS));
            rig.h.run_steps(2);
        };
        tap_between_paints(&mut rig);
        cues.push(rig.keys_row().1);
        rig.fake.play_key(81, false);
        rig.until(|_| character()["held_keys"] == 1, "back to C6");
        assert_eq!(character()["phrases"], lead["phrases"]);
        rig.until(shown, "lifting lower keys leaves the phrase on the face");
        tap_between_paints(&mut rig);
        cues.push(rig.keys_row().1);
        assert!(wait_until(|| rig.released(from, 77) && rig.released(from, 81), PATIENCE_MS));
        assert!(!rig.released(from, 84), "C6 still down");
        assert_eq!(struck(&rig.fake, from).iter().filter(|(_, k)| *k == 84).count(), 1);
        // No intervening repaint or wait for a released policy tick.
        // The same key list now belongs to a fresh press and a new phrase.
        let first = rig.engine.status().keyboard_notes_seen.hold_id(84).unwrap();
        rig.fake.play_key(84, false);
        rig.fake.play_key(84, true);
        assert!(wait_until(|| rig.engine.status().keyboard_notes_seen.hold_id(84).is_some_and(|id| id != first), PATIENCE_MS));
        rig.h.run_steps(2);
        assert_eq!(rig.keys_row().1, "Hold C6 for 2 s, then add A5");
        rig.until(|_| character()["key"] == 84 && character()["phrases"].as_u64() > lead["phrases"].as_u64(), "new attack registered");
        let restarted = character();
        assert_eq!(restarted["phrases"], lead["phrases"].as_u64().unwrap() + 1);
        rig.until(shown, "the new phrase appears on the face");
        let c6 = || rig.notes(from).into_iter().filter(|&(_, key, _)| key == 84).collect::<Vec<_>>();
        assert!(wait_until(|| c6().len() >= 3, PATIENCE_MS));
        assert_eq!(c6(), [(1, 84, true), (1, 84, false), (1, 84, true)], "only CENTER repeats C6");
        rig.fake.play_key(88, true);
        rig.until(|h| {
            let c = character();
            c["key"] == 88 && c["phrases"].as_u64() > restarted["phrases"].as_u64() && shown(h)
        }, "a higher key starts a new phrase on the face");
        rig.fake.play_key(88, false);
        rig.fake.play_key(84, false);
        rig.until(|h| {
            let p = h.state().stage_page.test_player();
            p.held.is_empty() && p.phrase.is_none()
        }, "no phrase after release");
        cues.push(rig.keys_row().1);
        assert_eq!(cues, [
            "Try holding C6 on the synth",
            "Hold C6 for 2 s, then add A5",
            "Hold both for 1 s, then add F5",
            "Hold all three for 2 s, then lift F5",
            "Keep C6 down · lift A5 after 1 s",
            "Let C6 ring for 2 s, then lift it",
            "Try holding C6 on the synth",
        ], "{name} at {size:?}");
        assert!(wait_until(|| rig.all_up(from), PATIENCE_MS));
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none(), "finished");
        assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
        assert!(rig.h.state().hub.call_private() && rig.h.state().hub.input(Role::Mic).is_none());
        assert!(rig.fake.program_writes().is_empty());
    }
}

#[test]
fn chirp_lift_cue_follows_the_fingers_that_stay_down() {
    for (tag, size) in [("lift-min", crate::app::MIN_WINDOW), ("lift-full", crate::app::DEFAULT_WINDOW)] {
        let mut rig = Rig::new(tag, None);
        rig.h.set_size(size.into());
        rig.start(StageMode::Chirp);
        rig.until(|h| h.query_by_label("CHANGE CHARACTER").is_some(), "Chirp controls");
        rig.click("CHANGE CHARACTER");
        rig.click("GESTURE");
        rig.plays.store(true, Ordering::SeqCst);
        let from = rig.press(84);
        rig.fake.play_key(81, true);
        rig.fake.play_key(77, true);
        rig.until(|h| h.query_by_label("Hold all three for 2 s, then lift F5").is_some(), "the chord with C6 on screen");
        rig.fake.play_key(77, false);
        let lifting = "Keep C6 down · lift A5 after 1 s";
        rig.until(|h| h.query_by_label(lifting).is_some(), "lift F5");

        // Add the physical C6, then strike it again without lifting the screen finger.
        // The counter here only waits for the fake to deliver the requested message.
        let press_between_paints = |rig: &mut Rig, key| {
            let before = rig.engine.status().keyboard_notes_seen.note_ons;
            rig.fake.play_key(key, true);
            assert!(wait_until(|| rig.engine.status().keyboard_notes_seen.note_ons != before, PATIENCE_MS));
            rig.h.run_steps(2);
        };
        press_between_paints(&mut rig, 84);
        assert_eq!(rig.keys_row().1, lifting, "screen still holds C6");
        rig.fake.play_key(84, false);
        press_between_paints(&mut rig, 84);
        assert_eq!(rig.keys_row().1, lifting, "screen spans the physical release");
        rig.let_go();
        assert_eq!(rig.keys_row().1, lifting, "physical C6 continues after the pointer lifts");
        press_between_paints(&mut rig, 81);
        assert_eq!(rig.keys_row().1, lifting, "duplicate A5 with no release");
        rig.fake.play_key(81, false);
        press_between_paints(&mut rig, 81);
        rig.h.get_by_label("Hold both for 1 s, then add F5");
        rig.fake.play_key(81, false);
        rig.fake.play_key(84, false);
        rig.until(|h| h.query_by_label("Try holding C6 on the synth").is_some(), "ready to start over");
        assert!(wait_until(|| rig.all_up(from), PATIENCE_MS));
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none(), "run stopped");
    }
}

#[test]
fn chirp_chord_size_uses_distinct_keys_and_the_running_phrase() {
    for (tag, size) in [
        ("size-min", crate::app::MIN_WINDOW),
        ("size-full", crate::app::DEFAULT_WINDOW),
    ] {
        let mut rig = Rig::new(tag, None);
        rig.h.state().hub.set_call_private(true);
        rig.h.set_size(size.into());
        rig.h.run_steps(3);
        let before = rig.engine.live_patch();
        let from = rig.fake.received().len();
        rig.click("MODE CHIRP");
        rig.until(
            |h| h.state().stage_switch.run().is_some() && h.query_by_label("CHANGE CHARACTER").is_some(),
            "Chirp runs",
        );
        let id = rig.h.state().stage_switch.run().unwrap().to_owned();
        rig.click("CHANGE CHARACTER");
        assert_eq!(rig.h.state().stage_switch.character_set(), "Bright");
        assert!(
            rig.h.query_by_label("GESTURE").is_some(),
            "Chirp needs a gesture selector at {tag}"
        );
        // A silent synth input correctly puts the output warning ahead of a playing tip.
        rig.plays.store(true, Ordering::SeqCst);
        rig.click("GESTURE");
        assert_eq!(rig.keys_row().1, "Try holding C6 on the synth");
        assert!(rig.notes(from).is_empty());
        rig.fake.play_key(84, true);
        rig.until(
            |h| {
                let p = h.state().stage_page.test_player();
                p.held == [84] && p.energy.is_some_and(|e| e < 0.1)
            },
            "a single key settles",
        );
        rig.press(84);
        rig.goes_on(100, |p| assert_eq!(p.held, [84]));
        rig.let_go();
        assert_eq!(rig.notes(from), [(1, 84, true)], "the physical key still owns LEFT");
        let watch = rig.engine.run_ticks().watch();
        rig.fake.play_key(88, true);
        rig.fake.play_key(91, true);
        rig.until(
            |h| {
                let p = h.state().stage_page.test_player();
                p.held == [84, 88, 91] && p.energy.is_some_and(|e| e > 0.88)
            },
            "the third key drives the performer",
        );
        rig.h.get_by_label("HELD KEYS 3");
        // Match a published job tick to the window's contiguous history.
        // Comparing the two newest readings races the rise in energy.
        rig.until(
            |h| {
                let server = h.state().guard_server.as_ref().unwrap();
                let job = server.job_json(&id).unwrap();
                let live = &job["live"];
                let Some(view) = watch.read() else { return false };
                let Some(offset) = view.now().tick.checked_sub(live["ticks"].as_u64().unwrap()) else { return false };
                let Some((_, figure)) = view.back().nth(offset as usize) else { return false };
                let Some(energy) = Reading::Run(vec![(0., *figure)]).energy() else { return false };
                assert_eq!(live["character"]["name"], "Bright");
                assert_eq!(live["character"]["steering"], "chord_size");
                assert_eq!(live["character"]["held_keys"], 3);
                assert_eq!(live["character"]["energy"].as_f64().map(|x| x as f32), Some(energy));
                true
            },
            "one shared Chirp tick on the display and in the job",
        );
        assert_eq!(struck(&rig.fake, from), [(1, 84), (1, 88), (1, 91)]);
        rig.fake.play_key(91, false);
        rig.fake.play_key(88, false);
        rig.until(|h| h.state().stage_page.test_player().held == [84], "back to one");
        assert!(
            rig.player().energy.is_some_and(|e| e > 0.3),
            "the energy follows gradually"
        );
        rig.click("GESTURE");
        assert_eq!(rig.h.state().stage_switch.run(), Some(id.as_str()));
        assert!(!rig.h.state().stage_switch.chirp_chord_size);
        assert!(
            rig.keys_row().1.contains("faster"),
            "{:?} {:?}",
            rig.keys_row(),
            rig.player().trouble
        );
        rig.goes_on(100, |p| assert_eq!(p.held, [84]));
        assert_eq!(rig.notes(from).len(), 5, "no extra note at the switch");
        rig.fake.play_key(84, false);
        assert!(wait_until(|| rig.all_up(from), 3000));
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none(), "PATCH stops");
        assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
        assert!(rig.h.state().hub.call_private() && rig.h.state().hub.input(Role::Mic).is_none());
        assert!(rig.fake.program_writes().is_empty());
    }
}

#[test]
fn chirp_chord_size_releases_the_shared_screen_key_only_when_both_lift() {
    for (tag, size) in [
        ("shared-min", crate::app::MIN_WINDOW),
        ("shared-full", crate::app::DEFAULT_WINDOW),
    ] {
        let mut rig = Rig::new(tag, None);
        rig.h.set_size(size.into());
        rig.h.run_steps(3);
        rig.start(StageMode::Chirp);
        rig.until(|h| h.query_by_label("GESTURE").is_some(), "Chirp controls");
        rig.click("GESTURE");
        let from = rig.press(84);
        rig.until(|h| h.state().stage_page.test_player().held == [84], "screen holds C6");
        assert!(wait_until(|| rig.notes(from).len() == 2, 3000));
        rig.fake.play_key(84, true);
        rig.until(
            |h| h.state().engine.status().keyboard_notes_seen.held == [84],
            "same key on instrument",
        );
        rig.let_go();
        rig.goes_on(80, |p| assert_eq!(p.held, [84]));
        assert_eq!(rig.notes(from).len(), 2);
        rig.fake.play_key(84, false);
        assert!(wait_until(|| rig.all_up(from), 3000));
        assert_eq!(rig.notes(from).len(), 4);
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none(), "run stopped");
        rig.engine.set_policy_status(Some(agents("chirp")));
        rig.h.run_steps(3);
        assert_eq!(rig.player().mode, StageMode::Chirp);
        assert!(!rig.player().plays_here);
        assert!(rig.h.query_by_label("GESTURE").is_none());
        assert!(rig.h.query_by_label("HELD KEYS 0").is_none());
        assert!(!rig.keys_row().1.contains("two lower keys"));
        assert!(words::chord_cue(rig.player()).is_none());
    }
}

#[test]
fn chirp_chord_size_stops_with_the_window_run() {
    for stop in ["panic", "route"] {
        let mut rig = Rig::new(&format!("size-{stop}"), None);
        let from = rig.fake.received().len();
        let before = rig.engine.live_patch();
        rig.start(StageMode::Chirp);
        rig.until(|h| h.query_by_label("GESTURE").is_some(), "the window owns Chirp");
        rig.click("GESTURE");
        rig.fake.play_key(60, true);
        rig.fake.play_key(67, true);
        assert!(wait_until(|| rig.notes(from).len() == 2, 3000));
        if stop == "panic" {
            rig.click("PANIC");
        } else {
            rig.engine.select_port(None).unwrap();
        }
        rig.until(
            |h| h.state().stage_switch.run().is_none() && h.state().engine.policy_status().is_none(),
            "Chirp stopped",
        );
        rig.goes_on(100, |_| {});
        assert!(rig.h.query_by_label("GESTURE").is_none());
        assert_eq!(struck(&rig.fake, from), [(1, 60), (1, 67)]);
        if stop == "panic" {
            assert!(rig.all_up(from));
            assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
        }
        assert!(rig.fake.program_writes().is_empty());
    }
}

/// A real Stage window with fake MIDI. The musician owns LEFT.
#[test]
fn false_witness_opens_from_patch_and_fades_without_new_notes() {
    use ps3300_core::{cc::mixer, hardware::CcTarget};
    for (tag, size) in [("witness-min", crate::app::MIN_WINDOW), ("witness-full", crate::app::DEFAULT_WINDOW)] {
        let mut rig = Rig::new(tag, None);
        rig.h.state().hub.set_call_private(true);
        rig.h.set_size(size.into());
        rig.h.run_steps(3);
        let before = rig.engine.live_patch();
        let from = rig.fake.received().len();
        rig.click("SET UP");
        if size == crate::app::MIN_WINDOW { rig.click("SET UP MODE"); }
        assert!(rig.h.query_by_label("FALSE WITNESS").is_some(), "the player can start False Witness at {tag}");
        rig.click("FALSE WITNESS");
        rig.until(|h| h.state().stage_switch.run().is_some() && h.query_by_label("PUSH major").is_some(), "ready to play");
        let levels = |r: &Rig| [1, 2].map(|p| r.engine.live_patch().get(CcTarget::Mixer, mixer::CH_VOLUME[p]));
        assert!(wait_until(|| levels(&rig) == [0, 0], 3000), "{:?}", levels(&rig));
        rig.fake.play_key(60, true);
        rig.fake.play_key(67, true);
        assert!(wait_until(|| rig.notes(from).len() == 2 && levels(&rig) == [64, 0], 3000), "{:?} {:?}", rig.notes(from), levels(&rig));
        rig.until(|h| h.state().stage_page.test_player().held == [60, 67], "fifth seen");
        rig.h.run_steps(4);
        let push = rig.h.get_by_label("PUSH major").rect();
        let near_end = push.right_center() - eframe::egui::vec2(0.2, 0.0);
        rig.h.drag_at(near_end);
        rig.h.run_steps(2);
        rig.until(|h| {
            let m = h.state().engine.live_patch();
            m.get(CcTarget::Mixer, mixer::CH_VOLUME[1]) <= 8 && m.get(CcTarget::Mixer, mixer::CH_VOLUME[2]) >= 62
        }, "the major third takes over");
        rig.until(|h| h.state().stage_page.test_player().sent[2].volume > 0.40, "RIGHT shown");
        assert_eq!(rig.keys_row().1, "let go of the slide for minor");
        assert_eq!(rig.notes(from), [(1, 63, true), (2, 64, true)]);
        rig.h.drop_at(near_end);
        rig.h.run_steps(2);
        assert!(wait_until(|| levels(&rig) == [64, 0], 3000));
        rig.fake.play_key(64, true);
        assert!(wait_until(|| rig.all_up(from), 3000));
        assert_eq!(rig.notes(from), [(1, 63, true), (2, 64, true), (1, 63, false), (2, 64, false)]);
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none(), "PATCH stops");
        assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
        assert!(rig.h.state().hub.call_private() && rig.h.state().hub.input(Role::Mic).is_none());
        for key in [60, 64, 67] { rig.fake.play_key(key, false); }
    }
}

/// A voice had already started its carrier. The player's key interrupted it
/// and the mic went quiet. Waiting out the priority interval must stay quiet.
#[test]
fn vocoder_handoff_cannot_restart_a_released_carrier_on_the_wire() {
    use ps3300_core::voice_mix::VoiceMix;
    let vowel = (0..SR).map(|i| {
        let t = i as f32 * std::f32::consts::TAU * 220.0 / SR as f32;
        0.12 * t.sin() + 0.06 * (2.0 * t).sin() + 0.025 * (3.0 * t).sin()
    }).collect();
    let mut rig = Rig::new("vocoder-handoff", Some(vowel));
    rig.h.state().hub.set_call_private(true);
    let before = rig.engine.live_patch();
    let from = rig.fake.received().len();
    rig.h.state_mut().stage_switch.set_voice(VoiceMix::default().with([98, -18, 34, 38, 0, 12]));
    rig.start(StageMode::Vocoder);
    rig.voiced.store(true, Ordering::SeqCst);
    let all_three = |start| (0..3).all(|c| rig.notes(start).iter().any(|&(p, _, on)| p == c && on));
    assert!(wait_until(|| all_three(from), 5000));
    rig.fake.play_key(51, true);
    assert!(wait_until(|| rig.notes(from).contains(&(1, 51, true)), 3000));
    rig.voiced.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(120));
    let release = rig.fake.received().len();
    rig.fake.play_key(51, false);
    assert!(wait_until(|| rig.released(from, 51), 3000));
    std::thread::sleep(Duration::from_millis(1020));
    assert!(!rig.notes(release).iter().any(|&(_, _, down)| down), "{:?}", rig.notes(release));
    let resume = rig.fake.received().len();
    rig.voiced.store(true, Ordering::SeqCst);
    assert!(wait_until(|| all_three(resume), 5000), "the same live run can sing again");
    rig.click("MODE PATCH");
    rig.until(|h| h.state().stage_switch.run().is_none(), "stopped");
    assert!(wait_until(|| rig.all_up(from), 3000));
    assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
    assert!(rig.h.state().hub.call_private());
}

/// From incoming samples through the real tracker, vocoder, worker and three MIDI channels.
/// Keep singing through each stop. No second job or feed can start another note.
/// Seen failing with the manual mix, at the fixed +12.7 and −12.5 cent split.
#[test]
fn voice_spread_on_the_wire_belongs_to_the_vocoder_run() {
    use ps3300_core::{cc::panel::SG_FINE, voice_mix::VoiceMix};
    let vowel = (0..SR).map(|i| {
        let t = i as f32 * std::f32::consts::TAU * 220.0 / SR as f32;
        0.12 * t.sin() + 0.06 * (2.0 * t).sin() + 0.025 * (3.0 * t).sin()
    }).collect::<Vec<_>>();
    for stop in ["patch", "panic", "route"] {
        let mut rig = Rig::new(&format!("spread-{stop}"), Some(vowel.clone()));
        rig.h.state().hub.set_call_private(true);
        let before = rig.engine.live_patch();
        let from = rig.fake.received().len();
        let mut mix = VoiceMix::default().with([100, -15, 28, 44, 0, 0]);
        mix.voice_spread = true;
        rig.h.state_mut().stage_switch.set_voice(mix);
        rig.start(StageMode::Vocoder);
        let engine = rig.engine.clone();
        let singing = || {
            let [l, c, r] = engine.sounding_fine_cents();
            (5.0..=8.5).contains(&(c - l)) && (5.0..=8.5).contains(&(l - r))
        };
        let id = rig.h.state().stage_switch.run().unwrap().to_owned();
        let observer = rig.h.state().guard_server.as_ref().unwrap().new_session();
        let spread = || observer.job_json(&id).unwrap()["live"]["voice_spread"].clone();
        // The job ID exists before the first tracker observation. Feed the
        // vowel only once this rig has a live spread reading from the window.
        assert!(wait_until(|| engine.policy_status().is_some_and(|p| p.from_window && p.voice_spread.is_some()), PATIENCE_MS),
            "{stop} waiting for tracker: {:?}", observer.job_json(&id));
        rig.voiced.store(true, Ordering::SeqCst);
        assert!(wait_until(singing, 5000), "{stop} FINE {:?}, notes {:?}, job {:?}",
            engine.sounding_fine_cents(), rig.notes(from), observer.job_json(&id));
        assert!(wait_until(|| {
            let s = spread();
            s["phase"] == "open" && s["target_cents"] == 7.0 && s["held_ms"].as_u64().is_some_and(|t| t >= 300)
        }, 5000), "{stop} FINE {:?}, notes {:?}, job {:?}",
            engine.sounding_fine_cents(), rig.notes(from), observer.job_json(&id));
        rig.until(|h| h.query_by_label("Spread · 7.0 cents each side").is_some(), "the target appears on Stage");
        assert!(rig.h.state().hub.call_private());
        let notes = rig.notes(from);
        for ch in 0..3 {
            assert!(notes.contains(&(ch, 69, true)), "{stop}: {notes:?}");
        }
        if stop == "patch" {
            let job = read_stage(&rig, "get_job", serde_json::json!({"job_id": id}));
            assert_eq!(job["live"]["policy"], "vocoder");
            // How long the person holds a vowel is theirs: a program is told only once they let it record.
            assert!(job["live"]["voice_spread"].is_null() && job["live"]["voice_kept_back"].is_string(), "{job:#}");
            rig.h.state().hub.agent_record_mic.set_from_window(true);
            rig.until(|_| spread()["held_ms"].is_number() && observer.job_json(&id).unwrap()["live"].get("voice_kept_back").is_none(), "the report opens");
            let job = read_stage(&rig, "get_job", serde_json::json!({"job_id": id}));
            assert!(job["live"]["voice_spread"]["held_ms"].is_number(), "{job:#}");
            rig.h.state().hub.agent_record_mic.set_from_window(false);
            assert!(rig.engine.control_status().lease.is_none());
            let takeover = rig.fake.received().len();
            rig.fake.play_key(60, true);
            rig.until(|h| h.state().stage_page.test_player().held == [60], "keyboard takes over");
            // The keyboard display can update before the vocoder sees the key.
            // Wait for the sung carrier to leave all panels and the new key
            // to reach CENTER before asking for a return to the sung pitch.
            assert!(wait_until(|| {
                rig.released(from, 69) && rig.notes(takeover).contains(&(1, 60, true))
            }, PATIENCE_MS), "keyboard handoff on the wire: {:?}", rig.notes(from));
            let release = rig.fake.received().len();
            rig.fake.play_key(60, false);
            rig.until(|h| h.state().stage_page.test_player().held.is_empty(), "keyboard releases");
            // The pitch tracker can widen while keyboard priority still
            // suppresses the sung notes. Require a fresh attack on each panel.
            assert!(wait_until(|| {
                let resumed = rig.notes(release);
                (0..3).all(|ch| resumed.contains(&(ch, 69, true)))
            }, PATIENCE_MS), "the vowel resumes after key-up: {:?}", rig.notes(release));
            rig.until(|h| h.query_by_label("Spread · 7.0 cents each side").is_some() && singing(), "the continuing vowel widens again");
            rig.voiced.store(false, Ordering::SeqCst);
            assert!(wait_until(|| {
                let [l, c, r] = rig.engine.sounding_fine_cents();
                (l - c).abs() < 2.0 && (l - r).abs() < 2.0
            }, 5000), "the pause recenters FINE, got {:?} cents, notes {:?}", rig.engine.sounding_fine_cents(), rig.notes(from));
            assert!(wait_until(|| spread()["phase"] == "pause", 5000), "{}", spread());
            assert_eq!(spread()["target_cents"], 0.0);
            rig.until(|h| h.query_by_label("Pause · the spread closes").is_some(), "the pause is distinct from a frozen window");
            rig.voiced.store(true, Ordering::SeqCst);
            assert!(wait_until(singing, 5000));
            let was = observer.job_json(&id).unwrap()["live"]["updates"].as_u64().unwrap();
            mix.voice_spread = false;
            rig.h.state_mut().stage_switch.set_voice(mix);
            rig.until(|h| {
                let job = observer.job_json(&id).unwrap();
                job["live"]["updates"].as_u64().is_some_and(|u| u > was)
                    && job["live"].get("voice_spread").is_none()
                    && h.state().stage_page.test_player().spread.is_none()
            }, "the same job retires its target when spread is switched off");
            assert!(rig.engine.control_status().lease.is_none());
        }
        match stop {
            "patch" => rig.h.state_mut().choose_stage_mode(StageMode::Off),
            "panic" => rig.click("PANIC"),
            _ => rig.engine.select_port(None).unwrap(),
        }
        rig.until(|h| h.state().stage_switch.run().is_none() && h.state().engine.policy_status().is_none(), "spread ended");
        assert!(spread().is_null(), "{stop}: {}", spread());
        assert!(rig.h.state().hub.call_private());
        if stop != "route" {
            assert!(wait_until(|| rig.all_up(from), PATIENCE_MS), "{stop}: {:?}", rig.notes(from));
            assert_eq!(rig.engine.live_patch().diff(&before).count(), 0, "{stop}");
        }
        let after = rig.fake.received().len();
        rig.goes_on(360, |_| {});
        assert!(!rig.notes(after).iter().any(|&(_, _, on)| on), "{stop}");
        assert!(!rig.fake.received_since(after).iter().any(|m| matches!(m[..], [s, SG_FINE, _] if s & 0xF0 == 0xB0)), "{stop}");
    }
}

/// The reply a separate, read-only client gets while the player owns Stage.
fn read_stage(rig: &Rig, tool: &'static str, args: serde_json::Value) -> serde_json::Value {
    use rmcp::{ServiceExt, model::CallToolRequestParams};
    let server = rig.h.state().guard_server.as_ref().unwrap().new_session();
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        let (s, c) = tokio::io::duplex(1 << 16);
        let task = tokio::spawn(async move { server.serve(s).await.unwrap().waiting().await });
        let client = ().serve(c).await.unwrap();
        let request = CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone());
        let reply = tokio::time::timeout(Duration::from_secs(5), client.call_tool(request)).await.unwrap().unwrap();
        assert_ne!(reply.is_error, Some(true), "{reply:?}");
        let data = serde_json::to_value(reply).unwrap();
        let report: serde_json::Value = serde_json::from_str(data["content"][0]["text"].as_str().unwrap()).unwrap();
        let _ = client.cancel().await;
        task.abort();
        report
    })
}

fn preview_voice(rig: &Rig, name: &str) -> serde_json::Value {
    read_stage(rig, "get_settings", serde_json::json!({"preview_voice": name}))["stage_vocoder"].clone()
}

/// The voices and the tones over them stand in one window, and no two buttons in it have one name.
/// Seen failing with the tone Crisp called Bright, which is a voice.
#[test]
fn no_two_buttons_of_the_voices_window_share_a_name() {
    use eframe::egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;

    let mut rig = Rig::new("voices-names", Some(vec![0.0; 480]));
    rig.click("MODE VOCODER");
    rig.until(|h| h.state().stage_switch.run().is_some() && h.state().hub.voice_blend().is_some(), "Vocoder runs");
    rig.click("SET UP");
    let label = |n: &egui_kittest::Node<'_>| n.accesskit_node().label().unwrap_or_default();
    let before: Vec<String> = rig.h.query_all_by_role(Role::Button).map(|n| label(&n)).collect();
    rig.click("VOICES");
    // The tones come with a voice of the synth's own.
    rig.click("Low");
    rig.h.run_steps(3);
    let mut names: Vec<String> = rig.h.query_all_by_role(Role::Button).map(|n| label(&n)).filter(|l| !l.is_empty() && !before.contains(l)).collect();
    names.sort();
    let twice: Vec<&String> = names.windows(2).filter(|w| w[0] == w[1]).map(|w| &w[0]).collect();
    assert!(twice.is_empty(), "two buttons are called {twice:?}");
    for name in ["Neutral", "Warm", "Crisp", "Metal", "Natural", "Bright", "Low"] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }
}

#[test]
fn cyberpunk_voices_apply_from_the_live_menu_and_natural_resets_the_sound() {
    use ps3300_audio::vocoder::{VoiceBlend, VoiceColor};

    for (tag, size) in [("voices-min", crate::app::MIN_WINDOW), ("voices-full", crate::app::DEFAULT_WINDOW)] {
        let mut rig = Rig::new(tag, Some(vec![0.0; 480]));
        rig.h.set_size(size.into());
        rig.h.run_steps(3);
        rig.click("MODE VOCODER");
        rig.until(|h| h.state().stage_switch.run().is_some() && h.state().hub.voice_blend().is_some(), "Vocoder runs");
        rig.click("SET UP");
        if size == crate::app::MIN_WINDOW {
            rig.click("SET UP MODE");
        }
        rig.click("VOICES");
        rig.h.run_steps(3);
        let blend = rig.h.state().hub.voice_blend().unwrap();
        let detail = rig.h.state().hub.vocoder_detail().unwrap();
        let output = rig.player().words.clone();
        let header = |rig: &Rig| {
            let r = rig.h.get_by_label("CHANGE CHARACTER").rect();
            let area = eframe::egui::Rect::from_min_max(eframe::egui::pos2(r.left() - 12.0, 0.0), r.right_top());
            crate::snapshot_tests::stage_page::print_at(&rig.h, area).0
        };
        for (name, dials) in [
            ("Chrome Choir", [100, -15, 28, 44, 0, 0]),
            ("Ghost Relay", [98, -18, 34, 38, 0, 12]),
            ("Black Ice", [90, 25, 12, 8, 67, 16]),
            ("Raincoat", [100, -25, 18, 8, 27, 12]),
            ("Tunnel Control", [100, -35, 54, 12, 8, 16]),
            ("Glass Kraken", [78, -42, 32, 44, 27, 22]),
        ] {
            rig.click("Cyberpunk");
            rig.h.run_steps(2);
            let button = rig.h.get_by_label(name).rect();
            assert!(button.min.x >= 0.0 && button.min.y >= 0.0 && button.max.x <= size[0] && button.max.y <= size[1], "{name} {button:?}");
            rig.click(name);
            assert_eq!(rig.player().set.voice.values(), dials, "{name}");
            assert_eq!(rig.player().set.other.0, name, "keep the name on Stage when the menu closes");
            assert_eq!(header(&rig), name.to_uppercase(), "{tag}");
            assert_eq!(blend.get(), VoiceBlend::SynthOnly);
            assert!(detail.load(Ordering::Relaxed));
            assert_eq!(rig.player().words, output);
            assert!(!rig.player().set.voice.voice_spread, "manual preset {name}");
            let home = rig.home.clone();
            rig.until(|_| home.running().voice().values() == dials, "dials saved");
            let id = rig.h.state().stage_switch.run().unwrap().to_owned();
            let preview = preview_voice(&rig, name);
            assert_eq!(preview["exact_shortcut"], name, "{tag} {name}");
            assert_eq!(preview["preview"]["changes"], serde_json::json!({}));
            assert_eq!(rig.h.state().stage_switch.run(), Some(id.as_str()));
            if name == "Chrome Choir" {
                let call = rig.h.state().hub.call_status().private;
                rig.click("Voice spread");
                rig.h.run_steps(4);
                let active = rig.player().set.voice;
                assert!(active.voice_spread, "{tag}");
                assert_eq!(active.values(), dials);
                assert_eq!(rig.h.state().stage_switch.run(), Some(id.as_str()));
                assert_eq!(rig.h.state().hub.call_status().private, call);
                assert_eq!(rig.player().words, output);
                assert_eq!(header(&rig), "CHROME CHOIR");
                rig.until(|_| home.running().voice().voice_spread, "spread saved");
                rig.until(|h| h.query_by_label("Spread · hold a steady ah").is_some(),
                    "Chrome Choir waits for the first vowel");
                let wider = preview_voice(&rig, name);
                assert_eq!(wider["preview"]["changes"], serde_json::json!({"voice_spread":{"from":true,"to":false}}));
                assert!(wider["exact_shortcut"].is_null());
                assert_eq!(wider["label"], name);
            }
        }
        // The live tone changes immediately. The MCP preview pairs it with
        // the saved dials, which the Stage writer publishes asynchronously.
        let home = rig.home.clone();
        for name in ["Bright", "Low"] {
            rig.click(name);
            let selected = rig.player().set.voice;
            rig.until(|_| home.running().voice() == selected, name);
            assert_eq!(header(&rig), name.to_uppercase(), "{tag}");
            assert_eq!(preview_voice(&rig, name)["exact_shortcut"], name);
        }
        rig.click("Natural");
        assert_eq!(rig.player().set.voice.values(), [100, 0, 0, 0, 0, 0]);
        assert_eq!(blend.color(), VoiceColor::default());
        let selected = rig.player().set.voice;
        rig.until(|_| home.running().voice() == selected, "Natural saved");
        let neutral = preview_voice(&rig, "Natural");
        assert_eq!(neutral["label_source"], "factory");
        assert_eq!(neutral["exact_shortcut"], "Natural");
    }
}

#[test]
fn bright_and_low_set_the_vocoder_dials_and_synth_only_tone() {
    use ps3300_audio::vocoder::{VoiceBlend, VoiceColor};

    let mut rig = Rig::new("vocoder-voices", Some(vec![0.0; 480]));
    rig.click("MODE VOCODER");
    rig.until(|h| h.state().stage_switch.run().is_some() && h.state().hub.voice_blend().is_some(), "Vocoder runs");
    rig.click("SET UP");
    rig.click("VOICES");
    rig.h.run_steps(3);
    let blend = rig.h.state().hub.voice_blend().unwrap();
    let detail = rig.h.state().hub.vocoder_detail().unwrap();
    for (name, dials, color) in [
        ("Bright", [100, 28, 48, 0, 0, 0], VoiceColor { bass_db: -3, treble_db: 3, character: 38 }),
        ("Low", [100, -46, 0, 18, 0, 12], VoiceColor { bass_db: 3, treble_db: -1, character: 32 }),
    ] {
        rig.click("Speech focus");
        assert_eq!(blend.get(), VoiceBlend::Speech);
        if detail.load(Ordering::Relaxed) {
            rig.click("Fine articulation");
        }
        assert!(!detail.load(Ordering::Relaxed));
        rig.click(name);
        assert_eq!(rig.player().set.voice.values(), dials, "{name}");
        assert_eq!(rig.player().set.other.0, name);
        assert_eq!(blend.color(), color, "{name}");
        assert_eq!(blend.get(), VoiceBlend::SynthOnly, "{name}");
        assert!(detail.load(Ordering::Relaxed), "{name}");
    }
}

/// VOCODER's words go to this computer, to the synth's own interface, to calls alone, and round again to
/// the output they had, each by one press, named, and kept in the settings. Seen failing with the output
/// they had not remembered: the settings had no output in place of Phones.
#[test]
fn one_press_moves_the_words_and_the_settings_keep_it() {
    let mut rig = Rig::new("words", Some(vec![0.0; 480]));
    rig.h.state_mut().stage_switch.set_words(true, Some("Phones".into()));
    rig.start(StageMode::Vocoder);
    let at = |h: &Harness<'static, Ps3300App>| h.state().stage_page.test_player().words.clone();
    rig.until(|h| at(h) == WordsOut { to: WordsTo::Computer, computer: "Phones".into(), synth: Some(INTERFACE.into()) }, "the output chosen is named");
    let stands = |rig: &mut Rig, to: WordsTo, hear: bool, output: &str| {
        rig.h.get_by_label("CHANGE WHERE THE WORDS PLAY").click();
        rig.until(|h| at(h).to == to, "the words move");
        let kept = |rig: &Rig| settings::load(rig.home.path()).map(|l| (l.settings.hear_vocoder, l.settings.vocoder_output)).ok();
        assert!(frames_until(&mut rig.h, |_| settings::load(rig.home.path()).is_ok_and(|l| (l.settings.hear_vocoder, l.settings.vocoder_output.as_deref()) == (hear, Some(output))), PATIENCE_MS), "{to:?}: {:?}", kept(rig));
    };
    stands(&mut rig, WordsTo::Synth, true, INTERFACE);
    stands(&mut rig, WordsTo::Calls, false, INTERFACE);
    stands(&mut rig, WordsTo::Computer, true, "Phones");
    assert_eq!(at(&rig.h).computer, "Phones");
}

/// Drive the real monitor watcher and Stage together. The old selector test
/// deliberately has no output watcher. Its setting alone cannot confirm a callback.
#[test]
fn words_monitor_follows_refusal_recovery_and_fallback() {
    use std::sync::atomic::AtomicUsize;
    for (tag, size) in [("monitor-min", crate::app::MIN_WINDOW), ("monitor-full", crate::app::DEFAULT_WINDOW)] {
        let mut rig = Rig::new(tag, Some(vec![0.0; 480]));
        rig.h.set_size(size.into());
        rig.h.state().hub.set_call_private(true);
        let state = Arc::new(AtomicUsize::new(0));
        let which = state.clone();
        let accept = state.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let called = attempts.clone();
        let active = Arc::new(Mutex::new(None));
        let callbacks = active.clone();
        rig.home.set_call_devices(Arc::new(CallDevices {
            list: Box::new(move || ["Speakers", "Phones", INTERFACE].into_iter()
                .filter(|s| *s != INTERFACE || which.load(Ordering::SeqCst) != 2)
                .map(|s| OutputDevice { name: s.into(), channels: 2 }).collect()),
            open: Box::new(move |name, synth, voice, levels| {
                called.fetch_add(1, Ordering::SeqCst);
                if accept.load(Ordering::SeqCst) == 0 { return Err("test output refused".into()); }
                let o = CallOutput::synthetic(name, synth, voice, levels);
                o.mark_callback();
                *callbacks.lock().unwrap() = Some(o.clone());
                Ok(o)
            }),
            default: || Some("Speakers".into()),
            installed: || false,
            watch: true,
        }));
        let pump = || {
            if let Some(o) = active.lock().unwrap().as_ref() { o.mark_callback(); }
        };
        rig.h.state_mut().stage_switch.set_words(true, Some("Phones".into()));
        let before = rig.engine.live_patch();
        rig.start(StageMode::Vocoder);
        rig.until(|h| attempts.load(Ordering::SeqCst) > 0 && h.state().stage_page.test_player().words.computer == "Phones", "monitor attempted");
        assert!(rig.h.state().hub.vocoder_heard_on().is_none());
        rig.until(|h| h.query_by_label("OPEN FAILED").is_some() && h.query_by_label("PHONES").is_some(),
            "the watcher has tried the new choice and the refusal names it");
        let report = read_stage(&rig, "get_settings", serde_json::json!({}));
        let monitor = &report["stage_vocoder"]["monitor"];
        assert_eq!(monitor["state"], "failed");
        assert_eq!(monitor["requested"], "Phones");
        assert_eq!(monitor["target"], "Phones");
        assert!(monitor["active"].is_null());
        assert!(monitor["problem"].as_str().unwrap().contains("test output refused"));
        state.store(1, Ordering::SeqCst);
        rig.until(|h| {
            pump();
            h.state().hub.vocoder_heard_on().as_deref() == Some("Phones") && h.query_by_label("PHONES").is_some()
        }, "a retry gets a fresh callback");
        rig.click("CHANGE WHERE THE WORDS PLAY");
        rig.until(|h| {
            pump();
            h.state().hub.vocoder_heard_on().as_deref() == Some(INTERFACE) && h.query_by_label("TEST SYNTH").is_some()
        }, "the interface actually opened");
        state.store(2, Ordering::SeqCst);
        rig.until(|h| {
            pump();
            h.state().hub.vocoder_heard_on().as_deref() == Some("Speakers") &&
                h.query_by_label("FALLBACK").is_some() && h.query_by_label("SPEAKERS").is_some()
        }, "the callback moved to the default");
        let report = read_stage(&rig, "get_settings", serde_json::json!({}));
        let monitor = &report["stage_vocoder"]["monitor"];
        assert_eq!(monitor["state"], "fallback");
        assert_eq!(monitor["active"], "Speakers");
        assert_eq!(monitor["target"], "Speakers");
        assert!(monitor["problem"].is_null());
        assert_eq!(monitor["requested"], INTERFACE);
        assert_eq!(report["call_output_now"]["private"], true);
        assert!(rig.engine.control_status().lease.is_none());
        state.store(1, Ordering::SeqCst);
        rig.until(|h| {
            pump();
            h.state().hub.vocoder_heard_on().as_deref() == Some(INTERFACE)
                && h.state().stage_page.test_player().words.to == WordsTo::Synth
        }, "the selected interface returns");
        // Unplug again and wait for the slower, independent picker to notice too.
        state.store(2, Ordering::SeqCst);
        rig.h.state_mut().stage_page.outputs.looked = None;
        rig.until(|h| {
            pump();
            !h.state().stage_page.outputs.names.iter().any(|n| n == INTERFACE)
                && h.query_by_label("FALLBACK").is_some()
        }, "the picker refreshed after removal");
        assert_eq!(rig.player().words.to, WordsTo::Synth, "the missing interface is still the chosen one");
        rig.click("CHANGE WHERE THE WORDS PLAY");
        rig.until(|h| h.state().hub.vocoder_heard_on().is_none()
            && h.query_by_label("LOCAL OFF").is_some() && h.query_by_label("CALL MUTED").is_some(), "muted Call has no local monitor");
        let report = read_stage(&rig, "get_settings", serde_json::json!({}));
        assert_eq!(report["stage_vocoder"]["monitor"]["state"], "off");
        assert_eq!(report["call_output_now"]["private"], true);
        rig.click("CHANGE WHERE THE WORDS PLAY");
        rig.until(|h| {
            pump();
            h.state().hub.vocoder_heard_on().as_deref() == Some("Phones")
        }, "the previous choice survives fallback");
        rig.click("PANIC");
        rig.until(|h| h.state().stage_switch.run().is_none() && h.state().hub.vocoder_heard_on().is_none(), "PANIC retires the monitor");
        let report = read_stage(&rig, "get_settings", serde_json::json!({}));
        assert_eq!(report["stage_vocoder"]["monitor"]["state"], "stopped");
        assert!(rig.h.state().hub.call_private());
        assert_eq!(rig.engine.live_patch().diff(&before).count(), 0);
        assert!(rig.fake.program_writes().is_empty());
    }
}

/// PATCH's title is the sound's own name, not where it was read from, and an agent's policy that is no
/// mode has the title while it runs. Seen failing with each of the two lines in `player` taken out:
/// SYNTH EDIT BUFFER: INIT, and INIT over the policy.
#[test]
fn the_title_is_what_plays() {
    let mut rig = Rig::new("title", None);
    assert_eq!(rig.engine.read(|s| s.assistant_banner.patch_name.clone()), "Synth edit buffer: Init");
    assert_eq!(rig.player().patch, "Init");
    rig.engine.set_policy_status(Some(agents("slow_sweep")));
    rig.h.run_steps(2);
    assert_eq!(rig.player().patch, "slow sweep");
}

#[test]
fn a_loud_agent_performance_leaves_stage_with_a_recovery_step() {
    use ps3300_audio::guard::StopOutcome;
    let mut rig = Rig::new("agent-level-stop", None);
    rig.engine.set_policy_status(Some(PolicyStatus { started_ms: 100, ..agents("robot") }));
    rig.h.run_steps(2);
    let trip = ps3300_audio::Trip {
        job: "run_policy robot".into(), device: INTERFACE.into(), input_channel: 1,
        level_dbfs: -1.4, ceiling_dbfs: -3.0, over_ms: 307, at_unix_ms: 500,
        blind: None, panic: StopOutcome::Pending,
    };
    rig.h.state().hub.record_trip(trip.clone());
    rig.engine.set_policy_status(None);
    rig.h.run_steps(3);
    let (title, pending) = rig.keys_row();
    assert_eq!(title, "LEVEL GUARD");
    assert!(pending.contains("not confirmed") && !pending.contains("PANIC sent"));
    rig.h.state().hub.record_trip(ps3300_audio::Trip { panic: StopOutcome::Sent, ..trip });
    rig.h.run_steps(3);
    let (_, answer) = rig.keys_row();
    for text in ["ROBOT", "PANIC sent", "-1.4 dBFS", "307 ms", "TOTAL VOLUME", "input gain"] {
        assert!(answer.contains(text), "{text} missing from {answer}");
    }
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        rig.h.set_size(size.into());
        rig.h.run_steps(3);
        let reason = rig.h.get_by_label_contains("TOTAL VOLUME").rect();
        assert!(reason.bottom() <= rig.h.get_by_label("DISMISS").rect().top(), "no overlap at {size:?}");
    }
    rig.click("DISMISS");
    assert_eq!(rig.player().trouble, Trouble::None);
    rig.h.run_steps(3);
    assert_eq!(rig.player().trouble, Trouble::None);
}

#[test]
fn a_combined_guard_warning_keeps_the_recovery_ahead_of_long_details() {
    use ps3300_audio::guard::StopOutcome;
    let mut rig = Rig::new("combined-level-stop", None);
    let name = "robot\n".repeat(16) + "voice";
    rig.engine.set_policy_status(Some(PolicyStatus { started_ms: 100, ..agents(&name) }));
    rig.h.run_steps(2);
    rig.h.state().hub.record_trip(Trip {
        job: format!("run_policy {name}"), device: "USB\nInterface".into(), input_channel: 2,
        level_dbfs: -0.8, ceiling_dbfs: -3.0, over_ms: 401, at_unix_ms: 200,
        blind: None, panic: StopOutcome::NotConfirmed("port closed".into()),
    });
    rig.h.state_mut().test_alarms("Worker alarm", "Check the route");
    rig.engine.set_policy_status(None);
    rig.h.run_steps(3);
    let (title, text) = rig.keys_row();
    assert_eq!(title, "WARNING");
    assert!(text.starts_with("Peak -0.8 dBFS. Guard accumulated 401 ms above -3.0 dBFS."));
    let alarm = text.find("Worker alarm").unwrap();
    assert!(text[..alarm].contains("Lower TOTAL VOLUME") && text[..alarm].contains("PANIC not confirmed."));
    assert!(!text.contains("PANIC sent") && !text.contains("ROBOT\n"));
    assert!(text.contains("VOICE stopped. USB Interface input 2. port closed"));
    rig.click("DISMISS");
    assert!(rig.keys_row().1.contains("Worker alarm"), "a standing alarm must survive dismissal");
    assert!(!rig.keys_row().1.contains("Guard accumulated"));
}

#[test]
fn a_level_warning_belongs_to_a_specific_run_and_confirmed_result() {
    use ps3300_audio::guard::StopOutcome;
    let hub = AudioHub::new();
    let trip = Trip {
        job: "run_policy robot".into(), device: INTERFACE.into(), input_channel: 1,
        level_dbfs: -0.4, ceiling_dbfs: -3.0, over_ms: 304, at_unix_ms: 400,
        blind: None, panic: StopOutcome::NotConfirmed("port closed".into()),
    };
    let mut page = StagePage::default();
    // Stage only opened after the agent switched from Robot to Talkbox.
    let run = PolicyStatus { started_ms: 100, guard_job: Some("run_policy robot".into()), ..agents("talkbox") };
    for other in [
        Trip { job: "run_policy talkbox".into(), ..trip.clone() },
        Trip { at_unix_ms: 99, ..trip.clone() },
        Trip { blind: Some("input disconnected".into()), ..trip.clone() },
    ] {
        page.follow_run(Some(&run), true, &hub);
        hub.record_trip(other);
        page.follow_run(None, false, &hub);
        assert!(page.level_stop.is_none());
    }
    page.follow_run(Some(&run), true, &hub);
    hub.record_trip(trip.clone());
    page.follow_run(None, false, &hub);
    assert_eq!(page.level_stop.as_ref(), Some(&trip));
    assert!(page.already_shown(&format!("Stage switch: Robot stopped: the policy stopped: {}", trip.message())));
    assert!(!page.already_shown("the microphone closed"));
    page.follow_run(Some(&PolicyStatus { started_ms: 500, ..run }), false, &hub);
    assert!(page.level_stop.is_none());
}

/// The status of an agent's policy called `name`.
fn agents(name: &str) -> PolicyStatus {
    PolicyStatus {
        guard_job: None,
        name: name.into(),
        started_ms: 0,
        duration_ms: None,
        pipeline_median_ms: None,
        pipeline_p95_ms: None,
        latency_samples: 0,
        estimate_voice_to_synth_ms: None,
        ccs_sent: 0,
        from_window: false,
        echo: None,
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: None,
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: false,
        panels_off: None,
        phrase: None,
    }
}

/// A room between -39 and -55 dBFS, which the modes' own gate would let through, is no voice either:
/// HEARD stays off, and CHIRP whistles at nobody, though the mic gave no signal until 2.3 s before.
/// Seen failing with the room not learned (`lift` at 0), and with that silence taken for the room's.
#[test]
fn a_noisy_room_is_not_heard_as_a_voice() {
    let mut s = 12_345u32;
    let room = (0..SR as usize * 4).map(|i| {
        s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let n = (s >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
        let db = -47.0 + 8.0 * (i as f32 / SR as f32 * std::f32::consts::PI).sin();
        n * 1.73 * 10f32.powf(db / 20.0)
    });
    let mut rig = Rig::new("room", Some(room.collect()));
    rig.goes_on(1_500, |_| ());
    rig.voiced.store(true, Ordering::SeqCst);
    rig.goes_on(2_300, |_| ());
    rig.start(StageMode::Chirp);
    let (mut heard, mut open) = (0, 0);
    // A first moment is the mode's own start: it shuts the panels.
    rig.until(|h| h.state().stage_page.test_player().sent.iter().all(|s| s.volume == 0.0), "CHIRP shuts the panels");
    rig.goes_on(5_000, |at| {
        heard += usize::from(at.heard);
        open += usize::from(at.sent.iter().any(|s| s.volume > 0.0));
    });
    assert_eq!((heard, open), (0, 0), "{:?}", rig.player());
}

/// While someone talks over a held key nothing on the page flickers with the syllables: the voice's line
/// stays as it was, the key's words stay, and no panel is said to be shut for a moment. Seen failing with
/// the line solid by the volumes of the moment, and with `SHUT_STANDS` at 0.
#[test]
fn speech_flips_no_line_and_no_reason() {
    let mut rig = Rig::new("speech", Some(super::walk::talk()));
    rig.start(StageMode::Talkbox);
    rig.fake.play_key(60, true);
    rig.voiced.store(true, Ordering::SeqCst);
    rig.until(|h| h.state().stage_page.test_player().heard, "the voice is heard");
    // Long enough for a synth that is not heard to be said so, once and for all.
    rig.goes_on(4_000, |_| ());
    let mut seen: Vec<String> = Vec::new();
    rig.goes_on(4_000, |at| {
        let rows = words::rows(at).into_iter().map(|r| (r.text, r.line, r.needed)).collect::<Vec<_>>();
        let now = format!("{rows:?} {:?}", at.shut);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    });
    assert_eq!(seen.len(), 1, "{seen:#?}");
}

/// Click through the same two pages a player uses, including the return to PATCH.
#[test]
fn bright_air_reaches_stage_from_transform_and_stop_restores_the_patch() {
    check_analog_stage("Bright air", "bright-air-clicks", AnalogExit::Stop);
}

#[test]
fn quick_speech_reaches_stage_from_transform_and_stop_restores_the_patch() {
    check_analog_stage("Quick speech", "quick-speech-clicks", AnalogExit::Stop);
}

#[test]
fn stronger_speech_needs_a_fresh_choice_after_preview_or_stop() {
    check_analog_stage("Stronger speech", "stronger-speech-clicks", AnalogExit::Stop);
}

#[test]
fn private_instrument_check_survives_leaving_stage_and_stops_the_same_run() {
    check_analog_stage("Quick speech", "private-analog", AnalogExit::CallCheck);
}

#[test]
fn private_instrument_stops_on_a_same_named_return_change() {
    check_analog_stage("Quick speech", "changed-return", AnalogExit::Replace);
}

#[test]
fn private_speech_restores_after_an_input_stream_error_with_callbacks_still_running() {
    check_analog_stage("Quick speech", "fault-return", AnalogExit::StreamError(Role::Synth));
    check_analog_stage("Quick speech", "fault-mic", AnalogExit::StreamError(Role::Mic));
}

#[test]
fn instrument_only_panics_and_midi_changes_close_the_live_return() {
    check_analog_stage("Quick speech", "send-panic", AnalogExit::Panic);
    check_analog_stage("Quick speech", "send-route", AnalogExit::Route);
}

/// The callbacks of an output that plays, on a thread of their own until this goes: an output with none
/// for half a second no longer counts as live, and a few frames of the window can take longer. Seen
/// failing with one callback marked before the frames and 600 ms between them: no "Mute instrument".
struct Callbacks(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);

impl Callbacks {
    fn of(out: &Arc<CallOutput>) -> Self {
        let (stop, out) = (Arc::new(AtomicBool::new(false)), out.clone());
        let stopped = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                out.mark_callback();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        Self(stop, Some(thread))
    }
}

impl Drop for Callbacks {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
        if let Some(thread) = self.1.take() {
            let _ = thread.join();
        }
    }
}

enum AnalogExit { Stop, CallCheck, Replace, StreamError(Role), Panic, Route }

fn check_analog_stage(variation: &str, folder: &str, exit: AnalogExit) {
    let dir = Dir::new(folder);
    let fake = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
    let hub = Arc::new(AudioHub::new());
    let stronger = variation == "Stronger speech";
    let speaking = Arc::new(AtomicBool::new(false));
    let mic = if stronger {
        (0..480).map(|n| 0.1 * (std::f32::consts::TAU * n as f32 / 240.).sin()).collect()
    } else { vec![0.; 480] };
    let _mic = feed(&hub, Role::Mic, mic, SR, speaking.clone());
    let _synth = feed(&hub, Role::Synth, vec![0.03125; 480], SR, Arc::new(AtomicBool::new(true)));
    let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
    let mut h = window(engine.clone(), Some(server), &dir);
    let _ends = Ends(engine.clone());
    hub.set_call_private(true);
    assert!(wait_until(|| engine.status().mode_detected, PATIENCE_MS));
    h.run_steps(8);
    let before = engine.live_patch();
    let original = fake.edit_buffer().unwrap();
    for label in ["Start here", "Transform", "Shared voice", variation] {
        h.get_by_label(label).click();
        h.run_steps(8);
    }
    if stronger {
        let _ = h.get_by_label_contains("Lower the listening volume first");
        for label in ["Play", "Transform"] {
            h.get_by_label(label).click();
            h.run_steps(8);
        }
        let _ = h.get_by_label_contains("six red roses");
        h.get_by_label(variation).click();
        h.run_steps(8);
        let _ = h.get_by_label_contains("Lower the listening volume first");
    }
    assert!(engine.policy_status().is_none());
    assert_eq!(engine.live_patch(), before);
    let instruction = h.query_by_label_contains("Release keys, then press STOP or PATCH").is_some();
    h.get_by_label("Start analog speech on Stage").click();
    assert!(frames_until(&mut h, |_| engine.policy_status().is_some_and(|p| p.name == variation), PATIENCE_MS));
    h.run_steps(3);
    let stage = h.state().stage_page.test_player();
    let title = stage_play::title_of(stage);
    let first = words::rows(stage).remove(0);
    let right_played = || fake.received().iter().any(|m| m.as_slice() == [0x92, 84, 44]);
    if stronger {
        assert!(!right_played(), "the articulation switch is closed in silence");
        speaking.store(true, Ordering::SeqCst);
    }
    assert!(wait_until(right_played, PATIENCE_MS));
    assert!(hub.vocoded().is_none() && hub.call_private());
    assert!(hub.call_status().private_instrument);
    assert!(stage.private_instrument);
    let cfg = ps3300_audio::call::CallConfig { device: None, voice_mix: 1., level: 1. };
    hub.start_call(&cfg, Arc::new(CallDevices {
        list: Box::new(|| vec![OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
        open: Box::new(|name, synth, voice, levels| {
            let out = CallOutput::synthetic(name, synth, voice, levels);
            out.mark_callback();
            Ok(out)
        }),
        watch: false, installed: || false, default: || None,
    })).unwrap();
    let out = hub.call_output().unwrap();
    let _device = Callbacks::of(&out);
    let mut audio = out.mixer();
    assert_eq!(audio.next(160), &[0.; 160]);
    if matches!(exit, AnalogExit::CallCheck) {
        for button in ["LEAVE STAGE", "Call muted"] {
            h.get_by_label(button).click();
            h.run_steps(8);
        }
        let _ = h.get_by_label("Analog speech · Call muted");
        assert!(h.query_by_label_contains("Unmute").is_none());
        h.run_steps(3);
        h.get_by_label("Send instrument only").click();
        h.run_steps(3);
        h.get_by_label("Mute instrument");
    } else {
        hub.send_instrument_only(&hub.call_status()).unwrap();
        h.run_steps(3);
        assert!(h.state().stage_page.test_player().sending_instrument);
    }
    assert!(hub.sending_instrument());
    assert_eq!(audio.next(160), &[0.; 160]);
    assert!(wait_until(|| audio.next(160) == [0.03125; 160], PATIENCE_MS), "no fresh return");
    match exit {
        AnalogExit::Stop => h.get_by_label("STOP ANALOG SPEECH").click(),
        AnalogExit::CallCheck => {
            h.get_by_label("Stopping also mutes Call.");
            h.get_by_label("Release the keys before stopping.");
            h.get_by_label("Stop analog speech").click();
        }
        AnalogExit::Panic => engine.stop_and_panic(),
        AnalogExit::Route => {
            let route = engine.route_generation();
            engine.select_port(None).unwrap();
            assert!(wait_until(|| engine.route_generation() != route, PATIENCE_MS));
        }
        AnalogExit::Replace => {
            let (replacement, mut feed) = ps3300_audio::HubInput::synthetic(INTERFACE, 0, SR);
            feed.push(&[0.; 480]);
            hub.insert(Role::Synth, replacement);
        }
        AnalogExit::StreamError(role) => {
            let writer = if role == Role::Mic { &_mic } else { &_synth };
            writer.stream_error.store(true, Ordering::SeqCst);
            let input = hub.input(role).unwrap();
            assert!(wait_until(|| input.stats().stream_errors == 1, PATIENCE_MS));
            let at_error = input.written();
            assert!(wait_until(|| input.written() > at_error, PATIENCE_MS));
            assert!(input.is_live() && hub.call_private());
            assert!(hub.instrument_return().is_none(), "fault still accepted");
        }
    }
    if matches!(exit, AnalogExit::Stop | AnalogExit::CallCheck) {
        h.run_steps(3);
    }
    assert_eq!(audio.next(160), &[0.; 160]);
    assert!(hub.call_private());
    assert!(frames_until(&mut h, |h| h.state().stage_switch.run().is_none() && engine.policy_status().is_none(), PATIENCE_MS));
    assert!(hub.call_private() && !hub.call_status().private_instrument);
    assert_eq!(engine.live_patch(), before);
    if let AnalogExit::StreamError(role) = exit {
        let name = if role == Role::Mic { "microphone" } else { "synth input" };
        assert!(frames_until(&mut h, |h| h.state().stage_switch.problem().is_some_and(|msg|
            msg.contains(&format!("{name} reported a stream error"))), PATIENCE_MS), "{:?}", h.state().stage_switch.problem());
        assert!(wait_until(|| fake.edit_buffer().unwrap().patch() == original.patch(), PATIENCE_MS));
        let messages = fake.received();
        for note in [84, 86, 89, 91, 94] {
            assert!(messages.iter().any(|m| m.as_slice() == [0x92, note, 44]));
            assert!(messages.iter().any(|m| matches!(m.as_slice(), [0x82, n, _] | [0x92, n, 0] if *n == note)));
        }
    }
    assert!(fake.program_writes().is_empty());
    assert_eq!(title, variation.to_uppercase());
    assert_eq!(first.text, "SPEAK");
    assert!(instruction, "name the PATCH button before leaving Transform");
    if stronger {
        for label in ["LEAVE STAGE", "Start here"] {
            h.get_by_label(label).click();
            h.run_steps(8);
        }
        let _ = h.get_by_label_contains("six red roses");
        assert!(h.query_by_label_contains("Lower the listening volume first").is_none());
    }
}

/// PANIC over a mode with a key down is no refusal: the page is PATCH's, says to press the key again, and
/// has its note once it is. Seen failing with the switch keeping PANIC as its problem: STOPPED stood over
/// the page and outlived the key.
#[test]
fn a_panic_leaves_the_patch_ready_to_play() {
    let mut rig = Rig::new("panic", Some(vec![0.0; 480]));
    rig.start(StageMode::Weird);
    rig.fake.play_key(60, true);
    rig.until(|h| h.state().stage_page.test_player().held == [60], "the key is seen");
    rig.click("PANIC");
    rig.until(|h| h.state().stage_switch.run().is_none() && h.state().stage_page.test_player().mode == StageMode::Off, "PANIC ends the mode");
    rig.h.run_steps(3);
    assert_eq!((&rig.player().trouble, rig.keys_row().0), (&Trouble::None, "PRESS IT AGAIN".into()));
    rig.fake.play_key(60, false);
    rig.fake.play_key(60, true);
    rig.until(|h| words::rows(h.state().stage_page.test_player())[0].text == "C4", "the key pressed again is its note");
}

/// Why a mode stopped by itself stands until PATCH is pressed or a key sounds the patch, whichever is
/// first. Seen failing with `problem_read` doing nothing, and with `player` not looking at the key.
#[test]
fn a_real_stop_stands_until_the_patch_is_played() {
    for by_key in [false, true] {
        let mut rig = Rig::new(&format!("stop-{by_key}"), Some(vec![0.0; 480]));
        // VOCODER is the one that ends with its microphone.
        rig.start(StageMode::Vocoder);
        rig.h.state().hub.input(Role::Mic).expect("it is open").close();
        rig.until(|h| matches!(h.state().stage_page.test_player().trouble, Trouble::Refused { title: "STOPPED", .. }), "the page says why it stopped");
        rig.goes_on(500, |_| ());
        assert!(rig.h.query_by_label("STOPPED").is_some(), "it stands");
        if by_key {
            rig.fake.play_key(60, true);
        } else {
            rig.click("MODE PATCH");
        }
        rig.until(|h| h.state().stage_page.test_player().trouble == Trouble::None, "it has been read");
    }
}

/// SET UP opens the microphone: by its button, with no mode chosen. What keeps it shut stands on the page,
/// and once it opens the button is gone. Seen failing with `open_mic` dropping the answer.
#[test]
fn set_up_opens_the_microphone_or_says_why_not() {
    let there = Arc::new(AtomicBool::new(false));
    let is_there = there.clone();
    let mut rig = Rig::with("open-mic", None, true, move |_, _| {
        if !is_there.load(Ordering::SeqCst) {
            return Err("no microphone is plugged in".into());
        }
        let (input, mut w) = HubInput::synthetic("SM7dB", 0, SR);
        // Enough to read as live for the length of the test.
        w.push(&[0.0; 4_800]);
        Ok(input)
    });
    rig.click("SET UP");
    rig.click("OPEN MICROPHONE");
    let why = |h: &Harness<'static, Ps3300App>| match &h.state().stage_page.test_player().trouble {
        Trouble::Refused { title, lines, .. } => Some((*title, lines.join(" "))),
        _ => None,
    };
    rig.until(|h| why(h).is_some_and(|(title, lines)| title == "NOT OPENED" && lines.contains("no microphone is plugged in")), "it says why");
    rig.click("SET UP");
    rig.click("DISMISS");
    there.store(true, Ordering::SeqCst);
    rig.click("SET UP");
    rig.click("OPEN MICROPHONE");
    rig.until(|h| h.state().hub.input(Role::Mic).is_some_and(|i| i.device == "SM7dB"), "it is open");
    rig.until(|h| why(h).is_none(), "and nothing stands");
}

/// PRESS IT AGAIN is for a key that may be under a finger still. After the synth went away and came back
/// the page asks for a key as ever, though the status has the key as forgotten. Seen failing with
/// `forgotten` taken for any reason.
#[test]
fn after_a_reconnection_it_asks_for_a_key_as_ever() {
    let mut rig = Rig::with("replug", None, false, |_, _| Err("this test opens no device".into()));
    rig.engine.set_demo(Some(rig.fake.clone())).unwrap();
    rig.until(|h| h.state().stage_page.test_player().linked, "the synth is there");
    rig.fake.play_key(60, true);
    rig.until(|h| h.state().stage_page.test_player().held == [60], "the key is seen");
    rig.engine.set_demo(None).unwrap();
    rig.until(|h| !h.state().stage_page.test_player().linked, "it is gone");
    rig.engine.set_demo(Some(rig.fake.clone())).unwrap();
    rig.until(|h| h.state().stage_page.test_player().linked, "it is back");
    assert!(rig.engine.status().keyboard_notes_seen.forgotten.is_some(), "the key was forgotten");
    assert_eq!(rig.keys_row().0, "PRESS A KEY");
}

#[test]
fn preview_a_stage_mode_then_play_and_return_to_patch() {
    for (tag, size) in [("guide", crate::app::DEFAULT_WINDOW), ("guide-min", crate::app::MIN_WINDOW)] {
        let mut rig = Rig::new(tag, Some(vec![0.; 480]));
        rig.h.set_size(size.into());
        rig.h.run_steps(3);
        let before = rig.engine.live_patch();
        let original = rig.fake.edit_buffer().unwrap();
        let panics = rig.engine.panic_count();
        let first = rig.fake.received().len();
        rig.h.get_by_label("MODE CHIRP").hover();
        rig.h.run_steps(3);
        assert!(rig.h.query_by_label("Tap low and high keys for different chirps.").is_some(), "Chirp preview at {size:?}");
        rig.h.get_by_label("MODE WEIRD").hover();
        rig.h.run_steps(3);
        assert!(rig.h.query_by_label("Hold a key. Higher keys move the dials faster.").is_some());
        assert!(rig.h.query_by_label("Tap low and high keys for different chirps.").is_none());
        assert_eq!(rig.player().mode, StageMode::Off);
        assert!(rig.h.state().stage_switch.run().is_none() && rig.engine.policy_status().is_none());
        assert_eq!(rig.engine.live_patch(), before);
        assert_eq!(rig.fake.edit_buffer().unwrap().patch(), original.patch());
        assert!(rig.notes(first).is_empty());
        rig.click("MODE WEIRD");
        rig.until(|h| h.state().engine.policy_status().is_some_and(|p| p.from_window), "WEIRD started");
        let key = rig.press(60);
        let fake = rig.fake.clone();
        rig.until(|_| !struck(&fake, key).is_empty(), "the key played");
        rig.let_go();
        rig.click("MODE PATCH");
        rig.until(|h| h.state().stage_switch.run().is_none() && h.state().engine.policy_status().is_none(), "PATCH stopped WEIRD");
        rig.h.run_steps(3);
        assert_eq!(rig.player().mode, StageMode::Off);
        assert!(rig.all_up(key));
        assert_eq!(rig.engine.live_patch(), before);
        assert_eq!(rig.fake.edit_buffer().unwrap().patch(), original.patch());
        assert_eq!(rig.engine.panic_count(), panics);
        assert!(rig.fake.program_writes().is_empty());
    }
}

#[test]
fn loop_clear_requires_a_choice_even_while_recording() {
    let mut rig = Rig::new("loop-first", None);
    let deck = rig.h.state().loop_desk().looper().unwrap();
    rig.click("SET UP");
    assert!(wait_until(|| deck.press(Instant::now()).is_ok(), PATIENCE_MS));
    rig.until(|h| h.state().loop_status().position_s > 0.1, "the first layer is recording");
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    assert_eq!(deck.status().state, LoopState::Recording, "Clear must wait for confirmation");
    assert!(rig.h.query_by_label("Clear 1 layer?").is_some());
    assert!(rig.h.query_by_label_contains("still recording").is_some());
    rig.click("Cancel");
    rig.h.run_steps(3);
    assert!(rig.h.query_by_label("Clear Loop").is_none(), "Cancel closes the loop review");
    assert_eq!(deck.status().state, LoopState::Recording);
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear Loop").is_some(), "another Clear reopens the review");
    rig.click("Clear Loop");
    assert_eq!(deck.status().state, LoopState::Empty);
}

fn two_layers(tag: &str) -> Rig {
    let mut rig = Rig::new(tag, None);
    let deck = rig.h.state().loop_desk().looper().unwrap();
    rig.plays.store(true, Ordering::SeqCst);
    assert!(wait_until(|| deck.press(Instant::now()).is_ok(), PATIENCE_MS));
    rig.until(|h| h.state().loop_status().position_s > 0.4, "the recording can close");
    deck.press(Instant::now()).unwrap();
    rig.until(|h| h.state().loop_status().state == LoopState::Playing, "playing the first layer");
    deck.press(Instant::now()).unwrap();
    rig.until(|h| h.state().loop_status().take_s.is_some_and(|s| s > 0.1), "an overdub is underway");
    deck.press(Instant::now()).unwrap();
    rig.until(|h| h.state().loop_status().layers == 2, "both layers are complete");
    rig.click("SET UP");
    rig
}

#[test]
fn stop_loop_from_the_playing_page_keeps_both_layers_for_replay() {
    let mut rig = two_layers("loop-stop");
    let deck = rig.h.state().hub.looper().unwrap();
    let before = deck.sounds().unwrap();
    let panics = rig.engine.panic_count();
    rig.click("SET UP");
    for size in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        rig.h.set_size(size.into());
        rig.h.run_steps(4);
        assert!(rig.h.query_by_label("CLEAR LOOP").is_none());
        rig.click("STOP LOOP");
        rig.until(|h| h.query_by_label("PLAY LOOP").is_some(), "ready to play the saved layers");
        assert_eq!(deck.status().state, LoopState::Stopped);
        assert!(deck.sounds().unwrap() == before);
        rig.click("PLAY LOOP");
        rig.until(|h| h.query_by_label("ADD LAYER").is_some(), "both layers playing again");
        assert_eq!(deck.status().state, LoopState::Playing);
        assert!(deck.sounds().unwrap() == before);
        assert_eq!(rig.engine.panic_count(), panics);
        assert!(rig.fake.program_writes().is_empty());
    }
}

#[test]
fn loop_clear_counts_recoverable_layers_and_only_clears_after_confirmation() {
    let mut rig = two_layers("loop-count");
    let deck = rig.h.state().hub.looper().unwrap();
    let before = deck.sounds().unwrap();
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            rig.h.set_size(size.into());
            rig.h.ctx.set_theme(theme);
            rig.h.run_steps(4);
            if size == crate::app::MIN_WINDOW {
                rig.click("SET UP SCENES");
            }
            rig.click("CLEAR LOOP");
            rig.h.run_steps(4);
            assert_eq!(deck.status().state, LoopState::Playing, "review keeps the loop playing");
            assert!(rig.h.query_by_label("Clear 2 layers?").is_some(), "{size:?} {theme:?} must show both layers");
            let review = rig.h.get_by_label("Clear Loop").rect();
            assert!(review.right() < rig.h.get_by_label("STOP LOOP").rect().left());
            assert!(review.right() < rig.h.get_by_label("KEEP LOOP").rect().left());
            rig.click("Cancel");
            rig.h.run_steps(3);
            assert!(rig.h.query_by_label("Clear Loop").is_none(), "Cancel closes the loop review");
            assert!(deck.sounds().unwrap() == before);
        }
    }
    rig.click("UNDO LAYER");
    assert_eq!(deck.status().undone, 1);
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear 2 layers?").is_some());
    assert!(rig.h.query_by_label_contains("1 undone layer").is_some());
    rig.click("Clear Loop");
    rig.until(|h| h.state().loop_status().layers == 0, "the last samples faded");
    assert_eq!(deck.status().state, LoopState::Empty);
    assert!(deck.redo().is_err());
}

#[test]
fn loop_clear_identifies_a_replaced_layer_between_paints() {
    let mut rig = two_layers("loop-replace");
    let deck = rig.h.state().hub.looper().unwrap();
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear Loop").is_some());
    let first = deck.status();
    deck.undo().unwrap();
    deck.press(Instant::now()).unwrap();
    assert!(wait_until(|| deck.status().take_s.is_some_and(|s| s > 0.1), PATIENCE_MS));
    deck.press(Instant::now()).unwrap();
    assert!(wait_until(|| deck.status().layers == 2, PATIENCE_MS));
    let next = deck.status();
    assert_eq!((first.length_s, first.layers, first.undone), (next.length_s, next.layers, next.undone));
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear Loop").is_none(), "a replacement needs a fresh decision");
    assert_eq!(deck.status().layers, 2);
}

#[test]
fn loop_clear_expires_on_a_deck_change_or_when_leaving() {
    let mut rig = two_layers("loop-exit");
    let deck = rig.h.state().hub.looper().unwrap();
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear Loop").is_some());
    deck.undo().unwrap();
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear Loop").is_none());
    assert_eq!(deck.status().undone, 1);
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    rig.click("SET UP");
    rig.click("SET UP");
    assert!(rig.h.query_by_label("Clear Loop").is_none());
    rig.click("CLEAR LOOP");
    rig.h.run_steps(4);
    rig.click("LEAVE STAGE");
    assert!(!rig.h.state().stage);
    rig.h.state_mut().stage = true;
    rig.h.run_steps(4);
    assert!(rig.h.query_by_label("Clear Loop").is_none());
    assert_eq!(deck.status().undone, 1);
}

#[test]
fn stop_from_front_panel_only_ends_the_mode_left_running_on_stage() {
    for (tag, size) in [("default", crate::app::DEFAULT_WINDOW), ("minimum", crate::app::MIN_WINDOW)] {
        let mut rig = Rig::new(tag, Some(vec![0.; 480]));
        rig.h.set_size(size.into());
        let before = rig.engine.live_patch();
        rig.start(StageMode::Weird);
        rig.until(|h| h.state().engine.policy_status().is_some_and(|p| p.from_window), "WEIRD owns the run");
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            rig.h.input_mut().system_theme = Some(theme);
            rig.h.run_steps(3);
            let cue = rig.h.get_by_label("Mode continues").rect();
            let leave = rig.h.get_by_label("LEAVE STAGE").rect();
            assert!(cue.top() >= leave.bottom() && cue.right() < rig.h.get_by_label("PANIC").rect().left());
            assert!(rig.h.query_by_label("Cancels start").is_none());
        }
        let panics = rig.engine.panic_count();
        rig.click("LEAVE STAGE");
        rig.h.run_steps(5);
        assert!(!rig.h.state().stage && rig.h.state().stage_switch.run().is_some());
        assert!(rig.h.query_by_label("Stop WEIRD").is_some(), "no way to stop WEIRD at {size:?}");
        let stop = rig.h.get_by_label("Stop WEIRD").rect();
        assert!(stop.width() >= 100.0 && stop.right() <= size[0]);
        // Only sample the stop control. The real runner moves the knobs underneath it.
        let image = rig.h.render().unwrap();
        let p = image.get_pixel((stop.left() + 10.0) as u32, stop.center().y as u32);
        assert!(p[0] > 220 && p[1] > 140 && p[2] < 90, "Stop needs to be visible at {size:?}");
        assert!(rig.h.query_by_label("Stage: WEIRD running").is_some());
        assert!(rig.h.query_by_label("Nothing else is playing the synth.").is_none());
        rig.click("Stop WEIRD");
        rig.until(|h| h.state().stage_switch.run().is_none() && h.state().engine.policy_status().is_none(), "the run ended");
        rig.h.run_steps(3);
        assert!(rig.h.query_by_label("Stop WEIRD").is_none() && !rig.h.state().stage);
        assert_eq!(rig.engine.panic_count(), panics);
        assert_eq!(rig.engine.live_patch(), before);
        assert!(rig.fake.program_writes().is_empty());
    }
}

/// A mode chosen with no synth says that it starts when there is one. Stage left, it is given up: the
/// synth that comes later is nobody's but the patch's. Seen failing with `leave_stage` not telling the
/// switch: CHIRP ran behind the front panel.
#[test]
fn a_wait_ends_where_stage_is_left() {
    let mut rig = Rig::with("left", Some(vec![0.0; 480]), false, |_, _| Err("this test opens no device".into()));
    assert!(rig.h.query_by_label("Mode continues").is_none());
    assert!(rig.h.query_by_label("Cancels start").is_none());
    rig.click("MODE CHIRP");
    rig.until(|h| h.query_by_label("CHIRP starts when it is on").is_some(), "it waits");
    for size in [crate::app::DEFAULT_WINDOW, crate::app::MIN_WINDOW] {
        rig.h.set_size(size.into());
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            rig.h.input_mut().system_theme = Some(theme);
            rig.h.run_steps(3);
            assert!(rig.h.query_by_label("Mode continues").is_none());
            assert!(rig.h.query_by_label("Cancels start").is_some(), "{size:?} {theme:?}");
        }
    }
    rig.click("LEAVE STAGE");
    assert!(!rig.h.state().stage && rig.h.state().stage_switch.waits_for().is_none());
    rig.engine.set_demo(Some(rig.fake.clone())).unwrap();
    assert!(frames_until(&mut rig.h, |h| h.state().engine.has_edit_buffer(), PATIENCE_MS), "the synth is read");
    let on = Instant::now() + Duration::from_secs(2);
    frames_until(&mut rig.h, |_| Instant::now() >= on, PATIENCE_MS);
    assert!(rig.engine.policy_status().is_none() && rig.h.state().stage_switch.run().is_none());
}

/// The page's own words for a synth that is not there, and no key is drawn as played on it.
#[test]
fn with_midi_disabled_the_page_explains_simulator_mode() {
    let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
    let dir = Dir::new("view-unplugged");
    let mut h = window(engine.clone(), None, &dir);
    let _ends = Ends(engine);
    h.state_mut().test_open_stage(Arc::new(AudioHub::new()));
    h.run_steps(4);
    let at = h.state().stage_page.test_player();
    assert_eq!((&at.trouble, at.linked, at.held.len()), (&Trouble::NoSynth, false, 0));
    assert!(at.simulator);
    let _ = h.get_by_label("MIDI is off in this window");
}

#[test]
fn analog_speech_checks_the_return_before_leaving_start() {
    use egui_kittest::kittest::NodeT;

    let dir = Dir::new("analog-return-check");
    let fake = FakeSynth::with_panel_response(ProgramImage::from_patch(&HardwarePatch::default()));
    fake.set_identity(0xEE, 1, [0, 1, 1, 0]);
    let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake), ..Default::default() });
    let hub = Arc::new(AudioHub::new());
    let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), PresetLibrary::new(dir.0.join("presets")), hub.clone());
    let mut h = window(engine.clone(), Some(server), &dir);
    let _ends = Ends(engine.clone());
    hub.set_call_private(true);
    assert!(wait_until(|| engine.status().mode_detected, PATIENCE_MS));
    h.run_steps(8);
    for label in ["Start here", "Transform"] {
        h.get_by_label(label).click();
        h.run_steps(8);
    }
    let (mic, mut mw) = HubInput::synthetic(INTERFACE, 0, SR);
    hub.insert(Role::Mic, mic);
    for (device, channel, blocked) in [(INTERFACE, 0, true), ("USB Mic", 0, true), (INTERFACE, 1, false)] {
        let (synth, mut sw) = HubInput::synthetic(device, channel, SR);
        hub.insert(Role::Synth, synth);
        for _ in 0..4 {
            mw.push(&[0.; 480]);
            sw.push(&[0.; 480]);
            h.step();
        }
        let button = h.get_by_label("Start analog speech on Stage");
        assert_eq!(button.accesskit_node().is_disabled(), blocked, "{device} input {}", channel + 1);
        assert_eq!(h.query_by_label_contains("Choose another Synth audio input in Settings").is_some(), blocked);
        if blocked {
            button.click();
            h.run_steps(2);
            assert!(!h.state().stage && engine.policy_status().is_none());
        }
    }
}
