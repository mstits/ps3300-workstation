//! A gesture run on a synth: a key plays it, update_policy moves it, and however it ends the sound is
//! the player's own again.

use super::keys::until;
use super::*;
use ps3300_midi::ProgramImage;

/// A synth whose sound has knobs set by hand between two 7-bit steps, on the controls a gesture
/// moves. Only a dump puts those back.
struct Stage {
    r: Rig,
    synth: FakeSynth,
    home: ProgramImage,
}

/// A run outlives a test that fails, and the test's runtime waits for it.
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = self.engine().panic_confirmed(Duration::from_secs(2));
    }
}

impl Stage {
    async fn new(tag: &str) -> Self {
        let mut sound = HardwarePatch::default();
        for p in 0..3u8 {
            sound.set(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)], 100);
            sound.set(CcTarget::Mixer, mixer::CH_ON[usize::from(p)], 127);
            sound.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 70);
        }
        let mut home = ProgramImage::from_patch(&sound);
        for (p, cc, value) in [(0, panel::SG_FINE, 536), (1, panel::DLPF_CUTOFF, 701), (2, panel::SG_COARSE, 517)] {
            assert!(home.set_ten_bit(CcTarget::Panel(p), cc, value));
        }
        let synth = FakeSynth::with_panel_response(home.clone());
        let r = rig_with(tag, None, |c| {
            c.fake_synth = Some(synth.clone());
            c.adopt_edit_buffer = true;
        });
        let stage = Self { r, synth, home };
        until("the edit buffer is read", || stage.engine().image_on_synth().as_ref() == Some(&stage.home)).await;
        stage
    }

    fn engine(&self) -> &Arc<Engine> {
        self.r.server.engine()
    }

    async fn starts(&self, policy: Value, seconds: u32) -> (String, Value) {
        let v = body(&self.r.server.run_policy(run(json!({ "policy": policy, "duration_s": seconds }))).await.unwrap());
        running(&self.r.server).await;
        (v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string(), v)
    }

    fn at(&self, target: CcTarget, cc: u8) -> u8 {
        self.synth.edit_buffer().unwrap().cc(target, cc).unwrap()
    }

    fn cutoff(&self, panel: u8) -> u8 {
        self.at(CcTarget::Panel(panel), panel::DLPF_CUTOFF)
    }

    /// The notes sent, as (panel, key, down).
    fn notes(&self) -> Vec<(u8, u8, bool)> {
        let note = |m: &Vec<u8>| (m.len() == 3 && matches!(m[0] & 0xF0, 0x80 | 0x90)).then(|| (m[0] & 0x0F, m[1], m[0] & 0xF0 == 0x90 && m[2] > 0));
        self.synth.received().iter().filter_map(note).collect()
    }

    /// Lift `key`, and wait until the run has let go of it too: an end with a key down leaves the
    /// exact 10-bit return out, for any policy.
    async fn lift(&self, key: u8) {
        self.synth.play_key(key, false);
        until("the key is up", || self.engine().status().keyboard_notes_seen.held.is_empty()).await;
        until("and on CENTER and RIGHT", || self.keys_down() == 0).await;
    }

    fn keys_down(&self) -> isize {
        self.notes().iter().map(|n| if n.2 { 1 } else { -1 }).sum()
    }

    /// Every control is back where it stood, and no key is left down. To the last of its 10 bits when
    /// the run ended by itself (`exact`), as cancel_job lets it. PANIC puts back the 7-bit value, for
    /// any policy.
    async fn home_again(&self, how: &str, exact: bool) {
        until(&format!("{how}: the 10-bit return is over"), || !self.engine().policy_return().0).await;
        let ccs = |image: &ProgramImage| {
            let panels = (0..3u8).flat_map(|p| panel::ALL.map(|cc| image.cc(CcTarget::Panel(p), cc)));
            panels.chain(mixer::ALL.map(|cc| image.cc(CcTarget::Mixer, cc))).collect::<Vec<_>>()
        };
        until(&format!("{how}: the synth holds its own sound"), || {
            let now = self.synth.edit_buffer().unwrap();
            if exact { now == self.home } else { ccs(&now) == ccs(&self.home) }
        })
        .await;
        assert_eq!(self.keys_down(), 0, "{how}");
    }
}

/// Two seconds, over and over, that move in every lane.
fn moved(more: Value) -> Value {
    let mut g = json!({
        "expression": {
            "frame_s": 0.5,
            "repeats": true,
            "lanes": { "level_db": [0, -20, -20, -20, 0], "brightness_oct": [0, 1.5, 1.5, 1.5, 0], "pitch_st": [0, 4, 4, 4, 0], "strikes": [0, 0.2, 0.4, 0.6] }
        }
    });
    g.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    json!({ "name": "moved", "gesture": g })
}

async fn update(s: &Ps3300McpServer, v: Value) -> CallToolResult {
    s.update_policy(Parameters(serde_json::from_value(v).unwrap())).await.unwrap()
}

/// A held key plays the movement on the sound there is, strikes itself again on CENTER and RIGHT, and
/// get_job says where it stands. At depth 0 every control is where it stood, and a deeper move brings
/// the movement back. Seen failing with the slot's move never taken.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_plays_the_movement_and_update_policy_moves_its_depth() {
    let st = Stage::new("gesture-key").await;
    let (id, started) = st.starts(moved(json!({})), 60).await;
    assert_eq!(started["plan"]["gesture"]["controls"]["panel_1.cutoff"]["stands_at"], json!(70), "{started:#}");
    assert!(st.notes().is_empty());
    st.synth.play_key(60, true);
    until("the filter opens and the volume falls", || st.cutoff(0) > 80 && st.at(CcTarget::Mixer, mixer::CH_VOLUME[2]) < 60).await;
    until("RIGHT is struck three times more", || st.notes().iter().filter(|n| **n == (2, 60, true)).count() >= 4).await;
    assert!(st.notes().iter().all(|n| n.0 != 0), "LEFT is the hand's alone");
    let v = st.r.server.jobs().get(&id).unwrap();
    let gesture = find(&v, "gesture").unwrap_or_else(|| panic!("no gesture in {v:#}"));
    assert_eq!((&gesture["moving"], &gesture["starts"], &gesture["depth"]), (&json!(true), &json!(1), &json!(1.0)), "{gesture:#}");
    let v = body(&update(&st.r.server, json!({ "job_id": id, "gesture": { "depth": 0 } })).await);
    assert_eq!(v["gesture"], json!({ "depth": 0.0 }), "{v:#}");
    let home = [0u8, 1, 2].map(|p| st.home.cc(CcTarget::Panel(p), panel::DLPF_CUTOFF).unwrap());
    let stand = || [0, 1, 2].map(|p| st.cutoff(p)) == home && mixer::CH_VOLUME.iter().all(|&cc| st.at(CcTarget::Mixer, cc) == 100);
    until("the filters and volumes are where they stood", stand).await;
    // The shape passes through its own start once a round, so look for a whole one, 2 s.
    for _ in 0..110 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(stand(), "it moved on at depth 0: {:?}", [0, 1, 2].map(|p| st.cutoff(p)));
    }
    body(&update(&st.r.server, json!({ "job_id": id, "gesture": { "depth": 1, "speed": 2, "reverse": true } })).await);
    until("it moves again", || st.cutoff(0) > 80).await;
    st.lift(60).await;
    st.r.server.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap();
    ended(&st.r.server, &id).await;
    st.home_again("cancelled", true).await;
}

/// Its own length, a swap to a policy with no gesture, cancel_job and PANIC each leave the sound as it
/// was, from the middle of the movement and with no key left down. Seen failing for the swap with
/// nothing put back.
#[tokio::test(flavor = "multi_thread")]
async fn however_it_ends_the_sound_is_the_players_again() {
    let st = Stage::new("gesture-ends").await;
    for how in ["its length", "a swap", "cancel_job", "PANIC"] {
        let by_length = matches!(how, "its length" | "a swap");
        let (id, _) = st.starts(moved(json!({})), if by_length { 3 } else { 60 }).await;
        st.synth.play_key(64, true);
        until(&format!("{how}: it moves"), || st.cutoff(1) > 80 && st.at(CcTarget::Panel(1), panel::SG_COARSE) > 70).await;
        st.lift(64).await;
        match how {
            "cancel_job" => {
                st.r.server.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap();
            }
            "PANIC" => {
                st.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
            }
            "a swap" => {
                let rule = json!({ "id": "peak", "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [0, 0] }, "target": { "field": "peak", "panels": [3] } });
                body(&update(&st.r.server, json!({ "job_id": id, "policy": { "name": "plain", "rules": [rule] } })).await);
                until("the swap puts back what the gesture moved", || st.cutoff(0) == 70 && st.at(CcTarget::Mixer, mixer::CH_VOLUME[0]) == 100).await;
                assert!(st.engine().policy_status().is_some(), "while the run goes on");
            }
            _ => {}
        }
        ended(&st.r.server, &id).await;
        st.home_again(how, how != "PANIC").await;
    }
}

/// A move out of range, one for a policy with no gesture and one beside a push are refused with why, and
/// the run goes on as it was. A dry run says the exact values and plays nothing. Seen failing with the
/// range not checked, and with a swap to a policy with no gesture let through.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_it_cannot_make_is_refused_and_a_dry_run_says_the_values() {
    let st = Stage::new("gesture-refused").await;
    let dry = body(&st.r.server.run_policy(run(json!({ "policy": moved(json!({ "depth": 0.5 })), "dry_run": true }))).await.unwrap());
    let cutoff = &dry["plan"]["gesture"]["controls"]["panel_1.cutoff"];
    assert_eq!(cutoff["stands_at"], json!(70), "{dry:#}");
    assert!(cutoff["highest"].as_f64().unwrap() > 75.0 && cutoff["lowest"] == json!(70.0), "{cutoff:#}");
    assert_eq!(dry["plan"]["gesture"]["moves"]["level_db"]["lowest"], json!(-10.0));
    assert!(st.engine().policy_status().is_none() && st.notes().is_empty());
    let says = |r: CallToolResult| serde_json::to_value(&r).unwrap()["content"][0]["text"].as_str().unwrap().to_string();
    let (id, _) = st.starts(moved(json!({})), 60).await;
    let refused = |r: CallToolResult, why: &str| {
        assert_eq!(r.is_error, Some(true));
        let e = says(r);
        assert!(e.contains(why) && e.contains("The running policy is unchanged"), "{e}");
    };
    refused(update(&st.r.server, json!({ "job_id": id, "gesture": { "depth": 2 } })).await, "gesture: depth 2 is outside 0 to 1");
    refused(update(&st.r.server, json!({ "job_id": id, "gesture": { "depth": 1 }, "push": 0.5 })).await, "give gesture by itself, or with a policy");
    refused(update(&st.r.server, json!({ "job_id": "none", "gesture": { "depth": 1 } })).await, "no running policy has job id none");
    let rule = json!({ "id": "peak", "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [0, 0] }, "target": { "field": "peak", "panels": [3] } });
    let plain = json!({ "name": "plain", "rules": [rule] });
    refused(update(&st.r.server, json!({ "job_id": id, "policy": plain, "gesture": { "depth": 1 } })).await, "this policy has no gesture");
    body(&update(&st.r.server, json!({ "job_id": id, "policy": plain })).await);
    refused(update(&st.r.server, json!({ "job_id": id, "gesture": { "depth": 1 } })).await, "this policy has no gesture");
    st.r.server.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap();
    ended(&st.r.server, &id).await;
}

/// The window's slider moves the depth of its own run and starts nothing again. A run that has ended or
/// has no gesture, and a depth past the whole movement, are refused.
#[tokio::test(flavor = "multi_thread")]
async fn the_window_moves_the_depth_of_its_own_run_and_is_told_where_it_cannot() {
    let st = Stage::new("gesture-window").await;
    let window = &st.r.server;
    let starts = |spec: PolicySpec| window.start_window_policy(Policy::new(spec).unwrap(), None::<Duration>).unwrap();
    let to = |depth: f64| GestureMove { depth: Some(depth), ..Default::default() };
    let id = starts(serde_json::from_value(moved(json!({}))).unwrap());
    let at = || window.job_json(&id).unwrap()["live"]["gesture"].clone();
    st.synth.play_key(60, true);
    until("it moves", || at()["moving"] == json!(true)).await;
    assert!(window.move_window_gesture(&id, to(1.5)).unwrap_err().contains("depth 1.5 is outside 0 to 1"));
    window.move_window_gesture(&id, to(0.25)).unwrap();
    until("the run has the depth", || at()["depth"] == json!(0.25)).await;
    assert_eq!(at()["starts"], json!(1), "it began again");
    st.lift(60).await;
    assert!(window.rest_window_policy(&id, "enough"));
    ended(window, &id).await;
    assert!(window.move_window_gesture(&id, to(1.0)).unwrap_err().contains("has stopped"));
    st.home_again("stopped by the window", false).await;
    let id = starts(policy::factory("chirp", Singing::default()).unwrap());
    assert_eq!(window.move_window_gesture(&id, to(1.0)).unwrap_err(), super::super::gesture::NO_GESTURE);
}

/// The first object under the key `name`, however deep.
fn find<'a>(v: &'a Value, name: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => m.get(name).filter(|x| x.is_object()).or_else(|| m.values().find_map(|x| find(x, name))),
        Value::Array(a) => a.iter().find_map(|x| find(x, name)),
        _ => None,
    }
}
