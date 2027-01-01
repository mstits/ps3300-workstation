use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ps3300_audio::AudioHub;
use ps3300_audio::consent::{self, Source};
use ps3300_core::cc::mixer;
use ps3300_core::hardware::CcTarget;
use ps3300_core::preset::PresetLibrary;
use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage};
use rmcp::handler::server::wrapper::Parameters;

use super::*;

const RATE: u32 = 48_000;

struct Rig {
    server: Ps3300McpServer,
    synth: FakeSynth,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = self.server.engine().panic_confirmed(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn rig(tag: &str, planner: Arc<Planner>) -> Rig {
    let dir = ps3300_core::test_dir::fresh(&format!("plan-{tag}"));
    std::fs::create_dir_all(dir.join("shared")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let synth = FakeSynth::with_panel_response(ProgramImage::from_patch(&Default::default()));
    let config = EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), adopt_edit_buffer: true, ..Default::default() };
    let hub = Arc::new(AudioHub::new());
    hub.set_agent_input_from_window(Some(&dir.join("shared"))).unwrap();
    // As at every launch of the app: no sentence is said into an open Call.
    hub.set_call_private(true);
    let server = Ps3300McpServer::with_hub(Some(&dir), Engine::start(config), PresetLibrary::new(dir.join("presets")), hub).with_planner(planner);
    Rig { server, synth, dir }
}

fn tone(seconds: f64, rate: u32) -> Vec<f32> {
    (0..(seconds * f64::from(rate)).round() as usize).map(|i| 0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin()).collect()
}

impl Rig {
    /// A second of a tone in the file `name`, with a mark of whose it is.
    fn put(&self, name: &str, source: Source) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        wav::write_recording(&path, &tone(1.0, RATE), RATE, &consent::Recording::local(source)).unwrap();
        path
    }

    fn kept(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.join("phrases")).into_iter().flatten().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn phrase(&self, name: &str) -> Phrase {
        self.server.phrases().unwrap().load(name).unwrap().expect("it was not kept")
    }

    fn learn(&self, seconds: f64, name: &str) -> Result<Learning, String> {
        self.server.learn_sentence(&Recording::new(tone(seconds, RATE), RATE).unwrap(), [0.0, seconds], name, "")
    }

    async fn call(&self, args: Value) -> Result<Value, String> {
        said(&self.server.voice_to_gesture(Parameters(serde_json::from_value(args).unwrap())).await.unwrap())
    }

    fn volumes(&self) -> [u8; 3] {
        self.server.engine().read(|s| mixer::CH_VOLUME.map(|cc| s.live_patch.get(CcTarget::Mixer, cc)))
    }
}

fn said(done: &CallToolResult) -> Result<Value, String> {
    let text = serde_json::to_value(done).unwrap()["content"][0]["text"].as_str().unwrap().to_owned();
    if done.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
}

/// "Black cat" with the words it is given.
fn plan(says: &str, made_by: &str) -> Result<String, Unplanned> {
    let mut file = phrase::find("Black cat", None).unwrap().file().clone();
    (file.says, file.made_by) = (says.into(), made_by.into());
    Ok(serde_json::to_string(&file).unwrap())
}

fn at_once() -> Arc<Planner> {
    Arc::new(|_, says, made_by, _| plan(says, made_by))
}

/// A planner that is half way until the gate opens, and then done.
fn gated() -> (Arc<AtomicBool>, Arc<Planner>) {
    let open = Arc::new(AtomicBool::new(false));
    let gate = open.clone();
    let planner = move |_: &[f64], says: &str, made_by: &str, go_on: &mut dyn FnMut(&'static str, f32) -> bool| {
        while !gate.load(Ordering::SeqCst) {
            if !go_on("Working out the voice", 0.5) {
                return Err(Unplanned::Stopped);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        plan(says, made_by)
    };
    (open, Arc::new(planner))
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn end_of(learning: &Learning) -> Step {
    wait("it never ended", || !matches!(learning.now(), Step::Works { .. }));
    learning.now()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn job_ended(r: &Rig, id: &str) -> Value {
    until("the job never ended", || !["running", "cancelling"].contains(&r.server.jobs().get(id).unwrap()["state"].as_str().unwrap())).await;
    r.server.jobs().get(id).unwrap()
}

/// Whose take it is decides, whatever folder it lies in and whatever Settings allow.
#[test]
fn a_private_take_is_neither_listed_nor_read() {
    let r = rig("private", at_once());
    let mic = r.put("recordings/sing.wav", Source::Microphone);
    let old = r.put("recordings/older.wav", Source::Unclassified);
    let hum = r.put("shared/hum.wav", Source::Microphone);
    let outside = r.put("elsewhere.wav", Source::Synth);
    r.put("shared/.half.wav", Source::Synth);
    std::os::unix::fs::symlink(&mic, r.dir.join("shared/to a take.wav")).unwrap();
    std::os::unix::fs::symlink(&outside, r.dir.join("shared/away.wav")).unwrap();
    std::fs::write(r.dir.join("shared/words.wav"), "not a WAV").unwrap();
    let ours = r.put("recordings/sessions/1/take.wav", Source::Synth);
    let theirs = [r.put("shared/clips/greeting.WAV", Source::Unclassified), r.put("shared/met.wav", Source::Unclassified)];
    let listed = || {
        let mut all: Vec<_> = r.server.recordings_to_say().into_iter().map(|o| (o.path, o.name, o.own, o.seconds)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    };
    for allowed in [false, true] {
        r.server.hub().agent_read_mic.set_from_window(allowed);
        let want = [(ours.clone(), "sessions/1/take".into(), true, 1.0), (theirs[0].clone(), "clips/greeting".into(), false, 1.0), (theirs[1].clone(), "met".into(), false, 1.0)];
        assert_eq!(listed(), want);
        for path in [&mic, &old, &hum, &r.dir.join("shared/to a take.wav")] {
            for read in [r.server.recording_to_say(path), r.server.recording_picked(path)] {
                assert!(read.unwrap_err().contains("private recording from the microphone"), "{path:?}");
            }
        }
        let [away, gone] = ["shared/away.wav", "shared/gone.wav"].map(|name| r.dir.join(name));
        for path in [&outside, &away, &gone] {
            assert!(r.server.recording_to_say(path).unwrap_err().contains("cannot find this recording"), "{path:?}");
        }
        // The person may choose one in the system's dialog wherever it lies.
        assert_eq!([&outside, &away].map(|path| r.server.recording_picked(path).unwrap().seconds()), [1.0; 2]);
        assert!(r.server.recording_picked(&gone).unwrap_err().contains("cannot find this recording"));
        assert!(r.server.recording_to_say(&r.dir.join("shared/words.wav")).unwrap_err().contains("save it again as a WAV"));
        for path in [&ours, &theirs[0], &theirs[1]] {
            assert_eq!(r.server.recording_to_say(path).unwrap().seconds(), 1.0, "{path:?}");
        }
    }
    // An input folder around everything makes no take of the app's own less private, and lists none twice.
    r.server.hub().set_agent_input_from_window(Some(&r.dir)).unwrap();
    let all: Vec<PathBuf> = listed().into_iter().map(|o| o.0).collect();
    assert_eq!(all, [outside, ours, theirs[0].clone(), theirs[1].clone()]);
    // The same rule for an agent, who asks through the tool.
    let ask = |path: &Path| r.server.approve_input_paths("voice_to_gesture", json!({ "wav": path, "say_from_a_key": { "name": "Hum" } }).as_object_mut().unwrap());
    r.server.hub().agent_read_mic.set_from_window(false);
    assert!([&mic, &old, &hum].iter().all(|p| ask(p).is_err()) && ask(&theirs[1]).is_ok());
}

/// The player's own are first, however many takes of the synth are newer than they are.
#[test]
fn the_newest_of_the_players_own_recordings_is_first() {
    let r = rig("order", at_once());
    let newer = (0..=MOST_LISTED).map(|n| (format!("recordings/{n}.wav"), 1000 - n as u64));
    for (name, age) in newer.chain([("shared/a.wav".into(), 3000), ("shared/c.wav".into(), 2000)]) {
        let path = r.dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        wav::write_recording(&path, &tone(0.01, RATE), RATE, &consent::Recording::local(Source::Synth)).unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
    }
    let names = || r.server.recordings_to_say().into_iter().map(|o| o.name).collect::<Vec<String>>();
    assert_eq!(names()[..4], ["c", "a", "200", "199"]);
    assert_eq!(names().len(), 2 + MOST_LISTED);
    r.server.hub().set_agent_input_from_window(None).unwrap();
    assert_eq!(names().len(), MOST_LISTED, "a folder that is no longer allowed was still read");
}

/// The planner reads 48 kHz whatever the file has, and only the part that was marked.
#[test]
fn a_part_is_learned_at_the_planners_rate_and_kept_under_its_name() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let ear = heard.clone();
    let r = rig("rates", Arc::new(move |x, says, made_by, _| {
        let crossings = x.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        ear.lock().unwrap().push((x.len(), crossings));
        plan(says, made_by)
    }));
    for rate in [22_050, 44_100, 48_000, 96_000] {
        let name = format!("From {rate}");
        let recording = Recording::new(tone(3.0, rate), rate).unwrap();
        let learning = r.server.learn_sentence(&recording, [0.5, 2.5], &name, " wash the cup ").unwrap();
        assert_eq!(learning.name(), name);
        let Step::Kept(kept) = end_of(&learning) else { panic!("{:?}", learning.now()) };
        let (samples, crossings) = heard.lock().unwrap().pop().unwrap();
        assert!(samples.abs_diff(96_000) <= 2 && crossings.abs_diff(880) <= 2, "{rate}: {samples} samples, {crossings} periods");
        let phrase = r.phrase(&name);
        assert_eq!((kept.name.as_str(), kept.seconds, kept.key), (name.as_str(), phrase.seconds(), phrase.home_key()));
        assert_eq!(phrase.says(), "wash the cup");
        assert!(phrase.file().made_by.starts_with("the app, from 2.00 s of a recording (crc32 "), "{}", phrase.file().made_by);
    }
    // One that says nothing says its name, which is what the page can show.
    end_of(&r.learn(1.0, "Quiet one").unwrap());
    assert_eq!(r.phrase("Quiet one").says(), "Quiet one");
}

/// Brought to the planner's rate, a cut peak is flat no more, so the recording itself is looked at.
#[test]
fn a_distorted_recording_is_refused_whatever_rate_it_has() {
    let r = rig("distorted", at_once());
    for rate in [44_100, 48_000, 192_000] {
        let cut = tone(1.0, rate).into_iter().map(|x| x.clamp(-0.15, 0.15)).collect();
        for (name, samples) in [("Cut", cut), ("Whole", tone(1.0, rate))] {
            let recording = Recording::new(samples, rate).unwrap();
            let learning = r.server.learn_sentence(&recording, [0.0, 1.0], &format!("{name} {rate}"), "").unwrap();
            match end_of(&learning) {
                Step::Failed(why) => assert_eq!((name, why), ("Cut", ps3300_plan::Error::Clipped.to_string())),
                end => assert!(name == "Whole" && matches!(end, Step::Kept(_)), "{name} {rate}: {end:?}"),
            }
        }
    }
    assert_eq!(r.kept(), ["Whole 192000.phrase.json", "Whole 44100.phrase.json", "Whole 48000.phrase.json"]);
}

/// What is learned is the mean of the channels, which hides that one of them is cut flat.
#[tokio::test(flavor = "multi_thread")]
async fn one_distorted_channel_is_enough_to_refuse_a_recording() {
    let r = rig("channels", at_once());
    let whole = tone(1.0, RATE);
    let cut: Vec<f32> = whole.iter().map(|x| x.clamp(-0.15, 0.15)).collect();
    let other: Vec<f32> = (0..RATE).map(|i| 0.1 * (std::f32::consts::TAU * 330.0 * i as f32 / RATE as f32).sin()).collect();
    // A side of an 8-bit recording that nothing was plugged into: it goes one step up and back.
    let empty: Vec<f32> = (0..RATE).map(|i| if i / 1000 % 2 == 0 { 0.0 } else { 1.0 / 128.0 }).collect();
    let path = r.dir.join("shared/two.wav");
    let refused = ps3300_plan::Error::Clipped.to_string();
    for (n, left, right, channel, fine) in [
        (1, &cut, &other, None, false),
        (2, &other, &cut, None, false),
        (3, &whole, &other, None, true),
        (4, &whole, &empty, None, true),
        (5, &cut, &other, Some(1), false),
        (6, &cut, &other, Some(2), true),
    ] {
        crate::measure::tests::write_stereo(&path, left, right, RATE);
        if channel.is_none() {
            let recording = r.server.recording_to_say(&path).unwrap();
            let end = end_of(&r.server.learn_sentence(&recording, [0.0, 1.0], &format!("Window {n}"), "").unwrap());
            assert!(if fine { matches!(end, Step::Kept(_)) } else { end == Step::Failed(refused.clone()) }, "{n}: {end:?}");
        }
        let asked = json!({ "wav": path, "wav_channel": channel, "say_from_a_key": { "name": format!("Tool {n}") } });
        let id = r.call(asked).await.unwrap()["job_id"].as_str().unwrap().to_owned();
        let job = job_ended(&r, &id).await;
        assert!(if fine { job["state"] == "done" } else { job.to_string().contains(&refused) }, "{n}: {job:#}");
    }
    // The file grew shorter between two reads of it.
    let recording = Recording::new(whole, RATE).unwrap().mean_of(|c| (c < 2).then(|| other[..RATE as usize / 2].to_vec()));
    let learning = r.server.learn_sentence(&recording, [0.0, 1.0], "Shorter", "").unwrap();
    assert!(matches!(end_of(&learning), Step::Kept(_)));
}

/// The page holds a recording for as long as it is chosen, and a file may be 25 minutes long.
#[test]
fn only_the_first_minute_of_a_channel_is_held() {
    let long = Recording::new(tone(90.0, 8_000), 8_000).unwrap().mean_of(|c| (c < 2).then(|| tone(90.0, 8_000)));
    assert_eq!(long.channels.iter().map(Vec::capacity).collect::<Vec<_>>(), [60 * 8_000; 2]);
}

/// From a WAV in the player's folder to a sentence that plays, with nothing put in the planner's place.
#[test]
fn a_recording_is_learned_from_the_file_to_the_phrase() {
    let r = rig("really", Arc::new(planned));
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ps3300-plan/tests/fixtures");
    let path = r.dir.join("shared/hiss, vowel, hiss.wav");
    std::fs::copy(fixtures.join("synthetic.wav"), &path).unwrap();
    let recording = r.server.recording_to_say(&path).unwrap();
    let learning = r.server.learn_sentence(&recording, [0.0, recording.seconds()], "Really", "a vowel").unwrap();
    let end = end_of(&learning);
    let phrase = r.phrase("Really");
    assert_eq!(end, Step::Kept(Kept { name: "Really".into(), seconds: phrase.seconds(), key: phrase.home_key() }));
    // It is what the reference makes of the same clip.
    let theirs = Phrase::from_json("Theirs", &std::fs::read_to_string(fixtures.join("synthetic.phrase.json")).unwrap()).unwrap();
    assert_eq!((phrase.home_key(), phrase.seconds(), phrase.says()), (theirs.home_key(), theirs.seconds(), "a vowel"));

    // A recording of nothing is told from one that is cut flat, though it is one level from end to end.
    let nothing = Recording::new(vec![0.0; RATE as usize], RATE).unwrap();
    let learning = r.server.learn_sentence(&nothing, [0.0, 1.0], "Nothing", "").unwrap();
    assert_eq!(end_of(&learning), Step::Failed(ps3300_plan::Error::TooQuiet.to_string()));
    assert_eq!(r.kept(), ["Really.phrase.json"]);
}

/// The planner asks thousands of times whether to go on, and who follows it wants only what moved.
#[test]
fn a_question_that_moves_nothing_wakes_nobody() {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    let r = rig("wakes", Arc::new(move |_, _, _, go_on| {
        while go_on("Working out the voice", 0.5) {
            count.fetch_add(1, Ordering::SeqCst);
        }
        Err(Unplanned::Stopped)
    }));
    let mut learning = r.learn(1.0, "Hello").unwrap();
    wait("it says where it is", || learning.now() == Step::Works { doing: "Working out the voice", done: 0.5 });
    learning.step.mark_unchanged();
    let before = asked.load(Ordering::SeqCst);
    wait("it asks on", || asked.load(Ordering::SeqCst) > before + 100);
    assert!(!learning.step.has_changed().unwrap(), "the same place was told again");
}

/// What stops the save is no fault of the recording.
#[test]
fn a_sentence_that_cannot_be_saved_says_so() {
    let r = rig("unsaved", at_once());
    // A file stands where the folder of the sentences goes.
    std::fs::write(r.dir.join("phrases"), "").unwrap();
    let end = end_of(&r.learn(1.0, "Hello").unwrap());
    assert_eq!(end, Step::Failed("The app could not save this sentence: see whether the disk is full, then learn it again.".into()));
}

#[test]
fn what_cannot_be_learned_is_said_before_any_work() {
    let r = rig("refused", Arc::new(|_, _, _, _| panic!("it was planned")));
    let recording = Recording::new(tone(6.0, RATE), RATE).unwrap();
    let long = "a".repeat(SAYS_MAX + 1);
    for (part, name, says, why) in [
        ([0.0, 4.5], "Hello", "", "The part is 4.5 s long: choose 4 s of it or less."),
        ([1.0, 1.0], "Hello", "", "Mark a part of the recording first."),
        ([7.0, 8.0], "Hello", "", "Mark a part of the recording first."),
        ([0.0, 1.0], " ", "", "Give it a name."),
        ([0.0, 1.0], "Hello!", "", "A name takes up to 40 letters, digits, spaces, hyphens and underscores."),
        ([0.0, 1.0], "Black cat", "", "There is a sentence called “Black cat” already: choose another name."),
        ([0.0, 1.0], "Hello", long.as_str(), "What it says takes up to 200 characters on one line."),
        ([0.0, 1.0], "Hello", "one\ntwo", "What it says takes up to 200 characters on one line."),
    ] {
        assert_eq!(r.server.learn_sentence(&recording, part, name, says).unwrap_err(), why);
    }
    assert!(r.kept().is_empty());
    assert_eq!(Recording::new(Vec::new(), RATE).unwrap_err(), "There is nothing in this recording: choose another.");
}

#[test]
fn one_is_learned_at_a_time_and_a_cancel_keeps_nothing() {
    let (open, planner) = gated();
    let r = rig("one", planner);
    let first = r.learn(1.0, "First").unwrap();
    // Every session of the server is behind the same planner.
    let other = r.server.clone();
    let refused = other.learn_sentence(&Recording::new(tone(1.0, RATE), RATE).unwrap(), [0.0, 1.0], "Second", "").unwrap_err();
    assert_eq!(refused, "The app is learning “First” now: try again when that has ended.");
    wait("it says where it is", || first.now() == Step::Works { doing: "Working out the voice", done: 0.5 });

    assert!(first.halt() && first.halt() && first.is_halted(), "a second press on Cancel is no other answer");
    assert_eq!(end_of(&first), Step::Stopped);
    // The desk is free by the time the end is told.
    let second = r.learn(1.0, "Second").unwrap();
    drop(second);
    wait("a sentence nobody waits for any more goes on", || r.learn(1.0, "Third").is_ok_and(|l| { drop(l); true }));
    assert!(r.kept().is_empty(), "{:?}", r.kept());

    open.store(true, Ordering::SeqCst);
    let mut last = None;
    wait("the desk is free", || { last = r.learn(1.0, "Last").ok(); last.is_some() });
    let last = last.unwrap();
    assert!(matches!(end_of(&last), Step::Kept(_)));
    assert!(!last.halt() && !last.is_halted(), "a cancel after the save was taken for one before it");
    assert_eq!(r.kept(), ["Last.phrase.json"]);
}

/// The planner has asked for the last time and is about to answer with a whole plan.
#[test]
fn a_cancel_in_the_last_moment_keeps_nothing() {
    let (ends, cancelled) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (at_the_end, go) = (ends.clone(), cancelled.clone());
    let r = rig("late", Arc::new(move |_, says, made_by, _| {
        at_the_end.store(true, Ordering::SeqCst);
        while !go.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        plan(says, made_by)
    }));
    let learning = r.learn(1.0, "Hello").unwrap();
    wait("it gets there", || ends.load(Ordering::SeqCst));
    assert!(learning.halt());
    cancelled.store(true, Ordering::SeqCst);
    assert_eq!((end_of(&learning), r.kept().len()), (Step::Stopped, 0));
}

#[test]
fn a_planner_that_breaks_or_refuses_says_so_and_frees_the_desk() {
    let r = rig("broken", Arc::new(|_, says: &str, _, _: &mut dyn FnMut(&'static str, f32) -> bool| match says {
        "breaks" => panic!("a planner that breaks"),
        "refuses" => Err(Unplanned::Why("This recording is too quiet: choose a louder part.".into())),
        "rambles" => Ok("{}".into()),
        _ => Err(Unplanned::Stopped),
    }));
    let recording = Recording::new(tone(1.0, RATE), RATE).unwrap();
    for (says, end) in [
        ("breaks", Step::Failed(BROKE.into())),
        ("refuses", Step::Failed("This recording is too quiet: choose a louder part.".into())),
        ("rambles", Step::Failed(BROKE.into())),
        ("gives up", Step::Stopped),
    ] {
        let learning = r.server.learn_sentence(&recording, [0.0, 1.0], "Hello", says).expect("the desk is free");
        assert_eq!(end_of(&learning), end, "{says}");
    }
    assert!(r.kept().is_empty());
}

/// A performance that says it names the recording, whether the window had it learned from its list or from
/// the system's dialog, or an agent did, and one that says the app's own names none. Seen failing with the
/// path left out of what the window read from the list, of what it read from the dialog, and of what the
/// agent's call read.
#[tokio::test(flavor = "multi_thread")]
async fn what_says_a_learned_sentence_knows_its_recording() {
    let r = rig("knows", at_once());
    let [window, picked, agent] = ["shared/window.wav", "picked.wav", "shared/agent.wav"].map(|name| r.dir.join(name));
    for (path, seconds) in [(&window, 1.0), (&picked, 1.2), (&agent, 1.5)] {
        wav::write_mono(path, &tone(seconds, RATE), RATE).unwrap();
    }
    let listed = r.server.recording_to_say(&window).unwrap();
    let chosen = r.server.recording_picked(&picked).unwrap();
    // Two parts of one length would be the same tone, and so the same recording.
    for (recording, to, name) in [(listed, 0.9, "Mine"), (chosen, 1.1, "Picked")] {
        end_of(&r.server.learn_sentence(&recording, [0.2, to], name, "").unwrap());
    }
    let id = r.call(json!({ "wav": agent, "say_from_a_key": { "name": "Theirs" } })).await.unwrap()["job_id"].as_str().unwrap().to_owned();
    let job = job_ended(&r, &id).await;
    assert!(!job.to_string().contains("agent.wav"), "{job:#}");
    for (name, take) in [("Mine", Some(&window)), ("Picked", Some(&picked)), ("Theirs", Some(&agent)), ("Black cat", None)] {
        let policy = json!({ "name": name, "phrase": { "name": name } });
        let policy = ps3300_core::policy::Policy::from_json_with_files(&policy, r.server.policy_files()).unwrap();
        assert_eq!(r.server.take_of(Some(&policy), &Default::default()).as_ref(), take, "{name}");
    }
}

/// The name was free when it started and is not when it ends: the sentence that has it stays as it is.
#[test]
fn a_name_taken_meanwhile_is_left_to_the_one_who_has_it() {
    let (open, planner) = gated();
    let r = rig("taken", planner);
    let learning = r.learn(1.0, "Hello").unwrap();
    let theirs = phrase::find("Fresh bread", None).unwrap().file().clone();
    r.server.phrases().unwrap().save_new("Hello", &theirs).unwrap();
    open.store(true, Ordering::SeqCst);
    assert_eq!(end_of(&learning), Step::Failed("There is a sentence called “Hello” already: choose another name.".into()));
    assert_eq!((r.phrase("Hello").file(), r.kept().len()), (&theirs, 1));
}

#[cfg(target_os = "macos")]
#[test]
fn the_planner_runs_behind_the_rest_of_the_app_on_a_thread_of_its_own() {
    use objc2_foundation::{NSQualityOfService, NSThread};
    let class = || (NSThread::currentThread().qualityOfService(), std::thread::current().id());
    let seen = Arc::new(Mutex::new(None));
    let at = seen.clone();
    let r = rig("priority", Arc::new(move |_, says, made_by, _| {
        *at.lock().unwrap() = Some(class());
        plan(says, made_by)
    }));
    let ours = class();
    end_of(&r.learn(1.0, "Hello").unwrap());
    let theirs = seen.lock().unwrap().take().unwrap();
    assert_eq!(theirs.0, NSQualityOfService::Utility);
    assert!(theirs.1 != ours.1 && ours.0 != theirs.0 && class() == ours, "{ours:?}, {theirs:?}");
}

/// The crate is asked in its own words, and its stages have ours.
#[test]
fn the_crate_stops_when_it_is_told_to() {
    let buzz: Vec<f64> = (0..24_000).map(|i| 0.3 * (f64::from(i) * 110.0 / 48_000.0).fract()).collect();
    let mut told = Vec::new();
    let stopped = planned(&buzz, "buzz", "a test", &mut |doing, done| {
        told.push((doing, done));
        false
    });
    assert_eq!((stopped, told.as_slice()), (Err(Unplanned::Stopped), &[("Listening to the recording", 0.0)][..]));
}

#[test]
fn a_recording_is_offered_at_its_loudest_and_drawn_from_end_to_end() {
    let short = Recording::new(tone(1.5, RATE), RATE).unwrap();
    assert_eq!((short.loudest(), short.is_cut()), ([0.0, 1.5], false));
    let mut samples = tone(70.0, 8_000);
    let word = 31 * 8_000..33 * 8_000;
    samples.iter_mut().enumerate().filter(|(i, _)| !word.contains(i)).for_each(|(_, x)| *x *= 0.01);
    samples[10] = f32::NAN;
    let long = Recording::new(samples, 8_000).unwrap();
    assert_eq!((long.seconds(), long.is_cut()), (60.0, true));
    let [from, to] = long.loudest();
    assert!((to - from - MOST_S).abs() < 1e-9 && from <= 31.0 && to >= 33.0, "{from} to {to}");
    let level = long.level(300);
    assert_eq!((level.len(), level.iter().copied().fold(0.0, f32::max)), (300, 1.0));
    assert!(level[160] > 0.9 && level[100] < 0.02 && level[299] < 0.02, "{level:?}");
    // The last window is a whole one even where the end is the loudest.
    let mut rising = tone(9.03, RATE);
    rising.iter_mut().enumerate().for_each(|(i, x)| *x *= i as f32 / 433_440.0);
    let [from, to] = Recording::new(rising, RATE).unwrap().loudest();
    assert!((to - from - MOST_S).abs() < 1e-9 && (9.0..=9.03).contains(&to), "{from} to {to}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tool_learns_one_as_a_job_and_its_answer_plays_it() {
    let (open, planner) = gated();
    let r = rig("job", planner);
    let wav = r.put("shared/hello.wav", Source::Unclassified);
    let ask = |name: &str| json!({ "wav": wav, "from_s": 0.2, "to_s": 0.9, "say_from_a_key": { "name": name, "says": "hello there" } });
    let started = r.call(ask("Hello")).await.unwrap();
    let id = started["job_id"].as_str().unwrap().to_owned();
    until("live says where it is", || r.server.jobs().get(&id).unwrap()["live"] == json!({ "doing": "Working out the voice", "done": 0.5 })).await;
    let job = r.server.jobs().get(&id).unwrap();
    assert_eq!((&job["tool"], &job["state"], &job["expected_s"]), (&json!("voice_to_gesture"), &json!("running"), &Value::Null), "{job:#}");
    assert!(r.call(ask("Again")).await.unwrap_err().contains("learning “Hello” now"));
    assert!(r.server.still_running(), "the bridge would stop the engine under it");
    open.store(true, Ordering::SeqCst);

    let job = job_ended(&r, &id).await;
    let made = &job["result"]["content"];
    assert_eq!((&job["state"], &made["kept"], r.kept()), (&json!("done"), &json!("Hello"), vec!["Hello.phrase.json".to_owned()]), "{job:#}");
    assert!(!r.server.still_running());
    // What the answer says to call is what plays it, with the recording gone.
    std::fs::remove_file(&wav).unwrap();
    until("the synth's own sound is read", || r.server.engine().image_on_synth().is_some()).await;
    let mut call = made["run_policy"].clone();
    call["duration_s"] = json!(20);
    said(&r.server.run_policy(Parameters(serde_json::from_value(call).unwrap())).await.unwrap()).unwrap();
    until("it stands shut before a key", || r.server.engine().policy_status().is_some() && r.volumes() == [0; 3]).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    r.synth.play_key(made["home_key"].as_u64().unwrap() as u8, true);
    until("it is said", || r.volumes().iter().any(|v| *v > 0)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_job_sends_no_panic_and_leaves_what_plays_alone() {
    let (_shut, planner) = gated();
    let r = rig("cancel", planner);
    let wav = r.put("shared/hello.wav", Source::Unclassified);
    let id = r.call(json!({ "wav": wav, "say_from_a_key": { "name": "Hello" } })).await.unwrap()["job_id"].as_str().unwrap().to_owned();
    // A run starts beside it.
    until("the synth's own sound is read", || r.server.engine().image_on_synth().is_some()).await;
    let run = json!({ "policy": { "name": "cat", "phrase": { "name": "Black cat" } }, "duration_s": 20 });
    let run = said(&r.server.run_policy(Parameters(serde_json::from_value(run).unwrap())).await.unwrap()).unwrap()["job_id"].as_str().unwrap().to_owned();
    until("the run is up", || r.server.engine().policy_status().is_some()).await;

    let before = r.server.engine().panic_count();
    let cancel = async |id: &str| said(&r.server.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap()).unwrap();
    let answer = cancel(&id).await;
    assert_eq!((&answer["state"], &answer["panic_sent"], r.server.engine().panic_count()), (&json!("cancelling"), &json!(false), before), "{answer:#}");
    let job = job_ended(&r, &id).await;
    assert_eq!((&job["state"], &job["reason"]), (&json!("cancelled"), &json!("it was cancelled, and nothing was kept")), "{job:#}");
    assert!(r.kept().is_empty() && r.server.engine().policy_status().is_some());
    assert_eq!(r.server.jobs().get(&run).unwrap()["state"], "running");
}

/// The server's own end: what it ran on is gone, and the planner is told.
#[test]
fn a_job_whose_server_is_gone_ends_its_planner() {
    let (_shut, planner) = gated();
    let r = rig("gone", planner);
    let wav = r.put("shared/hello.wav", Source::Unclassified);
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    runtime.block_on(r.call(json!({ "wav": wav, "say_from_a_key": { "name": "Hello" } }))).unwrap();
    assert!(r.learn(1.0, "Second").is_err(), "it is at work");
    drop(runtime);
    wait("the planner goes on alone", || r.learn(1.0, "Second").is_ok());
    assert!(r.kept().is_empty());
}

#[tokio::test]
async fn a_mistake_in_the_call_is_said_at_once_and_starts_nothing() {
    let r = rig("mistakes", Arc::new(|_, _, _, _| panic!("it was planned")));
    let wav = r.dir.join("shared/long.wav");
    wav::write_mono(&wav, &tone(6.0, RATE), RATE).unwrap();
    for (more, why) in [
        (json!({ "say_from_a_key": { "name": "Long" } }), "The part is 6.0 s long: choose 4 s of it or less."),
        (json!({ "to_s": 2.0, "say_from_a_key": { "name": "Black cat" } }), "There is a sentence called “Black cat” already"),
        (json!({ "to_s": 2.0, "say_from_a_key": { "name": "Long" }, "play": true }), "say_from_a_key goes with wav, wav_channel, from_s and to_s only"),
        (json!({ "to_s": 2.0, "say_from_a_key": { "name": "Long" }, "play_from_a_key": { "name": "Long" } }), "leave out the rest"),
    ] {
        let mut args = more;
        args["wav"] = json!(wav);
        let said = r.call(args).await.unwrap_err();
        assert!(said.contains(why), "{said}");
    }
    assert!(r.server.jobs().list().is_empty() && r.kept().is_empty());
}
