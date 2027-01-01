use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ps3300_audio::hub::InputDevice;
use ps3300_audio::{AudioHub, HubInput, Role};
use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::settings;
use ps3300_mcp::Ps3300McpServer;
use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::stage::tests::window::{Dir, Mic, feed};
use crate::app::stage_switch::{SWITCH_WAIT, WaitsFor, stage_wait};

mod kept;
mod moved;

const SR: u32 = 48_000;
const PATIENCE: Duration = Duration::from_secs(20);

/// The switch over a synth whose sound has knobs between two MIDI steps, which only a dump puts back.
/// There is a synth input, a microphone that nobody has opened, and Call is muted.
struct Rig {
    sw: StageSwitch,
    server: Ps3300McpServer,
    engine: Arc<Engine>,
    hub: Arc<AudioHub>,
    synth: FakeSynth,
    home: ProgramImage,
    mics_asked_for: Arc<AtomicUsize>,
    _return: Mic,
    _dir: Dir,
}

/// A run with no length outlives a test that fails, so it ends here.
impl Drop for Rig {
    fn drop(&mut self) {
        self.engine.stop_and_panic();
        self.sw.close();
        self.engine.shutdown();
    }
}

impl Rig {
    fn new(tag: &str) -> Self {
        let mut home = ProgramImage::from_patch(&HardwarePatch::default());
        for (p, cc, value) in [(0, panel::SG_FINE, 536), (1, panel::DLPF_CUTOFF, 701), (2, panel::RESO_INT, 333)] {
            assert!(home.set_ten_bit(CcTarget::Panel(p), cc, value));
        }
        let synth = FakeSynth::with_panel_response(home.clone());
        let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        hub.set_call_private(true);
        let dir = Dir::new(&format!("sentence-{tag}"));
        std::fs::create_dir_all(&dir.0).unwrap();
        let heard = feed(&hub, Role::Synth, vec![0.03125; 480], SR, Arc::new(AtomicBool::new(true)));
        let mics_asked_for = Arc::new(AtomicUsize::new(0));
        let (asked, presets) = (mics_asked_for.clone(), dir.0.join("presets"));
        let reach = Reach {
            hub: hub.clone(),
            open: Arc::new(move |_, _| {
                asked.fetch_add(1, Ordering::SeqCst);
                Err("the test has none to give".into())
            }),
            list: Arc::new(|| vec![InputDevice { name: "Laptop Mic".into(), channels: 1 }]),
            presets: Arc::new(move |_| presets.clone()),
        };
        let settings = SettingsHome::load(dir.0.join(settings::FILE_NAME), &settings::Flags::default(), reach);
        attach(&engine, settings.clone());
        let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), settings.library(), hub.clone());
        let sw = StageSwitch::new(Some(server.new_session()));
        let mut r = Self { sw, server, engine, hub, synth, home, mics_asked_for, _return: heard, _dir: dir };
        r.until("the synth is read", |r| r.engine.status().mode_detected && r.engine.image_on_synth().as_ref() == Some(&r.home));
        r
    }

    /// Poll the switch, as the window does each frame, until `done`.
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let until = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(Instant::now() < until, "{what}: {:?} {:?} {:?}", self.sw.mode(), self.sw.problem(), self.sw.sentence_stands());
            self.sw.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Poll it for `long` with `holds` true at every look.
    fn stays(&mut self, long: Duration, what: &str, holds: impl Fn(&mut Self) -> bool) {
        let until = Instant::now() + long;
        while Instant::now() < until {
            self.sw.poll(Instant::now());
            assert!(holds(self), "{what}: {:?} {:?}", self.sw.mode(), self.sw.sentence_stands());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn pick(&mut self, mode: StageMode) {
        if mode != StageMode::Off {
            self.engine.window_took_control("test");
        }
        self.sw.choose(mode, Instant::now());
    }

    fn hear(&mut self, name: &str) {
        self.sw.choose_sentence(name).unwrap();
        assert!(!self.sw.say_sentence(), "none runs to say");
        self.pick(StageMode::Sentence);
        self.until("it says itself", |r| r.live().is_some_and(|l| l.playing && l.name == name) && r.volumes()[0] > 0);
    }

    fn live(&mut self) -> Option<LivePhrase> {
        match self.sw.sentence_stands() {
            Stands::Runs(live) => Some(*live),
            _ => None,
        }
    }

    fn volumes(&self) -> [u8; 3] {
        let image = self.synth.edit_buffer().unwrap();
        mixer::CH_VOLUME.map(|cc| image.cc(CcTarget::Mixer, cc).unwrap())
    }

    fn key(&mut self, down: bool) {
        self.synth.play_key(60, down);
        self.until("the key is seen", |r| r.engine.status().keyboard_notes_seen.held.is_empty() != down);
    }

    /// Until the run has taken the stop. The switch says at once that it rests, and a consonant shuts the
    /// volumes for a moment too.
    fn stop_under_the_key(&mut self) {
        self.pick(StageMode::Off);
        self.until("the run waits for the lift", |r| r.engine.policy_status().and_then(|p| p.phrase).is_some_and(|p| p.waits_for_the_lift));
    }

    fn comes_back(&mut self) -> CameBack {
        self.until("it is known what came back", |r| r.sw.sentence_came_back().is_some());
        assert_eq!(self.sw.sentence_stands(), Stands::Idle);
        self.sw.sentence_came_back().unwrap().0
    }

    fn is_home(&mut self) {
        self.until("the synth holds its own sound to the last bit", |r| r.synth.edit_buffer().as_ref() == Some(&r.home));
        assert!(self.synth.program_writes().is_empty());
    }
}

/// The policy names the sentence, says it at the dials and asks for neither a voice nor a microphone.
/// Its name is none of the modes', so no button of Stage lights for it.
#[test]
fn the_policy_says_the_chosen_sentence_at_its_dials_and_reads_no_voice() {
    let mut s = Sentence::new(None, None);
    assert!(s.policy(true).is_err(), "none is chosen");
    s.name = Some("Black cat".into());
    s.dials.tract = 0.9;
    let policy = s.policy(true).unwrap();
    let phrase = policy.spec().phrase.as_ref().unwrap();
    assert_eq!((policy.name(), phrase.name.as_str()), ("kept sound: Black cat", "Black cat"));
    assert_eq!((phrase.set.tract, phrase.set.speed, phrase.set.say), (Some(0.9), Some(1.0), true));
    assert!(policy.keys_suffice() && !policy.needs_voice());
    assert!(StageMode::ALL.iter().all(|m| !policy.name().contains(m.name())), "{}", policy.name());
}

#[test]
fn it_says_itself_with_no_microphone_and_gives_the_sound_back_to_the_last_bit() {
    let mut r = Rig::new("said");
    r.hear("Black cat");
    assert!(r.mics_asked_for.load(Ordering::SeqCst) == 0 && !r.sw.opening_mic() && r.hub.input(Role::Mic).is_none());
    assert!(r.engine.policy_status().is_some_and(|p| p.from_window && p.name == "kept sound: Black cat"));
    r.pick(StageMode::Off);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
    assert_eq!(r.sw.problem(), None);
}

/// Hear it again says it from the top in the same run, a dial moves it there, and another sentence takes
/// its place and says nothing until it is asked.
#[test]
fn it_is_said_again_moved_and_changed_in_one_run() {
    let mut r = Rig::new("moved");
    r.hear("Black cat");
    let (run, said) = (r.sw.run().unwrap().to_owned(), r.live().unwrap().phrases);
    assert!(r.sw.say_sentence());
    r.until("it is said again", |r| r.live().is_some_and(|l| l.phrases > said));
    let to = PhraseControls { speed: 0.5, breath_db: -6.0, amount: 0.0, ..Default::default() };
    r.sw.turn_sentence(to);
    r.until("the dials reach it", |r| r.live().is_some_and(|l| l.controls == to));
    r.sw.choose_sentence("Fresh bread").unwrap();
    r.until("the other one stands ready", |r| r.live().is_some_and(|l| l.name == "Fresh bread" && !l.playing));
    assert_eq!(r.live().unwrap().controls, to, "the dials stay where they are");
    r.stays(Duration::from_millis(200), "it waits to be asked", |r| r.live().is_some_and(|l| !l.playing));
    assert!(r.sw.say_sentence());
    r.until("it is said", |r| r.live().is_some_and(|l| l.playing));
    assert_eq!(r.sw.run(), Some(run.as_str()));
}

#[test]
fn stopped_under_a_key_it_is_silent_and_ends_at_the_lift() {
    let mut r = Rig::new("lift");
    r.hear("Black cat");
    r.key(true);
    r.until("the key says it", |r| r.live().is_some_and(|l| l.playing && l.key == Some(60)));
    r.stop_under_the_key();
    r.until("it is silent", |r| r.volumes() == [0; 3]);
    r.stays(Duration::from_millis(400), "it waits for the lift", |r| {
        r.sw.sentence_stands() == Stands::Rests { keys: true } && r.sw.run().is_some() && r.volumes() == [0; 3]
    });
    r.key(false);
    assert_eq!(r.comes_back(), CameBack::Exactly);
    r.is_home();
}

#[test]
fn a_mode_chosen_after_it_waits_for_the_lift_as_long_as_that_takes() {
    let mut r = Rig::new("next");
    r.hear("Black cat");
    r.key(true);
    r.pick(StageMode::Chirp);
    r.stays(SWITCH_WAIT + Duration::from_millis(400), "Chirp waits", |r| r.sw.mode() == StageMode::Chirp && r.sw.sentence_rests() && r.sw.problem().is_none());
    assert_eq!(r.sw.waits_for(), Some(&WaitsFor::Lift));
    r.key(false);
    r.until("Chirp runs", |r| r.engine.policy_status().is_some_and(|p| !p.name.starts_with(RUN_NAME)));
    r.until("the switch says so", |r| r.sw.waits_for().is_none());
    assert_eq!(r.sw.mode(), StageMode::Chirp);
    r.until("nothing is said of a sound that Chirp plays on", |r| r.sw.sentence_came_back().is_none());
    r.pick(StageMode::Off);
    // Chirp gives back what it started on, so the sentence gave it back to the last bit.
    r.is_home();
    assert_eq!(r.sw.sentence_came_back(), None);
}

/// That the player's sound is back is said until something else moves the sound: another mode, a
/// trajectory, another sound loaded. It is not said again once that is over.
#[test]
fn what_came_back_is_said_until_something_else_has_the_synth() {
    type Takes = fn(&mut Rig);
    let mut r = Rig::new("said-until");
    let takes: [(&str, Takes); 3] = [
        ("Chirp", |r| r.pick(StageMode::Chirp)),
        ("a trajectory", |r| drop(r.engine.play_trajectory(&ps3300_core::factory::cluster_to_chord_trajectory()).unwrap())),
        ("a preset", |r| drop(r.engine.write(|s| s.load_patch("Other", HardwarePatch::default())))),
    ];
    for (what, takes) in takes {
        r.hear("Black cat");
        r.pick(StageMode::Off);
        assert_eq!(r.comes_back(), CameBack::Exactly, "before {what}");
        r.stays(Duration::from_millis(200), "it stands", |r| r.sw.sentence_came_back().is_some());
        takes(&mut r);
        r.until(what, |r| r.sw.sentence_came_back().is_none());
        r.pick(StageMode::Off);
        r.engine.stop_and_panic();
        r.until("it is over", |r| r.sw.run().is_none() && r.engine.policy_status().is_none() && r.engine.status().trajectory.is_none());
        r.stays(Duration::from_millis(200), what, |r| r.sw.sentence_came_back().is_none());
    }
}

#[test]
fn stop_now_ends_it_under_the_key_and_says_the_fine_settings_were_rounded() {
    let mut r = Rig::new("cut");
    r.hear("Black cat");
    r.key(true);
    r.pick(StageMode::Off);
    r.until("it waits", |r| r.sw.sentence_stands() == Stands::Rests { keys: true });
    r.sw.cut_sentence();
    assert_eq!(r.comes_back(), CameBack::Rounded);
    assert_eq!(r.engine.live_patch(), r.home.patch());
}

/// The synth unplugged is said once, and nothing is started by itself when it is back.
#[test]
fn a_synth_that_goes_away_ends_it_and_the_app_does_not_claim_the_sound_is_back() {
    for held in [false, true] {
        let mut r = Rig::new(if held { "gone-held" } else { "gone" });
        r.hear("Black cat");
        if held {
            r.key(true);
            r.pick(StageMode::Off);
            r.until("it waits", |r| r.sw.sentence_rests());
        }
        r.engine.select_port(None).unwrap();
        r.until("the synth is gone", |r| !r.engine.status().connection.is_connected() || r.sw.mode() == StageMode::Off);
        assert_eq!(r.comes_back(), CameBack::Unknown);
        assert_eq!((r.sw.mode(), r.sw.run()), (StageMode::Off, None));
        r.engine.set_demo(Some(r.synth.clone())).unwrap();
        r.until("the synth is back", |r| r.engine.status().mode_detected);
        r.stays(Duration::from_millis(600), "it stays off", |r| r.sw.mode() == StageMode::Off && r.engine.policy_status().is_none());
    }
}

/// An interface switched off with the synth takes the synth input away first. The level guard ends
/// the sentence for that, and unlike a mode of Stage it does not wait for the synth to start again.
#[test]
fn an_input_that_goes_before_the_synth_does_not_bring_the_sentence_back() {
    let mut r = Rig::new("blind");
    r.hear("Black cat");
    r.hub.close(Role::Synth);
    r.until("the guard ends it", |r| r.sw.run().is_none() && r.sw.mode() == StageMode::Off);
    let why = r.sw.problem().unwrap_or_default().to_owned();
    assert!(stage_wait::an_input_went(&why), "{why:?}");
    r.engine.select_port(None).unwrap();
    r.until("the switch says the synth went", |r| r.sw.problem().is_some_and(|p| p.contains("the synth went away")));
    r.stays(Duration::from_millis(300), "it waits for nothing", |r| r.sw.mode() == StageMode::Off && r.sw.waits_for().is_none());
}

/// A PANIC puts the sound back by its controls and not to the last bit, so the app does not claim it.
#[test]
fn a_panic_ends_it() {
    let mut r = Rig::new("panic");
    r.hear("Black cat");
    r.engine.stop_and_panic();
    r.until("it ends", |r| r.sw.run().is_none() && r.sw.mode() == StageMode::Off);
    assert_eq!(r.comes_back(), CameBack::Unknown);
    r.until("its patch is back", |r| r.engine.live_patch() == r.home.patch());
    r.stays(Duration::from_millis(300), "it stays off", |r| r.engine.policy_status().is_none());
}

/// A trajectory takes the synth over and rewrites the sound at every tick, so while it plays the app
/// may not say that the player's own is back.
#[test]
fn a_trajectory_that_starts_ends_it() {
    let mut r = Rig::new("trajectory");
    r.hear("Black cat");
    r.engine.play_trajectory(&ps3300_core::factory::cluster_to_chord_trajectory()).unwrap();
    r.until("it ends", |r| r.sw.run().is_none() && r.sw.mode() == StageMode::Off);
    assert!(r.sw.problem().is_some_and(|p| p.contains("Cluster to Chord")), "{:?}", r.sw.problem());
    assert_eq!(r.comes_back(), CameBack::Unknown);
    r.stays(Duration::from_millis(300), "it stays off", |r| r.engine.policy_status().is_none());
}

/// Each thing in the way is said in words before a run starts. All are looked at before the test
/// fails, so one run shows every one that is not said.
#[test]
fn what_is_in_its_way_is_said() {
    let mut r = Rig::new("in-the-way");
    let mut unsaid = Vec::new();
    let mut says = |r: &Rig, recording: bool, words: &'static str| {
        let why = r.sw.sentence_ready(recording).err().map(|no| no.why).unwrap_or_default();
        if !why.contains(words) || words.is_empty() && !why.is_empty() {
            unsaid.push((words, why));
        }
    };
    says(&r, false, "");
    says(&r, true, "A recording is running");

    r.engine.write(|s| s.limiter.speaker_saver = false);
    says(&r, false, "Turn on Speaker saver at the top of the window.");
    r.engine.write(|s| s.limiter.speaker_saver = true);

    r.hub.set_call_private(false);
    says(&r, false, "Mute Call first");
    r.hub.set_call_private(true);

    r.engine.play_trajectory(&ps3300_core::factory::cluster_to_chord_trajectory()).unwrap();
    says(&r, false, "Something else is playing");
    r.engine.stop_and_panic();
    r.until("it is over", |r| r.engine.status().trajectory.is_none());

    // Another session's run is a job of its own.
    let other = r.server.new_session();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let id = {
        let _in = rt.enter();
        let chirp = StageMode::Chirp.policy(0.0, settings::Singing::default()).unwrap();
        other.start_window_policy(chirp, None::<Duration>).unwrap()
    };
    says(&r, false, "The synth is busy with a job");
    other.stop_window_policy(&id, "the test");
    r.until("it is over", |r| r.server.active_job_summary().is_none());

    let (room, mut heard) = HubInput::synthetic("USB Microphone", 0, SR);
    heard.push(&[0.0; 160]);
    r.hub.insert(Role::Synth, room);
    says(&r, false, "Choose another Synth audio input in Settings. This one looks like a microphone.");
    r.hub.close(Role::Synth);
    says(&r, false, "Choose the Synth audio input in Settings.");

    r.engine.select_port(None).unwrap();
    r.until("no synth is there", |r| !r.engine.status().connection.is_connected());
    says(&r, false, "Connect the PS-3300");
    assert!(unsaid.is_empty(), "{unsaid:#?}");
}

/// The link's part of it, on a status changed by hand: the fake synth answers at once and only in
/// Multi-channel, so none of these stands long enough on it to be looked at.
#[test]
fn what_the_link_lacks_is_said() {
    let r = Rig::new("link");
    let there = r.engine.status();
    let with = |change: fn(&mut EngineStatus), read: bool| {
        let mut link = there.clone();
        change(&mut link);
        link_lacks(&link, read).unwrap_or_default()
    };
    assert_eq!(with(|_| (), true), "");
    assert!(with(|s| s.demo = true, true).starts_with("Connect the PS-3300"));
    assert!(with(|_| (), false).contains("not read your sound"));
    assert!(with(|s| s.mode_detected = false, true).contains("not read your sound"));
    // The mode it had before it answered is only what the app was set to, so it is not named yet.
    assert!(with(|s| (s.mode_detected, s.layout.multi_channel) = (false, false), true).contains("not read your sound"));
    assert!(with(|s| s.layout.multi_channel = false, true).contains("Multi-channel MIDI"));
    let no_midi = StageSwitch::new(None).sentence_ready(false);
    assert!(no_midi.is_err_and(|no| no.why.contains("MIDI enabled")));
}

/// Call can be opened, and the synth can go, between the press and the run.
#[test]
fn nothing_starts_over_what_came_in_its_way_after_the_press() {
    let mut r = Rig::new("refused");
    r.hub.set_call_private(false);
    assert_eq!(r.sw.sentence_ready(false).map_err(|no| no.mute_call), Err(true));
    r.sw.choose_sentence("Black cat").unwrap();
    r.pick(StageMode::Sentence);
    r.until("the start is refused", |r| r.sw.problem().is_some());
    assert!(r.sw.problem().unwrap().contains("Mute Call first"), "{:?}", r.sw.problem());
    assert!(r.sw.mode() == StageMode::Off && r.engine.policy_status().is_none());
    r.hub.set_call_private(true);

    r.engine.select_port(None).unwrap();
    r.until("no synth is there", |r| !r.engine.status().connection.is_connected());
    // Every other mode would wait for one, and start when it comes.
    r.pick(StageMode::Sentence);
    r.stays(Duration::from_millis(200), "it does not wait", |r| r.sw.mode() == StageMode::Off && r.sw.waits_for().is_none());
    assert!(r.sw.problem().unwrap().contains("connect the PS-3300"), "{:?}", r.sw.problem());
}

/// A volume the player sets under the run holds the whole voice down, and a panel switched off on the
/// mixer is silent in it. The page says which. Its volume holds the other two down with its switch off
/// too, so then it says both.
#[test]
fn a_volume_turned_down_or_a_panel_switched_off_is_named() {
    let mut r = Rig::new("volume");
    r.hear("Black cat");
    assert_eq!(r.sw.sentence_held_down(), Vec::<String>::new());
    let (shut, low, off) = ("CENTER's volume is all the way down", "CENTER's volume holds the whole voice down", "CENTER is silent: CHANNEL 2 is switched off");
    for (cc, to, says) in [
        (mixer::CH_VOLUME[1], 40, &[low][..]),
        (mixer::CH_VOLUME[1], 0, &[shut]),
        (mixer::CH_ON[1], 0, &[shut, off]),
        (mixer::CH_VOLUME[1], 40, &[low, off]),
    ] {
        // Shut, the run writes 0 there, and again under a knob. One that comes to the same value within
        // 60 ms of that reads as its echo until the next step (`echoes_a_volume`), and this takes no other.
        // The worker times a knob by the tick that reads it, so it is the tick that has to be past that.
        let is_it = |m: &[u8]| m.len() == 3 && m[0] & 0xF0 == 0xB0 && m[1] == cc;
        r.until("the run has let the volume be", |r| {
            let wrote = r.synth.received_timed().iter().rfind(|(_, m)| is_it(m)).map(|w| w.0);
            let past = |tick: Instant| wrote.is_none_or(|at| tick.saturating_duration_since(at) > Duration::from_millis(200));
            r.live().is_some_and(|l| !l.playing) && r.engine.grid_tick().is_some_and(past)
        });
        r.synth.turn_knob(r.engine.status().layout.global_channel, cc, to);
        r.until(&format!("CC {cc} at {to} is named"), |r| {
            let lines = r.sw.sentence_held_down();
            lines.len() == says.len() && lines.iter().zip(says).all(|(line, says)| line.starts_with(says))
        });
        r.until("all three are shut on the synth", |r| r.volumes() == [0; 3]);
    }
}

#[test]
fn the_list_has_the_apps_own_sentences_and_is_read_again_only_when_a_file_moves() {
    let mut r = Rig::new("list");
    let now = Instant::now();
    let names: Vec<String> = r.sw.sentences(now).into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["Black cat", "Fresh bread", "Row your boat", "Wash the cup"]);
    r.sw.sentence.rows.clear();
    assert!(r.sw.sentences(now + LOOK).is_empty(), "read with no file moved");
}

/// The page is about the one chosen, so one that was kept a moment ago is not waited for.
#[test]
fn one_that_was_just_kept_is_in_the_list_as_soon_as_it_is_chosen() {
    let mut r = Rig::new("just-kept");
    let now = Instant::now();
    let there = |r: &mut Rig| r.sw.sentences(now).iter().any(|l| l.name == "New cat");
    assert!(!there(&mut r));
    let cat = phrase::find("Black cat", None).unwrap();
    r.server.phrases().unwrap().save_new("New cat", cat.file()).unwrap();
    assert!(!there(&mut r), "the folder is looked at all the time");
    r.sw.choose_sentence("New cat").unwrap();
    assert!(there(&mut r));
}
