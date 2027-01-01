//! Runs played from keys: with no mic, and with the keys the window has on screen; and runs pushed,
//! from the window and by update_policy (`push`).

use super::*;

mod push;

async fn successive_presses(tag: &str) -> [ps3300_midi::KeyboardNotesSeen; 3] {
    let r = rig(tag, None);
    let keyboard = || r.server.engine().status().keyboard_notes_seen;
    let up = keyboard();
    r.fake.play_key(84, true);
    until("first C6", || keyboard().held == [84]).await;
    let first = keyboard();
    r.fake.play_key(84, false);
    r.fake.play_key(84, true);
    until("fresh C6", || keyboard().note_ons[0] == 2).await;
    let second = keyboard();
    assert_ne!(first.hold_id(84), second.hold_id(84));
    r.fake.play_key(84, false);
    until("last lift", || keyboard().held.is_empty()).await;
    [up, first, second]
}

#[tokio::test(flavor = "multi_thread")]
async fn physical_repeats_need_an_unshared_key_on_the_same_connection() {
    let [_, first, second] = successive_presses("repeat-owner").await;
    let repeat = |route, old_screen: &[u8], now_screen: &[u8], old_played: &[u8], now_played: &[u8]| {
        let mut holds = PhysicalHolds::default();
        assert!(holds.read(1, &first, old_screen, old_played).is_empty());
        holds.read(route, &second, now_screen, now_played)
    };
    let shared = &[84];
    assert_eq!(repeat(1, &[81], &[], &[], &[81]), [84]);
    let cases = [
        repeat(1, shared, shared, &[], &[]),
        repeat(1, shared, &[], &[], &[]),
        repeat(1, &[], shared, &[], &[]),
        repeat(1, &[], &[], shared, &[]),
        repeat(1, &[], &[], &[], shared),
        repeat(2, &[], &[], &[], &[]),
    ];
    assert!(cases.iter().all(Vec::is_empty), "unproven attacks {cases:?}");
}

/// A flush is a discontinuity even on the same port. This also covers
/// the interval between publishing a new route and clearing its old keys.
#[tokio::test(flavor = "multi_thread")]
async fn physical_repeats_cannot_bridge_a_flush_with_a_matching_route() {
    let r = rig("repeat-reset", None);
    let engine = r.server.engine();
    let keyboard = || engine.status().keyboard_notes_seen;
    let mut holds = PhysicalHolds::default();
    r.fake.play_key(84, true);
    until("before reset", || keyboard().held == [84]).await;
    let route = engine.route_generation();
    assert!(holds.read(route, &keyboard(), &[], &[]).is_empty());
    engine.panic_confirmed(Duration::from_secs(4)).unwrap();
    r.fake.play_key(84, true);
    until("after reset", || keyboard().held == [84]).await;
    assert_eq!(engine.route_generation(), route);
    let repeats = holds.read(route, &keyboard(), &[], &[]);
    r.fake.play_key(84, false);
    until("last lift", || keyboard().held.is_empty()).await;
    assert!(repeats.is_empty(), "an old key triggered a repeat after reset: {repeats:?}");
}

/// Ten observation phases at 100 Hz. Compare the same key history with
/// and without the press identities. Gap 0 is one uninterrupted hold.
#[tokio::test(flavor = "multi_thread")]
async fn physical_repeats_survive_a_missing_observation_without_doubling_a_hold() {
    use ps3300_core::policy::{CharacterEnergy, STAGE_SENSITIVITY_DB, chirp_mode};
    let [up, first, second] = successive_presses("repeat-phase").await;
    for name in ["Bright", "Low"] {
        let mut spec = chirp_mode(STAGE_SENSITIVITY_DB);
        let c = spec.character.as_mut().unwrap();
        c.name = name.into();
        c.hold_phrase = true;
        c.energy_input = Some(CharacterEnergy::CHORD_SIZE);
        let policy = Policy::new(spec).unwrap();
        let starts = |gap, skip: bool, phase, track: bool| {
            let mut holds = PhysicalHolds::default();
            let mut runner = Runner::new(policy.clone());
            let mut patch = ps3300_core::HardwarePatch::default();
            let mut notes = Vec::new();
            for tick in 0..40 {
                if tick == 10 && skip { continue; }
                let ms = 10 * tick + phase;
                let seen = if (20..100).contains(&ms) || (gap == 0 && (100..320).contains(&ms)) {
                    &first
                } else if (100 + gap..320).contains(&ms) {
                    &second
                } else {
                    &up
                };
                let time_s = f64::from(ms) / 1000.;
                let repeats = holds.read(1, seen, &[], &[]);
                let inputs = PolicyInputs {
                    time_s, keys: seen.held.clone(),
                    physical_repeats: if track { repeats } else { Vec::new() },
                    ..Default::default()
                };
                for w in runner.tick(time_s, &inputs, &patch) { patch.set(w.target, w.cc, w.value); }
                notes.extend(runner.take_notes().iter().map(|note| note.midi()));
            }
            let live = runner.live_character().unwrap();
            assert!(runner.sounding().is_empty() && !live.playing && live.held_keys == 0);
            assert!(matches!(live.phrases, 1 | 2));
            assert_eq!(notes, [[0x91,84,64], [0x81,84,0]].repeat(live.phrases as usize));
            live.phrases
        };
        for (gap, skip, old) in [(0,false,0), (4,false,4), (12,false,10), (12,true,2), (24,true,10)] {
            let counts = [false, true].map(|track| (0..10).filter(|&phase| starts(gap, skip, phase, track) == 2).count());
            assert_eq!(counts, [old, if gap > 0 { 10 } else { 0 }], "{name} gap {gap}, skipped {skip}");
        }
    }
}

/// Pause the runner, not the MIDI worker. Both messages must have landed
/// between the same two policy observations, irrespective of machine load.
#[tokio::test(flavor = "multi_thread")]
async fn a_physical_repeat_between_policy_ticks_restarts_the_character_and_center_once() {
    use ps3300_core::policy::{CharacterEnergy, STAGE_SENSITIVITY_DB, chirp_mode};
    for (tag, name, cancel) in [
        ("bright-repeat", "Bright", false),
        ("low-repeat", "Low", false),
        ("repeat-panic", "Bright", true),
    ] {
        let r = rig(tag, None);
        let s = &r.server;
        s.hub().set_call_private(true);
        let before = s.engine().live_patch();
        let mut spec = chirp_mode(STAGE_SENSITIVITY_DB);
        spec.name = tag.into();
        let c = spec.character.as_mut().unwrap();
        c.name = name.into();
        c.hold_phrase = true;
        c.energy_input = Some(CharacterEnergy::CHORD_SIZE);
        let from = Instant::now();
        let id = s.start_window_policy(Policy::new(spec).unwrap(), Duration::from_secs(30)).unwrap();
        let live = || s.job_json(&id).unwrap()["live"].clone();
        until("ready", || live()["ticks"].is_number()).await;
        let (engine, fake) = (s.engine().clone(), r.fake.clone());
        let done = Arc::new(AtomicBool::new(false));
        let once = done.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stopped = cancelled.clone();
        BEFORE_WRITE.lock().unwrap().push((tag.into(), Arc::new(move || {
            if once.load(Ordering::SeqCst) {
                // The next batch carries the repeat. Invalidate its ticket
                // after the runner computed the events, before submission.
                if cancel && !stopped.swap(true, Ordering::SeqCst) {
                    engine.panic_confirmed(Duration::from_secs(4)).unwrap();
                }
                return;
            }
            if !notes_after(&fake, from).contains(&(0x91, 84, 64)) {
                return;
            }
            fake.play_key(84, false);
            fake.play_key(84, true);
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                let seen = engine.status().keyboard_notes_seen;
                if seen.note_ons[0] == 2 && seen.note_offs[0] == 1 && seen.held == [84] {
                    break;
                }
                assert!(Instant::now() < deadline, "worker did not read both edges");
                std::thread::sleep(Duration::from_millis(2));
            }
            once.store(true, Ordering::SeqCst);
        })));
        r.fake.play_key(84, true);
        until("repeat between ticks", || done.load(Ordering::SeqCst)).await;
        if cancel {
            until("panic before the repeat", || cancelled.load(Ordering::SeqCst)).await;
        }
        BEFORE_WRITE.lock().unwrap().retain(|(n, _)| n != tag);
        if cancel {
            ended(s, &id).await;
            r.fake.play_key(84, false);
            // PANIC drops queued notes and uses All Notes Off / All Sound
            // Off. Check the releases following the attack on the actual
            // fake wire, even if a separate note-off was also flushed.
            let wire = r.fake.received_timed();
            let start = wire.iter().position(|(at, m)| *at >= from && m == &[0x91,84,64]).unwrap();
            let after = &wire[start + 1..];
            for cc in [123, 120] {
                assert!(after.iter().any(|(_, m)| m == &[0xb1, cc, 0]));
            }
            assert!(after.iter().all(|(_, m)| m.len() != 3 || m[0] & 0xf0 != 0x90 || m[2] == 0));
            assert!(s.engine().status().keyboard_notes_seen.held.is_empty());
            assert_eq!(s.engine().live_patch().diff(&before).count(), 0);
            assert!(s.hub().call_private() && r.fake.program_writes().is_empty());
            continue;
        }
        let tick = live()["ticks"].as_u64().unwrap();
        until("after the repeat", || live()["ticks"].as_u64().unwrap() >= tick + 3).await;
        let phrases = live()["character"]["phrases"].clone();
        r.fake.play_key(84, false);
        until("release", || live()["character"]["held_keys"] == 0 && sent(&r, from, 0x81, 84)).await;
        assert!(s.stop_window_policy(&id, "done"));
        ended(s, &id).await;
        let notes = notes_after(&r.fake, from);
        assert_eq!(s.engine().live_patch().diff(&before).count(), 0);
        assert!(s.hub().call_private() && r.fake.program_writes().is_empty());
        assert_eq!(phrases, 2, "{name} on wire {notes:?}");
        assert_eq!(notes, [(0x91,84,64), (0x81,84,0), (0x91,84,64), (0x81,84,0)]);
    }
}

/// Wait up to 5 s for `done`.
pub(super) async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The loudest panel volume in the live patch.
fn loudest(s: &Ps3300McpServer) -> u8 {
    s.engine().read(|st| [mixer::CH1_VOLUME, mixer::CH2_VOLUME, mixer::CH3_VOLUME].map(|cc| st.live_patch.get(CcTarget::Mixer, cc)).into_iter().max().unwrap_or(0))
}

/// A policy with no patch of its own but one rule on the time, so only the window's keys play.
fn plain() -> Policy {
    Policy::new(serde_json::from_value(ramp_policy()).unwrap()).unwrap()
}

/// The note `status`, `key` has been sent since `from`: on when `status` is 9xh, off when 8xh.
fn sent(r: &Rig, from: Instant, status: u8, key: u8) -> bool {
    notes_after(&r.fake, from).iter().any(|n| (n.0, n.1) == (status, key))
}

/// A synth input that is silent until the flag given back is set, then over the guard's ceiling.
fn synth_input(r: &Rig) -> Arc<AtomicBool> {
    const SR: u32 = 8000;
    let (input, mut w) = HubInput::synthetic("Test synth", 0, SR);
    w.push(&[0.0; 160]);
    r.server.hub().insert(Role::Synth, input);
    let (stop, loud) = (r.stop.clone(), Arc::new(AtomicBool::new(false)));
    let level = loud.clone();
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            w.push(&[if level.load(Ordering::SeqCst) { 0.9 } else { 0.0 }; 160]);
            std::thread::sleep(Duration::from_millis(15));
        }
    });
    loud
}

/// Each mode that can be played from its keys starts with no mic open, says the mic is missing, and
/// opens a volume under a key. Vocoder, and a policy that only a voice moves, still refuse. Seen
/// failing with `keys_suffice` left out of `policy_can_start`: talkbox was refused for its mic.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_whose_keys_suffice_starts_with_no_mic_and_plays_them() {
    let r = rig("keys-no-mic", None);
    let s = &r.server;
    // Sing's pots go in a dump, built on the synth's own edit buffer.
    r.fake.set_edit_buffer(ps3300_midi::ProgramImage::from_patch(&Default::default()));
    s.engine().request_current_dump();
    until("no edit buffer", || s.engine().has_edit_buffer()).await;
    let window = s.new_session();
    let mode = |name: &str| Policy::new(policy::factory_at(name, 0.0, Singing::default()).unwrap()).unwrap();
    for name in ["talkbox", "match", "voice", "sing", "robot", "chirp", "chirp_voice", "weird"] {
        let id = window.start_window_policy(mode(name), Duration::from_secs(60)).unwrap_or_else(|e| panic!("{name}: {e}"));
        running(s).await;
        assert_eq!(window.window_policy_without_mic(&id).as_deref(), Some("no mic input is open"), "{name}");
        until(&format!("{name} sounds with no key: {}", loudest(s)), || loudest(s) == 0).await;
        r.fake.play_key(60, true);
        until(&format!("{name} opens no volume under a key"), || loudest(s) > 0 && window.window_policy_ended(&id).is_none()).await;
        r.fake.play_key(60, false);
        assert!(window.stop_window_policy(&id, "the next"), "{name} was still running");
        ended(s, &id).await;
    }
    let voice = serde_json::from_value(json!({"name": "v", "rules": [{"id": "v", "input": "voice_level_dbfs",
        "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}]}));
    let e = window.start_window_policy(Policy::new(voice.unwrap()).unwrap(), Duration::from_secs(5)).unwrap_err();
    assert!(e.contains("no mic input open"), "{e}");
    let (synth, mut w) = HubInput::synthetic("synth", 0, 16_000);
    w.push(&[0.0; 160]);
    s.hub().insert(Role::Synth, synth);
    let e = window.start_window_policy(mode("vocoder"), Duration::from_secs(5)).unwrap_err();
    assert!(e.contains("no mic input open"), "vocoder: {e}");
}

/// Talkbox goes on when its mic closes, from its keys, and reads the next mic that delivers; each
/// change is kept for the window. A policy only a voice moves ends with its mic. Seen failing with
/// the loop ending on any dead mic: the run was over and nothing said the mic was missing; and with
/// `Ear::find` never called: the second mic was not taken up.
#[tokio::test(flavor = "multi_thread")]
async fn a_mode_whose_keys_suffice_outlives_its_mic_and_takes_up_the_next() {
    const SR: usize = 16_000;
    let r = rig("keys-mic-dies", None);
    let s = &r.server;
    let window = s.new_session();
    let open = |name: &str| {
        let (input, mut w) = HubInput::synthetic(name, 0, SR as u32);
        w.push(&[0.0; 160]);
        s.hub().insert(Role::Mic, input.clone());
        let flag = r.stop.clone();
        std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                w.push(&[0.0; SR / 100]);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        input
    };
    let first = open("First Mic");
    let id = window.start_window_policy(Policy::new(policy::talkbox()).unwrap(), Duration::from_secs(60)).unwrap();
    running(s).await;
    assert_eq!(window.window_policy_without_mic(&id), None);
    assert!(window.a_run_reads_the_mic());
    first.close();
    until("the closed mic is not said", || window.window_policy_without_mic(&id).is_some()).await;
    assert!(!window.a_run_reads_the_mic(), "the page would say that a closed mic shapes the sound");
    assert!(window.window_policy_without_mic(&id).unwrap_or_default().contains("First Mic is closed"));
    r.fake.play_key(60, true);
    until("no key plays without the mic", || loudest(s) > 0).await;
    r.fake.play_key(60, false);
    let second = open("Second Mic");
    until("the next mic is not taken up", || window.window_policy_without_mic(&id).is_none()).await;
    assert_eq!(window.window_policy_ended(&id), None);
    assert!(window.stop_window_policy(&id, "done"));
    ended(s, &id).await;

    let voice = serde_json::from_value(json!({"name": "v", "rules": [{"id": "v", "input": "voice_level_dbfs",
        "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}]}));
    let id = window.start_window_policy(Policy::new(voice.unwrap()).unwrap(), Duration::from_secs(60)).unwrap();
    running(s).await;
    second.close();
    ended(s, &id).await;
    assert!(window.window_policy_ended(&id).unwrap().contains("the mic input stopped: Second Mic is closed"));
    r.stop.store(true, Ordering::SeqCst);
}

/// White noise at `dbfs`, `n` samples from the `i`th on.
fn hiss(i: usize, n: usize, dbfs: f32) -> Vec<f32> {
    (i..i + n).map(|i| noise(7, i as u64) * 3f32.sqrt() * 10f32.powf(dbfs / 20.0)).collect()
}

/// A sawtooth on `midi` at a peak of `peak`, `n` samples from the `i`th on.
fn saw(i: usize, n: usize, midi: f64, peak: f32, sr: usize) -> Vec<f32> {
    let hz = 440.0 * ((midi - 69.0) / 12.0).exp2();
    (i..i + n).map(|i| ((i as f64 * hz / sr as f64).fract() * 2.0 - 1.0) as f32 * peak).collect()
}

/// A mic called `name`, fed 10 ms at a time by `sound(first sample, how many)` until it closes,
/// after 2 s of it that are heard before anyone reads it.
fn mic_of(r: &Rig, name: &str, sr: usize, mut sound: impl FnMut(usize, usize) -> Vec<f32> + Send + 'static) -> Arc<HubInput> {
    let (input, mut w) = HubInput::synthetic(name, 0, sr as u32);
    let mut at = 2 * sr;
    w.push(&sound(0, at));
    r.server.hub().insert(Role::Mic, input.clone());
    let (stop, fed) = (r.stop.clone(), input.clone());
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) && fed.is_open() {
            w.push(&sound(at, sr / 100));
            at += sr / 100;
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    input
}

fn over_gate(s: &Ps3300McpServer) -> Option<f32> {
    s.engine().policy_status().and_then(|p| p.voice_over_gate_db)
}

/// The room belongs to the mic that hears it. A run that began in a quiet one and takes up a mic in
/// a noisy one says no voice is heard there from its first reading, and none while it has no mic.
/// Seen failing with the first mic's room kept by `Ear::find`: the noise was heard as a voice, 11.8 dB over
/// the gate; and with `follow_voice(None)` left out where a mic is lost: the last reading stood.
#[tokio::test(flavor = "multi_thread")]
async fn a_mic_taken_up_mid_run_brings_its_own_room() {
    const SR: usize = 16_000;
    let r = rig("keys-mic-room", None);
    let s = &r.server;
    let window = s.new_session();
    let first = mic_of(&r, "Quiet Mic", SR, |i, n| hiss(i, n, -85.0));
    let id = window.start_window_policy(Policy::new(policy::talkbox()).unwrap(), Duration::from_secs(60)).unwrap();
    until("the first mic is not read", || over_gate(s).is_some_and(|o| o < 0.0)).await;
    first.close();
    until("the closed mic is not said", || window.window_policy_without_mic(&id).is_some()).await;
    assert_eq!(over_gate(s), None, "no mic hears nothing");
    mic_of(&r, "Noisy Mic", SR, |i, n| hiss(i, n, -20.0));
    until("the next mic is not read", || over_gate(s).is_some()).await;
    let loudest = {
        let (end, mut most) = (Instant::now() + Duration::from_millis(400), f32::MIN);
        while Instant::now() < end {
            most = most.max(over_gate(s).unwrap_or(f32::MIN));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        most
    };
    assert!(loudest < 0.0, "the room's noise is heard as a voice, {loudest:.1} dB over the gate");
    assert_eq!(window.window_policy_ended(&id), None);
    assert!(window.stop_window_policy(&id, "done"));
    ended(s, &id).await;
    r.stop.store(true, Ordering::SeqCst);
}

/// HEARD and the hand-over are one answer. The note a key plays, over the gate in the mic, is the
/// synth's and lights nothing; a voice on another note over it does, and leads. Seen failing with
/// the gate's reading shown as it is: the synth stood 14 dB over the gate as a voice.
#[tokio::test(flavor = "multi_thread")]
async fn the_synth_in_the_mic_is_not_shown_as_a_voice() {
    const SR: usize = 16_000;
    let r = rig("keys-mic-synth", None);
    let s = &r.server;
    let window = s.new_session();
    // 0 a quiet room, 1 the synth's C in it, 2 a voice on another note over that.
    let hears = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let what = hears.clone();
    mic_of(&r, "Open Mic", SR, move |i, n| match what.load(Ordering::SeqCst) {
        0 => hiss(i, n, -85.0),
        1 => saw(i, n, 48.0, 0.05, SR),
        _ => saw(i, n, 53.0, 0.4, SR),
    });
    let id = window.start_window_policy(Policy::new(policy::talkbox()).unwrap(), Duration::from_secs(60)).unwrap();
    until("the mic is not read", || over_gate(s).is_some_and(|o| o < 0.0)).await;
    r.fake.play_key(60, true);
    until("the key sounds nothing", || loudest(s) > 0).await;
    hears.store(1, Ordering::SeqCst);
    let (end, mut shown) = (Instant::now() + Duration::from_millis(1500), None);
    while Instant::now() < end {
        shown = shown.max(over_gate(s).filter(|o| *o >= 0.0).map(|o| o as i32));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(shown, None, "the synth is shown as a voice, dB over the gate");
    hears.store(2, Ordering::SeqCst);
    until("a voice over the synth is not shown", || over_gate(s).is_some_and(|o| o > 0.0)).await;
    assert!(window.stop_window_policy(&id, "done"));
    ended(s, &id).await;
    r.stop.store(true, Ordering::SeqCst);
}

/// The policy swapped into a run decides whether a mic is missing: one that reads the voice says so
/// when none is open, by update_policy's answer and for the window, one that reads none clears it,
/// and a run of that one outlives a mic nobody reads. Seen failing with `mic_missing` left alone by
/// the swap (null for Match), with the run ended by any mic that stopped, and with that mic reported
/// as missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_swap_says_whether_the_new_policy_misses_a_mic() {
    let r = rig("keys-swap-mic", None);
    let s = &r.server;
    s.hub().agent_record_mic.set_from_window(true);
    let window = s.new_session();
    let v = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 60}))).await.unwrap());
    let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
    running(s).await;
    assert_eq!((window.window_policy_without_mic(&id), &v["mic_missing"]), (None, &Value::Null), "a ramp reads no voice");
    let swap = |v: Value| {
        let id = id.clone();
        async move {
            let mut p = v;
            p["job_id"] = json!(id);
            let done = s.update_policy(Parameters(serde_json::from_value(p).unwrap())).await.unwrap();
            assert_ne!(done.is_error, Some(true), "{}", text(&done));
            body(&done)["mic_missing"].clone()
        }
    };
    assert_eq!(swap(json!({"factory": "match"})).await, "no mic input is open");
    assert_eq!(window.window_policy_without_mic(&id).as_deref(), Some("no mic input is open"));
    assert_eq!(swap(json!({"policy": ramp_policy()})).await, Value::Null);
    assert_eq!(window.window_policy_without_mic(&id), None, "a policy that reads no voice misses none");

    // With a mic open the new policy misses none, and takes it up.
    let (input, mut w) = HubInput::synthetic("Test Mic", 0, 16_000);
    w.push(&[0.0; 160]);
    s.hub().insert(Role::Mic, input.clone());
    let feeding = r.stop.clone();
    std::thread::spawn(move || {
        while !feeding.load(Ordering::SeqCst) {
            w.push(&[0.0; 160]);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    assert_eq!(swap(json!({"factory": "match"})).await, Value::Null);
    let slot = s.policies().get(&id).unwrap();
    until("the mic is not taken up", || lock_slot(&slot).mic).await;
    assert_eq!(swap(json!({"policy": ramp_policy()})).await, Value::Null);
    flushed().await;
    input.close();
    until("the run still holds the closed mic", || !lock_slot(&slot).mic || window.window_policy_ended(&id).is_some()).await;
    assert_eq!(window.window_policy_ended(&id), None, "the ramp reads no voice");
    assert_eq!(window.window_policy_without_mic(&id), None);
    s.jobs().cancel(&id);
    s.engine().stop_and_panic();
    ended(s, &id).await;
    r.stop.store(true, Ordering::SeqCst);
}

/// A run that starts before its mic has opened takes up what an earlier run learned of the voice on
/// that mic when it opens, as a run that starts with it open does. Seen failing with the profile read
/// only at the start: "the studio singers".
#[tokio::test(flavor = "multi_thread")]
async fn a_mic_that_opens_during_the_run_brings_its_voice_profile() {
    let r = rig("keys-late-mic", None);
    r.server.hub().agent_record_mic.set_from_window(true);
    r.fake.set_edit_buffer(ps3300_midi::ProgramImage::from_patch(&Default::default()));
    r.server.engine().request_current_dump();
    until("no edit buffer", || r.server.engine().has_edit_buffer()).await;
    let profiles = r.dir.join("voice_profiles");
    let s = r.server.clone();
    // 600 readings of 0 on key 60: count, pitch, pitch squared, reading, reading squared, product.
    let line = [600.0, 36_000.0, 2_160_000.0, 0.0, 0.0, 0.0];
    let kept = policy::VoiceProfile { lines: [line; 3], habits: None };
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join("Late_Mic-ch0.json"), serde_json::to_string(&kept).unwrap()).unwrap();
    let from = |job: &Value| job["result"]["content"]["sung"]["voicing_started_from"].clone();
    let v = body(&s.run_policy(run(json!({"factory": "sing", "duration_s": 60}))).await.unwrap());
    let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
    running(&s).await;
    let (input, mut w) = HubInput::synthetic("Late Mic", 0, 16_000);
    w.push(&[0.0; 160]);
    s.hub().insert(Role::Mic, input);
    let feeding = r.stop.clone();
    std::thread::spawn(move || {
        while !feeding.load(Ordering::SeqCst) {
            w.push(&[0.0; 160]);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let slot = s.policies().get(&id).unwrap();
    until("the mic is not taken up", || lock_slot(&slot).mic).await;
    flushed().await;
    s.jobs().cancel(&id);
    s.engine().stop_and_panic();
    let job = ended(&s, &id).await;
    assert_eq!(from(&job), "your voice profile", "{job:#}");
    r.stop.store(true, Ordering::SeqCst);
}

/// A replay reads the take alone: in its pause the key held sounds nothing, though the mode has a
/// key voice. With keys_speak the key speaks there, as on the stage, and the answer says which. Seen
/// failing with the key voice kept in every replay.
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_leaves_the_key_voice_out_unless_asked() {
    let r = rig("keys-replay", None);
    let recordings = r.dir.join("recordings");
    std::fs::create_dir_all(&recordings).unwrap();
    let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav"));
    // 0.5 s of nothing, 1 s of "ah", 2 s of nothing.
    let (ah, sr) = vowel_fixture();
    let n = sr as usize;
    let take: Vec<f32> = std::iter::repeat_n(0.0, n / 2).chain(ah.iter().copied().cycle().take(n)).chain(std::iter::repeat_n(0.0, 2 * n)).collect();
    write_replay_fixture(&recordings.join("pause.wav"), &take, sr);
    for (asked, speaks) in [(None, false), (Some(true), true)] {
        let v = body(&s.replay_voice(replay(json!({"file": "pause.wav", "factory": "talkbox", "hold_keys": [60], "keys_speak": asked}))).await.unwrap());
        assert_eq!(v["replay"]["keys_speak"], json!(speaks), "{v:#}");
        let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
        running(&s).await;
        let begun = Instant::now();
        let (mut sung, mut pause) = (0, 0);
        while begun.elapsed() < Duration::from_millis(3300) {
            // The voice's own ending is over well inside 0.8 s.
            match begun.elapsed().as_millis() {
                600..1500 => sung = sung.max(loudest(&s)),
                2300.. => pause = pause.max(loudest(&s)),
                _ => {}
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(sung > 0, "keys_speak {asked:?}: the take opens no volume");
        assert_eq!(pause > 0, speaks, "keys_speak {asked:?}: the loudest volume in the pause was {pause}");
        s.jobs().cancel(&id);
        s.engine().stop_and_panic();
        ended(&s, &id).await;
    }
}

/// Keys on screen sound on LEFT and play the policy's rules, each let go as the window says, and a
/// key the synth's keyboard has down already is not struck again. In multi-channel mode LEFT is
/// channel 1; in single-channel mode the note goes on the Global channel, here 6. Seen failing with
/// `WireLayout::panel_note` left out: the note went on channel 1, where that synth does not listen;
/// with the window's keys left out of the policy's: keys_held read 0; and with `pressed` giving back
/// what it was given: 64 was struck under the hand that held it.
#[tokio::test(flavor = "multi_thread")]
async fn keys_on_screen_play_the_running_mode_in_either_midi_mode() {
    for (tag, multi_channel, channel) in [("keys-window", true, 0u8), ("keys-window-single", false, 5)] {
        let r = rig_with(tag, None, |c| c.layout = ps3300_midi::WireLayout { global_channel: 5, multi_channel });
        let s = &r.server;
        let window = s.new_session();
        let from = Instant::now();
        let policy = json!({"name": "k", "rules": [{"id": "k", "input": "keys_held",
            "map": {"kind": "linear", "from": [0, 4], "to": [0.0, 1.0]}, "target": {"field": "cutoff", "panels": [1]}}]});
        let id = window.start_window_policy(Policy::new(serde_json::from_value(policy).unwrap()).unwrap(), Duration::from_secs(60)).unwrap();
        running(s).await;
        let cutoff = || s.engine().live_patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF);
        r.fake.play_key(64, true);
        until("the synth's key is not read", || s.engine().status().keyboard_notes_seen.held == [64]).await;
        // 40 is off the keyboard.
        let say = |keys: &[u8]| assert!(window.window_policy_keys(&id, keys));
        say(&[60, 64, 40]);
        until(&format!("60 does not sound on channel {}", channel + 1), || sent(&r, from, 0x90 | channel, 60)).await;
        until("two keys do not move the rule", || {
            say(&[60, 64, 40]);
            cutoff().abs_diff(unit_to_cc(0.5)) <= 1
        })
        .await;
        assert!(!notes_after(&r.fake, from).iter().any(|n| n.1 == 64 || n.1 == 40), "{:?}", notes_after(&r.fake, from));
        // The hand lets go of 64 while the screen holds it: from there it is the window's to sound.
        r.fake.play_key(64, false);
        until("64 stops with the hand", || {
            say(&[60, 64]);
            sent(&r, from, 0x90 | channel, 64)
        })
        .await;
        say(&[64]);
        until("60 is not let go", || sent(&r, from, 0x80 | channel, 60)).await;
        assert!(!sent(&r, from, 0x80 | channel, 64), "64 is still down");
        say(&[]);
        until("64 is not let go", || sent(&r, from, 0x80 | channel, 64)).await;
        assert!(window.stop_window_policy(&id, "done"));
        ended(s, &id).await;
        assert!(!window.window_policy_keys(&id, &[60]), "a run that has stopped takes no key");
    }
}

/// A key on screen is released, while it sounds, by each thing that ends it: the window falling
/// silent, PANIC, another mode, the run's length and the level guard. The run after it starts with no
/// key. Seen failing with `keys_in_window` never expiring ("the window falling silent"), and the
/// rest with the note-offs left out of `Engine::put_back`.
#[tokio::test(flavor = "multi_thread")]
async fn keys_on_screen_are_released_by_everything_that_ends_them() {
    for (tag, multi_channel, channel) in [("keys-release", true, 0u8), ("keys-release-single", false, 5)] {
        for end in ["the window falling silent", "PANIC", "another mode", "the run's length", "the level guard"] {
            let r = rig_with(&format!("{tag}-{}", end.replace(' ', "-")), None, |c| {
                c.layout = ps3300_midi::WireLayout { global_channel: 5, multi_channel };
            });
            let s = &r.server;
            let window = s.new_session();
            let loud = synth_input(&r);
            let from = Instant::now();
            let length = if end == "the run's length" { 1 } else { 60 };
            let id = window.start_window_policy(plain(), Duration::from_secs(length)).unwrap();
            running(s).await;
            assert!(window.window_policy_keys(&id, &[60]));
            until(&format!("{end}: 60 does not sound"), || sent(&r, from, 0x90 | channel, 60)).await;
            assert!(!sent(&r, from, 0x80 | channel, 60), "{end}: let go too soon");
            match end {
                "PANIC" => drop(s.engine().panic_confirmed(Duration::from_secs(2)).unwrap()),
                "another mode" => assert!(window.stop_window_policy(&id, "another mode")),
                "the level guard" => loud.store(true, Ordering::SeqCst),
                _ => {}
            }
            until(&format!("{end} leaves 60 sounding"), || sent(&r, from, 0x80 | channel, 60)).await;
            if end == "the window falling silent" {
                assert_eq!(window.window_policy_ended(&id), None, "the run goes on");
                assert!(from.elapsed() >= WINDOW_KEYS_LAST, "held for as long as the window's word lasts");
                assert!(window.stop_window_policy(&id, "done"));
            }
            ended(s, &id).await;
            if end == "the level guard" {
                let why = window.window_policy_ended(&id).unwrap_or_default();
                assert!(why.contains("Level guard stopped"), "{why}");
                loud.store(false, Ordering::SeqCst);
            }
            flushed().await;
            let from = Instant::now();
            let id = window.start_window_policy(plain(), Duration::from_secs(60)).unwrap();
            running(s).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert!(!sent(&r, from, 0x90 | channel, 60), "{end}: the next run plays a key of the one before");
            assert!(window.stop_window_policy(&id, "done"));
            ended(s, &id).await;
            r.stop.store(true, Ordering::SeqCst);
        }
    }
}
