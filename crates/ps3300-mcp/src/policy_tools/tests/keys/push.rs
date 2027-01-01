//! A run's push: the window's, an agent's, which comes first, and what ends each.

use super::*;

/// RESONANCE INT on LEFT, which the talkbox's setup puts at `REST` and a full push at 127.
fn intensity(s: &Ps3300McpServer) -> u8 {
    s.engine().live_patch().get(CcTarget::Panel(0), panel::RESO_INT)
}

/// The talkbox's own RESONANCE INT, 0.85.
const REST: f32 = 0.85;

fn talkbox() -> Policy {
    Policy::new(policy::factory_at("talkbox", 0.0, Singing::default()).unwrap()).unwrap()
}

async fn update(s: &Ps3300McpServer, v: Value) -> CallToolResult {
    s.update_policy(Parameters(serde_json::from_value(v).unwrap())).await.unwrap()
}

/// The window's push moves the running mode, and each thing that ends it puts back what it moved:
/// the window letting go, the window falling silent, PANIC, another mode, the run's length and the
/// level guard. The run after it starts with none. Seen failing with `push_at` never expiring ("the
/// window falling silent leaves the push") and with `PolicyInputs::push` left at 0 in the runner
/// ("letting go: the push does nothing").
#[tokio::test(flavor = "multi_thread")]
async fn the_windows_push_ends_with_everything_that_ends_it() {
    for end in ["letting go", "the window falling silent", "PANIC", "another mode", "the run's length", "the level guard"] {
        let r = rig(&format!("push-{}", end.replace([' ', '\''], "-")), None);
        let s = &r.server;
        let window = s.new_session();
        let loud = synth_input(&r);
        let before = intensity(s);
        assert_ne!(before, 127);
        let length = if end == "the run's length" { 2 } else { 60 };
        let id = window.start_window_policy(talkbox(), Duration::from_secs(length)).unwrap();
        running(s).await;
        until("the talkbox's own setup", || intensity(s) == unit_to_cc(REST)).await;
        // One word is enough for as long as the window's word lasts.
        let said = Instant::now();
        assert!(window.window_policy_push(&id, 1.0));
        until(&format!("{end}: the push does nothing"), || intensity(s) == 127).await;
        match end {
            "letting go" => assert!(window.window_policy_push(&id, 0.0)),
            "PANIC" => drop(s.engine().panic_confirmed(Duration::from_secs(2)).unwrap()),
            "another mode" => assert!(window.stop_window_policy(&id, "another mode")),
            "the level guard" => loud.store(true, Ordering::SeqCst),
            _ => {}
        }
        if ["letting go", "the window falling silent"].contains(&end) {
            until(&format!("{end} leaves the push"), || intensity(s) == unit_to_cc(REST)).await;
            assert_eq!(window.window_policy_ended(&id), None, "the run goes on");
            assert!(end == "letting go" || said.elapsed() >= WINDOW_KEYS_LAST, "held for as long as the window's word lasts");
            assert!(window.stop_window_policy(&id, "done"));
        }
        ended(s, &id).await;
        until(&format!("{end} leaves the patch pushed"), || intensity(s) == before).await;
        assert!(!window.window_policy_push(&id, 1.0), "a run that has stopped takes no push");
        loud.store(false, Ordering::SeqCst);
        flushed().await;
        let id = window.start_window_policy(talkbox(), Duration::from_secs(60)).unwrap();
        running(s).await;
        until("the talkbox's own setup again", || intensity(s) == unit_to_cc(REST)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(intensity(s), unit_to_cc(REST), "{end}: the next run starts pushed");
        assert!(window.stop_window_policy(&id, "done"));
        ended(s, &id).await;
        r.stop.store(true, Ordering::SeqCst);
    }
}

/// An agent pushes the mode it runs with update_policy and nothing else in the call. The push stays
/// after the call, over a swap to another mode and back, comes second to the window's, and ends with
/// the run. Seen failing with `push_at` answering the agent's first: the window's half push left INT
/// at 127.
#[tokio::test(flavor = "multi_thread")]
async fn an_agents_push_is_held_until_the_run_ends_and_comes_after_the_windows() {
    let r = rig("push-agent", None);
    let s = &r.server;
    let before = intensity(s);
    let v = body(&s.run_policy(run(json!({"factory": "talkbox", "duration_s": 60}))).await.unwrap());
    let id = v["job_id"].as_str().unwrap().to_string();
    running(s).await;
    let v = body(&update(s, json!({"job_id": id, "push": 1.0})).await);
    assert_eq!((v["push"].as_f64(), v["word"].as_str()), (Some(1.0), Some("stronger vowels")), "{v:#}");
    until("the push does nothing", || intensity(s) == 127).await;
    tokio::time::sleep(WINDOW_KEYS_LAST + Duration::from_millis(100)).await;
    assert_eq!(intensity(s), 127, "it is held with nothing more said");

    let half = unit_to_cc(REST + 0.5 * (1.0 - REST));
    until("the window's half push does not come first", || {
        assert!(s.window_policy_push(&id, 0.5));
        intensity(s).abs_diff(half) <= 1
    })
    .await;
    s.window_policy_push(&id, 0.0);
    until("the agent's is not there again", || intensity(s) == 127).await;

    let v = body(&update(s, json!({"job_id": id, "factory": "match"})).await);
    assert_eq!(v["push"], 1.0, "{v:#}");
    let v = body(&update(s, json!({"job_id": id, "factory": "talkbox", "push": 0.0})).await);
    assert_eq!(v["push"], 0.0, "{v:#}");
    until("a push of 0 leaves it", || intensity(s) == unit_to_cc(REST)).await;
    body(&update(s, json!({"job_id": id, "push": 1.0})).await);
    until("it does not come back", || intensity(s) == 127).await;
    s.cancel_job(Parameters(serde_json::from_value(json!({"job_id": id})).unwrap())).await.unwrap();
    ended(s, &id).await;
    until("the run's end leaves the patch pushed", || intensity(s) == before).await;
}

/// A push is refused, with nothing changed and a line in the log, outside 0 to 1, on a policy with no
/// push, on one swapped in with it, for a job that does not run and from a session without control.
/// Seen failing with the range check left out: 1.5 was taken.
#[tokio::test(flavor = "multi_thread")]
async fn a_push_that_cannot_be_is_refused_and_logged() {
    let r = rig("push-refused", None);
    let s = &r.server;
    let v = body(&s.run_policy(run(json!({"policy": ramp_policy(), "duration_s": 60}))).await.unwrap());
    let own = v["job_id"].as_str().unwrap().to_string();
    running(s).await;
    assert!(!s.window_policy_push(&own, 1.0), "the window's too");
    let no = async |s: &Ps3300McpServer, v: Value, says: &str| {
        let (lines, guard) = crate::test_log::capture();
        let res = update(s, v).await;
        drop(guard);
        assert!(res.is_error == Some(true) && text(&res).contains(says), "{}", text(&res));
        assert!(!lines.with(&["update_policy refused", says]).is_empty(), "no line in the log says {says:?}");
    };
    no(s, json!({"job_id": own, "push": 1.5}), "outside 0 to 1").await;
    no(s, json!({"job_id": own, "push": -0.1}), "outside 0 to 1").await;
    no(s, json!({"job_id": own, "push": 1.0}), "has no push").await;
    no(s, json!({"job_id": own, "policy": ramp_policy(), "push": 1.0}), "has no push").await;
    no(s, json!({"job_id": "job-none", "push": 1.0}), "no running policy").await;
    no(s, json!({"job_id": own}), "exactly one").await;
    s.cancel_job(Parameters(serde_json::from_value(json!({"job_id": own})).unwrap())).await.unwrap();
    ended(s, &own).await;
    let v = body(&s.run_policy(run(json!({"factory": "talkbox", "duration_s": 60}))).await.unwrap());
    let id = v["job_id"].as_str().unwrap().to_string();
    running(s).await;
    no(&s.new_session(), json!({"job_id": id, "push": 1.0}), "has control").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(intensity(s), unit_to_cc(REST));
    s.cancel_job(Parameters(serde_json::from_value(json!({"job_id": id})).unwrap())).await.unwrap();
    ended(s, &id).await;
}
