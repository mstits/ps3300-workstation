//! What an ordinary MCP client can learn without controlling the window.
use super::*;
use ps3300_core::policy::{CharacterEnergy, Policy, STAGE_SENSITIVITY_DB, chirp_mode};

fn chirp(name: &str, size: bool) -> Policy {
    let mut spec = chirp_mode(STAGE_SENSITIVITY_DB);
    let c = spec.character.as_mut().unwrap();
    c.name = name.into();
    if size {
        c.energy_input = Some(CharacterEnergy::CHORD_SIZE);
        c.hold_phrase = true;
    }
    Policy::new(spec).unwrap()
}

async fn call(agent: &Ps3300McpServer, tool: &str, args: Value) -> Value {
    let reply = routed(agent, tool, args).await.unwrap();
    assert!(!is_error(&reply), "{}", text(&reply));
    json_of(&reply)
}

async fn at(s: &Ps3300McpServer, id: &str, ready: impl Fn(&Value) -> bool) {
    assert!(
        wait_for(|| s.job_json(id).is_some_and(|j| ready(&j["live"])), 4000).await,
        "job did not publish the expected reading: {:?}",
        s.job_json(id).map(|j| j["live"].clone())
    );
}

struct Rig {
    server: Ps3300McpServer,
    fake: ps3300_midi::FakeSynth,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some((id, _)) = self.server.jobs().running() {
            self.server.jobs().cancel(&id);
        }
        self.server.engine().shutdown();
    }
}

async fn rig() -> Rig {
    let fake = ps3300_midi::FakeSynth::new();
    let s = server_with(EngineConfig {
        midi_enabled: false,
        fake_synth: Some(fake.clone()),
        ..Default::default()
    });
    s.hub().set_call_private(true);
    assert!(wait_for(|| s.engine().status().connection.is_connected(), 3000).await);
    Rig { server: s, fake }
}

#[tokio::test(flavor = "multi_thread")]
async fn live_character_follows_the_window_without_a_mic_or_tick_watcher() {
    let Rig { server: s, fake } = &rig().await;
    let observer = s.new_session();
    let before = s.engine().live_patch();
    let id = s
        .start_window_policy(chirp("Bright", false), Duration::from_secs(30))
        .unwrap();
    let one = || call(&observer, "get_job", json!({"job_id": id}));
    at(s, &id, |v| v["ticks"].is_number()).await;
    let idle = one().await;
    assert_eq!(idle["owner"], WINDOW_OWNER);
    let c = &idle["live"]["character"];
    assert_eq!(c["name"], "Bright");
    assert_eq!(c["steering"], "speed");
    assert_eq!(c["hold_phrase"], false);
    assert_eq!(c["playing"], false);
    assert_eq!(c["held_keys"], 0);
    assert!(c["energy"].is_null() && c["key"].is_null());
    let refusal = routed(&observer, "update_policy", json!({"job_id":id, "push":1}))
        .await
        .unwrap();
    assert!(is_error(&refusal), "a read granted control");
    assert!(s.engine().control_status().lease.is_none());

    fake.play_key(84, true);
    at(s, &id, |v| v["inputs"]["keys"] == json!([84])).await;
    let held = one().await;
    let c = &held["live"]["character"];
    assert_eq!(c["key"], 84);
    assert_eq!(c["playing"], true);
    assert_eq!(c["held_keys"], 1);
    assert_eq!(c["energy"], 0.5);
    assert_eq!(c["phrases"], 1);
    assert!(c["syllables"].is_u64());

    // The requested push and the eased push influence the sound above the
    // same half-energy key. The displayed gesture stays where the hand left it.
    assert!(
        wait_for(
            || {
                assert!(s.window_policy_push(&id, 1.));
                s.job_json(&id).unwrap()["live"]["inputs"]["push"] == 1.
            },
            3000
        )
        .await
    );
    let pushed = one().await;
    let c = &pushed["live"]["character"];
    assert_eq!(c["energy"], 0.5);
    assert!(c["push"].as_f64().is_some_and(|p| p > 0. && p <= 1.));
    assert!(s.window_policy_push(&id, 0.));

    s.update_window_policy(&id, chirp("Bright", true)).unwrap();
    at(s, &id, |v| v["updates"] == 1).await;
    let swapped = one().await;
    let c = &swapped["live"]["character"];
    assert_eq!(c["steering"], "chord_size");
    assert_eq!(c["hold_phrase"], true);
    assert_eq!(c["energy_input"], "keys_held");
    assert_eq!(c["phrases"], 1);
    assert!(c["syllables"].as_u64() >= held["live"]["character"]["syllables"].as_u64());
    assert!(c["energy"].as_f64().is_some_and(|e| e > 0. && e < 0.5));

    // A client observing a player's chord should see the same phrase.
    fake.play_key(77, true);
    at(s, &id, |v| v["character"]["held_keys"] == 2).await;
    let chord = one().await;
    assert_eq!(chord["live"]["character"]["phrases"], 1);
    assert_eq!(chord["live"]["character"]["key"], 84);
    fake.play_key(77, false);
    at(s, &id, |v| v["character"]["held_keys"] == 1).await;
    // Selecting another character explicitly should start a new phrase.
    s.update_window_policy(&id, chirp("Low", true)).unwrap();
    at(s, &id, |v| v["updates"] == 2).await;
    let changed = one().await;
    assert_eq!(changed["live"]["character"]["name"], "Low");
    assert_eq!(changed["live"]["character"]["phrases"], 2);
    assert_eq!(changed["live"]["character"]["key"], 84);
    assert!(
        wait_for(
            || {
                assert!(s.window_policy_keys(&id, &[84, 88, 91]));
                s.job_json(&id).unwrap()["live"]["inputs"]["keys"] == json!([84, 88, 91])
            },
            3000
        )
        .await
    );
    let list = call(&observer, "get_job", json!({})).await;
    let latest = &list["jobs"][0]["live"];
    assert_eq!(latest["character"]["held_keys"], 3);
    assert_eq!(latest["character"]["key"], 91);
    assert_eq!(latest["character"]["phrases"], 3);
    assert_eq!(latest["character"]["panel"], 1);
    assert!(s.window_policy_keys(&id, &[]));
    fake.play_key(84, false);
    at(s, &id, |v| v["inputs"]["keys"] == json!([])).await;
    let status = call(&observer, "get_synth_status_and_patch", json!({})).await;
    let c = &status["jobs"][0]["live"]["character"];
    assert_eq!(c["name"], "Low");
    assert!(c["syllables"].is_null());
    assert_eq!(c["playing"], false);
    assert!(c["energy"].is_null() && c["key"].is_null());
    assert!(!s.engine().run_ticks().watched());
    assert!(s.hub().input(ps3300_audio::Role::Mic).is_none());
    assert!(s.hub().call_private());
    assert!(s.engine().control_status().lease.is_none());

    assert!(s.stop_window_policy(&id, "PATCH"));
    assert!(wait_for(|| s.job_json(&id).unwrap()["state"] == "stopped", 4000).await);
    let done = one().await;
    assert!(done["live"].get("character").is_none());
    assert!(done["live"]["ticks"].is_number());
    assert_eq!(done["result"]["content"]["character"]["name"], "Low");
    assert_eq!(s.engine().live_patch().diff(&before).count(), 0);
    assert!(fake.program_writes().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn live_character_tracks_the_agent_job_and_retires_on_cancel() {
    let Rig { server: s, fake } = &rig().await;
    let owner = s.new_session();
    let observer = s.new_session();
    let start = call(&owner, "run_policy", json!({"factory":"chirp","duration_s":30})).await;
    let id = start["job_id"].as_str().unwrap();
    fake.play_key(77, true);
    at(s, id, |v| v["inputs"]["keys"] == json!([77])).await;
    let job = call(&observer, "get_job", json!({"job_id":id})).await;
    assert_ne!(job["owner"], WINDOW_OWNER);
    assert_eq!(job["live"]["character"]["name"], "chirp");
    assert_eq!(job["live"]["character"]["steering"], "speed");
    assert_eq!(job["live"]["character"]["key"], 77);
    assert_eq!(job["live"]["character"]["held_keys"], 1);
    // One job can outlive its policy. A new publication must not mix two
    // policies or carry the old character through a swap to a different mode.
    call(&owner, "update_policy", json!({"job_id": id, "factory": "weird"})).await;
    at(s, id, |v| v["updates"] == 1).await;
    let other = call(&observer, "get_job", json!({"job_id":id})).await;
    assert_eq!(other["owner"], job["owner"]);
    assert_eq!(other["live"]["policy"], "weird");
    assert!(other["live"].get("character").is_none());
    call(&owner, "update_policy", json!({"job_id": id, "factory": "chirp"})).await;
    at(s, id, |v| v["updates"] == 2).await;
    let back = call(&observer, "get_job", json!({"job_id":id})).await;
    assert_eq!(back["live"]["character"]["key"], 77);
    let cancelled = call(&owner, "cancel_job", json!({"job_id":id})).await;
    let job = call(&observer, "get_job", json!({"job_id":id})).await;
    assert!(job["live"].get("character").is_none(), "{cancelled}");
    assert!(wait_for(|| s.jobs().running().is_none(), 4000).await);
    assert!(s.job_json(id).unwrap()["live"].get("character").is_none());
    fake.play_key(77, false);
}
