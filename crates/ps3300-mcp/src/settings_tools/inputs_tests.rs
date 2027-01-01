//! The looks run by hand at a time the test gives, on devices that are plugged in and out. The
//! sound fed to an input is stamped an hour ahead, so it stays live however loaded the machine is.

use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc;

use ps3300_audio::call::{CallDevices, CallOutput as Playing, OutputDevice};
use ps3300_audio::hub::{AudioHub, Writer};
use ps3300_core::settings::{FILE_NAME, Flags};
use ps3300_midi::{Engine, EngineConfig};
use serde_json::Value;

use super::*;
use crate::settings_tools::{DeviceList, Reach};

const LONG: Duration = Duration::from_secs(20);
const SYNTH: &str = "microAUDIO 722";

type Between = Box<dyn FnOnce() + Send>;
type Fed = (Arc<HubInput>, Writer);

/// A machine whose devices come and go, and the settings home on it.
struct World {
    home: Arc<SettingsHome>,
    hub: Arc<AudioHub>,
    /// The inputs there are, each with its sample rate.
    inputs: Arc<Mutex<Vec<(String, u32)>>>,
    outputs: Arc<Mutex<Vec<String>>>,
    /// Every input opened, oldest first, with what feeds it.
    opened: Arc<Mutex<Vec<Fed>>>,
    lists: Arc<AtomicUsize>,
    /// Run once, inside the next opening of an input, before it is there.
    between: Arc<Mutex<Option<Between>>>,
    start: Instant,
    dir: std::path::PathBuf,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + LONG;
    while !done() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn world(tag: &str, settings: &str, inputs: &[(&str, u32)]) -> World {
    let dir = ps3300_core::test_dir::fresh(&format!("inputs-{tag}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(FILE_NAME), settings).unwrap();
    let hub = Arc::new(AudioHub::new());
    let there = Arc::new(Mutex::new(inputs.iter().map(|(n, r)| (n.to_string(), *r)).collect::<Vec<_>>()));
    let (opened, lists, between) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(None::<Between>)));
    let open = {
        let (there, opened, between) = (there.clone(), opened.clone(), between.clone());
        move |hint: Option<&str>, channel: u16| {
            let run = between.lock().unwrap().take();
            if let Some(run) = run {
                run();
            }
            let there = there.lock().unwrap().clone();
            let name = hub::named(hint.unwrap_or(PREFERRED_INPUT), there.iter().map(|(n, _)| n.as_str())).ok_or(format!("no audio input matching {hint:?}"))?;
            let rate = there.iter().find(|(n, _)| n == name).unwrap().1;
            let (input, mut w) = HubInput::synthetic(name, channel, rate);
            w.push_block([0.0f32; 480].into_iter(), None, Instant::now() + Duration::from_secs(3600));
            opened.lock().unwrap().push((input.clone(), w));
            Ok(input)
        }
    };
    let (listed, count) = (there.clone(), lists.clone());
    let list: Arc<DeviceList> = Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        listed.lock().unwrap().iter().map(|(n, _)| InputDevice { name: n.clone(), channels: 2 }).collect()
    });
    let presets = dir.join("presets");
    let reach = Reach { hub: hub.clone(), open: Arc::new(open), list, presets: Arc::new(move |_: Option<&Path>| presets.clone()) };
    let home = SettingsHome::load(dir.join(FILE_NAME), &Flags::default(), reach);
    // Another test's call to this machine's audio does not hold this one up.
    home.set_door(Door::new(LONG));
    let outputs = Arc::new(Mutex::new(Vec::<String>::new()));
    let named = outputs.clone();
    home.set_call_devices(Arc::new(CallDevices {
        list: Box::new(move || named.lock().unwrap().iter().map(|n| OutputDevice { name: n.clone(), channels: 2 }).collect()),
        open: Box::new(|name, synth, voice, levels| {
            let o = Playing::synthetic(name, synth, voice, levels);
            o.mark_callback();
            Ok(o)
        }),
        watch: false,
        installed: || false,
        default: || None,
    }));
    World { home, hub, inputs: there, outputs, opened, lists, between, start: Instant::now(), dir }
}

impl World {
    /// One look, `s` seconds after the start.
    fn look(&self, s: u64) {
        self.home.look(self.start + Duration::from_secs(s), &|| true);
    }

    fn plug(&self, name: &str, rate: u32) {
        self.inputs.lock().unwrap().push((name.into(), rate));
    }

    /// The device leaves the list and its open inputs deliver nothing more.
    fn unplug(&self, name: &str) {
        self.inputs.lock().unwrap().retain(|(n, _)| n != name);
        for (input, w) in self.opened.lock().unwrap().iter_mut().filter(|(i, _)| i.device == name) {
            // Stamped at the input's own start, so its last sound is as old as it is.
            w.push_block([0.0f32; 1].into_iter(), None, Instant::now().checked_sub(LONG).unwrap());
            eventually("the unplugged input stalls", || !input.is_live());
        }
    }

    fn live(&self, role: Role) -> Option<String> {
        self.hub.input(role).filter(|i| i.is_live()).map(|i| i.device.clone())
    }

    fn opens(&self) -> usize {
        self.opened.lock().unwrap().len()
    }

    /// The opened inputs that are open still.
    fn open_now(&self) -> Vec<String> {
        self.opened.lock().unwrap().iter().filter(|(i, _)| i.is_open()).map(|(i, _)| i.device.clone()).collect()
    }
}

fn engine() -> Arc<Engine> {
    Engine::start(EngineConfig { midi_enabled: false, ..Default::default() })
}

fn named(device: &str) -> Option<AudioInput> {
    Some(AudioInput { device: Some(device.into()), channel: 1 })
}

const BOTH: AtLaunch = AtLaunch { mic: true, call_output: true };

/// Nothing is there at the launch. Both inputs open by themselves once their devices are, and
/// until then the wait is said in words. The log has each loss once, with why, each return once,
/// and nothing in between; once both are open no look lists the devices again. Seen failing with
/// the first why logged at every look (40 lines), and with the wait not ended (the devices were
/// listed on).
#[test]
fn inputs_missing_at_the_launch_open_once_they_are_there_and_the_log_says_each_once() {
    let (lines, _guard) = crate::test_log::capture();
    let w = world("launch", r#"{"mic_input": {"device": "USB Mic", "channel": 1}}"#, &[]);
    w.home.wish(BOTH);
    (0..20).for_each(|i| w.look(3 * i));
    let waiting = w.home.waiting();
    assert_eq!(waiting.iter().map(|x| (x.input, x.why.as_str())).collect::<Vec<_>>(), [("synth", "macOS lists no audio inputs"), ("mic", "macOS lists no audio inputs")]);
    let says = w.home.waiting_for(Role::Synth).unwrap();
    assert_eq!(says, "Waiting for the synth input microAUDIO (22 or 722): macOS lists no audio inputs. It opens by itself when it is there.");
    assert_eq!(lines.with(&["is missing"]).len(), 2, "{:#?}", lines.all());

    w.plug("Some Other Mic", 48_000);
    w.look(70);
    assert_eq!((w.live(Role::Synth), w.live(Role::Mic), w.opens()), (None, None, 0), "another device is no stand-in");
    w.plug(SYNTH, 48_000);
    w.plug("USB Mic", 48_000);
    w.look(90);
    assert_eq!((w.live(Role::Synth).as_deref(), w.live(Role::Mic).as_deref()), (Some(SYNTH), Some("USB Mic")));
    assert!(w.home.waiting().is_empty());
    let lists = w.lists.load(Ordering::SeqCst);
    (0..20).for_each(|i| w.look(100 + 3 * i));
    assert_eq!((w.lists.load(Ordering::SeqCst), w.opens()), (lists, 2), "nothing is asked of macOS while both are there");
    assert_eq!((lines.with(&["is missing"]).len(), lines.with(&["is back after"]).len()), (2, 2), "{:#?}", lines.all());
}

/// An input pulled out comes back on the device it was on and on no other, the dead stream closed
/// before the new one opens, and after a minute the devices are listed less often. Seen failing
/// with the name it was on not kept (the role moved to the microAUDIO 22), and with the dead
/// stream left open (it stood beside the new one).
#[test]
fn an_unplugged_input_comes_back_on_its_own_device_only() {
    let w = world("replug", "{}", &[(SYNTH, 48_000)]);
    w.look(0);
    assert_eq!(w.live(Role::Synth).as_deref(), Some(SYNTH));
    let first = w.hub.input(Role::Synth).unwrap();
    w.unplug(SYNTH);
    w.plug("microAUDIO 22", 48_000);
    w.plug("MacBook Pro Microphone", 48_000);
    let lists = w.lists.load(Ordering::SeqCst);
    (1..=20).for_each(|i| w.look(3 * i));
    let eager = w.lists.load(Ordering::SeqCst) - lists;
    assert_eq!((w.live(Role::Synth), w.opens()), (None, 1), "no jump to another device");
    assert_eq!(w.home.waiting()[0].device, SYNTH, "the one it was on is named");
    (21..=40).for_each(|i| w.look(3 * i));
    let later = w.lists.load(Ordering::SeqCst) - lists - eager;
    assert!(eager >= 19 && later <= 7, "{eager} lists in the first minute, {later} in the second");
    w.plug(SYNTH, 48_000);
    w.look(200);
    assert_eq!(w.live(Role::Synth).as_deref(), Some(SYNTH));
    assert!(!first.is_open());
    assert_eq!(w.open_now(), [SYNTH]);
}

/// What a take does that finds no live input it can read: the device it asks for by `hint`, on the
/// 0-based `channel`. True when the input is the take's own.
fn take(w: &World, hint: Option<&str>, channel: u16) -> (String, bool) {
    let (input, private) = w.hub.found_or_opened(hint, channel, &*w.home.reach.open).unwrap();
    (input.device.clone(), private)
}

/// A take on the default channel while the synth input, wished for on channel 2, has stopped: it
/// reads its own input, and the role comes back on channel 2. Should channel 1 be in the role all
/// the same, it is a stand-in until the next look. Seen failing with a take's input adopted
/// whatever the settings name (it took the role), and with a live input that is not the wished one
/// ending the wait (the role stayed on channel 1).
#[test]
fn a_take_on_another_channel_does_not_move_the_synth_input() {
    let w = world("take-channel", r#"{"synth_input": {"device": "microAUDIO 722", "channel": 2}}"#, &[(SYNTH, 48_000)]);
    let on = || w.hub.input(Role::Synth).filter(|i| i.is_live()).map(|i| i.channel);
    w.look(0);
    assert_eq!(on(), Some(1));
    w.unplug(SYNTH);
    w.plug(SYNTH, 48_000);
    assert_eq!(take(&w, None, 0), (SYNTH.into(), true), "the take's own");
    assert_eq!(on(), None, "the role waits for channel 2");
    w.look(3);
    assert_eq!(on(), Some(1));

    w.unplug(SYNTH);
    w.plug(SYNTH, 48_000);
    assert_eq!(take(&w, None, 1), (SYNTH.into(), false), "a take on the wished channel fills the role");
    let opens = w.opens();
    w.look(6);
    assert_eq!((on(), w.opens()), (Some(1), opens));

    let (stand_in, mut writer) = HubInput::synthetic(SYNTH, 0, 48_000);
    writer.push_block([0.0f32; 480].into_iter(), None, Instant::now() + Duration::from_secs(3600));
    w.hub.insert(Role::Synth, stand_in);
    w.look(20);
    assert_eq!(on(), Some(1));
}

/// A take while the interface the settings name is unplugged and a microAUDIO is there: the
/// microAUDIO is the take's own, the wait for the named one goes on and is said, and that one
/// comes back. A role turned off is not filled by a take either. Seen failing with a take's input
/// adopted whatever the settings name: the microAUDIO took the role.
#[test]
fn a_take_on_another_device_does_not_take_the_synth_role() {
    let w = world("take-device", r#"{"synth_input": {"device": "Scarlett", "channel": 1}}"#, &[("Scarlett 2i2", 48_000), (SYNTH, 48_000)]);
    w.look(0);
    assert_eq!(w.live(Role::Synth).as_deref(), Some("Scarlett 2i2"));
    w.unplug("Scarlett 2i2");
    assert_eq!(take(&w, None, 0), (SYNTH.into(), true));
    (1..20).for_each(|i| w.look(3 * i));
    assert_eq!(w.live(Role::Synth), None);
    assert!(w.home.waiting_for(Role::Synth).is_some_and(|s| s.contains("Scarlett 2i2")), "{:?}", w.home.waiting());
    w.plug("Scarlett 2i2", 48_000);
    w.look(100);
    assert_eq!(w.live(Role::Synth).as_deref(), Some("Scarlett 2i2"));

    let engine = engine();
    w.home.change(&engine, "a test", |s| s.synth_input = None).unwrap();
    assert_eq!(take(&w, None, 0), (SYNTH.into(), true));
    assert!(w.hub.input(Role::Synth).is_none(), "off stays off");
    engine.shutdown();
}

/// A name that is the beginning of the open device's: picking it opens the device of that very
/// name, by the choice and by a look. Seen failing with an open input kept when its name holds the
/// picked one ("USB Mic Pro" was said to be already open), and with such a name ending the wait.
#[test]
fn picking_a_device_whose_name_the_open_one_holds_opens_it() {
    let w = world("longer-name", r#"{"mic_input": {"device": "USB Mic Pro", "channel": 1}, "synth_input": null}"#, &[("USB Mic Pro", 48_000), ("USB Mic", 48_000)]);
    let engine = engine();
    w.home.wish(BOTH);
    w.look(0);
    assert_eq!(w.live(Role::Mic).as_deref(), Some("USB Mic Pro"));
    let done = w.home.change(&engine, "a test", |s| s.mic_input = named("USB Mic")).unwrap().applied;
    assert!(done[0].1.as_ref().is_ok_and(|d| d.starts_with("USB Mic channel 1 at")), "{done:?}");
    assert_eq!(w.live(Role::Mic).as_deref(), Some("USB Mic"));

    // Chosen while it does not open, so that a look has to.
    w.home.change(&engine, "a test", |s| s.mic_input = named("USB Mic Pro")).unwrap();
    w.home.inputs.choose(Role::Mic, named("USB Mic").as_ref());
    w.look(30);
    assert_eq!(w.live(Role::Mic).as_deref(), Some("USB Mic"));
    // A part of a name still means the device it finds, and the one open stays.
    let opens = w.opens();
    w.home.change(&engine, "a test", |s| s.mic_input = named("mic pro")).unwrap();
    w.home.change(&engine, "a test", |s| s.mic_input = named("USB Mic P")).unwrap();
    assert_eq!((w.live(Role::Mic).as_deref(), w.opens()), (Some("USB Mic Pro"), opens + 1));
    engine.shutdown();
}

/// Two devices of one name, and the one in use is pulled out: nothing tells which is left, so the
/// role waits, says so and lets neither a take nor a sound's guard fill it, until both are listed
/// again. Seen failing with the count left out of the look, of the take and of the guard: each
/// opened the twin.
#[test]
fn a_device_with_a_twin_is_waited_for_until_both_are_there() {
    const TWIN: &str = "microAUDIO 22";
    let w = world("twin", "{}", &[(TWIN, 48_000), (TWIN, 44_100)]);
    w.look(0);
    w.unplug(TWIN);
    w.plug(TWIN, 44_100);
    w.look(3);
    let says = w.home.waiting_for(Role::Synth).expect("it waits");
    assert!(says.contains("macOS lists 1 of the 2 devices of that name"), "{says}");
    assert!(take(&w, None, 0).1 && w.live(Role::Synth).is_none(), "the take's own");
    let engine = engine();
    crate::settings_tools::attach(&engine, w.home.clone());
    let server = crate::server::Ps3300McpServer::with_hub(None, engine.clone(), w.home.library(), w.hub.clone());
    let opens = w.opens();
    let (still, said) = server.ready_synth_input(w.hub.input(Role::Synth).unwrap(), |d, c| (w.home.reach.open)(Some(d), c)).unwrap();
    assert!(!still.is_live() && w.opens() == opens, "{said:?}");
    engine.shutdown();
    w.inputs.lock().unwrap().insert(0, (TWIN.into(), 48_000));
    w.look(20);
    assert_eq!(w.hub.input(Role::Synth).filter(|i| i.is_live()).map(|i| i.sample_rate), Some(48_000));
}

/// A microphone with no name is never PS-3300 Call or the device the call output plays to, listed
/// first or not, so both start. Seen failing with neither left out: PS-3300 Call opened as the
/// microphone.
#[test]
fn a_microphone_with_no_name_is_not_what_the_call_output_plays_to() {
    const MAC: &str = "MacBook Pro Microphone";
    for (tag, call, output) in [("call-mic", r#"{"on": true}"#, "PS-3300 Call"), ("call-mic-named", r#"{"on": true, "device": "BlackHole 2ch"}"#, "BlackHole 2ch")] {
        let settings = format!(r#"{{"mic_input": {{"device": null, "channel": 1}}, "call_output": {call}}}"#);
        let w = world(tag, &settings, &[("PS-3300 Call", 48_000), ("BlackHole 2ch", 48_000), (MAC, 48_000), (SYNTH, 48_000)]);
        w.outputs.lock().unwrap().push(output.into());
        if output == "PS-3300 Call" {
            w.inputs.lock().unwrap().retain(|(n, _)| !n.starts_with("BlackHole"));
        }
        w.home.wish(BOTH);
        w.look(0);
        assert_eq!((w.live(Role::Mic).as_deref(), w.hub.call_device().as_deref()), (Some(MAC), Some(output)));
    }
}

/// A list that always comes, later than the door's patience, still gets the input open. Seen
/// failing with the patience fixed: nothing opened in 20 s of looks.
#[test]
fn a_device_list_that_is_always_late_still_opens_the_input() {
    let w = world("late-list", "{}", &[(SYNTH, 48_000)]);
    let door = Door::new(Duration::from_millis(50));
    let presets = w.dir.join("presets");
    let mut reach = w.home.reach.clone();
    let (plain, through) = (reach.list.clone(), door.clone());
    reach.list = Arc::new(move || {
        let plain = plain.clone();
        let late = move || {
            std::thread::sleep(Duration::from_millis(80));
            plain()
        };
        through.ask("listing the inputs", late).unwrap_or_default()
    });
    reach.presets = Arc::new(move |_: Option<&Path>| presets.clone());
    let home = SettingsHome::load(w.dir.join(FILE_NAME), &Flags::default(), reach);
    home.set_door(door);
    home.set_call_devices(w.home.call_devices());
    let mut s = 0;
    eventually("the input opens", || {
        home.look(w.start + Duration::from_secs(s), &|| true);
        s += 40;
        w.live(Role::Synth).is_some()
    });
}

/// A look during a stall opens the synth input again and leaves the recording on the stream it
/// reads: when macOS brings that stream back, the recording goes on. Seen failing with the switch
/// closing the stopped stream whoever reads it: it was closed under the recording.
#[tokio::test(flavor = "multi_thread")]
async fn a_look_in_a_stall_does_not_end_a_recording() {
    let w = world("record", "{}", &[(SYNTH, 48_000)]);
    let engine = engine();
    crate::settings_tools::attach(&engine, w.home.clone());
    let sessions = crate::session_tools::Sessions::default().with_root(w.dir.join("sessions"));
    let server = crate::server::Ps3300McpServer::with_hub(None, engine.clone(), w.home.library(), w.hub.clone()).with_sessions(sessions);
    w.look(0);
    let first = w.hub.input(Role::Synth).unwrap();
    // Sound of `level` on the first input, `at` its time of arrival.
    let push = |level: f32, at: Instant| w.opened.lock().unwrap()[0].1.push_block([level; 480].into_iter(), None, at);
    let ahead = || Instant::now() + Duration::from_secs(3600);
    let mut started = Box::pin(server.window_record("take", false));
    loop {
        push(0.25, ahead());
        if let Ok(done) = tokio::time::timeout(Duration::from_millis(10), &mut started).await {
            done.unwrap();
            break;
        }
    }
    push(0.0, Instant::now().checked_sub(LONG).unwrap());
    eventually("the input stalls", || !first.is_live());
    w.look(3);
    let now = w.hub.input(Role::Synth).unwrap();
    assert!(now.is_live() && !Arc::ptr_eq(&now, &first), "the role has a new input");
    assert!(first.is_open(), "the recording's stream is not closed");
    push(0.5, ahead());
    // The loop's track waits while no more sound comes in, so only the synth's is asked about.
    let trouble = server.window_recording().unwrap().trouble;
    assert!(first.is_live() && trouble.as_ref().is_none_or(|t| !t.starts_with("synth")), "{trouble:?}");
    let saved = server.window_record_stop().await.unwrap();
    let (x, _) = ps3300_audio::wav::read_mono(&saved.folder.join("synth.wav"), None).unwrap();
    assert!(x.ends_with(&[0.5; 480]), "{} samples end in what came after the stall", x.len());

    // With no take on it, a stopped input is closed before its device opens again.
    let second = now;
    w.unplug(SYNTH);
    w.plug(SYNTH, 48_000);
    w.look(20);
    assert!(!second.is_open());
    engine.shutdown();
}

/// The device list hangs, as CoreAudio's did for an hour. Looks go on without it, on one thread
/// for all of them; the wait says macOS does not answer; a choice made meanwhile is not held up and
/// is what opens when the answer comes. Seen failing with the list called without the door (the
/// test's own limit passed), with the reason left out (it said macOS lists no inputs), and with a
/// failed choice not kept (the 722 opened).
#[test]
fn a_hung_device_list_costs_one_thread_and_holds_up_no_choice() {
    let mut w = world("hung", "{}", &[(SYNTH, 48_000), ("Scarlett 2i2", 48_000)]);
    let door = Door::new(Duration::from_millis(50));
    let (asked, hang) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(true)));
    let presets = w.dir.join("presets");
    let mut reach = w.home.reach.clone();
    let list = {
        let (plain, door, asked, hang) = (reach.list.clone(), door.clone(), asked.clone(), hang.clone());
        move || {
            let (plain, asked, hang) = (plain.clone(), asked.clone(), hang.clone());
            let answer = door.ask("listing the inputs", move || {
                asked.fetch_add(1, Ordering::SeqCst);
                while *hang.lock().unwrap() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                plain()
            });
            answer.unwrap_or_default()
        }
    };
    (reach.list, reach.presets) = (Arc::new(list), Arc::new(move |_: Option<&Path>| presets.clone()));
    let home = SettingsHome::load(w.dir.join(FILE_NAME), &Flags::default(), reach);
    home.set_door(door.clone());
    home.set_call_devices(w.home.call_devices());
    w.home = home.clone();

    let (done, ended) = mpsc::channel();
    let start = w.start;
    let looks = std::thread::spawn(move || {
        (0..40).for_each(|i| home.look(start + Duration::from_secs(40 * i), &|| true));
        let why = home.waiting();
        // An unnamed microphone is found through the list, so this choice meets the hang as well.
        let engine = engine();
        let changed = home.change(&engine, "a test", |s| (s.synth_input, s.mic_input) = (named("Scarlett"), Some(AudioInput::default()))).unwrap();
        engine.shutdown();
        done.send((why, changed)).unwrap();
    });
    let (why, changed) = ended.recv_timeout(LONG).expect("neither the looks nor the choice wait for the list");
    looks.join().unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 1, "one call hangs, and no other was started");
    assert!(why[0].why.contains("macOS has not answered") && why[0].says.contains("quit this program and open it again"), "{why:?}");
    let mic = &changed.applied.iter().find(|(k, _)| *k == "mic_input").unwrap().1;
    assert!(mic.is_err(), "{mic:?}");

    *hang.lock().unwrap() = false;
    eventually("the hung call returns", || door.stuck().is_none());
    // The microphone's list was refused, so the look has it to open; the synth's needed no list.
    w.look(3000);
    assert_eq!(w.live(Role::Synth).as_deref(), Some("Scarlett 2i2"));
    assert_eq!(w.live(Role::Mic).as_deref(), Some("Scarlett 2i2"));
    assert!(!w.opened.lock().unwrap().iter().any(|(i, _)| i.device == SYNTH), "the old choice never opened");
}

/// A choice made while its device is away is not lost: the input that works stays until the chosen
/// one is there, which then takes its place and is what runs. Turned off, the role stays empty
/// whatever is plugged in. Seen failing with the choice kept only when it opened (the old
/// microphone stayed), and with the wish left standing at a turn-off (it opened again).
#[test]
fn a_choice_that_could_not_open_wins_once_it_can_and_off_stays_off() {
    let w = world("choice", r#"{"mic_input": {"device": "USB Mic", "channel": 1}, "synth_input": null}"#, &[("USB Mic", 48_000)]);
    let engine = engine();
    w.home.wish(BOTH);
    w.look(0);
    w.home.change(&engine, "a test", |s| s.mic_input = named("Scarlett")).unwrap();
    w.look(3);
    assert_eq!(w.live(Role::Mic).as_deref(), Some("USB Mic"), "the one that works stays");
    assert!(w.home.waiting_for(Role::Mic).is_some_and(|s| s.contains("Scarlett")));
    w.plug("Scarlett 2i2", 48_000);
    w.look(20);
    assert_eq!(w.live(Role::Mic).as_deref(), Some("Scarlett 2i2"));
    assert_eq!(w.home.running().mic_input, named("Scarlett"));

    w.unplug("Scarlett 2i2");
    w.look(40);
    w.home.change(&engine, "a test", |s| s.mic_input = None).unwrap();
    assert!(w.home.waiting().is_empty(), "nothing is waited for");
    w.plug("Scarlett 2i2", 48_000);
    let opens = w.opens();
    (0..5).for_each(|i| w.look(60 + 40 * i));
    assert_eq!((w.opens(), w.hub.input(Role::Mic).is_none(), w.hub.input(Role::Synth).is_none()), (opens, true, true));
    engine.shutdown();
}

/// A choice made while a look is opening the old one: the old one is closed and never in the hub.
/// Seen failing with the choice not looked at after the opening (it was put in the hub).
#[test]
fn a_choice_made_while_the_old_one_opens_wins() {
    let w = world("mid-open", "{}", &[(SYNTH, 48_000), ("Scarlett 2i2", 48_000)]);
    let (home, hub) = (w.home.clone(), w.hub.clone());
    let (tx, rx) = mpsc::channel();
    *w.between.lock().unwrap() = Some(Box::new(move || {
        let (choosing, choice) = (home.clone(), home.inputs.state().wishes[0].choice);
        let chosen = std::thread::spawn(move || {
            let engine = engine();
            choosing.change(&engine, "a test", |s| s.synth_input = named("Scarlett")).unwrap();
            engine.shutdown();
        });
        eventually("the choice is made", || home.inputs.state().wishes[0].choice != choice);
        tx.send(chosen).unwrap();
    }));
    w.look(0);
    let after = hub.input(Role::Synth).map(|i| i.device.clone());
    assert_ne!(after.as_deref(), Some(SYNTH), "the old choice is not put in the hub");
    rx.recv_timeout(LONG).unwrap().join().unwrap();
    assert_eq!(w.live(Role::Synth).as_deref(), Some("Scarlett 2i2"));
    assert_eq!(w.open_now(), ["Scarlett 2i2"], "the old one is closed");
}

/// A take that needs the synth input while a look opens it waits for that one: the device is
/// opened once. Seen failing with `found_or_opened` not holding `AudioHub::opening` (two opened).
#[test]
fn a_take_and_a_look_open_the_device_once() {
    let w = world("take", "{}", &[(SYNTH, 48_000)]);
    let (hub, open) = (w.hub.clone(), w.home.reach.open.clone());
    let (tx, rx) = mpsc::channel();
    *w.between.lock().unwrap() = Some(Box::new(move || {
        tx.send(std::thread::spawn(move || hub.found_or_opened(None, 0, &*open).map(|(i, private)| (i.device.clone(), private)))).unwrap();
        // Time for a take that does not wait to open its own; one that waits needs none.
        std::thread::sleep(Duration::from_millis(200));
    }));
    w.look(0);
    let take = rx.recv_timeout(LONG).unwrap().join().unwrap();
    assert_eq!(take, Ok((SYNTH.to_string(), false)), "the take reads the hub's input");
    assert_eq!(w.opens(), 1);
}

/// The call output the settings turn on starts by itself once the synth input and its own device
/// are there, without a refusal in the log for the wait, and follows the synth input when that
/// comes back at another sample rate. Seen failing with the call output not waited for at the
/// synth input's return (it did not start again), and with it tried before the synth input was there (the
/// log had a refusal).
#[test]
fn the_call_output_starts_after_the_input_and_follows_a_new_sample_rate() {
    let (lines, _guard) = crate::test_log::capture();
    let w = world("call", r#"{"call_output": {"on": true}}"#, &[]);
    w.home.wish(BOTH);
    w.outputs.lock().unwrap().push("PS-3300 Call".into());
    w.look(0);
    assert!(w.hub.call_output().is_none() && lines.with(&["refused"]).is_empty(), "the synth input is not there yet: {:#?}", lines.all());
    w.outputs.lock().unwrap().clear();
    w.plug(SYNTH, 48_000);
    w.look(3);
    assert!(w.live(Role::Synth).is_some() && w.hub.call_output().is_none(), "its own device is not there yet");
    w.outputs.lock().unwrap().push("PS-3300 Call".into());
    w.look(6);
    assert_eq!(w.hub.call_output().map(|o| (o.device.clone(), o.sample_rate)), Some(("PS-3300 Call".into(), 48_000)));
    assert!(lines.with(&["refused"]).is_empty(), "{:#?}", lines.all());

    w.unplug(SYNTH);
    w.look(9);
    w.plug(SYNTH, 44_100);
    w.look(12);
    assert_eq!(w.hub.input(Role::Synth).unwrap().sample_rate, 44_100);
    w.hub.check_call();
    assert_eq!(w.hub.call_output().map(|o| o.sample_rate), Some(44_100));

    // Stopped by itself while macOS was away for long, it starts again with the input's return.
    w.unplug(SYNTH);
    w.look(20);
    w.hub.stop_call("a test");
    w.plug(SYNTH, 48_000);
    w.look(40);
    assert!(w.hub.call_output().is_some());
}

/// A call output turned off while it waits does not start. One whose device never comes is refused
/// in the log once, after about a minute of looks. Seen failing with the choice not taken (it
/// started), and with no limit to the looks (no refusal came).
#[test]
fn a_call_output_turned_off_while_it_waits_stays_off_and_one_without_a_device_is_refused_once() {
    let (lines, _guard) = crate::test_log::capture();
    let w = world("call-off", r#"{"call_output": {"on": true}}"#, &[(SYNTH, 48_000)]);
    let engine = engine();
    w.home.wish(BOTH);
    (0..3).for_each(|i| w.look(3 * i));
    w.home.change(&engine, "a test", |s| s.call_output.on = false).unwrap();
    w.outputs.lock().unwrap().push("PS-3300 Call".into());
    (3..6).for_each(|i| w.look(3 * i));
    assert!(w.hub.call_output().is_none(), "off stays off");

    w.outputs.lock().unwrap().clear();
    w.home.change(&engine, "a test", |s| s.call_output.on = true).unwrap();
    let said = lines.with(&["call output refused"]).len();
    (6..60).for_each(|i| w.look(3 * i));
    assert_eq!((said, lines.with(&["call output refused"]).len()), (1, 2), "{:#?}", lines.all());
    engine.shutdown();
}

/// A device that is listed and does not open is tried again after a pause that grows, and logged
/// once. Seen failing with no pause (23 tries).
#[test]
fn a_listed_device_that_does_not_open_is_tried_less_and_less() {
    let (lines, _guard) = crate::test_log::capture();
    let w = world("refuses", "{}", &[(SYNTH, 48_000)]);
    let tries = Arc::new(AtomicUsize::new(0));
    let mut reach = w.home.reach.clone();
    let count = tries.clone();
    reach.open = Arc::new(move |_: Option<&str>, _: u16| {
        count.fetch_add(1, Ordering::SeqCst);
        Err("another program has it".to_string())
    });
    let home = SettingsHome::load(w.dir.join(FILE_NAME), &Flags::default(), reach);
    home.set_call_devices(w.home.call_devices());
    (0..30).for_each(|i| home.look(w.start + Duration::from_secs(3 * i), &|| true));
    let n = tries.load(Ordering::SeqCst);
    assert!((3..=7).contains(&n), "{n} tries in 90 s");
    assert_eq!(lines.with(&["is missing", "another program has it"]).len(), 1, "{:#?}", lines.all());
}

/// While the demo synth plays or a replay holds the microphone, the role is theirs: nothing is
/// waited for and nothing opens. After it the wish stands. Seen failing with each of the two left
/// out of `lent` (the device was opened over it).
#[test]
fn the_demo_and_a_replay_keep_their_role() {
    let w = world("lent", "{}", &[]);
    let engine = engine();
    // Choices not opened yet, which would take the place of an input that is live.
    w.home.change(&engine, "a test", |s| (s.synth_input, s.mic_input) = (named(SYNTH), named("USB Mic"))).unwrap();
    w.look(0);
    assert_eq!(w.home.waiting().len(), 2);
    w.home.start_demo(&engine).unwrap();
    let replay = crate::policy_tools::MicSwap::start(&w.hub, "a test", vec![0.0; 160], 16_000).unwrap();
    let device = |role| w.hub.input(role).unwrap().device.clone();
    let lent = (device(Role::Synth), device(Role::Mic));
    w.plug(SYNTH, 48_000);
    w.plug("USB Mic", 48_000);
    (1..5).for_each(|i| w.look(40 * i));
    assert_eq!((w.opens(), w.home.waiting().len()), (0, 0));
    assert_eq!((device(Role::Synth), device(Role::Mic)), lent);
    drop(replay);
    w.look(300);
    assert_eq!((device(Role::Synth), device(Role::Mic)), (lent.0, "USB Mic".into()));
    w.home.stop_demo(&engine);
    assert_eq!(w.live(Role::Synth).as_deref(), Some(SYNTH));
    engine.shutdown();
}

/// The looking thread does not keep its home: dropped, the home goes, and the thread with it. Seen
/// failing with the thread holding the home itself.
#[test]
fn the_looking_ends_with_the_home() {
    let w = world("ends", "{}", &[(SYNTH, 48_000)]);
    let home = Arc::downgrade(&w.home);
    w.home.start_inputs(AtLaunch::default());
    eventually("the first look comes at once", || w.live(Role::Synth).is_some());
    drop(w);
    eventually("the home is dropped", || home.upgrade().is_none());
}

/// get_synth_status_and_patch says what is waited for, and an empty list with nothing missing. Seen
/// failing with the field left out.
#[tokio::test(flavor = "multi_thread")]
async fn the_status_says_what_is_waited_for() {
    use crate::settings_tools::tests::{call, text};
    let w = world("status", "{}", &[]);
    let engine = engine();
    crate::settings_tools::attach(&engine, w.home.clone());
    let server = crate::server::Ps3300McpServer::with_hub(None, engine.clone(), w.home.library(), w.hub.clone());
    let status = async || serde_json::from_str::<Value>(&text(&call(&server, "get_synth_status_and_patch", serde_json::json!({})).await)).unwrap();
    w.look(0);
    let v = status().await;
    let waits = &v["audio_hub"]["waiting_for"][0];
    assert_eq!((&waits["input"], &waits["why"]), (&"synth".into(), &"macOS lists no audio inputs".into()), "{waits}");
    w.plug(SYNTH, 48_000);
    w.look(3);
    let v = status().await;
    assert_eq!(v["audio_hub"]["waiting_for"], serde_json::json!([]));
    assert_eq!(v["audio_hub"]["inputs"][0]["device"], SYNTH);
    engine.shutdown();
}
