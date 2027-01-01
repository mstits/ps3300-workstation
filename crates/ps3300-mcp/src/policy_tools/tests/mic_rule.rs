//! Who hears the live microphone through a policy. In each rig the microphone is open and hears a sung
//! "ah" without a break, so a run that reads it has a level, a pitch and formants within a few ticks.

use super::keys::until;
use super::*;

/// What a refusal and a fallback name.
const SWITCH: &str = "Microphone access for local assistants";
/// What the voice's own figures are called in a run's report.
const HEARD: [&str; 5] = ["level_dbfs", "pitch_midi", "f1_hz", "f2_hz", "envelope_db"];

fn deaf(tag: &str) -> Rig {
    let r = rig(tag, Some(vowel_fixture()));
    r.server.hub().agent_record_mic.set_from_window(false);
    r
}

/// A policy of a program's own that copies the voice's level in a band to a knob.
fn band() -> Value {
    json!({"name": "band", "rules": [{"id": "b", "input": "voice_band_dbfs", "band_hz": [300, 3000],
        "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}]})
}

async fn update(s: &Ps3300McpServer, id: &str, mut p: Value) -> CallToolResult {
    p["job_id"] = json!(id);
    s.update_policy(Parameters(serde_json::from_value(p).unwrap())).await.unwrap()
}

/// The job as get_job gives it to some program.
fn told(s: &Ps3300McpServer, id: &str) -> Value {
    s.jobs().get_for(Some("another program"), id).unwrap()
}

fn hears(inputs: &Value) -> bool {
    HEARD.iter().any(|name| !inputs[name].is_null()) || inputs["band_dbfs"].as_array().is_some_and(|b| !b.is_empty())
}

/// Wait for two live reports begun after this call, and give the newest.
async fn reported(s: &Ps3300McpServer, id: &str) -> Value {
    let ticks = || s.job_json(id).unwrap()["live"]["ticks"].as_u64();
    until("no live report", || ticks().is_some()).await;
    let from = ticks().unwrap();
    until("no newer live report", || ticks().unwrap() >= from + 2 * LIVE_EVERY).await;
    s.job_json(id).unwrap()["live"].clone()
}

/// Stop the run, so that the test does not wait for its length.
async fn stop(s: &Ps3300McpServer, id: &str) {
    s.engine().panic_confirmed(Duration::from_secs(4)).unwrap();
    ended(s, id).await;
}

fn hears_live(s: &Ps3300McpServer, id: &str) -> bool {
    hears(&s.job_json(id).unwrap()["live"]["inputs"])
}

/// With the switch off a program's Talkbox plays from its keys and reads no microphone, though one is
/// open. The switch turned on gives it the microphone, and turned off takes it away in the same run.
/// Seen failing with the check out of `let_in` (it started on the microphone), out of `Ear::find` (it
/// took it up) and out of the loop ("the microphone is still read").
#[tokio::test(flavor = "multi_thread")]
async fn a_program_s_mode_hears_the_microphone_only_while_it_is_allowed() {
    let r = deaf("mic-rule-keys");
    let s = &r.server;
    let (lines, _guard) = crate::test_log::capture();
    let v = body(&s.run_policy(run(json!({"factory": "talkbox", "duration_s": 60}))).await.unwrap());
    let id = v["job_id"].as_str().unwrap().to_string();
    assert!(v["mic"].is_null() && v["mic_missing"].as_str().unwrap_or_default().contains(SWITCH), "{v:#}");
    assert_eq!(lines.with(&["WARN", "from its keys alone", SWITCH]).len(), 1);
    let live = reported(s, &id).await;
    assert!(!hears(&live["inputs"]), "the switch is off: {live:#}");
    assert!(live["mic_missing"].as_str().unwrap_or_default().contains(SWITCH), "{live:#}");
    r.fake.play_key(60, true);
    until("no key plays", || s.engine().live_patch().get(CcTarget::Mixer, mixer::CH1_VOLUME) > 0).await;
    r.fake.play_key(60, false);

    s.hub().agent_record_mic.set_from_window(true);
    until("the microphone is not taken up", || hears_live(s, &id)).await;
    assert!(hears(&told(s, &id)["live"]["inputs"]), "a program's own run tells what it reads");
    s.hub().agent_record_mic.set_from_window(false);
    until("the microphone is still read", || !hears_live(s, &id)).await;
    assert!(!hears(&reported(s, &id).await["inputs"]));
    assert_eq!(s.job_state(&id).as_deref(), Some("running"), "its keys still play it");
    stop(s, &id).await;
}

/// What only a voice moves is refused with the switch off, in words that name it: a rule on a band of
/// the voice, Vocoder, and a vocoder that the keys could play too. With it on the first runs, and ends
/// when the switch goes off. Seen failing with the check out of `let_in` (each one ran), with the keys
/// let in for a vocoder, and with the check out of the loop (the run went on).
#[tokio::test(flavor = "multi_thread")]
async fn a_program_s_policy_that_needs_the_voice_is_refused_until_it_is_allowed() {
    let r = deaf("mic-rule-voice");
    let s = &r.server;
    let (synth, mut w) = HubInput::synthetic("synth", 0, 16_000);
    w.push(&[0.0; 160]);
    s.hub().insert(Role::Synth, synth);
    let mut keyed = serde_json::to_value(policy::talkbox()).unwrap();
    keyed["name"] = json!("keyed");
    keyed["vocoder"] = json!(true);
    for (name, ask) in [("band", json!({"policy": band()})), ("vocoder", json!({"factory": "vocoder"})), ("keyed", json!({"policy": keyed}))] {
        let (lines, _guard) = crate::test_log::capture();
        let no = s.run_policy(run(ask)).await.unwrap();
        assert!(no.is_error == Some(true) && text(&no).contains(SWITCH), "{name}: {}", text(&no));
        assert_eq!(lines.with(&["WARN", &format!("policy {name} refused"), SWITCH]).len(), 1, "{name}");
        assert!(s.engine().policy_status().is_none() && s.hub().vocoded().is_none(), "{name}");
    }
    let laid = std::cell::Cell::new(false);
    let kept = s.start_policy_on(Policy::from_json(&band()).unwrap(), None, Duration::from_secs(5), || laid.set(true));
    assert!(kept.unwrap_err().contains(SWITCH) && !laid.get(), "a kept performance opened by a program");

    s.hub().agent_record_mic.set_from_window(true);
    let v = body(&s.run_policy(run(json!({"policy": band(), "duration_s": 60}))).await.unwrap());
    let id = v["job_id"].as_str().unwrap();
    until("the voice is not read", || hears_live(s, id)).await;
    s.hub().agent_record_mic.set_from_window(false);
    let job = ended(s, id).await;
    assert!(job["result"]["content"]["stopped"].as_str().unwrap_or_default().contains(SWITCH), "{job:#}");
}

/// A run that reads no voice is no way in: a policy that needs the voice is not swapped into it, and
/// one that its keys can play goes on from them. Seen failing with the check out of `let_in` (the
/// refusal named no switch) and out of `Ear::find` (the swapped policy took the microphone up).
#[tokio::test(flavor = "multi_thread")]
async fn a_swap_brings_no_microphone_that_is_not_allowed() {
    let r = deaf("mic-rule-swap");
    let s = &r.server;
    let id = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 60}))).await.unwrap())["job_id"].as_str().unwrap().to_string();
    running(s).await;
    let (lines, _guard) = crate::test_log::capture();
    let no = update(s, &id, json!({"policy": band()})).await;
    assert!(no.is_error == Some(true) && text(&no).contains(SWITCH) && text(&no).contains("unchanged"), "{}", text(&no));
    assert_eq!(lines.with(&["WARN", "update_policy refused", SWITCH]).len(), 1);
    let yes = body(&update(s, &id, json!({"factory": "talkbox"})).await);
    assert!(yes["mic_missing"].as_str().unwrap_or_default().contains(SWITCH), "{yes:#}");
    assert_eq!(lines.with(&["WARN", "from its keys alone", SWITCH]).len(), 1);
    let live = reported(s, &id).await;
    assert!(live["policy"] == "talkbox" && !hears(&live["inputs"]), "{live:#}");
    s.hub().agent_record_mic.set_from_window(true);
    until("the microphone is not taken up", || hears_live(s, &id)).await;
    stop(s, &id).await;
}

/// The person's own mode reads the microphone with the switch off. What it hears is not told to a
/// program, in the live report, the list or the result, and is told while the switch is on. Seen
/// failing with the report unmarked (a program read it all), and with the window asked as a program is
/// (its mode was refused).
#[tokio::test(flavor = "multi_thread")]
async fn the_person_s_mode_hears_the_microphone_and_no_program_is_told() {
    let r = deaf("mic-rule-window");
    let s = &r.server;
    let window = s.new_session();
    let mut spec = band();
    spec["switches"] = json!([{"id": "loud", "input": "voice_level_dbfs", "on_at": -50, "off_at": -60,
        "patch": {"panel_3": {"peak": 0.2}}}]);
    let id = window.start_window_policy(Policy::from_json(&spec).unwrap(), Duration::from_secs(40)).unwrap();
    until("the person's mode is deaf", || hears_live(s, &id)).await;
    for job in [told(s, &id), s.jobs().list_for(Some("another program"))[0].clone()] {
        assert!(!hears(&job["live"]["inputs"]), "{job:#}");
        assert!(job["live"]["inputs"]["time_s"].is_number() && job["live"]["voice_kept_back"].as_str().unwrap().contains(SWITCH), "{job:#}");
    }
    let no = update(s, &id, json!({"policy": band()})).await;
    assert!(no.is_error == Some(true) && text(&no).contains("the window wins"), "no rule of a program's goes into it: {}", text(&no));
    s.hub().agent_record_mic.set_from_window(true);
    until("the allowed voice is kept back", || hears(&told(s, &id)["live"]["inputs"])).await;
    s.hub().agent_record_mic.set_from_window(false);
    assert!(window.stop_window_policy(&id, "done"));
    let whole = ended(s, &id).await["result"]["content"].clone();
    assert!(hears(&whole["last_inputs"]) && whole["rules"][0]["smoothed"].is_number(), "{whole:#}");
    let shown = told(s, &id)["result"]["content"].clone();
    assert!(!hears(&shown["last_inputs"]) && shown["rules"][0].get("smoothed").is_none() && shown.get("switches").is_none(), "{shown:#}");
    assert_eq!(shown["rules"][0]["id"], "b");
    assert!(shown["restored"].is_object(), "the rest of the report stays");
}

/// A microphone that gives a sung "ah" while the flag returned is up, and nothing while it is down, as
/// one that stalls does.
fn stalling_mic(r: &Rig) -> (Arc<HubInput>, Arc<AtomicBool>) {
    let (ah, sr) = vowel_fixture();
    let (input, mut w) = HubInput::synthetic("Test Mic", 0, sr);
    let (flows, stop) = (Arc::new(AtomicBool::new(true)), r.stop.clone());
    let up = flows.clone();
    w.push(&ah[..160]);
    std::thread::spawn(move || {
        for block in ah.chunks_exact(160).cycle() {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            if up.load(Ordering::SeqCst) {
                w.push(block);
            }
            std::thread::sleep(Duration::from_secs_f64(160.0 / f64::from(sr)));
        }
    });
    (input, flows)
}

/// A vocoder that the keys could play too ends when the permission goes, since it hears the microphone
/// by itself: also while the microphone has stalled and the rules have gone on from the keys without it.
/// Seen failing with the vocoder's permit given up at a stall as the rules' is (the vocoder went on
/// after the stall) and with the check out of the loop (it went on with no stall too).
#[tokio::test(flavor = "multi_thread")]
async fn a_program_s_vocoder_ends_with_the_permission_though_its_microphone_had_stalled() {
    let r = rig("mic-rule-stall", None);
    let s = &r.server;
    s.hub().insert(Role::Synth, noisy_input("synth", 16_000, 1, &r.stop));
    let mut keyed = serde_json::to_value(policy::talkbox()).unwrap();
    keyed["name"] = json!("keyed");
    keyed["vocoder"] = json!(true);
    let no = s.run_policy(run(json!({"policy": keyed}))).await.unwrap();
    assert!(text(&no).contains("no mic input open"), "with no microphone there is nothing to let it in on: {}", text(&no));
    let (mic, flows) = stalling_mic(&r);
    s.hub().insert(Role::Mic, mic);
    for stalls in [false, true] {
        s.hub().agent_record_mic.set_from_window(true);
        flows.store(true, Ordering::SeqCst);
        until("the microphone is not back", || s.hub().input(Role::Mic).unwrap().is_live()).await;
        let id = body(&s.run_policy(run(json!({"policy": keyed, "duration_s": 60}))).await.unwrap())["job_id"].as_str().unwrap().to_string();
        until("the voice is not read", || hears_live(s, &id)).await;
        until("the vocoder writes nothing", || s.hub().vocoded().is_some_and(|v| v.written() > 0)).await;
        if stalls {
            flows.store(false, Ordering::SeqCst);
            until("the stall is not seen", || s.job_json(&id).unwrap()["live"]["mic_missing"].is_string()).await;
            assert!(s.job_state(&id).as_deref() == Some("running") && s.hub().vocoded().is_some(), "its keys play on");
        }
        s.hub().agent_record_mic.set_from_window(false);
        flows.store(true, Ordering::SeqCst);
        until(&format!("the vocoder still hears the microphone, stalls {stalls}"), || s.hub().vocoded().is_none()).await;
        let job = ended(s, &id).await;
        assert!(job["result"]["content"]["stopped"].as_str().unwrap_or_default().contains(SWITCH), "stalls {stalls}: {job:#}");
    }
}

/// What the character of a mode of the person's took from the voice is kept back with the rest: how
/// strongly it is spoken to, how high the voice is sung and how often the voice began. Seen failing with
/// the energy alone kept back.
#[test]
fn a_character_s_readings_of_the_voice_are_kept_back() {
    let character = json!({"name": "chirp", "energy": 0.4, "lift_semitones": 6.0, "runs_by_switch": 3, "syllables": 12});
    let mut job = json!({"live": {"character": character}, "result": {"content": {"character": character, "voice_kept_back": "why"}}});
    without_the_voice(&mut job);
    assert_eq!(job["live"]["character"], character, "a report with no mark is a program's own");
    assert_eq!(job["result"]["content"]["character"], json!({"name": "chirp", "syllables": 12}));
}

/// A policy of a program's own that copies the synth's level to a knob.
fn echo() -> Value {
    json!({"name": "echo", "rules": [{"id": "e", "input": "synth_level_dbfs",
        "map": {"kind": "linear", "from": [-60, 0], "to": [0, 1]}, "target": {"field": "cutoff", "panels": [1]}}]})
}

/// The synth input set to the microphone's channel is the microphone. Seen failing with the check out of
/// `let_in`: the run started.
#[tokio::test(flavor = "multi_thread")]
async fn a_synth_input_on_the_microphone_s_channel_is_the_microphone() {
    let r = deaf("mic-rule-alias");
    let s = &r.server;
    let (alias, mut w) = HubInput::synthetic("Test Mic", 0, 16_000);
    w.push(&[0.0; 160]);
    s.hub().insert(Role::Synth, alias);
    let no = s.run_policy(run(json!({"policy": echo(), "duration_s": 5}))).await.unwrap();
    assert!(no.is_error == Some(true) && text(&no).contains(SWITCH), "{}", text(&no));
}

/// A run that reads the synth input ends when that input becomes the microphone's channel, and, let in
/// on one that is, when the permission goes. Seen failing with the synth input's permit not asked in the
/// loop: both runs went on.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_the_synth_input_ends_when_it_may_not_hear_what_that_carries() {
    let r = deaf("mic-rule-synth");
    let s = &r.server;
    for permission_goes in [false, true] {
        let device = if permission_goes { "Test Mic" } else { "Interface" };
        s.hub().agent_record_mic.set_from_window(permission_goes);
        s.hub().insert(Role::Synth, noisy_input(device, 16_000, 1, &r.stop));
        let id = body(&s.run_policy(run(json!({"policy": echo(), "duration_s": 60}))).await.unwrap())["job_id"].as_str().unwrap().to_string();
        until("the synth input is not read", || s.job_json(&id).unwrap()["live"]["inputs"]["synth_level_dbfs"].is_number()).await;
        let mic = s.hub().input(Role::Mic).unwrap();
        if permission_goes {
            s.hub().agent_record_mic.set_from_window(false);
        } else {
            s.hub().insert(Role::Mic, HubInput::synthetic(device, 0, 16_000).0);
        }
        until(&format!("the run still reads the input, permission goes {permission_goes}"), || s.job_state(&id).as_deref() != Some("running")).await;
        let job = ended(s, &id).await;
        let stopped = job["result"]["content"]["stopped"].as_str().unwrap_or_default();
        assert!(stopped.contains("it reads the synth input") && stopped.contains("microphone"), "{job:#}");
        s.hub().insert(Role::Mic, mic);
    }
}
