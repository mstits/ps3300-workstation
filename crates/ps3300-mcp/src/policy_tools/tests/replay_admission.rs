//! Pause on either side of WAV approval, while replay has no job ID and no MIDI ownership.
use super::*;
use rmcp::model::{CallToolRequestParams, CallToolResponse, RequestId};
use rmcp::service::RequestContext;
use rmcp::{ServerHandler, ServiceExt};
use tokio::time::timeout;

#[derive(Clone, Copy)]
enum Interrupt {
    Cancel,
    Disconnect,
    Panic,
    Route,
    Revoke,
    Regrant,
    RegrantMic,
    LateMic,
    ReplaceFile,
    AtRegistration,
    ExplicitLease,
    AfterLaunch,
}

async fn at_approval(tag: &str, interrupt: Interrupt) {
    use ps3300_audio::consent::{Recording, Source};
    let mut r = rig(tag, Some(vowel_fixture()));
    let s = &mut r.server;
    s.hub().set_agent_input_from_window(Some(&r.dir)).unwrap();
    let before = start_patch(s);
    let mic = s.hub().input(Role::Mic).unwrap();
    if matches!(interrupt, Interrupt::AtRegistration | Interrupt::ExplicitLease) {
        s.replay_registered = Some(|s, _| s.cancel_pending_replay());
    }
    let (reached, mut entered) = tokio::sync::mpsc::unbounded_channel();
    let (resume, paused) = std::sync::mpsc::channel();
    let paused = std::sync::Mutex::new(paused);
    let limit = Duration::from_secs(10);
    let path = r.dir.join("source.wav");
    let write = |source| {
        let (samples, sr) = vowel_fixture();
        ps3300_audio::wav::write_recording(&path, &samples, sr, &Recording::local(source)).unwrap();
    };
    let input = match interrupt {
        Interrupt::LateMic | Interrupt::RegrantMic => {
            write(Source::Microphone);
            s.hub().agent_read_mic.set_from_window(matches!(interrupt, Interrupt::RegrantMic));
            json!(path)
        }
        Interrupt::Regrant | Interrupt::ReplaceFile => {
            write(Source::Synth);
            json!(path)
        }
        _ => json!("sing1"),
    };
    s.replay_approval_gate = Some(Arc::new(move |approved| {
        if approved != matches!(interrupt, Interrupt::RegrantMic | Interrupt::ReplaceFile) {
            return;
        }
        reached.send(()).unwrap();
        paused.lock().unwrap().recv_timeout(limit).unwrap();
    }));

    let (a, b) = tokio::io::duplex(1 << 16);
    let (server, client) = tokio::join!(s.clone().serve(a), ().serve(b));
    let server = server.unwrap();
    let mut context = RequestContext::new(RequestId::Number(2), server.peer().clone());
    let ct = context.ct.clone();
    let mut post = axum::extract::Request::default();
    let caller = crate::server::disconnect::Caller::default();
    caller.attach(&mut post);
    context.extensions.insert(post.into_parts().0);
    let server_call = if matches!(interrupt, Interrupt::Disconnect) {
        let sole_owner = s.new_session();
        sole_owner.principal().claim(true, Duration::ZERO).unwrap();
        sole_owner
    } else {
        s.clone()
    };
    let call = tokio::spawn(async move {
        let policy: Value = serde_json::from_str(include_str!("../../../../../scripts/measure/probes/quick-speech.json")).unwrap();
        let args = json!({"file":input, "policy":policy, "pitch_grid":true});
        let request = CallToolRequestParams::new("replay_voice").with_arguments(args.as_object().unwrap().clone());
        server_call.call_tool(request, context).await
    });
    timeout(limit, entered.recv()).await.unwrap().unwrap();
    assert!(mic_is(s, &mic) && s.jobs().list().is_empty());
    assert_eq!(s.engine().control_status().lease.is_some(), matches!(interrupt, Interrupt::Disconnect));
    let why = match interrupt {
        Interrupt::Cancel => { ct.cancel(); "cancelled" }
        Interrupt::Disconnect => { drop(caller); "cancelled" }
        Interrupt::Panic => { s.engine().stop_and_panic(); "PANIC" }
        Interrupt::Route => {
            let route = s.engine().route_generation();
            s.engine().set_global_channel(4).unwrap();
            eventually("route changed", || s.engine().route_generation() != route).await;
            "connection changed"
        }
        Interrupt::Revoke | Interrupt::Regrant => {
            s.hub().set_agent_input_from_window(None).unwrap();
            if matches!(interrupt, Interrupt::Regrant) {
                s.hub().set_agent_input_from_window(Some(&r.dir)).unwrap();
            }
            "approved input folder changed"
        }
        Interrupt::RegrantMic | Interrupt::LateMic => {
            s.hub().agent_read_mic.set_from_window(false);
            s.hub().agent_read_mic.set_from_window(true);
            "microphone permission"
        }
        Interrupt::ReplaceFile => {
            write(Source::Microphone);
            "microphone permission"
        }
        Interrupt::AtRegistration => "cancelled",
        Interrupt::ExplicitLease => {
            s.principal().claim(true, Duration::ZERO).unwrap();
            "cancelled"
        }
        Interrupt::AfterLaunch => "",
    };
    let at = r.fake.received().len();
    let reply = if matches!(interrupt, Interrupt::Cancel | Interrupt::Disconnect) {
        // A slow OS permission dialog must not delay the cancellation response.
        let reply = timeout(limit, call).await.unwrap().unwrap().unwrap();
        assert!(s.engine().control_status().lease.is_none(), "the reader kept the disconnected session alive");
        resume.send(()).unwrap();
        reply
    } else {
        resume.send(()).unwrap();
        timeout(limit, call).await.unwrap().unwrap().unwrap()
    };
    let CallToolResponse::Complete(result) = reply else { panic!("expected a completed replay response") };
    if matches!(interrupt, Interrupt::AfterLaunch) {
        let launch = body(&result);
        let id = launch["job_id"].as_str().unwrap();
        ct.cancel();
        eventually("an accepted replay must outlive the request", || {
            r.fake.received_since(at).iter().any(|m| matches!(&m[..], [status, _, v] if status & 0xf0 == 0x90 && *v > 0))
        }).await;
        s.jobs().cancel(id);
        s.engine().stop_and_panic();
        assert_eq!(ended(s, id).await["state"], "cancelled");
    } else {
        assert!(result.is_error == Some(true) && text(&result).contains(why), "{}", text(&result));
        if matches!(interrupt, Interrupt::AtRegistration | Interrupt::ExplicitLease) {
            assert_eq!(s.jobs().list().len(), 1);
            eventually("the unarmed job returned the mic", || {
                s.jobs().running().is_none() && mic_is(s, &mic)
            }).await;
        } else {
            assert!(s.jobs().list().is_empty());
        }
        assert_eq!(s.budget().takes_used, 0);
        assert_eq!(s.engine().control_status().lease.is_some(), matches!(interrupt, Interrupt::ExplicitLease));
        assert!(!r.fake.received_since(at).iter().any(|m| matches!(&m[..], [status, _, v] if status & 0xf0 == 0x90 && *v > 0)));
        assert!(moved_from(s, &before).is_empty());
    }
    assert!(mic_is(s, &mic));
    client.unwrap().cancel().await.unwrap();
    server.waiting().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_replay_cannot_start_after_file_approval() {
    at_approval("replay-cancel-before-file", Interrupt::Cancel).await;
    at_approval("replay-disconnect-before-file", Interrupt::Disconnect).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_replay_cannot_cross_panic_route_change_or_revocation() {
    at_approval("replay-panic-before-file", Interrupt::Panic).await;
    at_approval("replay-route-before-file", Interrupt::Route).await;
    at_approval("replay-revoke-before-file", Interrupt::Revoke).await;
    at_approval("replay-regrant-before-file", Interrupt::Regrant).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pending_replay_cannot_borrow_a_later_saved_take_grant() {
    at_approval("replay-new-mic-grant", Interrupt::LateMic).await;
    at_approval("replay-retired-mic-grant", Interrupt::RegrantMic).await;
    at_approval("replay-swapped-file", Interrupt::ReplaceFile).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_registration_refunds_only_its_own_new_lease() {
    at_approval("replay-during-registration", Interrupt::AtRegistration).await;
    at_approval("replay-explicit-lease", Interrupt::ExplicitLease).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launched_replay_has_its_own_job_lifetime() {
    at_approval("replay-after-file", Interrupt::AfterLaunch).await;
}
