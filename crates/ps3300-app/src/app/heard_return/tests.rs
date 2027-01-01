//! The window over a fake synth, and an input that sounds while one of its notes is down.

use std::sync::atomic::{AtomicBool, Ordering};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use ps3300_audio::{AudioHub, HubInput};
use ps3300_core::cc::mixer;
use ps3300_mcp::Ps3300McpServer;
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::app::activity::{AgentNotes, OwnRuns};
use crate::app::safety_tests::LogLines;
use crate::app::stage::tests::window::{Dir, Ends, wait_until};

mod in_the_way;
mod set_up;

const SR: u32 = 16_000;
const DEVICE: &str = "microAUDIO 722";
const PATIENCE: Duration = Duration::from_secs(30);
const HEARS: &str = "The app hears the PS-3300.";

/// Give `hub` the synth input that [`plugged_in`] makes.
pub(in crate::app) fn listen_to(hub: &Arc<AudioHub>, device: &str, channel: u16, synth: &FakeSynth, loud: [f32; 3], over: &Arc<AtomicBool>) {
    hub.insert(Input::Synth, plugged_in(device, channel, synth, loud, over));
}

/// An input fed until `over`: `loud` for each panel while its key is down, over a low hiss.
fn plugged_in(device: &str, channel: u16, synth: &FakeSynth, loud: [f32; 3], over: &Arc<AtomicBool>) -> Arc<HubInput> {
    let (input, mut w) = HubInput::synthetic(device, channel, SR);
    let (synth, over) = (synth.clone(), over.clone());
    std::thread::spawn(move || {
        let (start, mut pushed, mut read, mut down) = (Instant::now(), 0u64, 0, [false; 3]);
        while !over.load(Ordering::SeqCst) {
            let new = synth.received_since(read);
            read += new.len();
            for m in new.iter().filter(|m| m.len() == 3 && m[0] & 0x0F < 3) {
                match m[0] & 0xF0 {
                    0x90 => down[usize::from(m[0] & 0x0F)] = m[2] > 0,
                    0x80 => down[usize::from(m[0] & 0x0F)] = false,
                    _ => {}
                }
            }
            let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
            let level: f32 = down.iter().zip(loud).map(|(d, l)| if *d { l } else { 0.0 }).sum();
            let block: Vec<f32> =
                (pushed..due).map(|n| level * (n as f32 * 0.17).sin() + if n % 2 == 0 { 1e-4 } else { -1e-4 }).collect();
            w.push(&block);
            pushed = due;
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    assert!(input.wait_for_audio(0, PATIENCE));
    input
}

/// All three panels on.
pub(in crate::app) fn synth() -> FakeSynth {
    let mut patch = HardwarePatch::default();
    for i in 0..3 {
        patch.set(CcTarget::Mixer, mixer::CH_ON[i], 127);
        patch.set(CcTarget::Mixer, mixer::CH_VOLUME[i], 100);
    }
    FakeSynth::with_panel_response(ProgramImage::from_patch(&patch))
}

pub(in crate::app) struct Rig {
    _ends: Ends,
    pub(in crate::app) h: Harness<'static, Ps3300App>,
    pub(in crate::app) engine: Arc<Engine>,
    pub(in crate::app) synth: FakeSynth,
    pub(in crate::app) server: Ps3300McpServer,
    over: Arc<AtomicBool>,
    dir: Dir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
    }
}

pub(in crate::app) fn rig(tag: &str, [w, h]: [f32; 2], loud: [f32; 3]) -> Rig {
    let (dir, synth) = (Dir::new(tag), synth());
    std::fs::create_dir_all(&dir.0).unwrap();
    let engine = Engine::start(EngineConfig { midi_enabled: false, adopt_edit_buffer: true, fake_synth: Some(synth.clone()), ..Default::default() });
    let ends = Ends(engine.clone());
    let (hub, over) = (Arc::new(AudioHub::new()), Arc::new(AtomicBool::new(false)));
    // As the app starts.
    hub.set_call_private(true);
    listen_to(&hub, DEVICE, 0, &synth, loud, &over);
    let library = || PresetLibrary::new(dir.0.join("presets"));
    let server = Ps3300McpServer::with_hub(Some(&dir.0), engine.clone(), library(), hub);
    let (e, lib, own) = (engine.clone(), library(), server.window_session());
    let mut h = Harness::builder()
        .with_size((w, h))
        .with_pixels_per_point(1.0)
        .wgpu()
        .build_eframe(move |cc| Ps3300App::new(None, cc, e, lib, 3300, true).with_stage_server(own));
    assert!(wait_until(|| engine.status().mode_detected && engine.has_edit_buffer(), 20_000));
    h.state_mut().start.open = true;
    h.run_steps(8);
    Rig { _ends: ends, h, engine, synth, server, over, dir }
}

impl Rig {
    pub(in crate::app) fn click(&mut self, label: &str) {
        let node = self.h.get_by_label(label);
        assert!(!node.accesskit_node().is_disabled(), "{label} is shut");
        node.click();
        self.h.run_steps(4);
    }

    pub(in crate::app) fn has(&self, text: &str) -> bool {
        self.h.query_all_by_label_contains(text).next().is_some()
    }

    /// Draw frames until `done`.
    pub(in crate::app) fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let end = Instant::now() + PATIENCE;
        while !done(self) {
            assert!(Instant::now() < end, "{what}: {:?}", self.h.state().check_shown());
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The window as it stands, with its clock, the port's name and the time of the check held still.
    pub(in crate::app) fn picture(&mut self, name: &str) {
        let mut status = self.engine.status();
        status.connection = ConnectionStatus::Connected { port_name: "PS-3300 MIDI 1".into() };
        status.midi_enabled = true;
        self.h.state_mut().heard.clock = Some("14:02");
        self.h.state_mut().set_test_state(status, 1_800_000_000_000, OwnRuns::default(), AgentNotes::default());
        self.h.remove_cursor();
        self.h.run_steps(8);
        self.h.input_mut().time = Some(1000.0);
        self.h.run_steps(2);
        self.h.snapshot(name);
    }

    fn plays(&self, panel: &str) -> bool {
        self.h.state().heard.going.as_ref().is_some_and(|g| g.stopper.playing() == Some(panel))
    }

    fn struck(&self) -> usize {
        self.synth.received().iter().filter(|m| m[0] & 0xF0 == 0x90 && m[2] > 0).count()
    }
}

/// What a check can say on a page, by name, each as long as it gets with the synth on the interface here.
pub(in crate::app) const SAYINGS: [&str; 6] = ["runs", "all heard", "none heard", "one off", "refused", "refused for Call"];

/// Have `app` say one of [`SAYINGS`], or what its check says again.
pub(in crate::app) fn say(app: &mut Ps3300App, what: Option<&str>) {
    let came = |fine, line: &str| Says::Came {
        fine,
        line: line.into(),
        short: format!("At 14:02: {line}"),
        says: ["Checked at 14:02.", "LEFT: heard.", "CENTER: heard.", "RIGHT: heard."].map(String::from).into(),
        look_at: vec![HEARS.into()],
    };
    app.heard.said = what.map(|what| match what {
        "runs" => Says::Runs {
            line: "Waiting for quiet. Leave the keys and knobs alone.".into(),
            whole: format!("Waiting for quiet on {DEVICE}, input 1. Leave the keys and knobs alone."),
        },
        "all heard" => came(true, "All three came back at a good level."),
        "none heard" => came(false, "Nothing came back."),
        "one off" => came(true, "LEFT and CENTER came back at a good level. RIGHT is switched off."),
        "refused" => {
            Says::Cannot { why: "The sound you chose in Play from the keys is still on. Press Stop on that page, then check again.".into(), mute_call: false }
        }
        "refused for Call" => Says::Cannot { why: "People on a call would hear the test notes. Press Mute Call first, then check again.".into(), mute_call: true },
        other => panic!("{other}"),
    });
}

/// Seen failing with the own notes not marked (`own_check` off): an agent plays, and one of its notes is
/// counted. And with the result never taken for the person's own (`Heard::says`): "An assistant (".
#[test]
fn the_persons_own_check_is_not_called_an_agent() {
    let mut r = rig("check-own", DEFAULT_WINDOW, [0.1; 3]);
    r.click("Check the sound");
    r.until("RIGHT plays", |r| {
        for said in ["MCP session", "Assistant: "] {
            assert!(!r.has(said), "{said}");
        }
        let app = r.h.state();
        let status = app.engine_status();
        // The note can have begun after the frame that was drawn.
        if status.audition.as_ref().is_none_or(|a| app.own.audition_started_ms == Some(a.started_ms)) {
            assert_eq!(activity::agent_activity(&status, "", 0, now_ms(), &app.own, 0), None);
        }
        assert_eq!(app.agent_notes.count, 0);
        r.plays("RIGHT")
    });
    r.until("it is done", |r| !r.h.state().heard.runs());
    r.h.run_steps(2);
    assert!(r.has("LEFT: heard.") && r.has("RIGHT: heard.") && r.has(HEARS));
    assert!(!r.has("An assistant ("), "the result says who checked");
    assert!(r.engine.control_status().lease.is_none());
}

/// A control used here ends it and is named, with nothing about an assistant. Seen failing with
/// `touch` telling the check nothing: it runs to its end.
#[test]
fn a_control_used_in_the_window_ends_the_check_and_is_named() {
    let mut r = rig("check-touch", DEFAULT_WINDOW, [0.1; 3]);
    r.click("Check the sound");
    r.until("LEFT plays", |r| r.plays("LEFT") && r.struck() == 1);
    r.h.state_mut().touch("Cutoff");
    r.until("it ends", |r| r.has("Something else was used in the window: Cutoff."));
    assert!(r.has("Stopped. LEFT, CENTER and RIGHT were not checked."));
    assert!(!r.has("must ask again"));
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(r.struck(), 1);
}

/// Stop and PANIC, each while LEFT plays, and then the exit. Seen failing with the line for each taken
/// out: PANIC reads as another control, Stop lets it run on, and the exit leaves it to the lost synth.
#[test]
fn stop_panic_and_the_exit_end_the_check() {
    for (tag, says) in [("stop", "Stop was pressed."), ("panic", "PANIC was pressed.")] {
        let mut r = rig(&format!("check-{tag}"), DEFAULT_WINDOW, [0.1; 3]);
        r.click("Check the sound");
        r.until("LEFT plays", |r| r.plays("LEFT") && r.struck() == 1);
        match tag {
            "stop" => r.click("Stop"),
            _ => r.h.state_mut().panic(),
        }
        r.until("it ends", |r| r.has(says));
        assert_eq!(r.struck(), 1, "{tag}");
        assert!(r.server.last_heard().is_none(), "{tag}");
        if tag == "stop" {
            r.click("Check the sound");
            r.until("LEFT plays", |r| r.plays("LEFT") && r.struck() == 2);
            eframe::App::on_exit(r.h.state_mut(), None);
            let app = r.h.state_mut();
            let end = Instant::now() + PATIENCE;
            while app.heard.poll() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(10));
            }
            let ended = app.heard.came.as_ref().and_then(|c| c.as_ref().ok()).and_then(|h| h.ended.clone());
            assert_eq!(ended.as_deref(), Some("The app was closed."));
            assert_eq!(r.struck(), 2, "nothing plays after the exit");
        }
    }
}

/// Seen failing with the result kept in the app alone: nothing is on the page.
#[test]
fn an_assistants_check_is_on_the_page_until_it_is_closed() {
    let mut r = rig("check-agent", DEFAULT_WINDOW, [0.1, 0.0, 0.1]);
    let agent = r.server.new_session();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async { Check::prepare(&agent).unwrap().run().await.unwrap() });
    r.h.run_steps(4);
    assert!(r.has("An assistant (") && r.has("CENTER: not heard."));
    r.click("Close");
    assert!(!r.has("CENTER: not heard."));
}

/// Seen failing with the answer dropped after one frame.
#[test]
fn the_words_stay_on_the_page_until_the_next_press_or_close() {
    let mut r = rig("check-stays", DEFAULT_WINDOW, [0.0; 3]);
    r.click("Check the sound");
    r.until("it is done", |r| r.has("look at them in turn"));
    r.h.run_steps(60);
    assert!(r.has("LEFT: not heard."));
    r.click("Check the sound");
    assert!(!r.has("LEFT: not heard."), "the next press takes it away");
    r.click("Stop");
    r.until("it ends", |r| r.has("Stop was pressed."));
    r.click("Close");
    assert!(!r.has("Stop was pressed.") && !r.has("LEFT: not heard."), "an older one does not come back");
}

/// Seen failing with the button for Call left out.
#[test]
fn a_call_that_is_open_is_muted_with_one_press() {
    use ps3300_audio::call::{CallConfig, CallDevices, CallOutput, OutputDevice};
    let mut r = rig("check-call", DEFAULT_WINDOW, [0.1; 3]);
    let devices = CallDevices {
        list: Box::new(|| vec![OutputDevice { name: "PS-3300 Call".into(), channels: 2 }]),
        open: Box::new(|name, synth, voice, levels| Ok(CallOutput::synthetic(name, synth, voice, levels))),
        watch: false,
        installed: || true,
        default: || None,
    };
    let hub = r.server.hub().clone();
    hub.start_call(&CallConfig { device: Some("PS-3300 Call".into()), voice_mix: 0.0, level: 1.0 }, Arc::new(devices)).unwrap();
    hub.set_call_private(false);
    r.click("Check the sound");
    assert!(r.has("People on a call would hear the test notes."));
    assert_eq!((r.struck(), hub.call_private()), (0, false), "the check itself does not mute");
    r.click("Mute Call");
    assert!(hub.call_private());
}

/// Seen failing with the write's failure only shown: no line in the log.
#[test]
fn a_mute_that_is_not_kept_is_in_the_log() {
    use ps3300_core::settings;
    use ps3300_mcp::settings_tools::{Reach, SettingsHome, attach};
    let mut r = rig("check-mute-log", DEFAULT_WINDOW, [0.1; 3]);
    let presets = r.dir.0.join("presets");
    let reach = Reach { hub: r.server.hub().clone(), open: Arc::new(|_, _| unreachable!()), list: Arc::new(Vec::new), presets: Arc::new(move |_| presets.clone()) };
    let home = SettingsHome::load(r.dir.0.join(settings::FILE_NAME), &settings::Flags::default(), reach);
    // A folder in the file's place: nothing can be written there.
    std::fs::create_dir_all(home.path().with_extension("call-private")).unwrap();
    attach(&r.engine, home);
    r.server.hub().set_call_private(false);
    let mut no = CannotRun::because("Press Mute Call first.");
    no.mute_call = true;
    r.h.state_mut().heard.came = Some(Err(no));
    r.h.run_steps(4);
    let (lines, _guard) = LogLines::capture_from(tracing::Level::WARN);
    r.click("Mute Call");
    assert!(r.server.hub().call_private(), "it is muted all the same");
    assert!(r.has("Muted for this session only."), "it is said");
    let logged = lines.lines().iter().filter(|l| l.contains("Mute Call was not saved")).count();
    assert_eq!(logged, 1, "{:?}", lines.lines());
}

/// With an assistant's own check under way one press takes the synth, waits for that one to end and
/// checks. Seen failing with no wait: "The app is busy with a recording."
#[test]
fn a_press_takes_the_synth_from_an_assistant() {
    let mut r = rig("check-takes", DEFAULT_WINDOW, [0.1; 3]);
    let check = Check::prepare(&r.server.new_session()).unwrap();
    let theirs = check.stopper();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let run = rt.spawn(check.run());
    r.until("the assistant's plays", |_| theirs.playing() == Some("LEFT"));
    r.click("Check the sound");
    r.until("LEFT plays", |r| r.plays("LEFT"));
    let ended = rt.block_on(run).unwrap().unwrap().ended;
    assert_eq!(ended.as_deref(), Some("Something else was used in the window: Check the sound."));
    r.click("Stop");
}

/// Play from the keys draws the buttons of a check itself, in the line over the sentences: Stop ends the check
/// and Close gives the line back. Seen failing with Close asking for nothing but a stop: the line stayed.
#[test]
fn stop_and_close_work_in_the_line_of_play_from_the_keys() {
    let mut r = rig("check-in-a-line", MIN_WINDOW, [0.1; 3]);
    r.h.state_mut().start.show_sentence();
    r.h.run_steps(8);
    assert!(r.has("Nothing plays until Hear it."));
    r.click("Check the sound");
    r.until("LEFT plays", |r| r.plays("LEFT") && r.has("Playing LEFT. Leave the keys and knobs alone."));
    r.click("Stop");
    r.until("it says that it stopped", |r| r.has("Stopped. Stop was pressed."));
    r.click("Close");
    assert!(r.has("Nothing plays until Hear it.") && !r.has("Stop was pressed."));
}

/// The pictures of what a check says, and at the smallest window what the page's own buttons keep of it.
/// Seen failing with the whole result always shown: Hear it is under the window's edge.
#[test]
fn the_result_leaves_the_pages_buttons_in_reach() {
    let mut snapshots = egui_kittest::SnapshotResults::new();
    for (name, size, loud, off) in [
        ("heard_none", DEFAULT_WINDOW, 0.0, false),
        ("heard_none_min", MIN_WINDOW, 0.0, false),
        ("heard_all", DEFAULT_WINDOW, 0.1, false),
        ("heard_all_min", MIN_WINDOW, 0.1, false),
        ("heard_one_off", DEFAULT_WINDOW, 0.1, true),
        ("heard_one_off_min", MIN_WINDOW, 0.1, true),
    ] {
        let mut r = rig(name, size, [loud, loud, if off { 0.0 } else { loud }]);
        if off {
            r.engine.write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH_ON[2], 0));
        }
        // Start here with the whole result, and Play from the keys with its one line.
        if loud == 0.0 {
            r.h.state_mut().start.show_sentence();
        }
        let server = r.server.window_session();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async { Check::prepare(&server).unwrap().run().await.unwrap() });
        r.h.run_steps(8);
        let page = r.h.ctx.memory(|m| m.area_rect(egui::Id::unique(Some("Start here")))).unwrap();
        let buttons: &[&str] = if loud == 0.0 { &["Hear it", "Melody", "Movement"] } else { &["Describe a sound"] };
        for button in buttons {
            let at = r.h.get_by_label(button).rect();
            assert!(page.contains_rect(at), "{name}: {button} at {at:?} in {page:?}");
        }
        if loud == 0.0 {
            assert!(r.h.query_by_label("Nothing came back.").is_some() && !r.has(" nothing came back."), "{name}: the time takes no room of the line");
            // Call goes to no output, and the app starts with it muted. Seen failing with the rig's hub not muted.
            assert!(r.has("Call off") && !r.has("Mute Call"), "{name}: the page does not say off and ask for a mute");
        }
        r.picture(name);
        snapshots.extend(r.h.take_snapshot_results());
    }
}
