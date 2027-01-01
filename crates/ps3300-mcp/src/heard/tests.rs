//! A synth that keeps what it is sent, and an input that sounds as its notes say. No device opens.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use ps3300_audio::AudioHub;
use ps3300_audio::call::{CallConfig, CallDevices, CallOutput, OutputDevice};
use ps3300_core::PresetLibrary;
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage, WireLayout};
use serde_json::{Value, json};

use super::*;
use crate::governor::Limits;
use crate::jobs::JobState;

const SR: u32 = 16_000;
const DEVICE: &str = "microAUDIO 722";

/// How loud a panel is: which one, how long ago its key went down and, once it is up, came up, ms.
type Voice = dyn Fn(usize, f64, Option<f64>) -> f64 + Send;

struct Rig {
    server: Ps3300McpServer,
    engine: Arc<Engine>,
    synth: FakeSynth,
    hub: Arc<AudioHub>,
    /// While it is up nothing arrives on the input.
    mute: Arc<AtomicBool>,
    over: Arc<AtomicBool>,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
        self.engine.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// All three panels on at 100 of 127.
fn sound() -> HardwarePatch {
    let mut p = HardwarePatch::default();
    for i in 0..3 {
        p.set(CcTarget::Mixer, mixer::CH_ON[i], 127);
        p.set(CcTarget::Mixer, mixer::CH_VOLUME[i], 100);
        p.set(CcTarget::Panel(i as u8), panel::EM_ATTACK, 0);
    }
    p
}

/// Feed `writer` with what `voice` makes of the synth's notes, over a hiss of that amplitude.
fn sing(mut writer: ps3300_audio::hub::Writer, synth: FakeSynth, hiss: f32, voice: Box<Voice>, mute: Arc<AtomicBool>, over: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
        let (start, mut pushed, mut read) = (Instant::now(), 0usize, 0usize);
        let mut keys: [Option<(Instant, Option<Instant>)>; 3] = [None; 3];
        while !over.load(Ordering::SeqCst) {
            let new = synth.received_since(read);
            read += new.len();
            for m in &new {
                let (kind, p) = (m[0] & 0xF0, usize::from(m[0] & 0x0F));
                if p > 2 || m.len() < 3 {
                    continue;
                }
                match kind {
                    0x90 if m[2] > 0 => keys[p] = Some((Instant::now(), None)),
                    0x80 | 0x90 => {
                        if let Some((_, up @ None)) = &mut keys[p] {
                            *up = Some(Instant::now());
                        }
                    }
                    _ => {}
                }
            }
            let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as usize;
            while pushed < due {
                let loud: f64 = keys.iter().enumerate().filter_map(|(p, k)| k.map(|(d, u)| voice(p, ms(d), u.map(ms)))).sum();
                let chunk: Vec<f32> = (pushed..pushed + 80)
                    .map(|n| {
                        let tone = (std::f64::consts::TAU * 440.0 * n as f64 / f64::from(SR)).sin();
                        let hiss = if n % 2 == 0 { hiss } else { -hiss };
                        ((loud * tone) as f32 + hiss).clamp(-1.0, 1.0)
                    })
                    .collect();
                if !mute.load(Ordering::SeqCst) {
                    writer.push(&chunk);
                }
                pushed += 80;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
}

fn rig_on(patch: &HardwarePatch, hiss: f32, layout: WireLayout, limits: Limits, voice: Box<Voice>) -> Rig {
    let dir = ps3300_core::test_dir::fresh("heard");
    let image = ProgramImage::from_patch(patch);
    // The probe tells the modes apart by the panels' answers, and this one answers as three.
    let synth = if layout.multi_channel { FakeSynth::with_panel_response(image) } else { FakeSynth::new() };
    let config = EngineConfig { midi_enabled: false, adopt_edit_buffer: true, layout, fake_synth: Some(synth.clone()), ..Default::default() };
    let engine = Engine::start(config);
    if layout.multi_channel {
        let until = Instant::now() + Duration::from_secs(20);
        while !(engine.status().mode_detected && engine.has_edit_buffer() && engine.live_patch() == *patch) {
            assert!(Instant::now() < until, "the synth was read: {:?}", engine.status());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let (input, writer) = HubInput::synthetic(DEVICE, 0, SR);
    let hub = Arc::new(AudioHub::new());
    hub.insert(Role::Synth, input);
    let (mute, over) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    sing(writer, synth.clone(), hiss, voice, mute.clone(), over.clone());
    let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(dir.join("presets")), hub.clone())
        .with_sessions(crate::session_tools::Sessions::default().with_root(dir.join("sessions")))
        .with_governor(limits);
    std::thread::sleep(Duration::from_millis(50));
    Rig { server, engine, synth, hub, mute, over, dir }
}

fn rig(patch: &HardwarePatch, voice: impl Fn(usize, f64, Option<f64>) -> f64 + Send + 'static) -> Rig {
    rig_on(patch, 1e-4, WireLayout::default(), Limits::default(), Box::new(voice))
}

/// `loud` for as long as the key is down.
fn organ(loud: [f64; 3]) -> impl Fn(usize, f64, Option<f64>) -> f64 + Send {
    move |p, _, up| if up.is_none() { loud[p] } else { 0.0 }
}

const GOOD: f64 = 0.1;
/// About 15 dB over the hiss.
const LOW: f64 = 8e-4;

impl Rig {
    async fn check(&self) -> Heard {
        Check::prepare(&self.server.window_session()).unwrap().run().await.unwrap()
    }

    /// The channels that got a note on.
    fn struck(&self) -> Vec<u8> {
        self.synth.received().iter().filter(|m| m[0] & 0xF0 == 0x90 && m[2] > 0).map(|m| m[0] & 0x0F).collect()
    }
}

fn tail(h: &Heard) -> Vec<String> {
    h.says()[1..].to_vec()
}

/// Seen failing with the mixer's switch taken for on: the text says "the reason is in its own sound".
#[tokio::test(flavor = "multi_thread")]
async fn the_check_says_what_came_back_from_each_panel() {
    let mut patch = sound();
    patch.set(CcTarget::Mixer, mixer::CH_ON[2], 0);
    let r = rig(&patch, organ([GOOD, GOOD, 0.0]));
    let h = r.check().await;
    assert_eq!(h.says()[0], format!("Checked at {}.", wall_clock(h.at_unix_ms)));
    assert_eq!(tail(&h), ["LEFT: heard.", "CENTER: heard.", "RIGHT: switched off."], "{h:?}");
    assert_eq!(
        h.advice(),
        [
            IT_HEARS,
            "RIGHT is switched off in the synth's SIGNAL MIXER, so it makes no sound. To hear it, turn on the SIGNAL SWITCH of channel 3, on the \
             synth or in this window."
        ]
    );
    assert_eq!(r.struck(), [0, 1, 2]);
    assert_eq!(r.server.last_heard().map(|k| k.at_unix_ms), Some(h.at_unix_ms), "it is kept for the pages");
}

/// Seen failing with the mixer asked only for a panel that gave nothing: "gain knob" is in the text.
#[tokio::test(flavor = "multi_thread")]
async fn a_switched_off_panel_that_leaks_is_never_told_to_turn_up_the_gain() {
    let mut patch = sound();
    patch.set(CcTarget::Mixer, mixer::CH_ON[2], 0);
    let r = rig(&patch, organ([GOOD, GOOD, LOW]));
    let h = r.check().await;
    assert_eq!(h.panels[2].came, Came::Faint, "{h:?}");
    assert_eq!(tail(&h)[2], "RIGHT: switched off.");
    let all = h.advice().join(" ");
    assert!(!all.contains("gain knob") && all.contains("SIGNAL SWITCH of channel 3"), "{all}");
}

/// Seen failing with `loudest_dbfs` as the level: LEFT reads heard.
#[tokio::test(flavor = "multi_thread")]
async fn one_click_is_not_a_panel() {
    let r = rig(&sound(), |p, down, up| match (p, up) {
        (0, _) if (300.0..330.0).contains(&down) => GOOD,
        (0, _) => 0.0,
        (_, up) => if up.is_none() { GOOD } else { 0.0 },
    });
    let h = r.check().await;
    assert_eq!(tail(&h), ["LEFT: not heard.", "CENTER: heard.", "RIGHT: heard."], "{h:?}");
}

/// Seen failing with the test for zeros off: both say the same.
#[tokio::test(flavor = "multi_thread")]
async fn exact_zeros_are_told_from_a_quiet_input() {
    let quiet = rig(&sound(), organ([0.0; 3]));
    let dead = rig_on(&sound(), 0.0, WireLayout::default(), Limits::default(), Box::new(organ([0.0; 3])));
    let (quiet, dead) = tokio::join!(quiet.check(), dead.check());
    for h in [&quiet, &dead] {
        assert_eq!(tail(h), ["LEFT: not heard.", "CENTER: not heard.", "RIGHT: not heard."]);
    }
    assert!(quiet.advice()[2].contains("TOTAL VOLUME") && !quiet.exact_silence, "{:?}", quiet.advice());
    assert!(dead.advice()[0].contains("complete silence") && dead.advice()[0].contains("Microphone"), "{:?}", dead.advice());
}

/// Seen failing with the wait after a note cut to its 0.5 s: CENTER "cannot tell".
#[tokio::test(flavor = "multi_thread")]
async fn the_next_panel_waits_for_the_last_one_to_die() {
    let r = rig(&sound(), |p, _, up| match (p, up) {
        (0, Some(up)) if up > 1200.0 => 0.0,
        (0, _) => GOOD,
        (1, _) => 0.0,
        (_, up) => if up.is_none() { GOOD } else { 0.0 },
    });
    let h = r.check().await;
    assert_eq!(tail(&h), ["LEFT: heard.", "CENTER: not heard.", "RIGHT: heard."], "{h:?}");
}

/// Seen failing with the silence of the start in place of the one before the note: CENTER "heard".
#[tokio::test(flavor = "multi_thread")]
async fn a_ring_past_the_wait_says_it_cannot_tell() {
    let r = rig(&sound(), |p, _, up| match (p, up) {
        (0, Some(up)) if up > 4000.0 => 0.0,
        (0, _) => GOOD,
        (1, _) => 0.0,
        (_, up) => if up.is_none() { GOOD } else { 0.0 },
    });
    let h = r.check().await;
    assert_eq!(tail(&h)[1], "CENTER: cannot tell. LEFT was still sounding when it was played.", "{h:?}");
    assert!(h.advice().iter().any(|l| l.starts_with("CENTER could not be told apart")), "{:?}", h.advice());
}

/// A sound that swells the whole note, 40 dB a second, and one that wobbles.
#[tokio::test(flavor = "multi_thread")]
async fn a_swell_is_said_and_a_wobble_is_not_one() {
    let r = rig(&sound(), |p, down, up| {
        if up.is_some() {
            return 0.0;
        }
        match p {
            0 => 1e-4 * 10f64.powf(down / 1000.0 * 2.0),
            1 => GOOD * (1.0 + 0.8 * (std::f64::consts::TAU * down / 350.0).sin()),
            _ => GOOD,
        }
    });
    let h = r.check().await;
    assert_eq!([h.panels[0].came, h.panels[1].came], [Came::StillGrowing, Came::Heard], "{h:?}");
}

/// Everything the synth got is a note, and the person's sound, their undo and Call are as before.
/// Seen failing with one volume sent in `run`: a control message is there.
#[tokio::test(flavor = "multi_thread")]
async fn the_check_changes_nothing_on_the_synth() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let before = r.synth.received().len();
    let state = |r: &Rig| (r.engine.live_patch(), r.engine.read(|s| (s.history.len(), s.limiter)), r.hub.call_private(), r.synth.edit_buffer(), r.engine.panic_count());
    let was = state(&r);
    let h = r.check().await;
    assert_eq!(h.advice(), [IT_HEARS], "{h:?}");
    let until = Instant::now() + Duration::from_secs(5);
    while r.synth.received_since(before).len() < 6 && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sent = r.synth.received_since(before);
    assert!(sent.iter().all(|m| matches!(m[0] & 0xF0, 0x80 | 0x90)), "{sent:?}");
    assert_eq!(sent.len(), 6, "three keys down and up: {sent:?}");
    assert!(state(&r) == was);
}

async fn measure(s: &Ps3300McpServer, args: Value) -> Result<Value, String> {
    let r = s.call_edit_tool("measure", args).await.unwrap();
    let text = r.content.iter().filter_map(|c| c.as_text().map(|t| t.text.clone())).collect::<String>();
    if r.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
}

/// An assistant that has the synth runs the same check, is charged one take and keeps control; the
/// window's own is charged nothing and a budget that is spent does not stop it. Seen failing with a
/// new session made in `prepare` (refused, held by itself) and with the window's check made on an
/// agent's session (charged).
#[tokio::test(flavor = "multi_thread")]
async fn the_tools_check_is_charged_and_the_windows_is_not() {
    let limits = Limits { takes: 1, ..Limits::default() };
    let r = rig_on(&sound(), 1e-4, WireLayout::default(), limits, Box::new(organ([GOOD; 3])));
    let agent = r.server.new_session();
    agent.principal().claim(true, Duration::ZERO).unwrap();
    let answer = measure(&agent, json!({ "check": true })).await.unwrap();
    assert_eq!(answer["look_at"], json!([IT_HEARS]));
    assert_eq!(answer["heard"]["panels"][1]["came"], "heard");
    assert!(answer["says"][0].as_str().unwrap().contains("checked at"), "{answer}");
    assert_eq!(agent.governor_takes_left(SOUND), 0, "one take is charged");
    assert!(r.engine.control_status().lease.is_some_and(|l| l.holder == agent.session_label()), "it still has control");
    assert!(measure(&agent, json!({ "check": true })).await.is_err(), "the budget is spent for an assistant");
    r.engine.window_took_control("a test");
    let h = r.check().await;
    assert_eq!((h.advice(), h.by.as_str()), (vec![IT_HEARS.to_string()], "you"), "{h:?}");
}

/// While the window's own check runs, an assistant's play is refused and it holds no lease.
#[tokio::test(flavor = "multi_thread")]
async fn an_assistant_waits_while_the_windows_check_runs() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let check = Check::prepare(&r.server.window_session()).unwrap();
    let run = tokio::spawn(check.run());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let agent = r.server.new_session();
    let no = agent.admit(Use::Play(Duration::from_secs(1))).unwrap_err();
    assert!(no.contains("recording a take from the window"), "{no}");
    assert!(r.engine.control_status().lease.is_none());
    assert_eq!(run.await.unwrap().unwrap().ended, None);
}

/// Seen failing with three notes whatever the mode: [0, 0, 0] struck.
#[tokio::test(flavor = "multi_thread")]
async fn single_channel_plays_one_note_and_names_no_panel() {
    let one = WireLayout { global_channel: 0, multi_channel: false };
    let r = rig_on(&HardwarePatch::default(), 1e-4, one, Limits::default(), Box::new(organ([GOOD, 0.0, 0.0])));
    r.engine.write(|s| drop(s.edit("the test's sound", |p| *p = sound())));
    // This synth's mode cannot be probed, so the press's own look at it is left out.
    let stopper = Stopper { why: Arc::default(), note: HeldNote::new(&r.engine), progress: Arc::default() };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let h = Check { server: r.server.window_session(), stopper }.run().await.unwrap();
    assert_eq!(r.struck(), [0]);
    assert_eq!(tail(&h), ["The synth: heard."], "{h:?}");
    assert!(h.advice()[0].contains("cannot tell which panel"), "{:?}", h.advice());
}

fn panel_heard(p: u8, came: Came) -> PanelHeard {
    PanelHeard {
        panel: Some(p),
        switched_on: true,
        volume_percent: 79,
        rise_s: 0.01,
        held_to_percent: None,
        before_dbfs: -72.0,
        level_dbfs: -25.0,
        peak_dbfs: -20.0,
        came,
    }
}

fn result(came: [Came; 3], edit: impl FnOnce(&mut Heard)) -> Heard {
    let mut h = Heard {
        at_unix_ms: 0,
        by: "you".into(),
        device: DEVICE.into(),
        channel: 1,
        sample_rate: 192_000,
        before_dbfs: -72.0,
        modes_may_differ: false,
        all_at_once: false,
        panels: (0..3).map(|p| panel_heard(p, came[usize::from(p)])).collect(),
        exact_silence: false,
        ended: None,
        input: std::sync::Weak::new(),
    };
    edit(&mut h);
    h
}

/// Each row is seen failing with its branch cut: its words are missing.
#[test]
fn each_reading_gets_its_own_words() {
    use Came::{Faint, Heard as Good, Nothing, StillGrowing, TooLoud};
    let set = |f: fn(&mut Heard)| f;
    let rows: [(&str, Heard, &str); 14] = [
        ("faint", result([Good, Faint, Good], |_| {}), "CENTER: heard, but very quiet."),
        ("what to do for faint", result([Good, Faint, Good], |_| {}), "Turn up the gain knob for input 1 on microAUDIO 722, the box the synth's cable goes into"),
        ("a low volume", result([Good, Faint, Good], set(|h| h.panels[1].volume_percent = 4)), "CENTER is at 4 percent in the SIGNAL MIXER."),
        ("the speaker saver", result([Faint, Good, Good], set(|h| h.panels[0].held_to_percent = Some(79))), "The speaker saver holds LEFT at 79 percent"),
        ("too loud", result([TooLoud, Good, Good], |_| {}), "LEFT: too loud for the input. Turn down the gain knob for input 1 on microAUDIO 722."),
        ("still growing", result([StillGrowing, Good, Good], |_| {}), "LEFT: heard. It was still getting louder when the note ended"),
        ("volume at zero", result([Good, Good, Nothing], set(|h| h.panels[2].volume_percent = 0)), "RIGHT has its volume at zero in the SIGNAL MIXER."),
        ("all off", result([Nothing; 3], set(|h| h.panels.iter_mut().for_each(|p| p.switched_on = false))), "The cable was not tested."),
        ("a slow attack", result([Nothing, Good, Good], set(|h| h.panels[0].rise_s = 3.2)), "LEFT starts slowly: it takes about 3 seconds to rise"),
        ("one silent panel", result([Nothing, Good, Good], |_| {}), "because CENTER was heard. LEFT is on at 79 percent, so the reason is in its own sound."),
        ("two silent panels", result([Nothing, Good, Nothing], |_| {}), "LEFT is on at 79 percent, and RIGHT is on at 79 percent, so the reason is in their own sounds."),
        ("the modes", result([Good; 3], set(|h| h.modes_may_differ = true)), "different MIDI modes"),
        ("all heard", result([Good; 3], |_| {}), IT_HEARS),
        ("ended", result([Good; 3], set(|h| {
            h.panels.truncate(1);
            h.ended = Some("A key was pressed.".into());
        })), "Stopped. CENTER and RIGHT were not checked. A key was pressed."),
    ];
    let mut missing = Vec::new();
    for (what, h, says) in rows {
        let all = h.says().into_iter().chain(h.advice()).collect::<Vec<_>>().join(" ");
        if !all.contains(says) {
            missing.push(what);
        }
        for (word, sign) in [("a dash", '\u{2014}'), ("a dash", '\u{2013}'), ("a gap to fill", '{')] {
            assert!(!all.contains(sign), "{what} has {word}: {all}");
        }
    }
    assert!(missing.is_empty(), "no words for {missing:?}");
    let slow = result([Nothing, Good, Good], |h| h.panels[0].rise_s = 3.2).advice().join(" ");
    assert!(!slow.contains("press another PROG"), "a reason that is known is given alone: {slow}");
}

/// The page on `measure` has every kind of line `says` can hold, and how many there are when the panels
/// play as one. Seen failing with the page as it was: "has one line", and most of the lines not in it.
#[test]
fn the_page_on_measure_has_every_line_of_says() {
    let page = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tools/measuring.md")).unwrap();
    let page = page.split("### Check that the synth is heard").nth(1).unwrap().split("\n### ").next().unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
    let one = |came| result([came; 3], |h| {
        h.all_at_once = true;
        h.panels.truncate(1);
        h.panels[0].panel = None;
    });
    assert_eq!(one(Came::Heard).says(), [format!("Checked at {}.", wall_clock(0)), "The synth: heard.".into()]);
    assert_eq!(result([Came::Heard; 3], |_| {}).says().len(), 4);
    let mut wrong = Vec::new();
    for (words, has) in [("has two lines", true), ("has one line", false), ("begins with when it was", true)] {
        if page.contains(words) != has {
            wrong.push(format!("{words:?}, {has}"));
        }
    }
    for (came, line, on_page) in [
        (Came::Heard, "heard.", "heard"),
        (Came::Faint, "heard, but very quiet.", "heard but very quiet"),
        (Came::Nothing, "not heard.", "not heard"),
        (Came::TooLoud, "too loud for the input.", "too loud for the input"),
        (Came::StillGrowing, "It was still getting louder", "still getting louder"),
        (Came::StillRinging, "cannot tell.", "cannot tell"),
    ] {
        let said = &result([Came::Heard, came, Came::Heard], |_| {}).says()[2];
        assert!(said.contains(line), "{said}");
        if !page.contains(on_page) {
            wrong.push(on_page.into());
        }
    }
    for (said, on_page) in [
        (result([Came::Heard; 3], |h| h.panels[1].switched_on = false).says()[2].clone(), "switched off"),
        (result([Came::Heard; 3], |h| h.ended = Some("PANIC was pressed.".into())).says()[4].clone(), "Stopped"),
    ] {
        assert!(said.contains(on_page), "{said}");
        if !page.contains(on_page) {
            wrong.push(on_page.into());
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

/// Seen failing with the second cause cut.
#[test]
fn silence_from_every_panel_names_cable_total_volume_and_input() {
    let said = result([Came::Nothing; 3], |_| {}).advice();
    let starts = ["The app played the notes but heard none.", "1. The cable", "2. TOTAL VOLUME", "3. The input"];
    assert!(said.len() == 4 && said.iter().zip(starts).all(|(s, with)| s.starts_with(with)), "{said:?}");
    assert!(!said.concat().contains("speaker saver"));
}

#[test]
fn a_page_says_the_level_in_one_sentence() {
    use Came::{Heard as Good, Nothing};
    let at = wall_clock(0);
    for (h, says) in [
        (result([Good; 3], |_| {}), format!("At {at} all three came back at a good level.")),
        (result([Good, Good, Nothing], |_| {}), format!("At {at} LEFT and CENTER came back at a good level, RIGHT not at all.")),
        (result([Nothing; 3], |_| {}), format!("At {at} nothing came back.")),
        (result([Nothing, Good, Good], |_| {}), format!("At {at} CENTER and RIGHT came back at a good level, LEFT not at all.")),
        (
            result([Good, Nothing, Nothing], |h| h.panels[1].switched_on = false),
            format!("At {at} LEFT came back at a good level, RIGHT not at all. CENTER is switched off."),
        ),
        (
            result([Nothing, Good, Nothing], |h| {
                h.panels[0].switched_on = false;
                h.panels[2].volume_percent = 0;
            }),
            format!("At {at} CENTER came back at a good level. LEFT is switched off. RIGHT has its volume at zero."),
        ),
        (
            result([Nothing; 3], |h| h.panels[..2].iter_mut().for_each(|p| p.switched_on = false)),
            format!("At {at} nothing came back. LEFT and CENTER are switched off."),
        ),
        (
            result([Nothing; 3], |h| h.panels.iter_mut().for_each(|p| p.volume_percent = 0)),
            format!("At {at} every panel was switched off or at zero."),
        ),
    ] {
        assert_eq!(h.in_short(), says);
    }
}

/// The panels that are on were all heard, so the app hears the synth, and that is said before the panel
/// that is off. Seen failing with it said for three panels only.
#[test]
fn the_app_hears_the_synth_with_a_panel_off() {
    use Came::{Faint, Heard as Good, Nothing};
    let off = |h: &mut Heard| h.panels[2].switched_on = false;
    let said = result([Good, Good, Nothing], off).advice();
    assert!(said.len() == 2 && said[0] == IT_HEARS && said[1].starts_with("RIGHT is switched off"), "{said:?}");
    let said = result([Good, Good, Nothing], |h| h.panels[2].volume_percent = 0).advice();
    assert!(said.len() == 2 && said[0] == IT_HEARS && said[1].starts_with("RIGHT has its volume at zero"), "{said:?}");
    assert!(!result([Good, Faint, Nothing], off).advice().contains(&IT_HEARS.to_string()));
}

fn call(hub: &Arc<AudioHub>) {
    let devices = CallDevices {
        list: Box::new(|| vec![OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
        open: Box::new(|name, synth, voice, levels| Ok(CallOutput::synthetic(name, synth, voice, levels))),
        watch: false,
        installed: || true,
        default: || None,
    };
    hub.start_call(&CallConfig { device: Some("PS-3300 Call".into()), voice_mix: 0.0, level: 1.0 }, Arc::new(devices)).unwrap();
    hub.set_call_private(false);
}

fn slow_movement() -> ps3300_core::trajectory::TrajectorySpec {
    serde_json::from_value(json!({ "name": "a sweep", "duration_ms": 5000, "keyframes": [{ "time_norm": 1.0, "patch": { "panel_1": { "cutoff": 0.9 } } }] })).unwrap()
}

/// What the runner says of a mode as it starts, or of a saved `sentence`.
fn mode(from_window: bool, sentence: bool) -> ps3300_midi::PolicyStatus {
    let phrase = sentence.then(|| ps3300_core::phrase::LivePhrase {
        name: "Black cat".into(),
        says: String::new(),
        playing: true,
        waits_for_the_lift: false,
        ends: None,
        key: None,
        progress: 0.0,
        controls: Default::default(),
        phrases: 1,
        late_ticks: 0,
        frames_passed_over: 0,
        turned: Vec::new(),
        in_tune: false,
        timing: Default::default(),
    });
    ps3300_midi::PolicyStatus {
        name: "chirp".into(),
        guard_job: None,
        started_ms: unix_ms(),
        duration_ms: None,
        pipeline_median_ms: None,
        pipeline_p95_ms: None,
        latency_samples: 0,
        estimate_voice_to_synth_ms: None,
        ccs_sent: 0,
        from_window,
        echo: None,
        sing_key_found: None,
        sing_beat: None,
        voice_trim_db: None,
        voice_over_gate_db: None,
        voice_spread: None,
        keys_wait_for_voice: false,
        panels_off: None,
        phrase,
    }
}

fn long_file() -> ps3300_core::trajectory::NoteSequence {
    let note = ps3300_core::trajectory::TimedNote { start_ms: 0, hold_ms: 4000, note: 84, velocity: 100, panel: Some(0) };
    ps3300_core::trajectory::NoteSequence { name: "one note".into(), notes: vec![note], controls: vec![] }
}

/// The page's own sentence for each, and nothing plays. Each is seen failing with its row in
/// `prepare` off. A job and a direct recording are refused by `admit` too, so there the sentence is
/// what fails.
///
/// Notes leave on the engine's thread, so the MIDI file's own may go before `prepare` or after it, and only the
/// check's key counts as its playing. A note sent behind the check shows that one of its own would have left.
/// Seen failing with every note counted and 50 ms between the count and `prepare`, and with a refusal that
/// strikes the key.
#[tokio::test(flavor = "multi_thread")]
async fn each_state_that_stops_the_check_is_said_and_nothing_plays() {
    /// No row plays this one.
    const LAST: u8 = 72;
    type Set = fn(&Rig);
    let rows: [(&str, Set); 13] = [
        ("A mode on Stage is playing", |r| r.engine.set_policy_status(Some(mode(true, false)))),
        ("An assistant's sound is playing", |r| r.engine.set_policy_status(Some(mode(false, false)))),
        ("A saved sentence is playing", |r| r.engine.set_policy_status(Some(mode(true, true)))),
        ("no input to listen on", |r| r.hub.close(Role::Synth)),
        ("microAUDIO 722 is chosen, but no sound comes from it", |r| {
            r.mute.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1500));
        }),
        ("looks like a microphone", |r| {
            let (input, mut w) = HubInput::synthetic("Desk Microphone", 0, SR);
            w.push(&[0.0; 800]);
            r.hub.insert(Role::Synth, input);
        }),
        ("People on a call would hear", |r| call(&r.hub)),
        ("A key is held down", |r| {
            r.synth.play_key(64, true);
            std::thread::sleep(Duration::from_millis(100));
        }),
        ("A movement is playing", |r| drop(r.engine.play_trajectory(&slow_movement()).unwrap())),
        ("A MIDI file is playing", |r| drop(r.engine.play_sequence(long_file(), 0).unwrap())),
        ("busy with a job (hold beating drone)", |r| {
            let never = Box::pin(std::future::pending());
            r.server.window_session().launch_window_job("hold_beating_drone", Duration::from_secs(60), never, None).unwrap();
        }),
        ("busy with a recording", |r| std::mem::forget(r.server.window_session().admit(Use::Record(Duration::from_secs(1))).unwrap())),
        ("busy with recording a loop", |r| {
            crate::loop_tools::quiet_looper(&r.hub).press(Instant::now()).unwrap();
        }),
    ];
    let mut wrong = Vec::new();
    for (says, set) in rows {
        let r = rig(&sound(), organ([GOOD; 3]));
        set(&r);
        match Check::prepare(&r.server.window_session()) {
            Ok(_) => wrong.push(format!("{says}: it may start")),
            Err(no) if !no.why.contains(says) || no.mute_call != says.starts_with("People") => wrong.push(format!("{says}: {no:?}")),
            Err(_) => {}
        }
        let strikes = |key: u8| r.synth.received().iter().filter(|m| m[0] & 0xF0 == 0x90 && m[1] == key && m[2] > 0).count();
        r.engine.audition_on(&[LAST], 100, 100, Some(0));
        let until = Instant::now() + Duration::from_secs(20);
        while strikes(LAST) == 0 {
            assert!(Instant::now() < until, "{says}: the note behind the check never left");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(strikes(KEY), 0, "{says}: the check played");
        assert!(r.server.last_heard().is_none());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A synth that is not there, and one that was not read.
#[test]
fn without_the_synth_it_says_what_to_look_at() {
    let bare = |fake| {
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: fake, ..Default::default() });
        let server = Ps3300McpServer::with_hub(None, engine.clone(), PresetLibrary::new(std::env::temp_dir()), Arc::new(AudioHub::new()));
        let no = Check::prepare(&server.window_session()).err().unwrap();
        engine.shutdown();
        no.why
    };
    assert!(bare(None).contains("has not found the PS-3300"));
    assert!(bare(Some(FakeSynth::new())).contains("has not read the synth yet"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sound_already_there_is_waited_for_and_then_said() {
    let r = rig_on(&sound(), 0.05, WireLayout::default(), Limits::default(), Box::new(organ([GOOD; 3])));
    let no = Check::prepare(&r.server.window_session()).unwrap().run().await.unwrap_err();
    assert!(no.why.contains("Something is already sounding on microAUDIO 722, input 1"), "{}", no.why);
    // Hum and hiss never end by themselves, so waiting cannot be all there is to do.
    for to_do in ["wait until it is quiet", "hum or hiss", "gain knob for input 1", "cable"] {
        assert!(no.why.contains(to_do), "{to_do}: {}", no.why);
    }
    assert!(r.struck().is_empty());
}

/// The list at the head of `heard.rs` has a line for each way `may_go_on` ends a check, and a new way
/// has to be given one here. Seen failing with the line on Call left out.
#[test]
fn the_list_of_what_ends_a_check_is_whole() {
    let src = include_str!("../heard.rs");
    let list: String = src.lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim()).collect::<Vec<_>>().join(" ");
    let body = src.split("fn may_go_on(").nth(1).unwrap().split("\n    }\n").next().unwrap();
    // The start of each end's own words, and the start of its line in the list.
    let ends = [
        ("why.clone()", "- Stop, a use of the window, or its PANIC"),
        ("used_in_the_window(", "- Stop, a use of the window, or its PANIC"),
        ("\"Another assistant took", "- another assistant that takes the synth"),
        ("\"The synth was disconnected", "- the synth lost"),
        ("\"PANIC was pressed", "- a PANIC from anywhere else"),
        ("\"It was cancelled", "`cancel_job` for a check run as a job"),
        ("\"The synth's input was changed", "- the input lost or changed"),
        ("format!(\"The input {} stopped", "- the input lost or changed"),
        ("\"Call was opened", "- Call opened"),
        ("\"A key was pressed", "- a key pressed or a knob turned"),
        ("\"Other notes were played", "- other notes held for a fixed time"),
        ("\"A MIDI file started", "- a MIDI file, a movement or a mode"),
        ("\"A movement started", "- a MIDI file, a movement or a mode"),
        ("\"A mode started", "- a MIDI file, a movement or a mode"),
        ("\"A knob was turned", "- a key pressed or a knob turned"),
    ];
    let mut seen = 0;
    for (at, _) in body.match_indices("return Err(") {
        let said = &body[at + "return Err(".len()..];
        let (_, line) = ends.iter().find(|(words, _)| said.starts_with(words)).unwrap_or_else(|| panic!("no line for {}", said.lines().next().unwrap()));
        assert!(list.contains(line), "the list leaves out: {line}");
        seen += 1;
    }
    assert_eq!(seen, ends.len(), "every end was looked at");
}

/// Run the check until CENTER has sounded for 0.3 s, make `event` happen, and give what came of it
/// and how long it took.
async fn ended_by(r: &Rig, server: &Ps3300McpServer, event: impl FnOnce(&Stopper)) -> Heard {
    let check = Check::prepare(server).unwrap();
    let stopper = check.stopper();
    let run = tokio::spawn(check.run());
    let until = Instant::now() + Duration::from_secs(20);
    while stopper.playing() != Some("CENTER") {
        assert!(Instant::now() < until && !run.is_finished(), "CENTER plays");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let at = Instant::now();
    event(&stopper);
    let h = run.await.unwrap().unwrap();
    let took = at.elapsed();
    // CENTER had 1.2 s of its hold left.
    assert!(took < Duration::from_millis(400), "it took {took:?}: {h:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(r.struck().iter().filter(|c| **c == 2).count(), 0, "RIGHT is not played");
    let up = r.synth.received().iter().any(|m| m[0] == 0x81 && m[1] == KEY || m[0] == 0x91 && m[1] == KEY && m[2] == 0 || m[0] == 0xB1 && m[1] == 123);
    assert!(up, "CENTER's note was let go");
    assert!(r.server.last_heard().is_none(), "an ended check is not the last one heard");
    h
}

fn why(h: &Heard) -> &str {
    h.ended.as_deref().unwrap_or("it ran to its end")
}

/// These are seen failing with the 50 ms poll off and the look before each note left: `run` returns
/// only after CENTER's hold.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_on_the_synth_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let panics = r.engine.panic_count();
    let h = ended_by(&r, &r.server.window_session(), |_| r.synth.play_key(64, true)).await;
    assert_eq!(why(&h), "A key was pressed.");
    assert_eq!(tail(&h), ["LEFT: heard.", "Stopped. CENTER and RIGHT were not checked. A key was pressed."]);
    assert_eq!(r.engine.panic_count(), panics, "the person's key sounds on");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_knob_on_the_synth_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let panics = r.engine.panic_count();
    let h = ended_by(&r, &r.server.window_session(), |_| r.synth.turn_knob(0, panel::DLPF_CUTOFF, 40)).await;
    assert_eq!(why(&h), "A knob was turned, or the sound was changed.");
    assert_eq!(r.engine.panic_count(), panics);
}

#[tokio::test(flavor = "multi_thread")]
async fn panic_ends_the_check_before_the_next_panel() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| r.engine.stop_and_panic()).await;
    assert_eq!(why(&h), "PANIC was pressed.");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_in_the_window_ends_the_check_and_lets_the_note_go() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let panics = r.engine.panic_count();
    let h = ended_by(&r, &r.server.window_session(), |s| s.stop("Stop was pressed.")).await;
    assert_eq!(why(&h), "Stop was pressed.");
    assert_eq!(r.engine.panic_count(), panics);
}

/// Seen failing with the panic count asked before the lease: "PANIC was pressed."
#[tokio::test(flavor = "multi_thread")]
async fn a_touch_of_the_window_ends_an_assistants_check_and_is_named() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.new_session(), |_| drop(r.engine.window_touched("Cutoff"))).await;
    assert_eq!(why(&h), "Something else was used in the window: Cutoff.");
}

/// Seen failing with that answer of the lease let pass: it ran to its end.
#[tokio::test(flavor = "multi_thread")]
async fn another_assistant_that_takes_the_synth_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let (agent, other) = (r.server.new_session(), r.server.new_session());
    let h = ended_by(&r, &agent, |_| {
        agent.release_lease();
        other.principal().claim(true, Duration::ZERO).unwrap();
    })
    .await;
    assert_eq!(why(&h), "Another assistant took the synth.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_midi_file_that_starts_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| drop(r.engine.play_sequence(long_file(), 0).unwrap())).await;
    assert_eq!(why(&h), "A MIDI file started to play.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_movement_that_starts_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| drop(r.engine.play_trajectory(&slow_movement()).unwrap())).await;
    assert_eq!(why(&h), "A movement started to play.");
}

/// Seen failing with the look at the running mode left out: it ran to its end.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_that_starts_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| r.engine.set_policy_status(Some(mode(true, false)))).await;
    assert_eq!(why(&h), "A mode started to play.");
}

/// The lease is the assistant's own here, so nothing else refuses its notes. The second plays the very
/// key the check holds. Seen failing with the look at the notes left out: it ran to its end.
#[tokio::test(flavor = "multi_thread")]
async fn other_notes_by_the_same_assistant_end_its_check() {
    for key in [72, KEY] {
        let r = rig(&sound(), organ([GOOD; 3]));
        let agent = r.server.new_session();
        let h = ended_by(&r, &agent, |_| {
            // CENTER alone: `ended_by` holds that the check itself plays nothing on RIGHT.
            let chord = json!({ "midi_notes": [key], "hold_ms": 600, "panel": 2 });
            tokio::task::block_in_place(|| {
                let played = tokio::runtime::Handle::current().block_on(agent.call_edit_tool("audition_chord", chord)).unwrap();
                assert_ne!(played.is_error, Some(true), "{played:?}");
            });
        })
        .await;
        assert_eq!(why(&h), "Other notes were played on the synth.", "key {key}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn another_synth_input_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| {
        let (input, mut w) = HubInput::synthetic(DEVICE, 1, SR);
        w.push(&[0.0; 800]);
        r.hub.insert(Role::Synth, input);
    })
    .await;
    assert_eq!(why(&h), "The synth's input was changed.");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_that_opens_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| call(&r.hub)).await;
    assert!(why(&h).starts_with("Call was opened"), "{h:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_synth_ends_the_check() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let h = ended_by(&r, &r.server.window_session(), |_| r.engine.reconnect_port().unwrap()).await;
    assert_eq!(why(&h), "The synth was disconnected.");
}

/// The input that stops is found by its own silence, which takes longer than a poll.
#[tokio::test(flavor = "multi_thread")]
async fn an_input_that_stops_ends_the_check_and_is_named() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let check = Check::prepare(&r.server.window_session()).unwrap();
    let stopper = check.stopper();
    let run = tokio::spawn(check.run());
    while stopper.playing() != Some("CENTER") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    r.mute.store(true, Ordering::SeqCst);
    let h = run.await.unwrap().unwrap();
    assert_eq!(why(&h), "The input microAUDIO 722 stopped.");
    assert_eq!(r.struck(), [0, 1]);
}

/// Seen failing with the take left unwatched: LEFT and all after it read too loud and it runs to its end.
#[tokio::test(flavor = "multi_thread")]
async fn a_level_held_at_full_scale_ends_the_check() {
    let r = rig(&sound(), organ([2.0; 3]));
    let h = r.check().await;
    assert_eq!(why(&h), TOO_LOUD);
    assert_eq!(h.advice(), ["Turn down the gain knob for input 1 on microAUDIO 722, then check again."]);
    assert_eq!(r.struck(), [0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_job_ends_a_check_run_as_a_job() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let agent = r.server.new_session();
    let started = agent.call_edit_tool("start_job", json!({ "tool": "measure", "arguments": { "check": true } })).await.unwrap();
    let text = started.content[0].as_text().unwrap().text.clone();
    let id = serde_json::from_str::<Value>(&text).unwrap_or_else(|e| panic!("{e}: {text}"))["job_id"].as_str().unwrap().to_owned();
    let until = Instant::now() + Duration::from_secs(20);
    while r.struck().is_empty() {
        assert!(Instant::now() < until, "the job plays");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    agent.call_edit_tool("cancel_job", json!({ "job_id": id })).await.unwrap();
    while matches!(r.server.jobs().get(&id).unwrap()["state"].as_str(), Some("running" | "cancelling")) {
        assert!(Instant::now() < until, "the job ends");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(r.server.jobs().get(&id).unwrap()["state"], serde_json::to_value(JobState::Cancelled).unwrap());
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(r.struck(), [0], "no later note is played");
    assert!(!r.server.records_now());
}

/// The app quits, or the task that runs it goes. Seen failing with the note's own drop taken out: no
/// note off within 0.3 s.
#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_check_leaves_no_note_and_no_recording() {
    let r = rig(&sound(), organ([GOOD; 3]));
    let check = Check::prepare(&r.server.new_session()).unwrap();
    let stopper = check.stopper();
    let run = tokio::spawn(check.run());
    while stopper.playing() != Some("LEFT") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(r.server.records_now());
    run.abort();
    let _ = run.await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!r.server.records_now());
    let ups = r.synth.received().iter().filter(|m| m[0] == 0x80 && m[1] == KEY || m[0] == 0x90 && m[1] == KEY && m[2] == 0).count();
    assert_eq!(ups, 1, "LEFT was let go");
    assert!(Check::prepare(&r.server.window_session()).is_ok(), "the next one can start");
}

#[test]
fn check_takes_no_other_field_and_measure_still_wants_notes() {
    let split = |args: Value| serde_json::from_value::<crate::server::MeasureParams>(args).unwrap().split();
    assert!(split(json!({ "check": true })).is_ok());
    for (field, value) in [
        ("notes", json!([{ "midi": 60 }])),
        ("reference_wav", json!("a.wav")),
        ("reference_channel", json!(1)),
        ("repeats", json!(2)),
        ("minutes_since_power_on", json!(5)),
        ("panel", json!(1)),
        ("gap_ms", json!(500)),
        ("expect_offset_semitones", json!(0)),
        ("input_device", json!("x")),
        ("input_channel", json!(1)),
        ("save_wav", json!("a.wav")),
        ("texture", json!({ "mode": "steady", "ref_start_s": 0, "ref_end_s": 1 })),
    ] {
        let why = split(json!({ "check": true, field: value })).err().unwrap_or_else(|| panic!("{field} is let in"));
        assert!(why.contains(&format!("check with {field}:")), "{why}");
    }
    assert!(split(json!({})).is_ok(), "an empty call is refused by the take, for its notes");
    assert_eq!(Ps3300McpServer::check_take_length(&[], 500).unwrap_err(), "notes is empty");
}
