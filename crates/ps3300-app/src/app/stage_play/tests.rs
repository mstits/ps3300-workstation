//! The page in every state it has, at the window the app opens at and at its smallest.

use std::time::Duration;

use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use ps3300_mcp::session_tools::Going;

use super::*;
use crate::app::recorder::going_line;
use crate::app::stage_live::tests::{fullest, hushed, typical};
use crate::snapshot_tests::keys_wait;

/// The window the app opens at on this screen, and the least it goes to.
const SIZES: [Vec2; 2] = [vec2(1560.0, 1004.0), vec2(900.0, 600.0)];
const MODES: [StageMode; 9] = [
    StageMode::Off,
    StageMode::Vocoder,
    StageMode::Chirp,
    StageMode::Weird,
    StageMode::Talkbox,
    StageMode::Voice,
    StageMode::Match,
    StageMode::Robot,
    StageMode::Sing,
];

fn sent(volumes: [f32; 3]) -> [Sent; 3] {
    volumes.map(|volume| Sent { volume, on: true })
}

/// Whether the keys of `mode` are silent without a voice, by its own policy.
fn voice_first(mode: StageMode) -> bool {
    if mode == StageMode::Witness {
        return ps3300_core::policy::Policy::false_witness().unwrap().keys_wait_for_voice();
    }
    mode != StageMode::Off && keys_wait(mode.name())
}

/// `at` as the page is given it a second later: why each panel is shut has stood.
fn stood(at: Player) -> Player {
    Player { shut: words::why_shut(&at), ..at }
}

/// `mode` just chosen: a synth, an open microphone in a quiet room, and nothing played.
fn chosen(mode: StageMode) -> Player {
    let characters: &[&str] = match mode {
        StageMode::Vocoder => &["Clear", "Giant", "Small", "Whisper"],
        StageMode::Chirp => &["Chirp", "Bright", "Low", "Bramble"],
        _ => &[],
    };
    Player {
        mode,
        on_leave: OnLeave::Panel,
        patch: "Mellow Swell Brass".into(),
        analog: None,
        private_instrument: false,
        sending_instrument: false,
        linked: true,
        simulator: false,
        trouble: Trouble::None,
        plays: Plays::Person,
        custom_run: None,
        lease: String::new(),
        news: None,
        standing: None,
        plays_here: true,
        held: Vec::new(),
        forgotten: false,
        no_mic: NoMic::Closed,
        voice: Some(-9.0),
        spread: None,
        heard: false,
        sound: Some(-90.0),
        quiet: false,
        voice_first: voice_first(mode),
        witness_scale: None,
        waits: voice_first(mode),
        rests: false,
        sent: sent(match mode {
            // VOCODER writes no volume.
            StageMode::Off | StageMode::Vocoder => [0.52, 0.5, 0.55],
            _ => [0.0; 3],
        }),
        shut: [None; 3],
        look: None,
        energy: None,
        phrase: None,
        lifting_chord: false,
        sung: Vec::new(),
        speeds: [None; 3],
        sing_key: (mode == StageMode::Sing).then(|| "C major".into()),
        words: WordsOut { to: WordsTo::Computer, computer: "MacBook Pro Speakers".into(), synth: Some("Scarlett 4i4 USB".into()) },
        monitor: VocoderMonitor { state: MonitorState::Active, active: Some("MacBook Pro Speakers".into()), ..Default::default() },
        call_private: true,
        looped: LoopStatus::default(),
        take_s: None,
        next_take_mic: false,
        busy: false,
        set: Set {
            sensitivity_db: START_SENSITIVITY_DB,
            sloppy_pct: 0.0,
            voice: VoiceMix::default(),
            talkbox_panels: 3,
            characters: characters.iter().map(|c| (*c).to_owned()).collect(),
            about: characters.iter().map(|c| format!("About {c}")).collect(),
            unread: Vec::new(),
            character: (!characters.is_empty()).then_some(0),
            other: ("Your own".into(), "A voice of your own, from the dials".into()),
            pending_character: None,
            chirp_chord_size: false,
            key: SingKey { tonic: Tonic::C, scale: SingScale::Major },
            quick: false,
            corrected: false,
            volumes: [66.0, 64.0, 70.0],
        },
        view: View::Face,
        setup: None,
    }
}

/// A key or a chord held in `mode`, from the record of a usual moment of its run, and a voice or none.
/// The keys are the ones that record is of, and where they are silent without a voice so is this.
fn held(mode: StageMode, voice: Option<f32>) -> Player {
    let keys: &[u8] = match mode {
        StageMode::Chirp => &[90],
        StageMode::Sing | StageMode::Robot => &[60],
        StageMode::Off => &[48, 60, 64],
        _ => &[52, 59, 67],
    };
    let rest = chosen(mode);
    let waits = rest.voice_first && voice.is_none();
    let open = match mode {
        _ if waits => [0.0; 3],
        StageMode::Chirp => [0.52, 0.0, 0.0],
        // The record's voice has no hiss in it.
        StageMode::Voice => [0.5, 0.5, 0.0],
        _ => [0.52, 0.5, 0.55],
    };
    let sound = Some(if waits { -90.0 } else { -17.0 });
    let mut at = Player { held: keys.to_vec(), voice: voice.or(Some(-9.0)), heard: voice.is_some(), sound, sent: sent(open), waits, ..rest };
    if mode != StageMode::Off {
        let reading = if waits { hushed(typical(mode.name())) } else { typical(mode.name()) };
        at.look = reading.look(mode);
        at.energy = reading.energy();
        at.speeds = reading.speeds();
    }
    if voice.is_none() {
        at.look = at.look.map(unheard);
        (at.speeds[0], at.speeds[1]) = (None, None);
    }
    if mode == StageMode::Chirp {
        // Two seconds of a line that moves in steps and slides and rests twice.
        at.sung = (0..200).map(|i| (i as f32 * 0.01, i)).map(|(ago, i)| (ago, (i % 70 < 62).then(|| 90.0 + 9.0 * (ago * 9.0).sin() + 4.0 * (ago * 23.0).sin()))).collect();
    }
    at
}

/// `look` in a room with no voice.
fn unheard(look: Look) -> Look {
    match look {
        Look::Vocoder(l) => Look::Vocoder(super::super::figures::VocoderLook { words: None, voice: None, ..l }),
        Look::Talkbox(l) => Look::Talkbox(super::super::figures::TalkboxLook { heard: [None; 3], ..l }),
        Look::Voice(l) => Look::Voice(super::super::figures::VoiceLook { heard: [None; 3], ..l }),
        Look::Match(l) => Look::Match(super::super::figures::MatchLook { voice: None, ..l }),
        Look::Robot(l) => Look::Robot(super::super::figures::RobotLook { voice: None, ..l }),
        Look::Sing(l) => Look::Sing(super::super::figures::SingLook { voice: None, ..l }),
        other => other,
    }
}

fn refused(dismiss: bool) -> Trouble {
    let lines = vec!["Vocoder not started: the microphone could not be opened.".to_owned(), "macOS has not let this app use it. System Settings, Privacy and Security, Microphone turns it on.".to_owned()];
    Trouble::Refused { title: if dismiss { "NOT STARTED" } else { "WARNING" }, lines, dismiss }
}

/// The level guard's stop of a Robot run, in the app's own lines.
fn level_guard() -> Trouble {
    let lines = vec![
        "Peak -1.4 dBFS. Guard accumulated 307 ms above -3.0 dBFS.\nLower TOTAL VOLUME. Check the interface input gain.\nPANIC sent.".to_owned(),
        "ROBOT stopped. Scarlett 4i4 USB input 1.".to_owned(),
    ];
    Trouble::Refused { title: "LEVEL GUARD", lines, dismiss: true }
}

/// `at` with no synth connected.
fn alone(at: Player) -> Player {
    Player { linked: false, trouble: Trouble::NoSynth, sound: None, ..at }
}

fn looping(state: LoopState) -> LoopStatus {
    LoopStatus { state, length_s: 8.4, position_s: 3.2, layers: 2, ..Default::default() }
}

fn set_up(leaf: usize) -> SetUp {
    SetUp {
        leaf,
        mic: "Shure SM7dB".into(),
        mic_opens: false,
        learned: "your voice, learned over 12 min".into(),
        synth_input: "Scarlett 4i4 USB, 1 and 2".into(),
        echo: EchoPreset::Auto,
        echo_level: Some(0.2),
        echo_from: 0.45,
        echo_says: "off, little of the synth in the mic".into(),
        echo_whole: "Echo cancelling is off: the synth is 14 dB under everything else the mic hears".into(),
        echo_warns: false,
        latency: "12 ms, voice to synth".into(),
        latency_tip: "From your voice to the synth's messages".into(),
        latency_warns: false,
        ran: Some(("4:12".into(), "It runs until it is stopped")),
        last_key: Some("E3, 2 s ago".into()),
        keys_tip: "The last key of the synth's own keyboard".into(),
        counts: None,
        clock: None,
        beat: None,
        scenes: ["Intro", "Verse", "Chirp talk", "Chorus", "Outro"].map(String::from).to_vec(),
        scene_modes: ["PATCH", "Vocoder", "Chirp", "Sing", "PATCH"].map(String::from).to_vec(),
        scene: Some(1),
        coming: None,
        scene_name: String::new(),
        loop_db: 0.0,
        mic_track: true,
        last_take: Some("take 2026-12-14 21.04.wav".into()),
        take: None,
        order: NoteOrder::Semitones,
        beats: 4,
        bpm: 96.0,
        bpm_played: 96.0,
    }
}

/// What the switch says of a run with no microphone, at about its longest.
const REFUSED_MIC: &str = "Talkbox plays from the keys alone, with no microphone: the microphone did not open (the requested device is no longer \
    available). Pick another in Settings";

/// What the recorder says of a take an assistant started, in its own words.
fn assistant_records() -> String {
    let take = Going { name: "gig".into(), elapsed: Duration::from_secs(83), tracks: vec!["synth".into(), "mic".into()], sample_rate: 192_000, ..Default::default() };
    going_line(&take, false, false).0
}

/// The states a mode comes to only now and then, by name.
fn once() -> Vec<(&'static str, Player)> {
    use StageMode::{Chirp, Match, Off, Sing, Talkbox, Vocoder, Voice};
    let playing = |mode| held(mode, Some(9.0));
    let no_synth = |mode| alone(chosen(mode));
    let mut weird_voice = playing(StageMode::Weird);
    weird_voice.held.clear();
    weird_voice.speeds[2] = None;
    vec![
        ("weird_voice", weird_voice),
        ("no_synth", no_synth(Chirp)),
        ("no_synth_patch", no_synth(Off)),
        // A mode that did not start leaves the patch.
        ("refusal", Player { trouble: refused(true), ..chosen(Off) }),
        ("alarm", Player { trouble: refused(false), ..playing(Talkbox) }),
        ("level_guard", Player { trouble: level_guard(), ..chosen(Off) }),
        ("starting", Player { trouble: Trouble::Starting("the synth's edit buffer is read".into()), voice: None, plays_here: false, sent: chosen(Off).sent, ..chosen(Match) }),
        ("agent", Player { plays: Plays::Agent, ..playing(Vocoder) }),
        ("agents_mode", Player { plays: Plays::AgentsMode, plays_here: false, ..playing(Chirp) }),
        ("agents_custom", Player {
            patch: "slow sweep".into(), plays: Plays::AgentsMode,
            custom_run: Some(CustomRun {
                elapsed: "0:42 / 2:00".into(), changes: 1342,
                keys: Ok([&[60][..], &[62, 69], &[84, 86, 89, 91, 94]].map(crate::app::rings::key_bits)),
            }),
            plays_here: false, looped: looping(LoopState::Playing), ..chosen(Off)
        }),
        ("no_microphone", Player { voice: None, no_mic: NoMic::Missing(REFUSED_MIC.into()), ..held(Talkbox, None) }),
        ("microphone_opens", Player { voice: None, no_mic: NoMic::Opening, ..chosen(Sing) }),
        ("recording", Player { take_s: Some(83.0), ..playing(Sing) }),
        ("loop", Player { looped: looping(LoopState::Playing), ..playing(Talkbox) }),
        ("loop_closes", Player { looped: looping(LoopState::Recording), take_s: Some(605.0), news: Some("SAVED take 2026-12-14 21.04.wav".into()), ..held(Off, None) }),
        ("set_up", Player { setup: Some(set_up(0)), ..chosen(Vocoder) }),
        ("set_up_mode", Player { setup: Some(set_up(1)), ..chosen(Vocoder) }),
        ("set_up_scenes", Player { setup: Some(set_up(2)), looped: looping(LoopState::Playing), ..playing(Sing) }),
        ("set_up_mic", Player { setup: Some(SetUp { mic: "closed".into(), mic_opens: true, ..set_up(0) }), voice: None, ..chosen(Talkbox) }),
        ("set_up_match", Player { setup: Some(set_up(1)), ..playing(Match) }),
        ("panels", Player { set: Set { talkbox_panels: 1, ..chosen(Talkbox).set }, sent: sent([0.52, 0.0, 0.0]), ..playing(Talkbox) }),
        ("hiss", Player { sent: sent([0.0, 0.0, 0.6]), look: fullest("voice").look(Voice), ..playing(Voice) }),
        ("patch_shut", Player { sent: [Sent { volume: 0.52, on: true }, Sent { volume: 0.5, on: false }, Sent { volume: 0.0, on: true }], set: Set { volumes: [66.0, 64.0, 0.0], ..chosen(Off).set }, ..held(Off, None) }),
        ("patch_not_heard", Player { sound: None, ..held(Off, None) }),
        ("set_up_record",Player { setup: Some(set_up(3)), ..chosen(Chirp) }),
        ("set_up_assistant_records", Player {
            setup: Some(SetUp { take: Some((assistant_records(), false)), ..set_up(3) }),
            standing: Some((assistant_records(), false)), take_s: Some(83.0), ..chosen(Chirp)
        }),
        ("set_up_sing", Player { setup: Some(set_up(1)), set: Set { key: SingKey { tonic: Tonic::ALL[3], scale: SingScale::Minor }, ..chosen(Sing).set }, view: View::Rings, trouble: refused(true), ..chosen(Sing) }),
        ("forgotten_key", Player { forgotten: true, ..chosen(Off) }),
        ("sentence_rests", Player { mode: StageMode::Sentence, rests: true, held: vec![67], sent: sent([0.0; 3]), ..chosen(Off) }),
        ("quiet_synth", Player { quiet: true, sound: Some(-90.0), ..held(Vocoder, None) }),
        ("synth_not_heard", Player { sound: None, voice: None, ..held(Voice, None) }),
        ("words_to_calls", Player { words: WordsOut { to: WordsTo::Calls, ..chosen(Vocoder).words },
            monitor: VocoderMonitor { state: MonitorState::Off, ..Default::default() }, ..playing(Vocoder) }),
        ("words_failed", Player { monitor: VocoderMonitor {
            state: MonitorState::Failed, requested: Some("Phones".into()), target: Some("Phones".into()),
            problem: Some("Device in use".into()), active: None,
        }, ..chosen(Vocoder) }),
        ("words_fallback", Player { monitor: VocoderMonitor {
            state: MonitorState::Fallback, requested: Some("Phones".into()), target: Some("MacBook Speakers".into()),
            active: Some("MacBook Speakers".into()), problem: None,
        }, ..chosen(Vocoder) }),
    ]
}

/// Every picture there is, by name, as it is after a second.
fn every_picture() -> Vec<(String, Player)> {
    let mut all = Vec::new();
    for (i, mode) in MODES.into_iter().enumerate() {
        let name = super::words::title(mode).to_lowercase();
        all.push((format!("{}_{name}_1_chosen", i + 1), chosen(mode)));
        all.push((format!("{}_{name}_2_key", i + 1), held(mode, None)));
        all.push((format!("{}_{name}_3_key_and_voice", i + 1), held(mode, Some(9.0))));
    }
    all.extend(once().into_iter().map(|(name, at)| (format!("once_{name}"), at)));
    all.into_iter().map(|(name, at)| (name, stood(at))).collect()
}

/// Every state the page has words for, and values at the ends of their travel.
fn every_state() -> Vec<(String, Player)> {
    let mut all = every_picture();
    let mut by_size = held(StageMode::Chirp, None);
    by_size.set.chirp_chord_size = true;
    by_size.energy = Some(1.);
    by_size.phrase = Some((12345, 67890));
    for keys in [vec![], vec![85], vec![79, 85], vec![76, 79, 85]] {
        all.push((format!("chord size {keys:?}"), Player { held: keys, ..by_size.clone() }));
    }
    for mode in MODES {
        for (keys, voice, sound) in [(vec![], None, None), (vec![90], Some(16.0), Some(-3.0)), (vec![49, 54, 58, 61, 66, 70, 73, 78], Some(-9.0), None), (vec![], Some(30.0), Some(-13.0))] {
            let look = (mode != StageMode::Off).then(|| typical(mode.name()).look(mode)).flatten();
            let what = format!("{mode:?} {keys:?} voice {voice:?} sound {sound:?}");
            let full = Set { sloppy_pct: 100.0, sensitivity_db: -12.0, volumes: [127.0; 3], quick: true, corrected: true, key: SingKey { tonic: Tonic::ALL[6], scale: SingScale::Minor }, ..chosen(mode).set };
            all.push((what, Player { held: keys, voice, heard: voice.is_some_and(|v| v >= 0.0), sound, look, set: full, sent: sent([1.0, 0.0, 0.3]), sing_key: Some("F# minor".into()), ..chosen(mode) }));
        }
        // Each way there is to be shut, on one panel and on all three.
        for shut in EVERY_SHUT {
            for one in [true, false] {
                let volumes = if one { [0.5, 0.0, 0.5] } else { [0.0; 3] };
                all.push((format!("{mode:?} shut {shut:?}, one {one}"), Player { sent: sent(volumes), shut: volumes.map(|v| (v == 0.0).then_some(shut)), ..chosen(mode) }));
            }
        }
        for leaf in 0..4 {
            all.push((format!("{mode:?} SET UP {leaf}"), Player { setup: Some(set_up(leaf)), ..chosen(mode) }));
        }
        for character in ["Your own voice, blended", "Whisper"] {
            let set = Set { characters: vec![character.into()], about: vec![character.into()], character: Some(0), ..chosen(mode).set };
            all.push((format!("{mode:?} as {character}"), Player { set, words: WordsOut { to: WordsTo::Synth, ..chosen(mode).words }, ..chosen(mode) }));
        }
    }
    for state in [LoopState::Empty, LoopState::Recording, LoopState::Playing, LoopState::Overdubbing, LoopState::Stopped] {
        all.push((format!("loop {state:?}"), Player { looped: LoopStatus { length_s: 128.8, position_s: 104.4, ..looping(state) }, take_s: Some(3599.0), ..chosen(StageMode::Vocoder) }));
    }
    all.push(("mixer off".into(), Player { sent: [Sent { volume: 0.5, on: true }, Sent { volume: 0.5, on: false }, Sent { volume: 0.5, on: true }], ..held(StageMode::Vocoder, None) }));
    all.push(("scenes full".into(), Player { setup: Some(SetUp { scenes: (1..=8).map(|i| format!("Long scene name {i}")).collect(), ..set_up(2) }), ..chosen(StageMode::Off) }));
    all.push(("clock and beat".into(), Player { setup: Some(SetUp { clock: Some("112 BPM, from Ableton Link".into()), beat: Some(("2.0 Hz, LEFT and CENTER".into(), "Locked for 40 s".into())), counts: Some("2 of 4".into()), take: Some((assistant_records(), false)), latency_warns: true, ..set_up(3) }), ..chosen(StageMode::Off) }));
    all.push(("a sentence ends".into(), Player { mode: StageMode::Sentence, rests: true, sent: sent([0.0; 3]), ..chosen(StageMode::Off) }));
    let full = LoopStatus { layers: MAX_LAYERS, ..looping(LoopState::Playing) };
    all.push(("loop full".into(), Player { looped: full, busy: true, ..chosen(StageMode::Off) }));
    all.push(("a scene is coming".into(), Player { setup: Some(SetUp { coming: Some(2), take: Some(("The disk is nearly full".into(), true)), echo_warns: true, ..set_up(2) }), ..chosen(StageMode::Sing) }));
    for (what, wrong) in [("The take has holes: 12 ms were lost", true), ("Assistant's beat: 2.0 Hz, LEFT and CENTER", false)] {
        all.push((what.into(), Player { standing: Some((what.into(), wrong)), take_s: Some(9.0), ..chosen(StageMode::Chirp) }));
    }
    let taken = crate::app::stage_wait::WaitsFor::Agent("session 3".into()).short();
    for mode in MODES {
        for (says, wait) in [("no synth is connected", true), (&taken, true), ("the microphone opens", false), ("the synth's edit buffer is read", false)] {
            let trouble = if wait { Trouble::Waiting(says.into()) } else { Trouble::Starting(says.into()) };
            all.push((format!("{mode:?} waits, {says}"), Player { trouble, plays_here: false, ..chosen(mode) }));
        }
    }
    all.push(("no scenes".into(), Player { setup: Some(SetUp { scenes: Vec::new(), scene: None, last_take: None, ran: None, ..set_up(2) }), ..chosen(StageMode::Off) }));
    all.into_iter().map(|(name, at)| if at.shut == [None; 3] { (name, stood(at)) } else { (name, at) }).collect()
}

const EVERY_SHUT: [Shut; 13] = [
    Shut::Switch,
    Shut::Down,
    Shut::Key,
    Shut::KeyOrVoice,
    Shut::Voice,
    Shut::Between,
    Shut::Sings,
    Shut::Panels,
    Shut::Hiss,
    Shut::UnderHiss,
    Shut::Louder,
    Shut::NotWanted,
    Shut::Lift,
];

fn picture(at: Player, size: Vec2, name: &str) -> SnapshotResults {
    let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu().build_ui(move |ui| {
        let room = Rect::from_min_size(Pos2::ZERO, size);
        let answer = page(ui, room, &at);
        if let Some(place) = answer.place {
            ui.painter().text(place.rect.center(), eframe::egui::Align2::CENTER_CENTER, "a view of the app's own", FontId::proportional(16.0), SILK_SOFT);
        }
    });
    h.run_steps(3);
    h.snapshot(name);
    h.take_snapshot_results()
}

#[test]
fn bright_air_puts_speech_first_on_stage() {
    let mut at = Player { analog: Some(Articulation::BrightAir), private_instrument: true, ..chosen(StageMode::Voice) };
    for size in SIZES {
        let lines = print(&shapes(&Context::default(), &at, size));
        assert!(lines.iter().any(|l| l.text == "CALL MUTED  /  SYNTH INPUT"));
        for control in ["STOP ANALOG SPEECH", "MODE PATCH"] {
            let mut h = harness(&at, size);
            h.get_by_label(control).click();
            h.run_steps(2);
            assert_eq!(h.state(), &[Ask::Mode(StageMode::Off)]);
        }
    }
    let quiet = words::rows(&at);
    assert_eq!(quiet[0].text, "SPEAK");
    assert!(quiet[0].needed && !quiet[1].needed);
    assert_eq!(words::why_shut(&at), [Some(words::Shut::Voice); 3]);
    at.heard = true;
    let speaking = words::rows(&at);
    assert_eq!(speaking[0].text, "MIC ACTIVE");
    assert_eq!(speaking[0].line, "to end, press STOP or PATCH");
    at.held = vec![60];
    assert!(words::rows(&at)[1].line.contains("pitch"));
    at.analog = None;
    at.private_instrument = false;
    at.held.clear();
    assert!(harness(&at, SIZES[1]).query_by_label("STOP ANALOG SPEECH").is_none());
    assert_eq!(words::rows(&at)[0].text, "PRESS A KEY");
}

#[test]
fn bright_air_stage_at_both_window_sizes() {
    let mut results = SnapshotResults::new();
    for (size, suffix) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        let at = Player { analog: Some(Articulation::BrightAir), private_instrument: true, ..chosen(StageMode::Voice) };
        results.extend(picture(stood(at), vec2(size[0], size[1]), &format!("play_bright_air{suffix}")));
        let quick = Player { analog: Some(Articulation::QuickSpeech), private_instrument: true, ..chosen(StageMode::Voice) };
        assert!(words::rows(&quick)[0].line.contains("six red roses"));
        results.extend(picture(stood(quick), vec2(size[0], size[1]), &format!("play_quick_speech{suffix}")));
        let mut strong = Player { analog: Some(Articulation::StrongerSpeech), private_instrument: true, ..chosen(StageMode::Voice) };
        assert!(words::rows(&strong)[0].line.contains("six red roses"));
        results.extend(picture(stood(strong.clone()), vec2(size[0], size[1]), &format!("play_stronger_speech{suffix}")));
        strong.quiet = true;
        strong.held = vec![60];
        for variation in [Articulation::StrongerSpeech, Articulation::QuickSpeech, Articulation::BrightAir] {
            strong.analog = Some(variation);
            assert_eq!(words::rows(&strong)[1].line, "CHECK SYNTH AUDIO INPUT AND CABLE");
        }
    }
}

#[test]
fn chirp_speed_shows_how_to_play_the_two_characters() {
    let mut results = SnapshotResults::new();
    for (name, start, held) in [
        ("Bright", "tap C6 for short, high chirps", "tap faster for a flurry of chirps"),
        ("Low", "hold C6 for slow, low bends", "keep holding through the gaps"),
    ] {
        let mut at = Player { voice: None, ..chosen(StageMode::Chirp) };
        at.set.characters = ps3300_core::character::NAMES.map(String::from).into();
        at.set.character = at.set.characters.iter().position(|c| c == name);
        let mut playing = at.clone();
        playing.held = vec![84];
        for (window, suffix) in [(crate::app::MIN_WINDOW, "_min"), (crate::app::DEFAULT_WINDOW, "")] {
            let size = vec2(window[0], window[1]);
            for (page, cue) in [(&at, start), (&playing, held)] {
                assert_eq!(words::rows(page)[0].line, cue, "{name}");
                let lines = print(&shapes(&Context::default(), page, size));
                for expected in ["SPEED", cue] {
                    assert!(lines.iter().any(|l| l.text == expected && l.px >= 14.9), "{expected} at {size:?}");
                }
            }
            results.extend(picture(at.clone(), size, &format!("play_chirp_{}_speed{suffix}", name.to_lowercase())));
        }
        playing.quiet = true;
        assert_eq!(words::rows(&playing)[0].line, "CHECK SYNTH AUDIO INPUT AND CABLE");
        playing.quiet = false;
        playing.set.pending_character = Some((name.into(), "Chirp".into()));
        assert!(words::rows(&playing)[0].line.starts_with("Release keys"));
        at.set.chirp_chord_size = true;
        assert_eq!(words::rows(&at)[0].line, "Try holding C6 on the synth");
        at.set.chirp_chord_size = false;
        at.plays = Plays::AgentsMode;
        assert_eq!(words::rows(&at)[0].line, words::of(StageMode::Chirp).key);
        at.plays = Plays::Person;
        // Lowercase names can belong to a learned character, even when
        // their capitalized labels on the page look like a built-in's.
        at.set.characters[at.set.character.unwrap()] = name.to_lowercase();
        assert_eq!(words::rows(&at)[0].line, words::of(StageMode::Chirp).key);
    }
}

#[test]
fn chirp_chord_size_keeps_the_highest_key_for_every_character() {
    // The mode button shares this hint across both gestures.
    assert!(!words::of(StageMode::Chirp).hint.contains("Each key starts"));
    for name in ps3300_core::character::NAMES.into_iter().chain(["whale", "bright"]) {
        let mut at = chosen(StageMode::Chirp);
        at.set.chirp_chord_size = true;
        at.set.characters = vec![name.into()];
        at.set.character = Some(0);
        let guided = matches!(name, "Bright" | "Low");
        for (keys, cue) in [
            (vec![], if guided { "Try holding C6 on the synth" } else { "hold C6, then add two lower keys" }),
            (vec![84], if guided { "Hold C6 for 2 s, then add A5" } else { "add keys below C6 · the phrase continues" }),
            (vec![79, 84], "add a third key below C6 · same phrase"),
            (vec![76, 79, 84], "lift keys below C6 · the phrase continues"),
            (vec![72, 67, 64, 60], "lift keys below C5 · the phrase continues"),
            (vec![48], "try C6 for room to add lower keys"),
            (vec![49], "add C3 · the phrase continues"),
            (vec![48, 49], "lift the lower key · the phrase continues"),
        ] {
            at.held = keys;
            for heard in [false, true] {
                at.heard = heard;
                assert_eq!(words::rows(&at)[0].line, cue, "{name} {:?}", at.held);
            }
        }
        at.held.clear();
        at.forgotten = true;
        assert_eq!(words::rows(&at)[0].text, "PRESS IT AGAIN");
        at.forgotten = false;
        at.linked = false;
        assert_eq!(words::rows(&at)[0].line, words::of(StageMode::Chirp).key);
    }
}

#[test]
fn chirp_phrase_belongs_to_the_current_window_performance() {
    let mut at = held(StageMode::Chirp, None);
    at.set.characters[0] = "Bright".into();
    let job = serde_json::json!({
        "state": "running",
        "live": { "character": {
            "name": "Bright", "playing": true, "key": 90, "held_keys": 1,
            "hold_phrase": false, "phrases": 5, "syllables": 11
        }}
    });
    assert_eq!(at.live_phrase(|| Some(job.clone())), Some((5, 11)));
    let mut stopped = job.clone();
    stopped["state"] = "cancelling".into();
    assert_eq!(at.live_phrase(|| Some(stopped)), None);
    for (key, bad) in [
        ("name", "bright".into()), ("playing", false.into()), ("key", 89.into()),
        ("held_keys", 2.into()), ("hold_phrase", true.into()), ("syllables", serde_json::Value::Null),
    ] {
        let mut old = job.clone();
        old["live"]["character"][key] = bad;
        assert_eq!(at.live_phrase(|| Some(old)), None, "{key}");
    }
    for blocked in [
        Player { plays_here: false, ..at.clone() },
        Player { plays: Plays::Agent, ..at.clone() },
        Player { view: View::Rings, ..at.clone() },
        Player { linked: false, ..at.clone() },
        Player { held: vec![], heard: true, ..at.clone() },
        Player { mode: StageMode::Weird, ..at.clone() },
        Player { set: Set { pending_character: Some(("Bright".into(), "Chirp".into())), ..at.set.clone() }, ..at.clone() },
    ] {
        assert_eq!(blocked.live_phrase(|| panic!("no job read off duty")), None);
    }
}

#[test]
fn chirp_marks_the_next_white_key_without_pretending_it_is_down() {
    let mut results = SnapshotResults::new();
    for (window, suffix) in [(crate::app::MIN_WINDOW, "_min"), (crate::app::DEFAULT_WINDOW, "")] {
        let size = vec2(window[0], window[1]);
        let mut at = held(StageMode::Chirp, None);
        at.voice = None;
        at.set.characters = vec!["Low".into()];
        at.set.character = Some(0);
        at.set.chirp_chord_size = true;
        at.energy = Some(0.5);
        at.phrase = Some((1, 3));
        for (keys, lifting, next, snapshot) in [
            (vec![84], false, "A5", None),
            (vec![81, 84], false, "F5", Some("add")),
            (vec![77, 81, 84], true, "F5", None),
            (vec![81, 84], true, "A5", Some("lift")),
            (vec![84], true, "C6", None),
        ] {
            at.held = keys;
            at.lifting_chord = lifting;
            let picture_shapes = shapes(&Context::default(), &at, size);
            let labels = print(&picture_shapes);
            let (key, line) = words::chord_cue(&at).unwrap();
            assert_eq!(at.held.contains(&key), lifting);
            let keyboard = cells(size, false)[5];
            let mark = labels.iter().find(|l| l.text == next && l.px >= 14.9 && keyboard.contains_rect(l.ink)).unwrap();
            let keys: Vec<_> = picture_shapes.iter().filter_map(|s| match s {
                Shape::Rect(r) if keyboard.contains_rect(r.rect) => Some(r),
                _ => None,
            }).collect();
            let tag = keys.iter().find(|r| r.fill == IVORY_INK && r.rect.contains_rect(mark.ink)).unwrap();
            let white = keys.iter().find(|r| r.rect.contains_rect(tag.rect) && r.rect.height() > 30.).unwrap();
            assert_eq!(white.fill, if lifting { KORG_ORANGE } else { WHITE });
            for black in keys.iter().filter(|r| r.fill == Color32::from_rgb(20, 20, 21)) {
                assert!(tag.rect.top() > black.rect.bottom(), "key label runs into a black key at {size:?}");
            }
            assert!(labels.iter().any(|l| l.text == line && l.px >= 14.9), "{line} at {size:?}");
            let h = harness(&at, size);
            h.get_by_label(line);
            assert!(h.state().is_empty(), "the tag must never play the key");
            if let Some(tag) = snapshot {
                results.extend(picture(at.clone(), size, &format!("play_chord_{tag}{suffix}")));
            }
        }
        for pause in [
            Player { quiet: true, ..at.clone() },
            Player { waits: true, ..at.clone() },
            Player { plays: Plays::Agent, ..at.clone() },
            Player { trouble: Trouble::NoSynth, ..at.clone() },
            Player { view: View::Keys, ..at.clone() },
            Player { forgotten: true, held: vec![], ..at.clone() },
        ] {
            assert!(words::chord_cue(&pause).is_none());
        }
        at.set.pending_character = Some(("Chirp".into(), "Low".into()));
        assert!(words::chord_cue(&at).is_none());
        assert!(words::rows(&at)[0].line.starts_with("Release keys"));
    }
}

#[test]
fn chirp_chord_size_distinguishes_fingers_from_energy() {
    let mut results = SnapshotResults::new();
    for (window, suffix) in [(crate::app::MIN_WINDOW, "_min"), (crate::app::DEFAULT_WINDOW, "")] {
        let size = vec2(window[0], window[1]);
        let mut at = held(StageMode::Chirp, None);
        at.set.characters = vec!["Bright".to_string()];
        at.set.character = Some(0);
        at.held = vec![76, 79, 84];
        at.energy = Some(0.61);
        at.phrase = Some((2, 7));
        let mut h = harness(&at, size);
        h.get_by_label("GESTURE").click();
        h.run_steps(3);
        assert!(matches!(h.state().as_slice(), [Ask::ChirpChordSize(true)]));
        at.set.chirp_chord_size = true;
        let h = harness(&at, size);
        h.get_by_label("HELD KEYS 3");
        h.get_by_label("CHARACTER ENERGY 61%");
        h.get_by_label("Phrase 2 · syllable 7");
        let printed = print(&shapes(&Context::default(), &at, size));
        for name in [
            "CHORD SIZE",
            "Phrase 2 · syllable 7",
            "3",
            "61%",
            "1 CALM   3+ WILD",
            "lift keys below C6 · the phrase continues",
        ] {
            assert!(
                printed.iter().any(|l| l.text == name && l.px >= 14.9),
                "{name} at {size:?}"
            );
        }
        results.extend(picture(at.clone(), size, &format!("play_chord_size{suffix}")));
        let mut idle = chosen(StageMode::Chirp);
        idle.set = at.set.clone();
        idle.voice = None;
        let mut one = at.clone();
        one.voice = None;
        one.held = vec![84];
        one.energy = Some(0.);
        one.phrase = Some((2, 1));
        for (page, tag, cue) in [
            (idle, "idle", "Try holding C6 on the synth"),
            (one, "one", "Hold C6 for 2 s, then add A5"),
        ] {
            let printed = print(&shapes(&Context::default(), &page, size));
            assert!(printed.iter().any(|l| l.text == cue && l.px >= 14.9), "{cue} at {size:?}");
            results.extend(picture(page, size, &format!("play_chord_size_{tag}{suffix}")));
        }
        at.held.remove(0);
        let cue = "add a third key below C6 · same phrase";
        let printed = print(&shapes(&Context::default(), &at, size));
        assert!(printed.iter().any(|l| l.text == cue && l.px >= 14.9), "{cue} at {size:?}");
        at.set.pending_character = Some(("Bright".into(), "Chirp".into()));
        assert!(words::rows(&at)[0].line.starts_with("Release keys"));
        at.quiet = true;
        assert_eq!(words::rows(&at)[0].line, "CHECK SYNTH AUDIO INPUT AND CABLE");
        at.quiet = false;
        at.set.pending_character = None;
        at.plays = Plays::AgentsMode;
        at.plays_here = false;
        let h = harness(&at, size);
        assert!(h.query_by_label("GESTURE").is_none());
        assert!(h.query_by_label("HELD KEYS 2").is_none());
        assert!(!words::rows(&at)[0].line.contains("third"));
    }
}

#[test]
fn chirp_release_cue_while_a_character_changes() {
    let mut results = SnapshotResults::new();
    for (window, suffix) in [(crate::app::MIN_WINDOW, "_min"), (crate::app::DEFAULT_WINDOW, "")] {
        let size = vec2(window[0], window[1]);
        for (from, to) in [("Chirp", "whale"), ("whale", "Chirp")] {
            let mut at = held(StageMode::Chirp, None);
            at.set.pending_character = Some((from.into(), to.into()));
            let cue = format!("Release keys to play {}", to.to_uppercase());
            let lines = print(&shapes(&Context::default(), &at, size));
            assert!(lines.iter().any(|l| l.text == cue && l.px >= 13.0), "{size:?} needs {cue}");
            assert_eq!(character_of(&at), from.to_uppercase());
            assert!(lines.iter().any(|l| l.text == from.to_uppercase()));
            results.extend(picture(at.clone(), size, &format!("play_chirp_next_{to}{suffix}")));
            at.setup = Some(set_up(1));
            let setup = print(&shapes(&Context::default(), &at, size)).into_iter().map(|p| p.text).collect::<Vec<_>>().join(" ");
            assert!(setup.contains(&format!("Playing {}. {cue}.", from.to_uppercase())), "{setup}");
            at.setup = None;
            at.quiet = true;
            assert_eq!(words::rows(&at)[0].line, "CHECK SYNTH AUDIO INPUT AND CABLE");
            at.quiet = false;
            at.set.pending_character = None;
            assert!(!words::rows(&at)[0].line.contains("Release keys"));
        }
    }
}

#[test]
fn false_witness_explains_two_octaves_of_separation_before_the_first_chord() {
    use ps3300_core::codec::OctaveFootage::{Ft4, Ft16};
    for size in SIZES {
        let mut at = chosen(StageMode::Witness);
        for (right, expected, split) in [(Ft16, "LEFT 4'    CENTER 4'    RIGHT 16'", true), (Ft4, "LEFT 4'    CENTER 4'    RIGHT 4'", false)] {
            at.witness_scale = Some([Ft4, Ft4, right]);
            let words = print(&shapes(&Context::default(), &at, size));
            assert!(words.iter().any(|l| l.text == expected && l.px >= 13.0), "{expected} at {size:?}");
            assert_eq!(words.iter().any(|l| l.text == "Match SCALE for close thirds"), split);
            assert!(words.iter().any(|l| l.text == "Release keys, then press PATCH to stop" && l.px >= 13.0));
        }
    }
}

/// The entry from PATCH and both generated thirds, even with the major side faded out.
#[test]
fn snapshot_false_witness() {
    use ps3300_core::codec::OctaveFootage::{Ft4, Ft16};
    let mut results = SnapshotResults::new();
    for (size, suffix) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        let entry = Player { setup: Some(set_up(1)), ..chosen(StageMode::Off) };
        let fifth = Player {
            witness_scale: Some([Ft4, Ft4, Ft16]),
            held: vec![60, 67], voice: None, sent: sent([0.52, 64.0 / 127.0, 0.0]),
            sound: Some(-24.0), ..chosen(StageMode::Witness)
        };
        for (page, at) in [("setup", entry), ("fifth", fifth)] {
            results.extend(picture(stood(at), size.into(), &format!("play_witness_{page}{suffix}")));
        }
    }
}

#[test]
fn snapshot_play() {
    let mut results = SnapshotResults::new();
    for (name, at) in every_picture() {
        results.extend(picture(at.clone(), SIZES[0], &format!("play_{name}")));
        results.extend(picture(at.clone(), SIZES[1], &format!("play_{name}_min")));
        // A window taller than the panel: the rows take some of the height before the wood does.
        if ["1_patch_2_key", "2_vocoder_3_key_and_voice"].contains(&name.as_str()) {
            results.extend(picture(at, vec2(1100.0, 900.0), &format!("play_{name}_tall")));
        }
    }
}

/// What the page draws of `at`.
fn shapes(ctx: &Context, at: &Player, size: Vec2) -> Vec<Shape> {
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
    let mut output = ctx.run_ui(input, |ui| {
        page(ui, Rect::from_min_size(Pos2::ZERO, size), at);
    });
    let shapes = std::mem::take(&mut output.shapes);
    output.drop_without_applying_deltas();
    shapes.into_iter().map(|s| s.shape).collect()
}

/// A line of print: where its letters stand, their height and its words.
struct Print {
    ink: Rect,
    px: f32,
    text: String,
}

fn print(shapes: &[Shape]) -> Vec<Print> {
    let mut all = Vec::new();
    for shape in shapes {
        let Shape::Text(t) = shape else { continue };
        let px = t.galley.job.sections[0].format.font_id.size;
        for row in &t.galley.rows {
            let text = row.text().trim().to_owned();
            // A row's box is higher than its capitals: this is where the letters stand.
            let at = row.rect().translate(t.pos.to_vec2());
            if !text.is_empty() {
                all.push(Print { ink: Rect::from_center_size(at.center(), vec2(at.width(), px * 0.76)), px, text });
            }
        }
    }
    all
}

#[test]
fn long_guard_details_are_elided_inside_the_orders_area() {
    let summary = "Peak -1.4 dBFS. Guard accumulated 307 ms above -3.0 dBFS.\nLower TOTAL VOLUME. Check the interface input gain.\nPANIC not confirmed.";
    let detail = "Check the MIDI route.\n".repeat(30);
    let trouble = Trouble::Refused { title: "WARNING", lines: vec![summary.into(), detail], dismiss: true };
    let at = Player { trouble, ..chosen(StageMode::Off) };
    for size in SIZES {
        let page = shapes(&Context::default(), &at, size);
        let body = page.iter().find_map(|shape| match shape {
            Shape::Text(t) if t.galley.job.text.starts_with("Peak ") => Some(t),
            _ => None,
        }).expect("the warning was painted");
        assert!(body.galley.elided);
        let visible = body.galley.rows.iter().map(|r| r.text()).collect::<Vec<_>>().join(" ");
        assert!(visible.contains("TOTAL VOLUME") && visible.contains("PANIC not confirmed"));
        let bounds = Rect::from_min_size(body.pos, body.galley.size());
        assert!(cells(size, false)[1].contains_rect(bounds), "overlap at {size:?}");
        for label in print(&page).iter().filter(|p| matches!(p.text.as_str(), "DISMISS" | "SETTINGS")) {
            assert!(!bounds.intersects(label.ink), "covered {} at {size:?}", label.text);
        }
    }
}

/// The cells of the page in points of the window `size`.
fn cells(size: Vec2, open: bool) -> Vec<Rect> {
    let (plan, large, stands) = fit(Rect::from_min_size(Pos2::ZERO, size));
    let k = stands.width() / plan.size.x;
    let mut cells = plan.cells().to_vec();
    if open {
        let Cell { x0, x1, .. } = plan.panel;
        let (y0, y1) = (plan.head, plan.modes);
        cells = vec![cells[0], cells[5]];
        if large {
            let (w, m) = ((x1 - x0) / 4.0, (y0 + y1) / 2.0);
            cells.extend((0..4).flat_map(|i| [(y0, m), (m, y1)].map(|(a, b)| Cell::new(x0 + w * i as f32, a, x0 + w * (i + 1) as f32, b))));
        } else {
            let (tabs, m) = (y0 + setup::TABS, (x0 + x1) / 2.0);
            cells.extend([Cell::new(x0, y0, x1, tabs), Cell::new(x0, tabs, m, y1), Cell::new(m, tabs, x1, y1)]);
        }
    }
    cells.iter().map(|c| Rect::from_min_max(stands.min + vec2(c.x0, c.y0) * k, stands.min + vec2(c.x1, c.y1) * k)).collect()
}

/// What is wrong, each with the first state that shows it.
#[derive(Default)]
struct Wrong(std::collections::BTreeMap<String, String>);

impl Wrong {
    fn add(&mut self, what: String, state: &str) {
        self.0.entry(what).or_insert_with(|| state.to_owned());
    }

    fn none(self, size: Vec2) {
        let lines: Vec<String> = self.0.iter().take(80).map(|(what, state)| format!("{what}: {state}")).collect();
        assert!(lines.is_empty(), "{size:?}: {} wrong\n{}", self.0.len(), lines.join("\n"));
    }
}

/// In every state and at both windows each line of print has 15 points or more, stands whole in one
/// cell clear of its rules, and runs into no other line.
#[test]
fn every_legend_is_whole_and_alone_in_its_cell() {
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        let ctx = Context::default();
        let mut wrong = Wrong::default();
        for (what, at) in every_state() {
            let mut cells = cells(size, at.setup.is_some());
            if at.mode == StageMode::Off && at.setup.is_none() {
                // Its face and its way out are one.
                cells[3] = cells[3].union(cells[4]);
            }
            let all = shapes(&ctx, &at, size);
            let lines = print(&all);
            assert!(lines.len() > 20, "{what} has print");
            for (i, line) in lines.iter().enumerate() {
                let Print { ink, px, text } = line;
                // Buttons, slots and keys: print stands on one or clear of it. Lamps and caps: clear.
                let over = |s: &&Shape| match s {
                    Shape::Rect(r) => r.fill.a() == 255 && r.rect.intersects(*ink) && !r.rect.contains_rect(*ink),
                    Shape::Circle(c) => c.fill.a() == 255 && ink.distance_to_pos(c.center) < c.radius,
                    _ => false,
                };
                if let Some(part) = all.iter().find(over) {
                    wrong.add(format!("{text} at {ink:?} runs over the part at {:?}", part.visual_bounding_rect()), &what);
                }
                if *px < 14.9 {
                    wrong.add(format!("{text} is {px} points"), &what);
                }
                // A long name the person gave may be cut, and why the system gave no microphone, with the
                // whole of it on hover.
                let given = what == "scenes full" || what.ends_with("blended") || text.starts_with("NO MICROPHONE: ");
                if text.ends_with("...") && !given {
                    wrong.add(format!("{text} is cut short"), &what);
                }
                if !cells.iter().any(|c| c.shrink(3.0).contains_rect(*ink)) {
                    wrong.add(format!("{text} at {ink:?} is in no cell"), &what);
                }
                for other in &lines[i + 1..] {
                    if ink.expand2(vec2(2.0, 0.5)).intersects(other.ink) {
                        wrong.add(format!("{text} at {ink:?} runs into {} at {:?}", other.text, other.ink), &what);
                    }
                }
            }
        }
        wrong.none(size);
    }
}

/// No line is drawn through a letter, and none is thicker than the panel's own rule.
#[test]
fn no_line_crosses_a_legend_or_is_thicker_than_the_rule() {
    for size in SIZES.into_iter().rev() {
        let ctx = Context::default();
        let mut wrong = Wrong::default();
        for (what, at) in every_state() {
            let all = shapes(&ctx, &at, size);
            let lines = print(&all);
            // The caps of knobs and switches, whose pointers are parts and not lines.
            let caps: Vec<(Pos2, f32)> = all.iter().filter_map(|s| if let Shape::Circle(c) = s { Some((c.center, c.radius)) } else { None }).filter(|(_, r)| *r > 12.0).collect();
            // The rule under the header, as it is drawn.
            let rule = all.iter().find_map(|s| match s {
                Shape::LineSegment { points: [a, b], stroke } if a.y == b.y && a.distance(*b) > size.x * 0.9 => Some(stroke.width),
                _ => None,
            });
            let rule = rule.expect("the header has its rule");
            for shape in &all {
                let Shape::LineSegment { points: [a, b], stroke } = shape else { continue };
                if caps.iter().any(|(c, r)| c.distance(*a) <= *r && c.distance(*b) <= *r) {
                    continue;
                }
                for line in &lines {
                    let n = (a.distance(*b) / 2.0).ceil().max(1.0) as usize;
                    if (0..=n).any(|i| line.ink.shrink(0.5).contains(a.lerp(*b, i as f32 / n as f32))) {
                        wrong.add(format!("{a:?} to {b:?} crosses {}", line.text), &what);
                    }
                }
                if stroke.width > rule + 0.01 {
                    wrong.add(format!("{a:?} to {b:?} is {} wide, over {rule}", stroke.width), &what);
                }
            }
        }
        wrong.none(size);
    }
}

/// Just chosen, a face is its scale and its lettering: no bar, no needle, nothing in orange. PATCH's
/// three knobs are controls and point where they stand. With a key held, every other face shows it.
#[test]
fn a_face_at_rest_has_no_needle_and_no_bar() {
    let shown = |at: &Player, size: Vec2| {
        let cells = cells(size, false);
        let mine = |r: Rect| cells[3].contains(r.center());
        let ink = |c: Color32| c == WHITE || c == KORG_ORANGE;
        let filled = shapes(&Context::default(), at, size).into_iter().filter(|s| match s {
            Shape::Rect(r) => mine(r.rect) && ink(r.fill),
            Shape::Path(path) => mine(Rect::from_points(&path.points)) && (ink(path.fill) || matches!(path.stroke.color, eframe::egui::epaint::ColorMode::Solid(c) if ink(c))),
            Shape::LineSegment { points, stroke } => mine(Rect::from_two_pos(points[0], points[1])) && ink(stroke.color),
            _ => false,
        });
        filled.count()
    };
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        for mode in MODES.into_iter().filter(|m| *m != StageMode::Off) {
            assert_eq!(shown(&chosen(mode), size), 0, "{mode:?} at rest");
            // The words' bars wait for a voice.
            assert!(shown(&held(mode, Some(9.0)), size) > 0, "{mode:?} in play");
        }
    }
}

/// HEARD -> TALK changes the gate, not the nine reported LEFT positions.
/// Count the pointers themselves, excluding the three speed bars.
#[test]
fn weird_keeps_known_positions_between_phrases() {
    for size in SIZES {
        let ctx = Context::default();
        let face = cells(size, false)[3];
        let pointers = |at: &Player| {
            shapes(&ctx, at, size).into_iter().filter_map(|s| match s {
                Shape::Path(p) if p.fill == WHITE && p.points.len() == 3 => Some(p.points),
                Shape::LineSegment { points, stroke } if stroke.color == WHITE => Some(points.to_vec()),
                _ => None,
            }).filter(|p| face.contains(Rect::from_points(p).center())).collect::<Vec<_>>()
        };
        let unavailable = |at: &Player| {
            print(&shapes(&ctx, at, size)).into_iter().filter(|line| line.text == "-" && face.contains(line.ink.center())).count()
        };
        assert_eq!(unavailable(&chosen(StageMode::Weird)), 9, "mark the missing readings at {size:?}");
        let mut at = held(StageMode::Weird, Some(9.0));
        let playing = pointers(&at);
        assert_eq!(unavailable(&at), 0);
        assert_eq!(playing.len(), 9);
        at = chosen(StageMode::Weird);
        at.look = hushed(typical("weird")).look(StageMode::Weird);
        assert_eq!(pointers(&at), playing, "lost LEFT when the mixer closed at {size:?}");
        let Some(Look::Weird(l)) = &mut at.look else { panic!() };
        l.knobs[0] = vec![0.0, 1.0];
        l.knobs[1].clear();
        let quiet = pointers(&at);
        assert_eq!(quiet.len(), 8);
        assert_eq!(unavailable(&at), 1, "zero is a reading too");
        assert_ne!(quiet[0], playing[0]);
        at.linked = false;
        assert!(pointers(&at).is_empty());
        assert_eq!(unavailable(&at), 9);
    }
}

/// Every dial keeps its name and hover box fixed, even before its first
/// reading. The three wells on the right must stay clear of the speed bars.
#[test]
fn weird_numbers_follow_the_pointers_without_moving_the_labels() {
    for size in [SIZES[0], SIZES[1], vec2(900.0, 720.0), vec2(1404.0, 1080.0)] {
        let mut at = held(StageMode::Weird, Some(9.0));
        let face = cells(size, false)[3];
        let mut layouts = [None; 9];
        let mut ends = [None; 9];
        for cc in [None, Some(0), Some(9), Some(10), Some(99), Some(100), Some(127)] {
            let Some(Look::Weird(l)) = &mut at.look else { panic!() };
            for knob in &mut l.knobs {
                *knob = cc.map(ps3300_core::codec::cc_to_unit).into_iter().collect();
            }
            let mut h = harness(&at, size);
            let page = shapes(&Context::default(), &at, size);
            let lines = print(&page);
            let slots: Vec<_> = page.iter().filter_map(|shape| match shape {
                Shape::Rect(r) if r.fill == SLOT && face.contains_rect(r.rect) => Some(r.rect),
                _ => None,
            }).collect();
            let value = cc.map_or_else(|| "-".to_owned(), |n| n.to_string());
            let reading = cc.map_or_else(|| "no reading".to_owned(), |n| format!("{n} / 127"));
            for (i, (name, label)) in crate::app::figures::WEIRD_KNOBS.into_iter().enumerate() {
                let title = format!("LEFT {name} · {reading}");
                let dial = h.get_by_label(&title);
                let rect = dial.rect();
                let line = |text: &str| lines.iter().find(|p| p.text == text && rect.contains_rect(p.ink)).unwrap();
                let number = line(&value);
                let well = slots.iter().find(|r| r.contains_rect(number.ink)).unwrap();
                let layout = (rect, line(label).ink, *well);
                assert_eq!(*layouts[i].get_or_insert(layout), layout, "{name} moved at {size:?}");
                if cc.is_some() {
                    let end = ends[i].get_or_insert(number.ink.right());
                    assert!((*end - number.ink.right()).abs() <= 1.0, "{name} right edge at {size:?}");
                }
                if matches!(label, "MG1 FREQ" | "AMP MOD" | "MG1 INT") {
                    let meter = slots.iter().find(|r| r.left() > well.right() && rect.y_range().contains(r.center().y)).unwrap();
                    let gap = meter.left() - well.right();
                    assert!(gap >= number.px * 0.55, "{name} only {gap} points from its speed at {size:?}");
                }
                dial.click();
                h.run_steps(2);
                assert!(h.state().is_empty(), "clicking {name} requested an edit");
            }
        }
    }
}

/// A pitched voice can play WEIRD without a key. A gate crossing alone
/// proves neither that a note was found nor that a panel is open.
#[test]
fn weird_offers_keys_while_the_mic_is_open() {
    let mut at = chosen(StageMode::Weird);
    at.look = hushed(typical("weird")).look(StageMode::Weird);
    assert!(!words::rows(&at)[0].needed);
    assert_eq!(words::why_shut(&at)[0].unwrap().says(true), "sing or play a key");
    at.heard = true;
    at.voice = Some(9.0);
    assert_eq!(words::why_shut(&at), [Some(Shut::Between); 3]);
    let rows = words::rows(&at);
    assert_eq!((rows[0].text.as_str(), rows[0].closed, rows[0].tells), ("OPTIONAL KEY", Some(false), Tells::Offer));
    assert_eq!((rows[1].text.as_str(), rows[1].closed), ("HEARD", Some(true)));
    at.held.push(60);
    assert_eq!(words::rows(&at)[0].text, "C4");
    assert!(!words::rows(&at)[0].needed);
    at.held.clear();
    at.forgotten = true;
    assert_eq!(words::rows(&at)[0].text, "PRESS IT AGAIN");
    at.forgotten = false;
    at.voice = None;
    let rows = words::rows(&at);
    assert!(rows[0].needed);
    assert_eq!((rows[0].text.as_str(), rows[1].text.as_str()), ("PRESS A KEY", "MIC CLOSED"));
    assert_eq!(words::why_shut(&at), [Some(Shut::Key); 3]);
}

#[test]
fn weird_marks_missing_readings_until_the_first_tick() {
    for size in SIZES {
        let mut at = chosen(StageMode::Weird);
        let waiting = |at: &Player| print(&shapes(&Context::default(), at, size)).iter().any(|line| line.text == "waiting for dial readings");
        assert!(waiting(&at), "no reading at {size:?}");
        at.look = hushed(typical("weird")).look(StageMode::Weird);
        assert!(!waiting(&at), "the quiet mixer has readings");
        at.look = None;
        at.view = View::Rings;
        assert!(!waiting(&at), "the rings don't use the face's readings");
    }
}

/// The two order rows in every mode and every state: what to do is said until it is done and never
/// after, the notes held take the order's place, and no line says what is not happening.
#[test]
fn the_order_rows_say_what_to_do_and_then_what_has_come() {
    let said = |at: &Player| words::rows(at).into_iter().map(|r| (r.text, r.line, r.closed)).collect::<Vec<_>>();
    let row = |a: &str, b: &str, c: Option<bool>| (a.to_owned(), b.to_owned(), c);
    // Each mode: under PRESS A KEY; under the notes; under them with a voice; the voice's order and its
    // line; under HEARD, with no key and with one.
    #[rustfmt::skip]
    let table: [(StageMode, [&str; 7]); 9] = [
        (StageMode::Off, ["it plays the patch as it stands", "the patch as it stands", "the patch as it stands", "", "", "", ""]),
        (StageMode::Vocoder, ["the synth holds the chord", "the synth holds the chord", "your words are on these notes", "TALK", "your words, from this computer", "it says your words on your own note", "it says your words"]),
        (StageMode::Chirp, ["each key starts a new phrase", "play faster and it gets wilder", "play faster and it gets wilder", "TALK", "with no key down, your mouth whistles", "it whistles as your mouth moves", "the keys come first"]),
        (StageMode::Weird, ["a key sets the pitch", "higher keys speed up three dials", "higher keys speed up three dials", "TALK", "louder is wilder", "your voice can set the pitch", "louder is wilder"]),
        (StageMode::Talkbox, ["each key says a syllable", "the patch, through a mouth", "the patch, through your mouth", "TALK", "your mouth shapes the notes", "your mouth is ready for a key", "your mouth shapes the notes"]),
        (StageMode::Voice, ["it plays the notes on LEFT and CENTER", "the notes, on LEFT and CENTER", "the notes, on LEFT and CENTER", "TALK", "your voice opens each panel", "your voice is ready for a key", "your voice opens each panel"]),
        (StageMode::Match, ["it plays your notes in its own tone", "it plays these notes", "these notes, in your tone", "TALK", "it takes on the tone of your voice", "it plays the note you sing", "it takes on the tone of your voice"]),
        (StageMode::Robot, ["it holds the note, flat as a machine", "flat, and it never bends", "flat, and it never bends", "TALK", "a machine says it", "it steps after your voice", "a machine says it on these notes"]),
        (StageMode::Sing, ["it plays the chord on that key", "the chord on this key", "it sounds with your chord", "SING", "it plays the chord on your note", "the chord on your note", "the chord on your note"]),
    ];
    // Where the keys sound alone, from the page's own keyboard too.
    let alone_too = |mode| Player { sing_key: None, ..chosen(mode) };
    for (mode, [key, held, both, order, voice, heard, heard_held]) in table {
        let at = |keys: &[u8], voice: Option<f32>| Player {
            held: keys.to_vec(), voice, heard: voice.is_some_and(|v| v >= 0.0),
            look: (mode == StageMode::Weird).then(|| typical("weird").look(mode)).flatten(),
            ..alone_too(mode)
        };
        let (e, quiet, loud) = ([52, 59], Some(-9.0), Some(3.0));
        if order.is_empty() {
            assert_eq!(said(&at(&[], loud)), [row("PRESS A KEY", key, Some(false))]);
            assert_eq!(said(&at(&e, loud)), [row("E3 B3", held, Some(true))]);
            continue;
        }
        let weird = mode == StageMode::Weird;
        let quiet_key = if weird { "or sing a note to set the pitch" } else { key };
        assert_eq!(said(&at(&[], quiet)), [row("PRESS A KEY", quiet_key, Some(false)), row(order, voice, Some(false))]);
        assert_eq!(said(&at(&e, quiet)), [row("E3 B3", held, Some(true)), row(order, voice, Some(false))]);
        assert_eq!(said(&at(&e, loud)), [row("E3 B3", both, Some(true)), row("HEARD", heard_held, Some(true))]);
        let over_voice = if weird { row("OPTIONAL KEY", "hold to take over the pitch", Some(false)) } else { row("PRESS A KEY", key, Some(false)) };
        assert_eq!(said(&at(&[], loud)), [over_voice, row("HEARD", heard, Some(true))]);
        // No microphone: neither row asks for a voice, and the keys' row is as ever.
        for (no_mic, text, line) in [
            (NoMic::Closed, "MIC CLOSED", "SET UP, then OPEN MIC"),
            (NoMic::Opening, "MIC OPENING", "the keys play meanwhile"),
            (NoMic::Missing(REFUSED_MIC.into()), "NO MICROPHONE", "pick one in SET UP; the keys still play"),
        ] {
            for (keys, first) in [(&[][..], row("PRESS A KEY", key, Some(false))), (&e, row("E3 B3", held, Some(true)))] {
                assert_eq!(said(&Player { no_mic: no_mic.clone(), ..at(keys, None) }), [first, row(text, line, Some(false))]);
            }
        }
        assert_eq!(words::rows(&at(&e, quiet)).iter().map(|r| r.tells).collect::<Vec<_>>(), [Tells::Notes, Tells::Offer]);
        assert_eq!(words::rows(&at(&[], loud)).iter().map(|r| r.tells).collect::<Vec<_>>(), [if weird { Tells::Offer } else { Tells::Order }, Tells::Fact]);
    }
    let chirp = alone_too(StageMode::Chirp);
    let of = |at: Player| said(&at);
    assert_eq!(of(alone(chosen(StageMode::Off))), [row("NO SYNTH", "switch it on, or connect its USB", Some(false))]);
    assert_eq!(of(alone(chirp.clone())), [row("NO SYNTH", "CHIRP starts when it is on", Some(false))]);
    // Where a press on the page's keyboard plays nothing the order says which keys do.
    let agents = Player { plays_here: false, ..chirp.clone() };
    assert_eq!(of(agents)[0], row("PRESS A KEY", "on the synth: each key starts a new phrase", Some(false)));
    assert_eq!(of(Player { trouble: Trouble::Starting("the microphone".into()), ..chirp.clone() }), [row("STARTING", "the microphone", None)]);
    assert_eq!(of(Player { trouble: Trouble::Refused { title: "NO MICROPHONE", lines: vec!["one".into(), "two".into()], dismiss: true }, ..chirp.clone() }), [row("NO MICROPHONE", "one\ntwo", None)]);
    assert_eq!(of(Player { forgotten: true, ..chirp.clone() })[0], row("PRESS IT AGAIN", "a key that is still down was let go", Some(false)));
    assert_eq!(of(Player { quiet: true, held: vec![60], ..chirp.clone() })[0], row("C4", "CHECK SYNTH AUDIO INPUT AND CABLE", Some(true)));
    assert_eq!(of(Player { plays: Plays::Agent, held: vec![60], ..chirp })[0], row("AN ASSISTANT HAS THE SYNTH", "pick a mode or press PANIC to take over", None));
    // An agent's policy whose keys are silent without a voice asks for the voice too, and its line is
    // solid, whatever sounds in this moment: only the switch, the lamp and the words change.
    let first = Player { voice_first: true, waits: true, plays_here: false, ..chosen(StageMode::Talkbox) };
    assert_eq!(of(first.clone())[0].1, "on the synth: it sounds with your voice");
    let waits = words::rows(&Player { held: vec![60], ..first.clone() });
    assert_eq!((waits[0].line.as_str(), waits[1].tells, waits[1].needed), ("it waits for your voice", Tells::Order, true));
    for (heard, waits) in [(true, false), (false, true), (false, false)] {
        assert!(words::rows(&Player { held: vec![60], heard, waits, ..first.clone() })[1].needed, "heard {heard}, waits {waits}");
        assert!(!words::rows(&Player { held: vec![60], heard, waits, ..chirp_alone() })[1].needed, "heard {heard}, waits {waits}");
    }
    // Between two syllables the bar falls and the words stay.
    assert_eq!(of(Player { sing_key: Some("D minor".into()), voice: Some(-3.0), heard: true, ..chosen(StageMode::Sing) })[1], row("HEARD", "the chord on your note, in D minor", Some(true)));
    assert_eq!(of(Player { sing_key: Some("D minor".into()), ..chosen(StageMode::Sing) })[1].1, "it plays the chord on your note, in D minor");
    let vocoder = chosen(StageMode::Vocoder);
    let whisper = Set { voice: VoiceMix { breath: 100, ..Default::default() }, ..vocoder.set.clone() };
    assert_eq!(of(Player { set: whisper, ..vocoder.clone() })[0], row("PRESS A KEY", "this character is breath, with no note", Some(false)));
    let mut at = vocoder;
    at.words.to = WordsTo::Synth;
    at.monitor.active.clone_from(&at.words.synth);
    assert_eq!(of(at.clone())[1].1, "your words, from the synth's interface");
    at.words.to = WordsTo::Calls;
    at.monitor = VocoderMonitor { state: MonitorState::Off, ..Default::default() };
    assert_eq!(of(at)[1].1, "press OUTPUT to listen here");
}

fn chirp_alone() -> Player {
    chosen(StageMode::Chirp)
}

/// The reason of each shut panel holds, in every mode with every combination of open and shut, a key and
/// none, a voice and none, and a policy that sounds from the keys alone and one that does not. Seen
/// failing with the old line in place of each of the four rules it broke: "between two sounds" with a
/// voice and no key; the hiss given for all three; PANELS given at 3; the mixer's volume given in MATCH,
/// which writes its own.
#[test]
fn a_shut_panel_says_why() {
    let mut met = std::collections::BTreeSet::new();
    for mode in MODES {
        for case in 0..8 * 16 * 3 {
            let bit = |n: u32| (case / 3) >> n & 1 == 1;
            let volumes = [0, 1, 2].map(|p| if bit(p) { 0.5 } else { 0.0 });
            let (key, voice, first, off) = (bit(3), bit(4), bit(5) && mode != StageMode::Off, bit(6));
            let panels = case as usize % 3 + 1;
            let mut at = Player {
                held: if key { vec![60] } else { vec![] },
                heard: voice,
                voice_first: first,
                waits: first && !voice,
                sent: sent(volumes),
                set: Set { talkbox_panels: panels, ..chosen(mode).set },
                ..chosen(mode)
            };
            at.sent[1].on = !off;
            let open = [volumes[0] > 0.0, volumes[1] > 0.0 && !off, volumes[2] > 0.0];
            for (p, why) in words::why_shut(&at).into_iter().enumerate() {
                let what = format!("{mode:?} panel {p}, {volumes:?}, off {off}, key {key}, voice {voice}, voice first {first}, PANELS {panels}: {why:?}");
                assert_eq!(why.is_none(), open[p], "{what}");
                let Some(why) = why else { continue };
                met.insert(format!("{why:?}"));
                let sounds = open.contains(&true);
                let mixer_only = matches!(mode, StageMode::Off | StageMode::Vocoder);
                let holds = match why {
                    Shut::Switch => p == 1 && off,
                    Shut::Down => mixer_only,
                    Shut::Key => !key && !sounds && (!voice || matches!(mode, StageMode::Talkbox | StageMode::Voice)),
                    Shut::KeyOrVoice => mode == StageMode::Weird && !key && !voice && !first && !sounds,
                    Shut::Voice => !voice && first && !sounds,
                    Shut::Between => sounds || key || voice && !matches!(mode, StageMode::Talkbox | StageMode::Voice),
                    Shut::Sings => mode == StageMode::Chirp && (key || voice || sounds),
                    Shut::Panels => mode == StageMode::Talkbox && p >= panels,
                    Shut::Hiss => mode == StageMode::Voice && p == 2 && sounds,
                    Shut::UnderHiss => mode == StageMode::Voice && p < 2 && open[2],
                    Shut::Louder => mode == StageMode::Sing && p > 0 && sounds,
                    Shut::NotWanted => matches!(mode, StageMode::Match | StageMode::Robot | StageMode::Voice) && sounds,
                    // Only a stopped sentence rests, below.
                    Shut::Lift => at.rests,
                };
                assert!(holds && (mixer_only || why != Shut::Down), "{what}");
            }
            let away = Player { linked: false, ..at };
            assert_eq!(words::why_shut(&away), [None; 3], "no synth");
        }
    }
    let rests = Player { mode: StageMode::Sentence, rests: true, sent: sent([0.0; 3]), ..chosen(StageMode::Off) };
    assert_eq!(words::why_shut(&rests), [Some(Shut::Lift); 3]);
    met.insert(format!("{:?}", Shut::Lift));
    assert_eq!(met.len(), EVERY_SHUT.len(), "each is met: {met:?}");
}

/// A stop request can precede the last CC flush. PANIC reports a worker
/// outcome, and neither notice certifies the patch or the analog output.
#[test]
fn stage_stop_news_reports_only_the_observed_step() {
    use crate::app::{PanicSent, panic_done, stage_switch::StageSwitch};
    let mut switch = StageSwitch::new(None);
    let now = std::time::Instant::now();
    switch.choose(StageMode::Voice, now);
    let picked = switch.choose(StageMode::Off, now).unwrap();
    assert_eq!(picked, "Stage switch off: PATCH selected");
    for (line, short) in [
        (picked, "PATCH selected"),
        ("Stage switch: Talkbox was ended by a PANIC".into(), "PANIC stopped TALKBOX"),
        ("PANIC sent; waiting for the MIDI worker to confirm".into(), "PANIC requested"),
        (panic_done(PanicSent::ToSynth, false), "PANIC sent to synth"),
        (panic_done(PanicSent::ToSynth, true), "PANIC confirmed late"),
        (panic_done(PanicSent::NoSynth, false), "PANIC, with no synth connected"),
    ] {
        for size in SIZES {
            let at = Player { news: Some(line.clone()), sound: None, ..chosen(StageMode::Off) };
            let rows = print(&shapes(&Context::default(), &at, size));
            assert!(rows.iter().any(|r| r.text == short), "{size:?} {line} should show {short}");
            harness(&at, size).get_by_label(&line);
        }
    }
}

/// A skipped fine return can coincide with a new running mode. The
/// warning must be actionable, readable and dismissible in either mode.
#[test]
fn stage_skipped_return_gives_a_visible_next_step() {
    use crate::app::stage_view::titled_by;
    let title = titled_by(RETURN_SKIPPED);
    assert_eq!(title, "CHECK PATCH");
    assert!(RETURN_SKIPPED.contains("before saving"));
    for size in SIZES {
        for mode in [StageMode::Off, StageMode::Weird] {
            let trouble = Trouble::Refused { title, lines: vec![RETURN_SKIPPED.into()], dismiss: true };
            let mut at = Player { trouble, sound: None, ..chosen(mode) };
            let mut h = harness(&at, size);
            h.get_by_label(RETURN_SKIPPED);
            assert!(h.query_by_label("SETTINGS").is_none());
            let rows = print(&shapes(&Context::default(), &at, size));
            assert!(rows.iter().any(|r| r.text == title));
            assert!(rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join(" ").contains(RETURN_SKIPPED));
            h.get_by_label("DISMISS").click();
            h.run_steps(2);
            assert_eq!(h.state(), &[Ask::Dismiss]);
            let alarm = Trouble::Refused {
                title: "WARNING", lines: vec!["PANIC FAILED".into(), RETURN_SKIPPED.into()], dismiss: true,
            };
            let combined = harness(&Player { trouble: alarm, ..at.clone() }, size);
            combined.get_by_label("SETTINGS");
            combined.get_by_label(&format!("PANIC FAILED\n{RETURN_SKIPPED}"));
            at.setup = Some(set_up(0));
            let rows = print(&shapes(&Context::default(), &at, size));
            assert!(rows.iter().any(|r| r.text == "CHECK PATCH. Close SET UP to read why"));
        }
    }
}

/// The page's own news and refusals in few words, as the app gives them.
#[test]
fn the_apps_news_is_short() {
    for (long, says) in [
        ("Stage switch: Voice waits for the synth, and starts by itself when it is connected", "VOICE starts when the synth is on"),
        ("Stage switch: Chirp waits for the synth, which went away, and starts again when it is back", "CHIRP starts again when the synth is back"),
        ("Stage switch: Sing running", ""),
        ("Talkbox plays from the keys alone, with no microphone: no mic input is open", "NO MICROPHONE: no mic input is open"),
        (REFUSED_MIC, "NO MICROPHONE: the requested device is no longer available. Pick another in Settings"),
        ("SAVED take 2026-12-14 21.04.wav", "SAVED take 2026-12-14 21.04.wav"),
    ] {
        assert_eq!(words::short(long), says, "{long}");
    }
    let stopped = words::short("Stage switch: Chirp stopped: the policy stopped: the mic input stopped: no sound for 612 ms");
    assert_eq!(stopped, "CHIRP stopped: the microphone closed");
    // What there are no fewer words for is given whole.
    assert_eq!(words::short("Stage switch: Sing not started: no reason known"), "Sing not started: no reason known");
}

/// The table is in the order of the modes' own list, which the arrow keys go through too, and the
/// brackets take each mode but PATCH once.
#[test]
fn the_words_cover_every_mode_once() {
    assert_eq!(WORDS.iter().map(|w| w.mode).collect::<Vec<_>>(), MODES);
    let under: Vec<usize> = words::BRACKETS.iter().flat_map(|(a, b, _)| *a..=*b).collect();
    assert_eq!(under, (1..9).collect::<Vec<_>>());
}

fn harness(at: &Player, size: Vec2) -> Harness<'static, Vec<Ask>> {
    let at = at.clone();
    let mut h = Harness::builder().with_size(size).build_ui_state(
        move |ui, got: &mut Vec<Ask>| got.extend(page(ui, Rect::from_min_size(Pos2::ZERO, size), &at).asks),
        Vec::new(),
    );
    h.run_steps(2);
    assert!(h.state().is_empty(), "nothing is asked before a hand is there: {:?}", h.state());
    h
}

/// A live voice gate and an open mixer tell us nothing about the audio
/// coming back. Even a very low reading is different from no reading.
#[test]
fn voice_mixer_and_synth_input_are_independent() {
    for size in SIZES {
        let mut at = held(StageMode::Weird, Some(9.0));
        for sound in [None, Some(-92.0), Some(-17.0)] {
            at.sound = sound;
            let h = harness(&at, size);
            h.get_by_label("HEARD");
            h.get_by_label("MIDI MIXER");
            let unavailable = "NO SYNTH AUDIO";
            let lines = print(&shapes(&Context::default(), &at, size));
            assert_eq!(lines.iter().any(|line| line.text.starts_with(unavailable)), sound.is_none());
            h.get_by_label("LEFT open, mixer set to 5.2 of 10");
            assert_eq!(h.query_by_label_contains(unavailable).is_some(), sound.is_none());
            let caption = lines.iter().find(|line| line.text == "SYNTH INPUT");
            assert_eq!(caption.is_some(), sound.is_some());
            if let Some(db) = sound {
                let peak = format!("Synth input, {db:.0} dBFS peak");
                assert!(h.get_by_label(&peak).rect().contains_rect(caption.unwrap().ink));
            } else {
                assert!(h.query_by_label_contains("dBFS peak").is_none());
            }
        }
        at.linked = false;
        let h = harness(&at, size);
        h.get_by_label("LEFT disconnected");
        assert!(h.query_by_label("MIDI MIXER").is_none());
        assert!(h.query_by_label_contains("dBFS peak").is_none());
        assert!(h.query_by_label_contains("NO SYNTH AUDIO").is_none());
    }
}

#[test]
fn panel_readouts_use_the_mixer_scale() {
    let at = stood(Player { sent: sent([0.0, 64.0 / 127.0, 100.0 / 127.0]), ..chosen(StageMode::Robot) });
    for size in SIZES {
        let h = harness(&at, size);
        assert!(h.query_by_label("CENTER open, mixer set to 5.0 of 10").is_some());
        assert!(h.query_by_label("RIGHT open, mixer set to 7.9 of 10").is_some());
    }
}

#[test]
fn the_first_layer_names_its_state_instead_of_showing_zero_layers() {
    for size in SIZES {
        for (waiting, phrase) in [(false, "Recording first layer"), (true, "First layer on the beat")] {
            let at = Player {
                setup: Some(set_up(2)),
                looped: LoopStatus { state: LoopState::Recording, waiting, ..Default::default() },
                ..chosen(StageMode::Off)
            };
            let ink = print(&shapes(&Context::default(), &at, size));
            assert!(ink.iter().any(|l| l.text == phrase), "{phrase}");
            assert!(!ink.iter().any(|l| l.text == "0 layers"));
            assert!(ink.iter().any(|l| l.text == "SET UP"));
        }
    }
}

#[test]
fn stop_loop_stays_in_the_header_without_moving_the_transport() {
    use eframe::egui;
    for [width, height] in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        let size = vec2(width, height);
        let base = harness(&chosen(StageMode::Chirp), size);
        let start = base.get_by_label("START LOOP").rect().center();
        let record = base.get_by_label("RECORD").rect();
        let leave = base.get_by_label("LEAVE STAGE").rect();
        let mut fixed = None;
        for state in [LoopState::Playing, LoopState::Recording, LoopState::Overdubbing, LoopState::Stopped, LoopState::Empty] {
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                for setup in [None, Some(set_up(0)), Some(set_up(2)), Some(set_up(3))] {
                    let looped = LoopStatus { layers: MAX_LAYERS, ..looping(state) };
                    let at = Player { setup, looped, busy: true, take_s: Some(83.0), ..chosen(StageMode::Chirp) };
                    let mut h = harness(&at, size);
                    h.input_mut().system_theme = Some(theme);
                    h.run_steps(3);
                    let loop_button = h.get_by_label(loop_words(&at.looped).1).rect();
                    assert_eq!(loop_button.center(), start);
                    assert_eq!(h.get_by_label("LEAVE STAGE").rect(), leave);
                    assert_eq!(h.get_by_label("STOP RECORDING").rect().center(), record.center());
                    if matches!(state, LoopState::Empty | LoopState::Stopped) {
                        assert!(h.query_by_label("STOP LOOP").is_none());
                        continue;
                    }
                    let stop = h.get_by_label("STOP LOOP").rect();
                    assert_eq!(*fixed.get_or_insert(stop), stop);
                    assert!(stop.bottom() < loop_button.bottom());
                    assert!(stop.height() >= 22.0);
                    for label in ["SET UP", "STOP RECORDING", "LEAVE STAGE", "PANIC"] {
                        assert!(!stop.intersects(h.get_by_label(label).rect()), "{label}");
                    }
                    let ink = print(&shapes(&h.ctx, &at, size));
                    assert!(ink.iter().any(|l| l.text == "STOP LOOP" && stop.contains_rect(l.ink)));
                    assert!(ink.iter().any(|l| l.text == "1:23"));
                    h.get_by_label("STOP LOOP").click();
                    h.run_steps(3);
                    assert_eq!(h.state(), &[Ask::Loop(LoopAsk::Stop)]);
                }
            }
        }
    }
}

#[test]
fn recording_has_a_visible_stop_and_elapsed_time() {
    use eframe::egui;

    let mut idle = chosen(StageMode::Chirp);
    assert!(record_button(&idle).tip.contains("synth alone"));
    idle.next_take_mic = true;
    assert!(record_button(&idle).tip.contains("separate files"));
    idle.take_s = Some(1.0);
    let active = record_button(&idle).tip;
    idle.next_take_mic = false;
    assert_eq!(record_button(&idle).tip, active);
    assert!(active.contains("keep this take"));

    for [width, height] in [crate::app::MIN_WINDOW, crate::app::DEFAULT_WINDOW] {
        let size = vec2(width, height);
        let at = Player { take_s: Some(83.0), ..chosen(StageMode::Chirp) };
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let mut h = harness(&at, size);
            h.input_mut().system_theme = Some(theme);
            h.run_steps(3);
            let ink = print(&shapes(&h.ctx, &at, size));
            assert!(ink.iter().any(|l| l.text == "STOP REC"), "the action must be visible without hover");
            assert!(ink.iter().any(|l| l.text == "1:23"));
            assert!(!ink.iter().any(|l| l.text == "RECORD"));
            let stop = h.get_by_label("STOP RECORDING");
            assert!(!stop.rect().intersects(h.get_by_label("START LOOP").rect()));
            assert!(!stop.rect().intersects(h.get_by_label("SET UP").rect()));
        }
    }
}

#[test]
fn chirp_character_list_guides_before_selection() {
    let learned = "w".repeat(ps3300_core::learned::NAME_MAX);
    let why = "The character file could not be read.";
    for size in SIZES {
        for chord in [false, true] {
            let mut at = Player { setup: Some(set_up(1)), ..chosen(StageMode::Chirp) };
            at.set.characters = ps3300_core::character::NAMES.map(String::from).into();
            at.set.characters.push(learned.clone());
            at.set.characters.push("bright".into());
            at.set.about = at.set.characters.iter().map(|name| format!("About {name}")).collect();
            at.set.chirp_chord_size = chord;
            at.set.unread = vec![("missing".into(), why.into())];
            let mut h = harness(&at, size);
            h.get_by_label("CHARACTER LIST").click();
            h.remove_cursor();
            h.run_steps(5);
            let window = Rect::from_min_size(Pos2::ZERO, size);
            for (name, cue) in [
                ("Bright", if chord { "Hold C6 for short, high chirps." } else { "Tap C6 for short, high chirps." }),
                ("Low", "Hold C6 for slow, low bends."),
                ("Bramble", "Tap C6. Play fast to scare it."),
                ("missing (not loaded)", why),
            ] {
                let row = h.get_by_label(name);
                let label = h.query_by_label(cue).unwrap_or_else(|| panic!("Missing visible cue for {name}"));
                let description = row.accesskit_node().description().unwrap_or_default();
                assert!(description.contains(cue), "{name} has {description}");
                assert!(window.contains_rect(row.rect()) && window.contains_rect(label.rect()), "{name} at {size:?}");
                assert!(!row.rect().intersects(label.rect()), "{name} touches its cue");
                assert_eq!(row.accesskit_node().is_disabled(), cue == why);
                let (bounds, clip) = h.output().shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == cue => Some((t.visual_bounding_rect(), s.clip_rect)),
                    _ => None,
                }).expect("the cue is painted");
                assert!(clip.contains_rect(bounds), "{cue} clipped at {size:?}, {bounds:?} in {clip:?}");
            }
            assert!(!h.get_by_label("bright").accesskit_node().description().unwrap_or_default().contains("chirps"));
            assert!(window.contains_rect(h.get_by_label(&learned).rect()));
            assert!(h.state().is_empty());
            h.get_by_label(&learned).click();
            h.run_steps(3);
            assert_eq!(h.state(), &[Ask::Character(4)]);
        }
    }
}

/// A tip is found by the character's name, so a name changed in one place alone builds and only the
/// tip is gone. chirp itself has the mode's own line.
#[test]
fn every_built_in_character_loads_and_has_its_tip() {
    for name in ps3300_core::character::NAMES {
        let loaded = ps3300_core::character::named(name).unwrap_or_else(|| panic!("{name} does not load"));
        assert_eq!(loaded.character.name, name);
        let mut at = Player { voice: None, ..chosen(StageMode::Chirp) };
        at.set.characters = vec![name.into()];
        at.set.character = Some(0);
        let line = words::rows(&at)[0].line.clone();
        assert_eq!(line == words::of(StageMode::Chirp).key, name == "chirp", "{name} is played with: {line}");
    }
}

#[test]
fn chirp_speed_says_how_bramble_answers() {
    let mut at = Player { voice: None, ..chosen(StageMode::Chirp) };
    at.set.characters = ps3300_core::character::NAMES.map(String::from).into();
    at.set.character = at.set.characters.iter().position(|c| c == "Bramble");
    for (held, cue) in [(vec![], "tap C6 and it chirps"), (vec![84], "play faster and it takes fright")] {
        at.held = held;
        assert_eq!(words::rows(&at)[0].line, cue);
        for size in SIZES {
            let lines = print(&shapes(&Context::default(), &at, size));
            assert!(lines.iter().any(|l| l.text == cue && l.px >= 14.9), "{cue} at {size:?}");
        }
    }
}

#[test]
fn chirp_character_list_keeps_the_release_cue_and_closes_after_accessible_selection() {
    for size in SIZES {
        let mut at = Player { setup: Some(set_up(1)), ..chosen(StageMode::Chirp) };
        at.set.characters = ps3300_core::character::NAMES.map(String::from).into();
        at.set.pending_character = Some(("chirp".into(), "Bright".into()));
        let mut h = harness(&at, size);
        h.get_by_label("CHARACTER LIST").click();
        h.run_steps(5);
        assert!(h.query_by_label("Release keys to play BRIGHT").is_some());
        assert!(h.state().is_empty());
        h.get_by_label("Low").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state(), &[Ask::Character(2)]);
        assert!(h.query_by_label("Low").is_none(), "the menu stayed open");
        h.get_by_label("CHARACTER LIST").click();
        h.run_steps(5);
        h.get_by_label("Tap C6 for short, high chirps.").click();
        h.run_steps(3);
        assert_eq!(h.state(), &[Ask::Character(2), Ask::Character(1)]);
    }
}

#[test]
fn chirp_character_list_scrolls_to_late_names_and_unavailable_files() {
    for size in SIZES {
        let mut at = Player { setup: Some(set_up(1)), ..chosen(StageMode::Chirp) };
        at.set.characters = ps3300_core::character::NAMES.map(String::from).into();
        at.set.characters.extend((1..=24).map(|i| format!("learned-{i}")));
        at.set.about.clear();
        let why = "The character file could not be read.";
        at.set.unread = vec![("missing".into(), why.into())];
        let mut h = harness(&at, size);
        h.get_by_label("CHARACTER LIST").click();
        h.run_steps(5);
        h.get_by_label(why).scroll_to_me();
        h.run_steps(5);
        let window = Rect::from_min_size(Pos2::ZERO, size);
        for name in ["learned-24", "missing (not loaded)", why] {
            assert!(window.contains_rect(h.get_by_label(name).rect()), "{name} at {size:?}");
        }
        assert!(h.state().is_empty());
        h.get_by_label("learned-24").click();
        h.run_steps(3);
        assert_eq!(h.state(), &[Ask::Character(27)]);
    }
}

#[test]
fn stage_guide_is_silent_on_focus_and_explains_both_exits() {
    for size in [vec2(1560., 980.), SIZES[1]] {
        let patch = chosen(StageMode::Off);
        let mut h = harness(&patch, size);
        h.get_by_label("MODE VOCODER").hover();
        h.run_steps(3);
        h.get_by_label("MODE SING").focus();
        h.run_steps(3);
        assert!(h.query_by_label("TRY SING").is_some(), "a parked mouse must not mask keyboard focus");
        h.get_by_label("MODE MATCH").hover();
        h.run_steps(3);
        assert!(h.query_by_label("TRY MATCH").is_some(), "moving the pointer takes the guide back");
        assert!(h.state().is_empty());
        for mode in &MODES[1..] {
            let mut h = harness(&patch, size);
            assert!(h.query_by_label("Point at a mode or use Tab for a playing tip.").is_some());
            assert!(h.query_by_label("SLOPPY").is_none());
            let title = words::title(*mode);
            let button = format!("MODE {title}");
            h.get_by_label(&button).focus();
            h.run_steps(3);
            assert!(h.query_by_label(&format!("TRY {title}")).is_some(), "{title} focus");
            assert!(h.query_by_label("Modes can open the mic. PATCH stops the mode.").is_some());
            assert!(h.state().is_empty());
            h.get_by_label(&button).click();
            h.run_steps(2);
            assert_eq!(h.state(), &[Ask::Mode(*mode)]);
        }
        let warning = "PATCH stops. LEAVE STAGE keeps it running.";
        let active = Player { on_leave: OnLeave::KeepMode, ..chosen(StageMode::Chirp) };
        for on in [active.clone(), Player { news: Some("Saved a take".into()), ..active },
                   Player { on_leave: OnLeave::CancelStart, trouble: Trouble::Waiting("microphone".into()), ..chosen(StageMode::Vocoder) }, patch] {
            let mut h = harness(&on, size);
            assert_eq!(h.query_by_label("Mode continues").is_some(), on.mode == StageMode::Chirp);
            assert_eq!(h.query_by_label("Cancels start").is_some(), on.mode == StageMode::Vocoder);
            h.get_by_label("LEAVE STAGE").hover();
            h.run_steps(2);
            assert_eq!(h.query_by_label(warning).is_some(), on.mode == StageMode::Chirp && on.news.is_none());
            assert!(h.state().is_empty());
        }
    }
}

#[test]
fn the_stage_exit_cue_clears_the_setup_key_and_both_clocks() {
    for size in [vec2(900., 600.), vec2(1024., 660.), LARGE_FROM, vec2(1560., 980.)] {
        for (on_leave, label) in [(OnLeave::KeepMode, "Mode continues"), (OnLeave::CancelStart, "Cancels start")] {
            let on = Player {
                on_leave, looped: looping(LoopState::Playing), take_s: Some(83.0),
                news: Some("Saved a take".into()), ..chosen(StageMode::Chirp)
            };
            let h = harness(&on, size);
            let lines = print(&shapes(&h.ctx, &on, size));
            for word in ["Saved a take", "3.2 of 8.4", "1:23"] {
                assert!(lines.iter().any(|l| l.text == word), "{word} at {size:?}");
            }
            let cue = lines.iter().find(|l| l.text == label).unwrap().ink;
            for key in ["SET UP", "LEAVE STAGE", "PANIC"] {
                assert!(!cue.expand(2.).intersects(h.get_by_label(key).rect()), "{label} touches {key} at {size:?}");
            }
        }
    }
}

#[test]
fn snapshot_stage_playing_guide() {
    let mut results = SnapshotResults::new();
    for (size, suffix) in [(crate::app::DEFAULT_WINDOW, ""), (crate::app::MIN_WINDOW, "_min")] {
        let active = Player {
            on_leave: OnLeave::KeepMode, looped: looping(LoopState::Playing), take_s: Some(83.0),
            news: Some("Saved a take".into()), ..chosen(StageMode::Chirp)
        };
        results.extend(picture(stood(active), size.into(), &format!("play_live_exit{suffix}")));
        for (mode, button, name) in [(StageMode::Off, "MODE CHIRP", "chirp"), (StageMode::Chirp, "LEAVE STAGE", "leave")] {
            let mut at = stood(chosen(mode));
            if mode == StageMode::Chirp {
                at.on_leave = OnLeave::KeepMode;
            }
            let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.).wgpu().build_ui(move |ui| {
                let answer = page(ui, Rect::from_min_size(Pos2::ZERO, size.into()), &at);
                assert!(answer.asks.is_empty());
            });
            h.run_steps(2);
            h.get_by_label(button).hover();
            h.run_steps(3);
            h.snapshot(format!("play_guide_{name}{suffix}"));
            results.extend(h.take_snapshot_results());
        }
    }
}

/// Every button gives what is written on it, at both windows.
#[test]
fn every_press_comes_back_as_what_was_asked() {
    use StageMode::{Chirp, Off, Sing, Talkbox, Vocoder};
    let up = |mode, leaf| Player { setup: Some(SetUp { scene_name: "Bridge".into(), ..set_up(leaf) }), looped: LoopStatus { undone: 1, ..looping(LoopState::Playing) }, ..chosen(mode) };
    let sung = |scale| Ask::SingKey(SingKey { tonic: Tonic::C, scale });
    let mut table = vec![
        (chosen(Vocoder), "CHANGE CHARACTER", Ask::Character(1)),
        (chosen(Chirp), "CHANGE CHARACTER", Ask::Character(1)),
        (chosen(Vocoder), "CHANGE WHERE THE WORDS PLAY", Ask::Words(WordsTo::Synth)),
        (Player { words: WordsOut { synth: None, ..chosen(Vocoder).words }, ..chosen(Vocoder) }, "CHANGE WHERE THE WORDS PLAY", Ask::Words(WordsTo::Calls)),
        (Player { words: WordsOut { to: WordsTo::Calls, ..chosen(Vocoder).words }, ..chosen(Vocoder) }, "CHANGE WHERE THE WORDS PLAY", Ask::Words(WordsTo::Computer)),
        (chosen(Talkbox), "PANELS", Ask::Panels(1)),
        (chosen(Sing), "KEY", sung(SingScale::Minor)),
        (chosen(Sing), "CHORDS", Ask::Quick(true)),
        (chosen(Sing), "PITCH", Ask::Corrected(true)),
        (chosen(Chirp), "START LOOP", Ask::LoopPress),
        (chosen(Chirp), "RECORD", Ask::Record),
        (Player { take_s: Some(2.0), ..chosen(Chirp) }, "STOP RECORDING", Ask::Record),
        (Player { trouble: refused(true), ..chosen(Chirp) }, "DISMISS", Ask::Dismiss),
        (Player { trouble: refused(true), ..chosen(Chirp) }, "SETTINGS", Ask::Settings),
        (up(Chirp, 0), "SET UP", Ask::SetUp(false)),
        (up(Chirp, 0), "SETTINGS", Ask::Settings),
        (Player { setup: Some(SetUp { mic_opens: true, ..set_up(0) }), ..chosen(Chirp) }, "OPEN MICROPHONE", Ask::OpenMic),
        (up(Vocoder, 1), "VOICES", Ask::Voices),
        (up(Sing, 1), "METER", Ask::Beats(6)),
        (up(Chirp, 2), "SCENE Verse", Ask::Scene(1)),
        (up(Chirp, 2), "SAVE SCENE", Ask::SaveScene),
        (up(Chirp, 2), "SET LIST", Ask::SetList),
        (up(Chirp, 2), "STOP LOOP", Ask::Loop(LoopAsk::Stop)),
        (up(Chirp, 2), "UNDO LAYER", Ask::Loop(LoopAsk::Undo)),
        (up(Chirp, 2), "REDO LAYER", Ask::Loop(LoopAsk::Redo)),
        (up(Chirp, 2), "CLEAR LOOP", Ask::Loop(LoopAsk::Clear)),
        (up(Chirp, 2), "KEEP LOOP", Ask::Loop(LoopAsk::Keep)),
        (up(Chirp, 3), "KEEP LAST MINUTE", Ask::KeepLastMinute),
        (up(Chirp, 3), "SHOW FILES", Ask::ShowFiles),
        (up(Chirp, 3), "COMPARE TAKES", Ask::CompareTakes),
        (up(Chirp, 3), "MIC TRACK", Ask::MicTrack(false)),
    ];
    // What must be there whatever happens.
    let states = [chosen(Off), held(Chirp, None), alone(chosen(Sing)), Player { trouble: refused(true), ..chosen(Talkbox) }, up(Chirp, 1)];
    for at in states {
        table.push((at.clone(), "PANIC", Ask::Panic));
        table.push((at.clone(), "LEAVE STAGE", Ask::Leave));
        table.push((at.clone(), "MODE WEIRD", Ask::Mode(StageMode::Weird)));
        if at.setup.is_none() {
            table.push((at, "SET UP", Ask::SetUp(true)));
        }
    }
    // A press on the mode that is on is asked for too: the app knows whose run it is.
    table.push((chosen(Chirp), "MODE CHIRP", Ask::Mode(Chirp)));
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        for (at, label, ask) in &table {
            let mut h = harness(at, size);
            let on = h.get_by_label(label).rect().center();
            h.event(Event::PointerMoved(on));
            h.run_steps(1);
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos: on, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                h.run_steps(1);
            }
            assert_eq!(h.state(), &vec![ask.clone()], "{label} in {:?} at {size:?}", at.mode);
        }
        // What cannot be done now is there and gives nothing.
        let full = Player { looped: LoopStatus { layers: MAX_LAYERS, ..looping(LoopState::Playing) }, busy: true, ..chosen(Chirp) };
        for label in ["ADD LAYER", "RECORD"] {
            let mut h = harness(&full, size);
            h.get_by_label(label).click();
            h.run_steps(2);
            assert_eq!(h.state(), &vec![], "{label}");
        }
    }
}

/// Each knob gives its own value, moved up by a drag up.
#[test]
fn every_knob_comes_back_as_what_was_asked() {
    use StageMode::{Chirp, Off, Sing, Vocoder};
    let up = |mode, leaf| Player { setup: Some(set_up(leaf)), ..chosen(mode) };
    type Is = fn(&Ask) -> bool;
    let table: [(Player, &str, Is); 13] = [
        (chosen(Vocoder), "WORDS", |a| matches!(a, Ask::Voice(0, _))),
        (chosen(Vocoder), "SIZE", |a| matches!(a, Ask::Voice(1, v) if *v > 0.0)),
        (chosen(Vocoder), "MACHINE", |a| matches!(a, Ask::Voice(2, v) if *v > 0.0)),
        (up(Vocoder, 1), "CHOIR", |a| matches!(a, Ask::Voice(3, v) if *v > 0.0)),
        (up(Vocoder, 1), "BREATH", |a| matches!(a, Ask::Voice(4, v) if *v > 0.0)),
        (up(Vocoder, 1), "STRANGE", |a| matches!(a, Ask::Voice(5, _))),
        (chosen(Chirp), "SLOPPY", |a| matches!(a, Ask::Sloppy(v) if *v > 0.0)),
        (chosen(Sing), "SENSITIVITY", |a| matches!(a, Ask::Sensitivity(v) if *v > START_SENSITIVITY_DB)),
        (chosen(Off), "LEFT VOLUME", |a| matches!(a, Ask::Volume(0, v) if *v > 66.0)),
        (chosen(Off), "CENTER VOLUME", |a| matches!(a, Ask::Volume(1, v) if *v > 64.0)),
        (chosen(Off), "RIGHT VOLUME", |a| matches!(a, Ask::Volume(2, v) if *v > 70.0)),
        (up(Sing, 1), "TEMPO", |a| matches!(a, Ask::Bpm(v) if *v > 96.0)),
        (up(Chirp, 2), "LEVEL", |a| matches!(a, Ask::LoopLevel(v) if *v > 0.0)),
    ];
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        for (at, label, is) in &table {
            let mut h = harness(at, size);
            let nodes: Vec<Rect> = h.query_all_by_label(label).map(|n| n.rect()).collect();
            // The knob, and not a legend of the same name.
            let on = nodes.into_iter().max_by(|a, b| a.area().total_cmp(&b.area())).unwrap_or_else(|| panic!("{label} is there")).center();
            // WORDS stands at its top, so it goes down.
            let way = if *label == "WORDS" { 20.0 } else { -20.0 };
            h.event(Event::PointerMoved(on));
            h.run_steps(1);
            h.event(Event::PointerButton { pos: on, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            h.run_steps(1);
            h.event(Event::PointerMoved(on + vec2(0.0, way)));
            h.run_steps(1);
            h.event(Event::PointerButton { pos: on + vec2(0.0, way), button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
            h.run_steps(1);
            assert!(!h.state().is_empty() && h.state().iter().all(is), "{label} at {size:?} gave {:?}", h.state());
        }
    }
}

/// The mode's name stands at one size whether PUSH shows or not: with SET UP open, another display, no
/// synth and an assistant's run it is as it is in play. Seen failing with PUSH's place kept only while
/// PUSH shows: VOCODER grew from 58 points to 89 as SET UP opened.
#[test]
fn the_title_keeps_one_size_with_and_without_push() {
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        for mode in MODES.into_iter().filter(|m| push_of(*m).is_some()) {
            let at = chosen(mode);
            let title = title_of(&at);
            let big = |at: &Player| {
                let lines = print(&shapes(&Context::default(), at, size));
                let head = cells(size, at.setup.is_some())[0];
                lines.iter().filter(|l| l.text == title && head.contains_rect(l.ink)).map(|l| l.px).fold(0.0, f32::max)
            };
            let shows = |at: &Player| print(&shapes(&Context::default(), at, size)).iter().any(|l| l.text == HOW_TO_PUSH);
            assert!(shows(&at), "{mode:?} at {size:?}");
            let with = big(&at);
            assert!(with >= 20.0, "{title} is {with} points at {size:?}");
            for (what, without) in [
                ("SET UP", Player { setup: Some(set_up(0)), ..at.clone() }),
                ("a display", Player { view: View::Rings, ..at.clone() }),
                ("no synth", alone(at.clone())),
                ("an assistant", Player { plays: Plays::AgentsMode, plays_here: false, ..at.clone() }),
            ] {
                assert!(!shows(&without), "{what}");
                assert_eq!(big(&without), with, "{title} with {what} at {size:?}");
            }
        }
    }
}

/// The header says a character's name only where it is not the mode's own, and the button goes on to the
/// next one either way. Seen failing with the name always printed: CHIRP stood twice.
#[test]
fn the_header_says_chirp_once() {
    for size in SIZES {
        let mut at = chosen(StageMode::Chirp);
        at.set.characters = ps3300_core::character::NAMES.map(String::from).into();
        for (i, name) in ps3300_core::character::NAMES.into_iter().enumerate() {
            at.set.character = Some(i);
            let head = cells(size, false)[0];
            let lines = print(&shapes(&Context::default(), &at, size));
            let count = |text: &str| lines.iter().filter(|l| l.text == text && head.contains_rect(l.ink)).count();
            assert_eq!(count("CHIRP"), 1, "{name} at {size:?}");
            assert_eq!(count(&name.to_uppercase()), 1, "{name} at {size:?}");
            harness(&at, size).get_by_label("CHANGE CHARACTER");
        }
        // The one that plays where a file is gone is told in full.
        at.set.character = None;
        at.set.other = ("chirp, not whale".into(), "whale is gone".into());
        assert!(print(&shapes(&Context::default(), &at, size)).iter().any(|l| l.text.contains("WHALE")), "{size:?}");
    }
}

/// Every built-in character's name stands whole over its button, in one row, clear of PUSH and LOOP, and
/// is no wider than the width the header keeps. That grows with a longer name. Seen failing with half the
/// width kept, which BRAMBLE is wider than, and with the button's own width kept whatever the names.
#[test]
fn the_header_keeps_room_for_every_built_in_character() {
    let chirps = ps3300_core::character::NAMES.map(String::from).to_vec();
    let voices = VocoderCharacter::ALL.map(|c| c.label().to_owned()).to_vec();
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        for (mode, names) in [(StageMode::Chirp, &chirps), (StageMode::Vocoder, &voices)] {
            for (i, name) in names.iter().enumerate() {
                let mut at = chosen(mode);
                at.set.characters.clone_from(names);
                at.set.character = Some(i);
                let print = print(&shapes(&Context::default(), &at, size));
                let name = printed_character(mode, name);
                let line = print.iter().find(|l| l.text == name).unwrap_or_else(|| panic!("{name} is not whole at {size:?}"));
                assert!(line.px >= 14.9, "{name} is {} points at {size:?}", line.px);
                let h = harness(&at, size);
                let push = push_of(mode).unwrap().word;
                for beside in [format!("PUSH {push}"), "START LOOP".into()] {
                    assert!(!h.get_by_label(&beside).rect().intersects(line.ink), "{name} meets {beside} at {size:?}");
                }
            }
        }
        let (chirps, voices) = (chirps.clone(), voices.clone());
        let mut h = Harness::builder().with_size(size).build_ui(move |ui| {
            let (plan, large, stands) = fit(Rect::from_min_size(Pos2::ZERO, size));
            let p = Page::new(ui, stands, plan.size, 1.0, large);
            let cap = plan.character.3;
            for (mode, built_in) in [(StageMode::Chirp, &chirps), (StageMode::Vocoder, &voices)] {
                let mut names = kept_names(&chosen(mode));
                let room = character_room(&p, cap, &names);
                for name in built_in {
                    let name = printed_character(mode, name);
                    assert!(names.contains(&name), "no room is kept for {name}");
                    assert!(p.wide(&name, LEAST) <= room, "{name} is wider than the {room} kept");
                }
                let longer = "A LONG NAME FOR A BIRD";
                names.push(longer.into());
                let room = character_room(&p, cap, &names);
                assert!(p.wide(longer, LEAST) <= room, "{longer} is wider than the {room} kept");
            }
        });
        h.run_steps(2);
    }
}

/// A take that runs is red: what the button does and how long it has run. Seen failing with STOP REC in
/// the page's own ivory.
#[test]
fn a_running_take_is_red() {
    for size in SIZES {
        for (take_s, red) in [(None, 0), (Some(83.0), 2)] {
            let at = Player { take_s, ..chosen(StageMode::Chirp) };
            let inks = shapes(&Context::default(), &at, size).into_iter().filter_map(|s| match s {
                Shape::Text(t) if ["RECORD", "STOP REC", "1:23"].contains(&t.galley.job.text.as_str()) => Some(t.galley.job.sections[0].format.color),
                _ => None,
            });
            assert_eq!(inks.filter(|c| *c == LED_RED).count(), red, "{take_s:?} at {size:?}");
        }
    }
}

/// What keeps the synth or the microphone from playing is said with what to do about it, and that is whole
/// on the page, in letters no smaller than the least. Seen failing with the line in one size, which cuts
/// it at the smallest window.
#[test]
fn the_remedy_is_whole_at_the_smallest_window() {
    use StageMode::*;
    let states: [(&str, Player, &[&str]); 7] = [
        ("no microphone", Player { voice: None, no_mic: NoMic::Missing(REFUSED_MIC.into()), ..chosen(Talkbox) }, &["NO MICROPHONE", "pick one in SET UP; the keys still play"]),
        ("closed", Player { voice: None, ..chosen(Sing) }, &["MIC CLOSED", "SET UP, then OPEN MIC"]),
        ("no synth", alone(chosen(Off)), &["NO SYNTH", "switch it on, or connect its USB"]),
        ("an assistant's own", Player { plays: Plays::AgentsMode, plays_here: false, ..chosen(Off) }, &["AN ASSISTANT IS PLAYING", "press PATCH to take over"]),
        ("an assistant's own over a loop", Player { plays: Plays::AgentsMode, plays_here: false, looped: looping(LoopState::Playing), ..chosen(Off) },
            &["AN ASSISTANT IS PLAYING", "press PATCH to take over. The loop stops too"]),
        ("an assistant's mode", Player { plays: Plays::AgentsMode, plays_here: false, ..chosen(Chirp) }, &["AN ASSISTANT IS PLAYING: press PATCH to take over"]),
        ("an assistant", Player { plays: Plays::Agent, ..chosen(Off) }, &["AN ASSISTANT HAS THE SYNTH", "pick a mode or press PANIC to take over"]),
    ];
    for size in [SIZES[1], SIZES[0]] {
        for (what, at, texts) in &states {
            let lines = print(&shapes(&Context::default(), at, size));
            for text in *texts {
                // The header is the narrower of the two places at the smallest window.
                let text = if size == SIZES[1] { &text.replace(": press PATCH to take over", ": press PATCH") } else { *text };
                let line = lines.iter().find(|l| l.text == text).unwrap_or_else(|| panic!("{what} at {size:?}: no whole {text:?}"));
                assert!(line.px >= 14.9, "{what} at {size:?}: {text:?} is {} points", line.px);
            }
        }
        let silent = print(&shapes(&Context::default(), &Player { sound: None, ..chosen(Weird) }, size));
        let line = silent.iter().find(|l| l.text.starts_with("NO SYNTH AUDIO")).unwrap();
        assert!(["NO SYNTH AUDIO", "NO SYNTH AUDIO: choose it in SET UP"].contains(&line.text.as_str()), "{}", line.text);
    }
}

/// An alarm is in the warning colour, and what to do by hand is the first thing under its title, whole.
/// What went wrong comes after it, and the whole alarm stays for a screen reader. Seen failing with the
/// lines in the app's order, and with the title in ivory.
#[test]
fn a_warning_is_orange_and_says_first_what_to_do() {
    let lines = vec![
        "MIDI WORKER STALLED: no tick for 2 s. Nothing from this window reaches the synth until it ticks again.".to_owned(),
        "PANIC NOT CONFIRMED: no answer in 500 ms. Turn the synth's volume down by hand.".to_owned(),
    ];
    for size in SIZES {
        for dismiss in [false, true] {
            let at = Player { trouble: Trouble::Refused { title: "WARNING", lines: lines.clone(), dismiss }, ..chosen(StageMode::Off) };
            let said = &words::rows(&at)[0].line;
            assert!(said.starts_with("Turn the synth's volume down by hand.\n"), "{said}");
            assert_eq!(said.matches("by hand").count(), 1);
            assert!(said.contains("PANIC NOT CONFIRMED: no answer in 500 ms.") && said.contains("MIDI WORKER STALLED"), "{said}");
            let shapes = shapes(&Context::default(), &at, size);
            let ink = |text: &str| shapes.iter().find_map(|s| match s {
                Shape::Text(t) if t.galley.job.text.starts_with(text) => Some(t.galley.job.sections[0].format.color),
                _ => None,
            });
            assert_eq!(ink("WARNING"), Some(WARN_ORANGE), "{size:?}");
            assert_eq!(ink("Turn the synth's"), Some(SILK), "{size:?}");
            let first = print(&shapes).into_iter().find(|l| l.text.starts_with("Turn the synth's")).unwrap();
            assert!(first.text.contains("volume down by hand."), "{size:?}: {}", first.text);
            harness(&at, size).get_by_label(&lines.join("\n"));
        }
    }
}

/// The app's own alarms, a worker that is down with a PANIC not confirmed after it: what to do by hand
/// is said once and first. Seen failing with only the short sentence looked for: it stood twice.
#[test]
fn two_of_the_app_s_alarms_say_once_what_to_do_by_hand() {
    use ps3300_midi::engine::{PANIC_ACK_WAIT, PanicFailed, WorkerState, WorkerStatus};
    let panic = crate::app::panic_failed_text(&PanicFailed::NoAnswer(PANIC_ACK_WAIT));
    for (state, first) in [
        (WorkerState::Stalled, "Turn the synth's volume down by hand if it still sounds. "),
        (WorkerState::Stopped, "Turn the synth's volume down by hand, then restart the app. "),
    ] {
        let down = WorkerStatus { alive: false, state, last_tick_ms_ago: Some(1500), reason: None };
        let worker = crate::app::worker_line(&down).unwrap().to_owned();
        for lines in [vec![worker.clone(), panic.clone()], vec![panic.clone(), worker.clone()]] {
            let at = Player { trouble: Trouble::Refused { title: "WARNING", lines, dismiss: false }, ..chosen(StageMode::Off) };
            let said = &words::rows(&at)[0].line;
            assert!(said.starts_with(first), "{said}");
            assert_eq!(said.matches("by hand").count(), 1, "{said}");
            assert!(said.ends_with("\nPANIC is not confirmed, so the synth may still sound."), "{said}");
        }
    }
    let alone = Player { trouble: Trouble::Refused { title: "WARNING", lines: vec![panic], dismiss: false }, ..chosen(StageMode::Off) };
    assert_eq!(words::rows(&alone)[0].line, "Turn the synth's volume down by hand.\nPANIC is not confirmed, so the synth may still sound.");
}

/// The level guard's stop is an alarm and has its colour, and a mode that did not start is none and
/// keeps the ivory. Seen failing with LEVEL GUARD left out of the alarms' titles.
#[test]
fn the_level_guard_has_the_alarms_colour() {
    for size in SIZES {
        for (trouble, title, title_ink, text, text_ink) in [
            (level_guard(), "LEVEL GUARD", WARN_ORANGE, "Peak -1.4 dBFS", SILK),
            (refused(true), "NOT STARTED", SILK, "Vocoder not started", SILK_SOFT),
        ] {
            let shapes = shapes(&Context::default(), &Player { trouble, ..chosen(StageMode::Off) }, size);
            let ink = |text: &str| shapes.iter().find_map(|s| match s {
                Shape::Text(t) if t.galley.job.text.starts_with(text) => Some(t.galley.job.sections[0].format.color),
                _ => None,
            });
            assert_eq!(ink(title), Some(title_ink), "{title} at {size:?}");
            assert_eq!(ink(text), Some(text_ink), "{text} at {size:?}");
        }
    }
}

/// An alarm that names a setting has the button to it, though it cannot be dismissed. One that names
/// none has none, and the Mac's System Settings are not the app's. Seen failing with the button only
/// beside DISMISS.
#[test]
fn an_alarm_that_names_a_setting_has_its_button() {
    for size in SIZES {
        for (line, button) in [
            ("MIDI NOT SENT: the port is closed. Pick it again in Settings.", true),
            ("MIDI WORKER STOPPED: no reason recorded. Nothing from this window reaches the synth until the app restarts.", false),
            ("macOS has not let this app use it. System Settings, Privacy and Security, Microphone turns it on.", false),
        ] {
            let trouble = Trouble::Refused { title: "WARNING", lines: vec![line.into()], dismiss: false };
            let mut h = harness(&Player { trouble, ..chosen(StageMode::Off) }, size);
            assert!(h.query_by_label("DISMISS").is_none());
            assert_eq!(h.query_by_label("SETTINGS").is_some(), button, "{line}");
            if button {
                h.get_by_label("SETTINGS").click();
                h.run_steps(2);
                assert!(h.state().contains(&Ask::Settings));
            }
        }
    }
}

/// A scene's name is broken between its words and never in one, and one that two rows cannot hold
/// keeps its first word and its last. Seen failing with the break where the first row is full:
/// SINGER'S BLUES had a row that began inside SINGER'S. Seen failing too with the last word left out,
/// of a name of two words and of a longer one.
#[test]
fn a_scene_name_never_breaks_inside_a_word() {
    for size in SIZES {
        for (name, whole) in [
            ("Singer's blues", true), ("Quiet talk", true), ("Verse", true), ("Night drive", true), ("Long scene name 7", false),
            ("Performance", false), ("Unforgettable tests", false), ("Every long name for the last scene", false),
        ] {
            let setup = SetUp { scenes: vec![name.into()], scene_modes: vec!["PATCH".into()], ..set_up(2) };
            let shapes = shapes(&Context::default(), &Player { setup: Some(setup), ..chosen(StageMode::Off) }, size);
            let name = name.to_uppercase();
            let first: String = name.chars().take(3).collect();
            let words: Vec<&str> = name.split(' ').collect();
            let lines = print(&shapes);
            let at = lines.iter().position(|l| l.text.starts_with(&first)).unwrap_or_else(|| panic!("{name} at {size:?}"));
            // The rows of one name stand on one middle, the lowest drawn first.
            let middle = lines[at].ink.center();
            let rows: Vec<&Print> = lines.iter().filter(|l| (l.ink.center().x - middle.x).abs() < 1.0 && (l.ink.center().y - middle.y).abs() < 1.3 * l.px).collect();
            assert!(rows.len() <= 2 && rows.iter().all(|r| r.px >= 14.9), "{name} at {size:?}");
            let printed = rows.iter().flat_map(|r| r.text.split(' ')).filter(|w| *w != "...").collect::<Vec<_>>();
            for word in &printed {
                let (head, tail) = word.split_once("...").unwrap_or((word, ""));
                let known = words.iter().any(|w| if word.contains("...") { w.starts_with(head) && w.ends_with(tail) && !tail.is_empty() } else { w == word });
                assert!(known, "{name} at {size:?} prints {word:?}");
            }
            if whole {
                let mut all = printed.clone();
                all.sort_unstable();
                let mut wanted = words.clone();
                wanted.sort_unstable();
                assert_eq!(all, wanted, "{name} at {size:?}");
            } else {
                let last = words[words.len() - 1];
                let ends = |row: &str| row.rsplit([' ', '.']).next().is_some_and(|end| !end.is_empty() && last.ends_with(end));
                let texts: Vec<&str> = rows.iter().map(|r| r.text.as_str()).collect();
                assert!(texts.iter().any(|t| ends(t)), "{name} at {size:?} loses its last word: {texts:?}");
            }
        }
    }
}

/// CLEAR over a button is a command, so Vocoder's plain voice says what it is, and the button names it
/// so too. The loop's own CLEAR stays. Seen failing with the bare name.
#[test]
fn the_clear_voice_is_no_command() {
    for size in SIZES {
        let lines = print(&shapes(&Context::default(), &chosen(StageMode::Vocoder), size));
        assert!(lines.iter().any(|l| l.text == "CLEAR VOICE"), "{size:?}");
        assert!(!lines.iter().any(|l| l.text == "CLEAR"), "{size:?}");
    }
}

/// A fresh press owns the ribbon until release or loss of focus.
#[test]
fn a_push_requires_a_fresh_hand_on_a_window_mode() {
    let label = "PUSH stronger vowels";
    for size in [vec2(900.0, 600.0), vec2(1024.0, 660.0)] {
        let at = chosen(StageMode::Talkbox);
        for unavailable in [chosen(StageMode::Off), Player { plays_here: false, ..at.clone() },
            Player { view: View::Pulse, ..at.clone() }, Player { linked: false, ..at.clone() }] {
            assert!(harness(&unavailable, size).query_by_label(label).is_none());
        }
        let mut h = harness(&at, size);
        let rect = h.get_by_label(label).rect();
        assert!(rect.width() >= 90.0 && rect.height() >= 36.0);
        let pos = rect.center();
        h.event(Event::PointerMoved(pos));
        h.run_steps(1);
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert!(matches!(h.state().last(), Some(Ask::Push(v)) if (*v - 0.5).abs() < 0.02));
        h.event(Event::PointerMoved(rect.right_center()));
        h.run_steps(1);
        assert!(matches!(h.state().last(), Some(Ask::Push(v)) if *v > 0.98));
        h.event(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.run_steps(2);
        assert_eq!(h.state().last(), Some(&Ask::Push(0.0)));
        h.get_by_label(label).focus();
        h.run_steps(2);
        assert!(h.get_by_label(label).is_focused());
        let key = |pressed| Event::Key { key: eframe::egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        h.event(key(true));
        h.run_steps(2);
        assert_eq!(h.state().last(), Some(&Ask::Push(1.0)));
        h.input_mut().focused = false;
        h.run_steps(1);
        assert_eq!(h.state().last(), Some(&Ask::Push(0.0)));
        h.input_mut().focused = true;
        h.run_steps(2);
        assert_eq!(h.state().last(), Some(&Ask::Push(0.0)));
        h.event(key(false));
        h.run_steps(1);
        assert!(h.state().iter().all(|a| matches!(a, Ask::Push(_))));
    }
}

/// The keyboard: the key under a press in every frame, the next one as it is dragged on, and none once
/// it is let go, the pointer has left the keys or the window has lost the focus. None with no synth.
#[test]
fn the_keyboard_plays_while_it_is_pressed() {
    for size in [SIZES[0], SIZES[1], vec2(1024.0, 660.0)] {
        let (plan, _, stands) = fit(Rect::from_min_size(Pos2::ZERO, size));
        let k = stands.width() / plan.size.x;
        let (x0, wide) = (plan.left(), plan.white());
        let low = plan.whites.1 - 12.0;
        // The middle of white key `i`, and the black key on its right.
        let white = |i: usize| stands.min + vec2(x0 + (i as f32 + 0.5) * wide, low) * k;
        let black = |i: usize| stands.min + vec2(x0 + (i as f32 + 1.0) * wide, plan.whites.0 + 8.0) * k;
        for mode in [StageMode::Off, StageMode::Chirp] {
            let mut h = harness(&Player { plays_here: true, ..chosen(mode) }, size);
            let step = |h: &mut Harness<'_, Vec<Ask>>, events: Vec<Event>| {
                h.state_mut().clear();
                for event in events {
                    h.event(event);
                }
                h.run_steps(1);
                h.state().clone()
            };
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            assert_eq!(step(&mut h, vec![Event::PointerMoved(white(0))]), []);
            assert_eq!(step(&mut h, vec![button(white(0), true)]), [Ask::Key(48)]);
            assert_eq!(step(&mut h, vec![]), [Ask::Key(48)], "held");
            assert_eq!(step(&mut h, vec![Event::PointerMoved(black(0))]), [Ask::Key(49)], "dragged to C sharp");
            assert_eq!(step(&mut h, vec![Event::PointerMoved(white(28))]), [Ask::Key(96)], "dragged to the top C");
            assert_eq!(step(&mut h, vec![Event::PointerMoved(white(3) - vec2(0.0, 300.0))]), [], "off the keys");
            assert_eq!(step(&mut h, vec![Event::PointerMoved(white(1))]), [Ask::Key(50)], "and back");
            assert_eq!(step(&mut h, vec![button(white(1), false)]), []);
            assert_eq!(step(&mut h, vec![button(white(1), true)]), [Ask::Key(50)]);
            h.input_mut().focused = false;
            assert_eq!(step(&mut h, vec![Event::WindowFocused(false)]), [], "the window lost the focus");
        }
        // With no synth, and where a key pressed here would not sound, it only shows.
        for at in [alone(chosen(StageMode::Off)), Player { plays_here: false, ..chosen(StageMode::Chirp) }] {
            let mut h = harness(&at, size);
            h.event(Event::PointerMoved(white(0)));
            h.event(Event::PointerButton { pos: white(0), button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            h.run_steps(2);
            assert!(h.state().is_empty());
            assert!(h.get_by_label("Keyboard C3 to C7").accesskit_node().is_disabled());
        }
    }
}

/// The keys are bright only where a press on them plays, and a key held on the synth is as orange either
/// way. Seen failing with the brightness from the synth's being there alone: the keys of an agent's
/// CHIRP were white.
#[test]
fn keys_that_play_nothing_are_dimmed() {
    for size in SIZES {
        let keys = cells(size, false)[5];
        let fills = |at: &Player| -> Vec<Color32> {
            shapes(&Context::default(), at, size).into_iter().filter_map(|s| if let Shape::Rect(r) = s { Some(r) } else { None }).filter(|r| keys.contains_rect(r.rect) && r.rect.height() > 30.0).map(|r| r.fill).collect()
        };
        let bright = |at: &Player| fills(at).into_iter().filter(|c| *c == WHITE).count();
        assert_eq!(bright(&chosen(StageMode::Off)), 29);
        assert_eq!(bright(&chosen(StageMode::Chirp)), 29);
        let agents = Player { plays_here: false, ..chosen(StageMode::Chirp) };
        assert_eq!(bright(&agents), 0);
        assert_eq!(bright(&alone(chosen(StageMode::Off))), 0);
        let held = Player { held: vec![60], ..agents };
        assert!(fills(&held).contains(&KORG_ORANGE), "{:?}", fills(&held));
        let mut agent = once().into_iter().find(|(name, _)| *name == "agents_custom").unwrap().1;
        let count = |at: &Player| fills(at).into_iter().filter(|c| *c == KORG_ORANGE).count();
        assert_eq!(count(&agent), 8, "seven white keys and one black key sent across three panels");
        agent.held = vec![60]; // same key is also down on the instrument
        assert_eq!(count(&agent), 8);
        agent.custom_run.as_mut().unwrap().keys = Err(("KEYS MISSED", "incomplete"));
        assert_eq!(count(&agent), 1, "only the physical key remains known");
        let labels = print(&shapes(&Context::default(), &agent, size));
        assert!(labels.iter().any(|l| l.text == "KEYS MISSED"));
        assert!(!labels.iter().any(|l| l.text == "idle"));
        agent.custom_run.as_mut().unwrap().keys = Ok([0, 0, crate::app::rings::key_bits(&(48..=96).collect::<Vec<_>>())]);
        let labels = print(&shapes(&Context::default(), &agent, size));
        assert!(labels.iter().any(|l| l.text == "49 keys"));
    }
}

/// At laptop size the selector and RINGS order switch must still have separate legends.
#[test]
fn pulse_display_legends_and_simulator() {
    let size = vec2(1024.0, 660.0);
    let mut at = alone(chosen(StageMode::Off));
    assert_eq!(words::rows(&at)[0].text, "NO SYNTH");
    at.simulator = true;
    assert_eq!(words::rows(&at)[0].text, "OFFLINE");
    for mode in [StageMode::Sing, StageMode::Match] {
        let mut waiting = alone(chosen(mode));
        waiting.simulator = true;
        let restart = format!("{} starts when it is on", words::title(mode));
        let rows = words::rows(&waiting);
        assert_eq!(rows[0].text, "NO SYNTH");
        assert_eq!(rows[0].line, restart);
        waiting.view = View::Pulse;
        let lines = print(&shapes(&Context::default(), &waiting, size));
        assert!(lines.iter().any(|l| l.text.contains(&restart)));
    }
    at.setup = Some(set_up(1));
    for view in [View::Pulse, View::Rings] {
        at.view = view;
        let lines = print(&shapes(&Context::default(), &at, size));
        assert!(lines.iter().any(|l| l.text == "PULSE"));
        assert!(!lines.iter().any(|l| l.text.contains("NO SYNTH")));
        for (i, label) in lines.iter().enumerate() {
            for other in &lines[i+1..] {
                assert!(!label.ink.expand2(vec2(2.0, 0.5)).intersects(other.ink), "{} / {}", label.text, other.text);
            }
        }
    }
}

/// Draw the actual Pulse view in the space Stage supplies, with no engine or devices.
#[test]
fn pulse_rendering_and_controls_fit() {
    use crate::app::pulse;
    for size in [vec2(900.0, 600.0), vec2(1024.0, 660.0), vec2(1560.0, 980.0)] {
        for (mut pulse, evidence, expected) in pulse::examples() {
            let at = Player { view: View::Pulse, ..chosen(StageMode::Off) };
            let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).build_ui_state(
                move |ui, room: &mut Rect| {
                    let answer = page(ui, Rect::from_min_size(Pos2::ZERO, size), &at);
                    assert!(answer.asks.is_empty(), "{:?}", answer.asks);
                    *room = answer.place.unwrap().inner();
                    pulse.show(ui, *room, evidence.clone(), None);
                },
                Rect::NOTHING,
            );
            h.run_steps(3);
            let room = *h.state();
            let mut printed = Vec::new();
            for s in &h.output().shapes {
                let Shape::Text(t) = &s.shape else { continue };
                let r = t.visual_bounding_rect();
                if !room.intersects(r) || !r.is_positive() { continue; }
                let text = t.galley.text();
                let px = t.galley.job.sections[0].format.font_id.size;
                assert!(px >= LEAST, "{text} at {px}");
                assert!(room.contains_rect(r) && s.clip_rect.contains_rect(r), "{text} {r:?} in {room:?}");
                assert!(!t.galley.elided && !text.ends_with("..."), "cut short: {text}");
                for (other, bounds) in &printed {
                    assert!(!r.intersects(*bounds), "{text} {r:?} meets {other} {bounds:?}");
                }
                printed.push((text.to_owned(), r));
            }
            assert!(printed.iter().any(|(s, _)| s.contains(expected)), "{expected}: {printed:?}");
            // While a pulse is held the plan's knobs wait, and STOP is the one key.
            let held = h.query_by_label("STOP PULSE").is_some();
            let keys: &[&str] = if held { &["STOP PULSE"] } else { &["START PULSE", "NATURAL", "STEADY", "SPREAD", "SPREAD AMOUNT"] };
            for name in keys {
                let hit = h.get_by_label(name).rect();
                assert!(hit.width() >= 40.0 && hit.height() >= 32.0 && room.contains_rect(hit.expand(4.0)), "{name} {hit:?}");
                for (text, ink) in &printed {
                    assert!(!hit.expand(2.0).intersects(*ink) || hit.contains_rect(*ink), "{name} meets {text}");
                }
                assert!(keys.iter().filter(|other| *other != name).all(|o| !hit.expand(4.0).intersects(h.get_by_label(o).rect())));
            }
            if held { continue; }
            let mut labels = vec!["REFERENCE", "TRIM", "TEMPO", "PULSES / BEAT", "REFERENCE panel CENTER", "TRIM panel RIGHT", "TRIM SHARP"];
            if expected == "predicted" { labels.extend(["NEXT", "COPY", "READ"]); }
            let side = h.get_by_label("TRIM SHARP").rect().expand(4.0);
            for (text, ink) in &printed {
                assert!(text == "TRIM SHARP" || !side.intersects(*ink), "side control overlaps {text}");
            }
            let hits: Vec<_> = labels.iter().map(|name| h.get_by_label(name).rect()).collect();
            for (i, hit) in hits.iter().enumerate() {
                assert!(hit.width() >= 40.0 && hit.height() >= 32.0 && room.contains_rect(hit.expand(4.0)), "{hit:?}");
                assert!(hits[i+1..].iter().all(|r| !hit.expand(4.0).intersects(*r)));
                h.get_by_label(labels[i]).focus();
                h.run_steps(2);
                assert!(h.get_by_label(labels[i]).is_focused());
                assert!(h.output().shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(r)
                    if r.stroke.color == Color32::from_rgb(255, 220, 137) && r.rect.contains_rect(*hit)
                    && s.clip_rect.contains_rect(r.visual_bounding_rect()))));
            }
            if expected == "predicted" {
                h.get_by_label("READ").click();
                h.run_steps(3);
                h.get_by_label("No synth input · see Settings");
                h.get_by_label("TRIM SHARP").click();
                h.run_steps(3);
                h.get_by_label("TRIM FLAT");
                assert!(h.query_by_label("PLAN").is_none());
                h.get_by_label("TRIM FLAT").click();
                h.run_steps(3);
                h.get_by_label("READ").click();
                h.run_steps(3);
                h.get_by_label("PLAN").click();
                h.run_steps(3);
                let trim = h.get_by_label("TRIM").value();
                h.get_by_label("NEXT").click();
                h.run_steps(3);
                assert_ne!(trim, h.get_by_label("TRIM").value());
                for name in &labels[..4] {
                    let before = h.get_by_label(name).value();
                    h.get_by_label(name).focus();
                    h.run_steps(2);
                    h.key_press(eframe::egui::Key::ArrowUp);
                    h.run_steps(3);
                    assert_ne!(h.get_by_label(name).value(), before, "{name}");
                }
                h.get_by_label(labels[4]).click();
                h.run_steps(3);
                h.get_by_label("REFERENCE panel LEFT");
                h.get_by_label(labels[5]).click();
                h.run_steps(3);
                h.get_by_label("TRIM panel CENTER");
            }
        }
    }
}

/// While one of the app's own views is chosen the face's place comes back for it, within its cell.
#[test]
fn another_view_is_given_the_faces_place() {
    for size in SIZES {
        for view in View::ALL {
            let at = Player { view, ..chosen(StageMode::Sing) };
            let mut place = None;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
            Context::default().run_ui(input, |ui| place = page(ui, Rect::from_min_size(Pos2::ZERO, size), &at).place).drop_without_applying_deltas();
            assert_eq!(place.is_some(), view != View::Face);
            let cells = cells(size, false);
            let room = if view == View::Pulse { cells[1].union(cells[3]) } else { cells[3] };
            assert!(place.is_none_or(|p| room.contains_rect(p.rect)));
        }
    }
}

fn pair_sample(k: i32) -> f32 {
    let t = std::f64::consts::TAU * f64::from(k) / 16000.0;
    (0.2 * ((65.4 * t).sin() + 0.75 * (67.4 * t).sin())) as f32
}

/// This synthetic source is never inserted into the workstation hub.
fn buffered_pair() -> (std::sync::Arc<ps3300_audio::HubInput>, ps3300_audio::hub::Writer) {
    let (input, mut writer) = ps3300_audio::HubInput::synthetic("Synthetic pair", 1, 16000);
    let signal: Vec<_> = (0..80000).map(pair_sample).collect();
    writer.push(&signal);
    (input, writer)
}

#[test]
fn buffered_readout_is_separate_from_prediction() {
    for size in [vec2(900.0, 600.0), vec2(1024.0, 660.0)] {
        let (mut pulse, evidence, _) = crate::app::pulse::examples().remove(0);
        let (input, mut writer) = buffered_pair();
        let at = Player { view: View::Pulse, ..chosen(StageMode::Off) };
        // Keep the source running through layout and the asynchronous
        // read. A single callback before opening can already be stale.
        let clip = std::cell::Cell::new(false);
        let mut next = input.written() as i32;
        let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).build_ui(|ui| {
            let block: [f32; 160] = std::array::from_fn(|i| if clip.get() { 1.0 } else { pair_sample(next + i as i32) });
            next += block.len() as i32;
            writer.push(&block);
            let answer = page(ui, Rect::from_min_size(Pos2::ZERO, size), &at);
            assert!(answer.asks.is_empty());
            pulse.show(ui, answer.place.unwrap().inner(), evidence.clone(), Some(&input));
        });
        h.run_steps(2);
        h.get_by_label("READ").click();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while h.query_by_label_contains("Hz   input band").is_none() {
            assert!(h.query_by_label_contains("No recent audio").is_none(), "READ refused the stale fixture");
            assert!(h.query_by_label_contains("Input stale or closed").is_none(), "input stopped before the reading was ready");
            assert!(std::time::Instant::now() < until);
            h.run_steps(1);
        }
        for text in ["Confidence", "ended", "no correction", "CH 2   ·   Synthetic pair", "TARGET"] {
            h.get_by_label_contains(text);
        }
        assert!(h.query_by_label_contains("predicted").is_none());
        for s in &h.output().shapes {
            if let Shape::Text(t) = &s.shape {
                let r = t.visual_bounding_rect();
                if r.is_positive() {
                    assert!(s.clip_rect.contains_rect(r), "{}", t.galley.text());
                    assert!(!t.galley.text().ends_with("..."));
                }
            }
        }
        clip.set(true);
        h.run_steps(2);
        h.get_by_label("AGAIN").focus();
        h.run_steps(2);
        assert!(h.get_by_label("AGAIN").is_focused());
        h.key_press(eframe::egui::Key::Enter);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while h.query_by_label_contains("possible clipping").is_none() {
            assert!(std::time::Instant::now() < until);
            h.run_steps(1);
        }
        assert!(h.query_by_label_contains("Hz   input band").is_none());
        h.get_by_label("TEMPO").focus();
        h.run_steps(2);
        h.key_press(eframe::egui::Key::ArrowUp);
        h.run_steps(3);
        h.get_by_label_contains("predicted");
        assert!(h.query_by_label_contains("Hz   input band").is_none());
    }
}

/// Offscreen review only. Never writes into the reference snapshot directory.
#[test]
#[ignore = "manual visual review"]
fn render_stage_review() {
    use crate::app::pulse;
    let dir = std::env::temp_dir().join("stage-review");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, at) in every_picture() {
        let mut sizes = vec![("", SIZES[0]), ("_min", SIZES[1])];
        if ["1_patch_2_key", "2_vocoder_3_key_and_voice"].contains(&name.as_str()) {
            sizes.push(("_tall", vec2(1100.0, 900.0)));
        }
        for (suffix, size) in sizes {
            let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu().build_ui(|ui| {
                let answer = page(ui, Rect::from_min_size(Pos2::ZERO, size), &at);
                assert!(answer.place.is_none());
            });
            h.run_steps(3);
            h.render().unwrap().save(dir.join(format!("play_{name}{suffix}.png"))).unwrap();
        }
    }
    for size in [vec2(900.0, 600.0), vec2(1024.0, 660.0)] {
        for (i, (mut pulse, evidence, _)) in pulse::examples().into_iter().enumerate() {
            let at = Player { view: View::Pulse, ..chosen(StageMode::Off) };
            let (input, mut writer) = buffered_pair();
            let mut h = Harness::builder().with_size(size).with_pixels_per_point(1.0).wgpu().build_ui(|ui| {
                let answer = page(ui, Rect::from_min_size(Pos2::ZERO, size), &at);
                pulse.show(ui, answer.place.unwrap().inner(), evidence.clone(), Some(&input));
            });
            h.run_steps(3);
            h.render().unwrap().save(dir.join(format!("pulse-{}-{i}.png", size.x))).unwrap();
            if i == 0 {
                writer.push(&[0.0]);
                h.get_by_label("READ").click();
                h.run_steps(3);
                h.remove_cursor();
                let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while h.query_by_label_contains("Hz   input band").is_none() {
                    assert!(std::time::Instant::now() < until);
                    h.run_steps(1);
                }
                h.render().unwrap().save(dir.join(format!("pulse-{}-read.png", size.x))).unwrap();
            }
        }
    }
}
