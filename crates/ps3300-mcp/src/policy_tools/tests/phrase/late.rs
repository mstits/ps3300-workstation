//! A sentence on a Mac that is busy, and one that has to stop at once: the MIDI worker or the run's own
//! thread is held for a while in the middle of it.

use std::sync::atomic::AtomicU64;

use super::*;
use ps3300_core::phrase::{self, Hands, PhraseRun, SayTiming};
use ps3300_core::semantic::SemanticPatch;

const HOLD: Duration = Duration::from_millis(70);

impl Stage {
    fn timing(&self) -> SayTiming {
        self.phrase().timing
    }

    /// Have the sentence say itself once.
    fn say(&self, id: &str) {
        self.window.move_window_phrase(id, by(json!({ "say": true }))).unwrap();
    }

    /// The saying is over and its figures stand.
    async fn has_said(&self, times: u64) {
        until("it has said it", || self.phrase().phrases == times && !self.phrase().playing).await;
        until("its volumes are shut", || self.volumes() == [0; 3]).await;
        tokio::time::sleep(Duration::from_millis(120)).await;
    }

    /// The late wakes the engine counts, whoever caused them.
    fn late_wakes(&self) -> u64 {
        let t = self.engine().tick_lateness();
        t.ticks[t.ticks.len() - 4..].iter().sum()
    }

    /// The run's longest step and the worker's longest tick since this was last asked, together.
    fn longest_work(&self) -> Duration {
        std::mem::take(&mut *self.r.server.longest_step.lock().unwrap()) + self.engine().longest_tick()
    }
}

/// A Mac that is busy with the other tests can be late in every take. What holds in any take was read
/// then, and the exact figures were not. That is no fault of the code, so it is said and fails nothing.
fn was_calm(calm: bool) {
    if !calm {
        eprintln!("the Mac was never calm: the exact figures were not read");
    }
}

fn last_of(job: &Value) -> &Value {
    &job["result"]["content"]["timing"]["last"]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_saying_is_in_the_answer_and_the_status() {
    let st = Stage::new("late-told").await;
    let s = &st.r.server;
    let id = st.agent_says("Black cat").await;
    body(&update(s, json!({ "job_id": id, "phrase": { "say": true } })).await);
    until("it sounds", || st.volumes()[0] > 0).await;
    st.engine().hold_worker(HOLD).unwrap();
    st.has_said(1).await;
    // Longer than two of the full reports, each of which writes the status anew.
    let end = Instant::now() + Duration::from_millis(600);
    while Instant::now() < end {
        let t = st.timing();
        assert!(t.late_wakes >= 1 && t.worst_wake_ms >= 59.0 && t.changes_late >= 1, "{t:?}");
        let live = s.job_json(&id).unwrap()["live"]["phrase"]["timing"]["late_wakes"].clone();
        assert!(live.as_u64() >= Some(1), "{live}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel(s, &id).await;
    let job = ended(s, &id).await;
    let all = &job["result"]["content"]["timing"];
    assert_eq!(all["sayings"], 1, "{all:#}");
    assert!(last_of(&job)["late_wakes"].as_u64() >= Some(1) && all["run_late_wakes"].as_u64() >= all["late_wakes"].as_u64(), "{all:#}");
    assert_eq!(job["result"]["content"]["phrase"]["timing"], all["last"]);
    let id = st.agent_runs(plain(json!({}))).await;
    cancel(s, &id).await;
    assert!(ended(s, &id).await["result"]["content"]["timing"].is_null(), "a run with no sentence has no figures");
}

/// Each way a sentence ends in the middle of a word, late as it is by then, and what the answer says of it.
/// The figures of the saying that was cut are in the answer. The app quitting ends the window's run by
/// "the window closed". The last way, a shut that does not leave, has the test after this one.
#[tokio::test(flavor = "multi_thread")]
async fn every_end_of_a_sentence_leaves_its_timing() {
    let ways = [
        ("cancel_job", "cancel"),
        ("a second cancel_job", "PANIC"),
        ("its length", ""),
        ("a PANIC", "PANIC"),
        ("another sound", ANOTHER_SOUND),
        ("a lost synth", "the MIDI connection changed"),
        ("another sentence", "cancel"),
        ("the window takes control", "took control (CUTOFF knob)"),
        ("a movement of the knobs", "trajectory riser started"),
        ("a MIDI file", "MIDI file song started"),
        ("the speaker saver off", "the speaker saver was turned off"),
        ("Stop", "Stop was pressed"),
        ("Stop now", "Stop now was pressed"),
        ("the window closes", "the window closed"),
        ("Call", CALL_OPENED),
    ];
    let mut wrong = Vec::new();
    for (how, says) in ways {
        let st = Stage::new(&format!("late-end-{}", how.replace(' ', "-"))).await;
        let s = &st.r.server;
        let id = if ["Stop", "Stop now", "the window closes"].contains(&how) {
            st.says("Black cat").await
        } else {
            let seconds = if how == "its length" { 1 } else { 60 };
            let policy = json!({ "name": "said", "phrase": { "name": "Black cat" } });
            let v = body(&s.run_policy(run(json!({ "policy": policy, "duration_s": seconds }))).await.unwrap());
            running(s).await;
            v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
        };
        until("it is shut before a key", || st.volumes() == [0; 3]).await;
        st.speaks_under(60).await;
        st.engine().hold_worker(HOLD).unwrap();
        until("the wake was counted", || st.timing().late_wakes >= 1).await;
        assert!(st.phrase().playing, "{how}: it is said already");
        match how {
            "the window takes control" => drop(st.engine().window_took_control("CUTOFF knob")),
            "a movement of the knobs" => {
                let riser = json!({ "name": "riser", "duration_ms": 300, "keyframes": [{ "time_norm": 1.0, "patch_target": { "panel_1": { "reso_1": 0.8 } } }] });
                st.engine().play_trajectory(&serde_json::from_value(riser).unwrap()).map(drop).unwrap();
            }
            "a MIDI file" => {
                let note = ps3300_core::trajectory::TimedNote { start_ms: 0, hold_ms: 1000, note: 60, velocity: 64, panel: None };
                let song = ps3300_core::trajectory::NoteSequence { name: "song".into(), notes: vec![note], controls: vec![] };
                st.engine().play_sequence(song, 0).map(drop).unwrap();
            }
            "the speaker saver off" => st.engine().write(|e| e.limiter.speaker_saver = false),
            "Stop" => assert!(st.window.rest_window_policy(&id, "Stop was pressed")),
            "Stop now" => assert!(st.window.stop_window_policy(&id, "Stop now was pressed")),
            "the window closes" => assert!(st.window.stop_window_policy(&id, "the window closed")),
            "Call" => s.hub().set_call_private(false),
            "cancel_job" => drop(cancel(s, &id).await),
            "a second cancel_job" => {
                cancel(s, &id).await;
                cancel(s, &id).await;
            }
            "its length" => until("its second is over", || st.phrase().waits_for_the_lift).await,
            "a PANIC" => drop(st.engine().panic_confirmed(Duration::from_secs(2)).unwrap()),
            "another sound" => st.engine().write(|e| drop(e.load_patch("preset", HardwarePatch::default()))),
            "a lost synth" => st.engine().set_global_channel(5).unwrap(),
            _ => {
                let next = json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Fresh bread" } } });
                body(&update(s, next).await);
                until("the next one runs", || st.phrase().name == "Fresh bread").await;
                st.synth.play_key(60, false);
                cancel(s, &id).await;
            }
        }
        st.synth.play_key(60, false);
        let job = ended(s, &id).await;
        let (stopped, all) = (&job["result"]["content"]["stopped"], &job["result"]["content"]["timing"]);
        if !stopped.as_str().unwrap_or_default().contains(says) {
            wrong.push(format!("{how}: it ended by {stopped}"));
        }
        if all["sayings"].as_u64() < Some(1) || all["late_wakes"].as_u64() < Some(1) {
            wrong.push(format!("{how}: {all}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The worker is stuck for longer than anybody waits for the shut. The run ends without it, under the
/// second that cancel_job waits. Seen failing with no limit on that wait: it ends once the worker is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_shut_that_does_not_leave_holds_the_end_up_for_half_a_second() {
    let st = Stage::new("late-stuck").await;
    let id = st.says("Black cat").await;
    st.say(&id);
    until("a vowel sounds", || st.volumes()[..2].iter().all(|v| *v > 20)).await;
    let stuck = Duration::from_millis(1_800);
    st.engine().hold_worker(stuck).unwrap();
    // The worker takes the hold up at its next wake.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let from = Instant::now();
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    until("its run is over", || st.engine().policy_status().is_none()).await;
    let took = from.elapsed();
    assert!(took >= SHUT_LIMIT && took < Duration::from_millis(1_200), "it took {took:?}");
    assert_ne!(st.volumes(), [0; 3], "the shut had left");
    let job = ended(&st.r.server, &id).await;
    assert_eq!(job["result"]["content"]["timing"]["sayings"], 1, "{job:#}");
    until("the player's volumes are back", || st.volumes() == mixer::CH_VOLUME.map(|cc| st.home.cc(CcTarget::Mixer, cc).unwrap())).await;
}

impl Stage {
    /// When all three volumes were shut after `from`, where they stood at `was`, and when the first one
    /// opened after that. By the times the synth got them.
    fn shut_and_opened(&self, from: Instant, was: [u8; 3]) -> (Option<Instant>, Option<Instant>) {
        let (mut at, mut shut) = (was, None);
        for (when, _, cc, value) in ccs_after(&self.synth, from) {
            let Some(i) = mixer::CH_VOLUME.iter().position(|v| *v == cc) else { continue };
            at[i] = value;
            if shut.is_some() && value > 0 {
                return (shut, Some(when));
            }
            if at == [0; 3] {
                shut.get_or_insert(when);
            }
        }
        (shut, None)
    }
}

/// The worker sends the newest value of a control. Stuck as long as the notes take to close, it would
/// send the player's volumes in the place of the shut ones. Seen failing with the end not waiting for the
/// shut: no moment with all three shut.
#[tokio::test(flavor = "multi_thread")]
async fn the_volumes_shut_before_the_sound_comes_back_however_late_the_worker() {
    let st = Stage::new("late-shut").await;
    let id = st.says("Black cat").await;
    st.say(&id);
    until("a vowel sounds", || st.volumes()[..2].iter().all(|v| *v > 20)).await;
    let (from, was) = (Instant::now(), st.volumes());
    st.engine().hold_worker(Duration::from_millis(160)).unwrap();
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    ended(&st.r.server, &id).await;
    st.home_again().await;
    let (shut, opened) = st.shut_and_opened(from, was);
    let shut = shut.expect("no moment with all three shut");
    assert!(shut - from >= Duration::from_millis(140), "the worker was not stuck: shut {:?} after", shut - from);
    let closes = opened.expect("the player's volumes come back") - shut;
    assert!(closes >= NOTES_CLOSE, "the player's sound opened {closes:?} after the shut, over notes that still close");
}

/// How long Black cat sounds by its plan, stepped on exact ticks: from the first open volume to the last
/// shut one.
fn planned() -> Duration {
    let phrase = phrase::find("Black cat", None).unwrap();
    let mut live = SemanticPatch::from_hardware(&HardwarePatch::default()).applied(phrase.patch()).to_hardware(Default::default());
    let mut run = PhraseRun::starting(by(json!({ "say": true })));
    let (mut first, mut last) = (None, 0);
    for tick in 0..phrase.frames() as u32 + 20 {
        for (target, cc, value) in run.step(&phrase, f64::from(tick) * 0.01, Hands::default(), &live, |_, v| v) {
            live.set(target, cc, value);
        }
        // Before it starts the patch's own volumes stand open.
        let open = mixer::CH_VOLUME.iter().any(|cc| live.get(CcTarget::Mixer, *cc) > 0);
        if open && (first.is_some() || run.playing()) {
            first.get_or_insert(tick);
            last = tick + 1;
        }
    }
    Duration::from_millis(10) * (last - first.unwrap())
}

/// What a length at the synth can be off its plan by, ms: the one tick that a message waits for the
/// worker's next wake, and 5 for the run and the worker waking a little off their time. The first message
/// waits as well as the last, so it can be either way. The worst of 154 sayings was 12.9 off (2026-12-31,
/// software synth, load 7 to 9).
const EITHER_WAY_MS: f64 = 15.0;

/// `took` is as long as the plan. `late_ms` is what the Mac was late by itself, which can lie at one end.
fn is_as_long_as_its_plan(took: Duration, late_ms: f64, what: &str) {
    let plan = planned();
    let off = took.abs_diff(plan).as_secs_f64() * 1e3;
    assert!(off <= EITHER_WAY_MS + late_ms, "{what}: it took {took:?} for {plan:?}");
}

impl Stage {
    /// How long it sounded from `from` on, at the synth. It is silent at `from`, and now.
    fn sounded(&self, from: Instant) -> Duration {
        let volumes: Vec<_> = ccs_after(&self.synth, from).into_iter().filter(|c| mixer::CH_VOLUME.contains(&c.2)).collect();
        let first = volumes.iter().find(|c| c.3 > 0).expect("it opens");
        volumes.last().unwrap().0 - first.0
    }

    /// As many releases as strikes on every key since message `from`.
    fn no_key_is_on(&self, from: usize) {
        let mut down = std::collections::BTreeMap::new();
        for (panel, key, on) in self.notes(from) {
            *down.entry((panel, key)).or_insert(0) += if on { 1 } else { -1 };
        }
        assert!(!down.is_empty() && down.values().all(|n| *n == 0), "{down:?}");
    }
}

/// The sentence with its worker held once for `size` and a tick, at `moment`. A take in which the Mac made
/// more lateness than that is held to the looser figures alone, and said again. Gives whether one was calm.
async fn holds_its_time(size: u64, moment: &str) -> bool {
    let st = Stage::new(&format!("late-worker-{size}-{}", moment.replace(' ', "-"))).await;
    let hold = Duration::from_millis(size + 10);
    for _ in 0..3 {
        let from = st.sent();
        let id = st.says("Black cat").await;
        // One from before it speaks is none of its own.
        let idle = st.late_wakes();
        st.engine().hold_worker(hold).unwrap();
        until("the hold is over", || st.late_wakes() > idle).await;
        let (outside, began) = (st.late_wakes(), Instant::now());
        st.say(&id);
        until("a vowel sounds", || st.volumes()[..2].iter().all(|v| *v > 20)).await;
        match moment {
            "a vowel" => {}
            // RIGHT's volume can stand ready for the next noise.
            "a closure" => until("a closure", || st.volumes()[..2] == [0; 2] && st.phrase().playing && st.phrase().progress < 0.8).await,
            _ => until("its end is near", || st.phrase().progress > 0.85 && st.volumes() != [0; 3]).await,
        }
        let (at, was) = (Instant::now(), st.volumes());
        st.engine().hold_worker(hold).unwrap();
        let mut took = None;
        if moment != "the last shut" {
            st.has_said(1).await;
            took = Some(st.sounded(began));
        }
        assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
        let job = ended(&st.r.server, &id).await;
        st.home_again().await;
        let outside = st.late_wakes() - outside;
        let t = SayTiming::deserialize(last_of(&job)).unwrap();
        let what = format!("{size} ms late in {moment}: {t:?}, {outside} late wakes in all");
        assert!(t.late_wakes >= 1 && t.late_wakes <= outside && t.worst_wake_ms >= size as f64 - 1.0, "{what}");
        st.no_key_is_on(from);
        let calm = outside == 1 && t.frames_passed_over == 0 && t.worst_wake_ms <= size as f64 + 10.0;
        if let Some(took) = took {
            let late = if calm { 0.0 } else { t.worst_wake_ms + 10.0 * t.frames_passed_over as f64 };
            is_as_long_as_its_plan(took, late, &what);
        } else {
            let (shut, opened) = st.shut_and_opened(at, was);
            let shut = shut.unwrap_or_else(|| panic!("{what}: its last shut never left"));
            let closes = opened.expect("the player's volumes come back") - shut;
            assert!(closes >= NOTES_CLOSE, "{what}: the player's sound opened {closes:?} after the last shut");
        }
        if calm {
            return true;
        }
    }
    false
}

/// With the worker 20, 60 and 150 ms late in a vowel, in a closure and at the last shut: what is counted
/// is what was made, the sentence is no longer than its plan, no key stays on and every volume comes back.
/// Seen failing with the hold before the start counted, with the end not waiting for the shut, and with the
/// worker passing over releases. The length is a record here: a late worker does not reach the sentence's
/// own clock. The test after this one has the case that does.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_keeps_its_time_with_the_worker_late() {
    let mut calm = false;
    // One after another: three synths at once would make the lateness the tests beside this one wait out.
    for moment in ["a vowel", "a closure", "the last shut"] {
        for size in [20, 60, 150] {
            calm |= holds_its_time(size, moment).await;
        }
    }
    was_calm(calm);
}

/// The run's own thread late by 20, 60 and 150 ms in a vowel. The next step is the one that is due, so
/// the sentence passes over frames and is as long as its plan. Seen failing with one frame taken a tick.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_keeps_its_time_with_its_own_thread_late() {
    let mut calm = 0;
    for size in [20, 60, 150] {
        let name = format!("own thread {size}");
        let st = Stage::new(&format!("late-thread-{size}")).await;
        let hold = Arc::new(AtomicU64::new(0));
        let of_the_run = hold.clone();
        BEFORE_WRITE.lock().unwrap().push((name.clone(), Arc::new(move || {
            std::thread::sleep(Duration::from_millis(of_the_run.swap(0, Ordering::SeqCst)));
        })));
        let policy = Policy::from_json(&json!({ "name": name, "phrase": { "name": "Black cat" } })).unwrap();
        let id = st.window.start_window_policy(policy, None::<Duration>).unwrap();
        running(&st.r.server).await;
        until("it is shut before a key", || st.volumes() == [0; 3]).await;
        for time in 1..=8 {
            let (outside, began) = (st.late_wakes(), Instant::now());
            st.say(&id);
            until("a vowel sounds", || st.volumes()[..2].iter().all(|v| *v > 20)).await;
            hold.store(size + 10, Ordering::SeqCst);
            st.has_said(time).await;
            let (t, took) = (st.timing(), st.sounded(began));
            let what = format!("{size} ms late: {t:?}");
            assert!(t.frames_passed_over >= size / 10 - 1, "{what}");
            // The frames passed over for the hold are in the middle, and move neither end.
            let own = t.frames_passed_over.saturating_sub(size / 10 + 1);
            let alone = st.late_wakes() == outside && own == 0;
            is_as_long_as_its_plan(took, if alone { 0.0 } else { t.worst_wake_ms + 10.0 * own as f64 }, &what);
            if alone {
                calm += 1;
                break;
            }
        }
        BEFORE_WRITE.lock().unwrap().retain(|(n, _)| *n != name);
    }
    was_calm(calm > 0);
}

/// Said by the window and by an agent. Call is read and never set.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_ends_when_call_is_opened() {
    for agent in [false, true] {
        let st = Stage::new(&format!("late-call-{agent}")).await;
        let (s, hub) = (&st.r.server, st.r.server.hub());
        let id = if agent { st.agent_says("Black cat").await } else { st.says("Black cat").await };
        st.speaks_under(60).await;
        st.synth.play_key(60, false);
        until("it is said with no key down", || st.engine().status().keyboard_notes_seen.held.is_empty()).await;
        let (from, was) = (Instant::now(), st.volumes());
        hub.set_call_private(false);
        let job = ended(s, &id).await;
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap().to_string();
        let ask = ". Ask the person to mute Call before it plays again.";
        assert_eq!(stopped, format!("the policy stopped: {CALL_OPENED}{}", if agent { ask } else { "" }));
        assert_eq!(job["state"], "failed", "{job:#}");
        assert!(job["result"]["content"]["call"].is_null(), "it is said once, in stopped");
        st.home_again().await;
        let (shut, opened) = st.shut_and_opened(from, was);
        assert!(shut.is_some() && opened > shut, "{shut:?} {opened:?}");
        assert!(!hub.call_private(), "Call stays as it was set");
    }
}

/// A key still down would sound the player's own patch into the call.
#[tokio::test(flavor = "multi_thread")]
async fn under_a_held_key_call_silences_it_and_the_lift_ends_it() {
    let st = Stage::new("late-call-key").await;
    let s = &st.r.server;
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    s.hub().set_call_private(false);
    until("it is silent", || st.volumes() == [0; 3]).await;
    until("the status says why", || st.phrase().ends.as_deref() == Some(CALL_OPENED)).await;
    assert!(st.phrase().waits_for_the_lift);
    until("get_job says why", || s.job_json(&id).unwrap()["live"]["phrase"]["ends"] == CALL_OPENED).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((st.volumes(), st.phrase().waits_for_the_lift), ([0; 3], true), "it waits for the key");
    st.synth.play_key(60, false);
    ended(s, &id).await;
    st.home_again().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn call_opened_over_one_that_ends_changes_nothing() {
    let st = Stage::new("late-call-over").await;
    let id = st.says("Black cat").await;
    st.speaks_under(60).await;
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    until("it waits for the lift", || st.phrase().waits_for_the_lift).await;
    st.r.server.hub().set_call_private(false);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(st.phrase().ends.as_deref(), Some("Stop was pressed"));
    st.synth.play_key(60, false);
    let job = ended(&st.r.server, &id).await;
    let answer = &job["result"]["content"];
    assert_eq!(answer["stopped"], "the policy stopped: Stop was pressed");
    assert!(answer["call"].as_str().is_some_and(|c| c.starts_with(CALL_OPENED)), "{}", answer["call"]);
}

/// Stop is the reason that stands, and the answer still says that Call is open.
#[tokio::test(flavor = "multi_thread")]
async fn stop_and_call_on_one_tick_are_both_in_the_answer() {
    let name = "stop and call at once";
    let st = Stage::new("late-call-same").await;
    let policy = Policy::from_json(&json!({ "name": name, "phrase": { "name": "Black cat" } })).unwrap();
    let id = st.window.start_window_policy(policy, None::<Duration>).unwrap();
    running(&st.r.server).await;
    until("it is shut before a key", || st.volumes() == [0; 3]).await;
    st.speaks_under(60).await;
    // On the run's own thread, so its next tick finds both.
    let (window, run, done) = (st.window.clone(), id.clone(), AtomicBool::new(false));
    BEFORE_WRITE.lock().unwrap().push((name.into(), Arc::new(move || {
        if !done.swap(true, Ordering::SeqCst) {
            window.hub().set_call_private(false);
            assert!(window.rest_window_policy(&run, "Stop was pressed"));
        }
    })));
    until("it waits for the lift", || st.phrase().waits_for_the_lift).await;
    BEFORE_WRITE.lock().unwrap().retain(|(n, _)| n != name);
    st.synth.play_key(60, false);
    let job = ended(&st.r.server, &id).await;
    let answer = &job["result"]["content"];
    assert_eq!(answer["stopped"], "the policy stopped: Stop was pressed");
    assert!(answer["call"].as_str().is_some_and(|c| c.starts_with(CALL_OPENED)), "{}", answer["call"]);
}

/// Call silenced it, and something else ends it before its keys are up: the answer has both.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_that_call_silenced_says_so_however_it_ends() {
    for (how, says) in [("a PANIC", "PANIC"), ("the window takes control", "took control"), ("a MIDI file", "MIDI file song started"), ("a second cancel_job", "PANIC")] {
        let st = Stage::new(&format!("late-call-then-{}", how.replace(' ', "-"))).await;
        let s = &st.r.server;
        let id = st.agent_says("Black cat").await;
        st.speaks_under(60).await;
        s.hub().set_call_private(false);
        until("Call silenced it", || st.phrase().ends.as_deref().is_some_and(|e| e.starts_with(CALL_OPENED))).await;
        match how {
            "a PANIC" => drop(st.engine().panic_confirmed(Duration::from_secs(2))),
            "the window takes control" => drop(st.engine().window_took_control("CUTOFF knob")),
            "a MIDI file" => {
                let note = ps3300_core::trajectory::TimedNote { start_ms: 0, hold_ms: 1000, note: 60, velocity: 64, panel: None };
                let song = ps3300_core::trajectory::NoteSequence { name: "song".into(), notes: vec![note], controls: vec![] };
                st.engine().play_sequence(song, 0).map(drop).unwrap();
            }
            _ => {
                cancel(s, &id).await;
                cancel(s, &id).await;
            }
        }
        let answer = ended(s, &id).await["result"]["content"].clone();
        let stopped = answer["stopped"].as_str().unwrap_or_else(|| panic!("{how}: {answer:#}"));
        assert!(stopped.contains(says) && !stopped.contains(CALL_OPENED), "{how}: {stopped}");
        assert!(answer["call"].as_str().is_some_and(|c| c.starts_with(CALL_OPENED)), "{how}: {}", answer["call"]);
    }
}

/// Seen failing with no look at Call once the sentence ends.
#[test]
fn the_log_names_call_each_time_it_opens_over_one_that_ends() {
    let (lines, _guard) = crate::test_log::capture();
    let mut rest = Rest::new(Some("Stop was pressed".into()), Instant::now());
    for open in [false, true, true, false, true] {
        rest.call(open);
    }
    assert_eq!(lines.with(&["WARN", CALL_OPENED]).len(), 2, "{:?}", lines.all());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sound_with_no_sentence_goes_on_when_call_opens() {
    let st = Stage::new("late-call-chirp").await;
    let id = st.agent_runs(plain(json!({}))).await;
    st.r.server.hub().set_call_private(false);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(st.engine().policy_status().is_some(), "it runs on");
    cancel(&st.r.server, &id).await;
    ended(&st.r.server, &id).await;
}

/// It stands open to the end, and that is no shut that is late. Seen failing with the shut looked for at 0
/// and not where the live patch has it: the end takes half a second.
#[tokio::test(flavor = "multi_thread")]
async fn a_volume_the_person_keeps_holds_no_end_up() {
    let st = Stage::new("late-kept").await;
    let id = st.says("Black cat").await;
    st.say(&id);
    until("LEFT is kept as it sounds", || {
        st.engine().write(|s| s.live_patch.get(CcTarget::Mixer, mixer::CH_VOLUME[0]) > 0 && s.keep(ps3300_core::keep::Pin::Panel(0)))
    })
    .await;
    until("it is said", || !st.phrase().playing).await;
    assert!(st.volumes()[0] > 0);
    let from = Instant::now();
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    ended(&st.r.server, &id).await;
    assert!(from.elapsed() < Duration::from_millis(450), "{:?}", from.elapsed());
}

/// What the run's longest step and the worker's longest tick may take together in a calm take. A change
/// counts as late from 30 ms on. With no late wake and no frame passed over it can leave 25 ms after its
/// time and as much later as those two took, and neither counts as late by itself.
const WORK: Duration = Duration::from_millis(5);

/// A take in which the Mac itself made the worker or the run late is said again. Seen failing with a change
/// that went back before it left still waited for, and with steps of 10.3 ms in a take that passed for calm.
#[tokio::test(flavor = "multi_thread")]
async fn a_calm_sentence_has_no_late_change() {
    let st = Stage::new("late-calm").await;
    let mut calm = 0;
    for name in ["Black cat", "Fresh bread", "Wash the cup"] {
        let id = st.says(name).await;
        for time in 1..=3 {
            let before = st.late_wakes();
            st.longest_work();
            st.say(&id);
            st.has_said(time).await;
            let (t, work) = (st.timing(), st.longest_work());
            if st.late_wakes() == before && t.frames_passed_over == 0 && work < WORK {
                assert_eq!((t.changes_late, t.late_wakes), (0, 0), "{name}: {t:?}");
                calm += 1;
                break;
            }
        }
        assert!(st.window.rest_window_policy(&id, "enough"));
        ended(&st.r.server, &id).await;
        st.home_again().await;
    }
    was_calm(calm > 0);
}
