//! A saved sentence run on a synth: how it starts, what moves it, and each way it ends.

use super::keys::until;
use super::*;
use ps3300_core::phrase::LivePhrase;
use ps3300_core::pot_law::InUse;
use ps3300_core::scala::TuningCorrection;
use ps3300_midi::ProgramImage;

mod late;
mod own_sound;
mod turned;

/// A synth whose sound has knobs set by hand between two 7-bit steps, which only a dump puts back.
struct Stage {
    r: Rig,
    synth: FakeSynth,
    window: Ps3300McpServer,
    home: ProgramImage,
}

/// A run with no length outlives a test that fails, and the test's runtime waits for it.
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = self.engine().panic_confirmed(Duration::from_secs(2));
    }
}

impl Stage {
    async fn new(tag: &str) -> Self {
        Self::with(tag, |_| {}).await
    }

    async fn with(tag: &str, config: impl FnOnce(&mut EngineConfig)) -> Self {
        let mut home = ProgramImage::from_patch(&Default::default());
        for (p, cc, value) in [(0, panel::SG_FINE, 536), (1, panel::DLPF_CUTOFF, 701), (2, panel::RESO_INT, 333)] {
            assert!(home.set_ten_bit(CcTarget::Panel(p), cc, value));
        }
        let synth = FakeSynth::with_panel_response(home.clone());
        let r = rig_with(tag, None, |c| {
            c.fake_synth = Some(synth.clone());
            c.adopt_edit_buffer = true;
            config(c);
        });
        let window = r.server.new_session();
        let stage = Self { r, synth, window, home };
        until("the edit buffer is read", || stage.engine().image_on_synth().as_ref() == Some(&stage.home)).await;
        stage
    }

    fn engine(&self) -> &Arc<Engine> {
        self.r.server.engine()
    }

    async fn says(&self, name: &str) -> String {
        let id = self.window.start_window_policy(said(name), None::<Duration>).unwrap();
        running(&self.r.server).await;
        until("it is shut before a key", || self.volumes() == [0; 3]).await;
        id
    }

    fn volumes(&self) -> [u8; 3] {
        let image = self.synth.edit_buffer().unwrap();
        mixer::CH_VOLUME.map(|cc| image.cc(CcTarget::Mixer, cc).unwrap())
    }

    fn phrase(&self) -> LivePhrase {
        self.engine().policy_status().and_then(|p| p.phrase).expect("a sentence runs")
    }

    /// The notes sent since message `from`, as (panel, key, down).
    fn notes(&self, from: usize) -> Vec<(u8, u8, bool)> {
        let note = |m: &Vec<u8>| (m.len() == 3 && matches!(m[0] & 0xF0, 0x80 | 0x90)).then(|| (m[0] & 0x0F, m[1], m[0] & 0xF0 == 0x90 && m[2] > 0));
        self.synth.received_since(from).iter().filter_map(note).collect()
    }

    fn sent(&self) -> usize {
        self.synth.received().len()
    }

    /// The sound is back to the last bit, by a return that was not left out.
    async fn home_again(&self) {
        until("the 10-bit return is over", || !self.engine().policy_return().0).await;
        assert_eq!(self.engine().policy_return(), (false, 0));
        until("the synth holds its own sound", || self.synth.edit_buffer().as_ref() == Some(&self.home)).await;
    }

    /// When the first volume opened after `lifted`. A run's end is told once the player's sound is on
    /// its way, and on a busy machine the synth has it later than that.
    async fn opens_after(&self, lifted: Instant) -> Instant {
        let open = |&(_, _, cc, value): &(Instant, u8, u8, u8)| mixer::CH_VOLUME.contains(&cc) && value > 0;
        let first = || ccs_after(&self.synth, lifted).into_iter().find(open).map(|c| c.0);
        until("the volumes come back", || first().is_some()).await;
        first().unwrap()
    }

    /// An agent's run of `policy`, for a minute.
    async fn agent_runs(&self, policy: Value) -> String {
        let v = body(&self.r.server.run_policy(run(json!({ "policy": policy, "duration_s": 60 }))).await.unwrap());
        running(&self.r.server).await;
        v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
    }

    async fn agent_says(&self, name: &str) -> String {
        let id = self.agent_runs(json!({ "name": "said", "phrase": { "name": name } })).await;
        until("it is shut before a key", || self.volumes() == [0; 3]).await;
        id
    }

    /// `key` goes down and the sentence is heard.
    async fn speaks_under(&self, key: u8) {
        self.synth.play_key(key, true);
        until("it sounds", || self.volumes()[0] > 0).await;
    }

    /// What the synth holds otherwise than `policy`'s patch has it: every control the sentence does
    /// not move by itself.
    fn not_its_patch(&self, policy: &Policy) -> Vec<(CcTarget, u8, u8)> {
        policy.setup_beside_rules(&self.synth.edit_buffer().unwrap().patch())
    }

    /// The value on the synth in all its 10 bits.
    fn ten_bits(&self, panel: u8, cc: u8) -> u16 {
        self.synth.edit_buffer().unwrap().ten_bit(CcTarget::Panel(panel), cc).unwrap()
    }
}

/// cancel_job on `id`, and its answer.
async fn cancel(s: &Ps3300McpServer, id: &str) -> Value {
    body(&s.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap())
}

/// A policy that holds LEFT's PEAK where the default sound has it, with `more` beside it.
fn plain(more: Value) -> Value {
    let rule = json!({ "id": "peak", "input": "time_s", "map": { "kind": "linear", "from": [0, 100], "to": [0, 0] }, "target": { "field": "peak", "panels": [1] } });
    let mut policy = json!({ "name": "plain", "rules": [rule] });
    policy.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    policy
}

/// What get_job's report says of the values between two MIDI steps, and the line that explains it.
fn report_of(job: &Value) -> (String, String) {
    let v = &job["result"]["content"];
    let text = |v: &Value| v.as_str().unwrap_or_else(|| panic!("{job:#}")).to_string();
    (text(&v["restored"]["between_midi_steps"]), text(&v["patch"]))
}

fn said(name: &str) -> Policy {
    Policy::from_json(&json!({ "name": format!("says {name}"), "phrase": { "name": name } })).unwrap()
}

fn by(v: Value) -> PhraseMove {
    serde_json::from_value(v).unwrap()
}

async fn update(s: &Ps3300McpServer, v: Value) -> CallToolResult {
    s.update_policy(Parameters(serde_json::from_value(v).unwrap())).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_key_says_the_sentence_and_lifting_it_is_silence() {
    let st = Stage::new("phrase-key").await;
    let from = st.sent();
    st.says("Black cat").await;
    assert!(st.notes(from).is_empty() && !st.phrase().playing);
    st.synth.play_key(60, true);
    until("LEFT opens on its own key", || st.volumes()[0] > 0).await;
    until("CENTER has the key", || st.notes(from).contains(&(1, 60, true))).await;
    until("a consonant sounds on RIGHT", || st.notes(from).iter().any(|n| n.0 == 2 && n.2)).await;
    until("the window sees it", || st.phrase().playing && st.phrase().key == Some(60)).await;
    // The report agents read moves four times a second; the window's reading has to move with the sound.
    let mut places = std::collections::BTreeSet::new();
    let end = Instant::now() + Duration::from_millis(600);
    while Instant::now() < end {
        places.insert((st.phrase().progress * 1e4) as u32);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(places.len() > 5, "{places:?}");
    st.synth.play_key(60, false);
    until("it is shut", || st.volumes() == [0; 3]).await;
    until("no key is left down", || {
        let notes = st.notes(from);
        let count = |down| notes.iter().filter(|n| n.2 == down).count();
        count(true) == count(false)
    })
    .await;
    assert!(st.notes(from).iter().all(|n| n.0 != 0), "LEFT is the hand's alone");
}

/// Black cat from the first noise of CENTER's that follows two silent frames, with those in front. None of
/// the app's own sentences opens with a noise, and a recording can.
fn from_a_noise() -> ps3300_core::phrase::PhraseFile {
    let mut file = serde_json::to_value(ps3300_core::phrase::find("Black cat", None).unwrap().file()).unwrap();
    let mode = file["frames"]["center"]["mode"].as_array().unwrap();
    let first = (2..mode.len()).find(|&i| mode[i - 2] == 0 && mode[i - 1] == 0 && mode[i] == 2).unwrap();
    let cut = |column: &mut Value| drop(column.as_array_mut().unwrap().drain(..first - 2));
    cut(&mut file["frames"]["class"]);
    for list in ["left", "center", "right"] {
        file["frames"][list].as_object_mut().unwrap().values_mut().for_each(cut);
    }
    serde_json::from_value(file).unwrap()
}

/// CENTER stands ready for a noise, so its low-pass opens once a vowel is let go. Heard over a volume
/// that is not shut yet, that brightens the end of the vowel.
#[tokio::test(flavor = "multi_thread")]
async fn let_go_in_a_vowel_every_volume_is_shut_before_a_panel_moves() {
    let st = Stage::new("phrase-cut").await;
    st.r.server.phrases().unwrap().save_new("From a noise", &from_a_noise()).unwrap();
    st.agent_says("From a noise").await;
    let switch = |ccs: &[(Instant, u8, u8, u8)]| ccs.iter().rposition(|c| (c.1, c.2) == (1, panel::SG_MOD_ON));
    let started = Instant::now();
    st.synth.play_key(60, true);
    until("CENTER sings", || {
        // Its loudest vowel stands at 50.
        let ccs = ccs_after(&st.synth, started);
        st.volumes()[1] > 25 && switch(&ccs).is_some_and(|i| ccs[i].3 == 0)
    })
    .await;
    // Open for a noise it stands at 95, three quarters of its travel.
    let opened = |ccs: &[(Instant, u8, u8, u8)]| ccs.iter().rposition(|c| (c.1, c.2, c.3) == (1, panel::DLPF_CUTOFF, 95));
    let lifted = Instant::now();
    st.synth.play_key(60, false);
    until("CENTER stands ready for its noise", || opened(&ccs_after(&st.synth, lifted)).is_some()).await;
    let ccs = ccs_after(&st.synth, lifted);
    let shut = |p: usize| ccs.iter().rposition(|c| c.2 == mixer::CH_VOLUME[p] && c.3 == 0).unwrap_or_else(|| panic!("volume {p} is open: {ccs:?}"));
    let last = (0..3).map(shut).max().unwrap();
    let moved = opened(&ccs).unwrap();
    assert!(last < moved && ccs[moved].0 - ccs[last].0 >= Duration::from_millis(8), "{:?}", &ccs[last.min(moved)..=last.max(moved)]);
}

/// The engine has the times of both messages. The keys at two ticks of the run are the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_struck_again_between_two_ticks_starts_over_and_one_under_another_does_not() {
    let st = Stage::new("phrase-again").await;
    st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("it sounds", || st.volumes()[0] > 0).await;
    st.synth.play_key(60, false);
    st.synth.play_key(60, true);
    until("it starts over", || st.phrase().phrases == 2).await;
    until("it sounds again", || st.volumes()[0] > 0).await;
    st.synth.play_key(67, true);
    until("67 has it", || st.phrase().key == Some(67)).await;
    st.synth.play_key(60, false);
    st.synth.play_key(60, true);
    st.synth.play_key(67, false);
    until("60 has it", || st.phrase().key == Some(60)).await;
    assert_eq!(st.phrase().phrases, 2, "a key was down all along, so the place is kept");
}

/// The press found every key of the synth's up, and one down on screen.
#[tokio::test(flavor = "multi_thread")]
async fn a_key_struck_while_one_is_down_on_screen_keeps_the_place() {
    let st = Stage::new("phrase-screen").await;
    let id = st.says("Black cat").await;
    let on_screen = || assert!(st.window.window_policy_keys(&id, &[60]));
    until("it sounds", || {
        on_screen();
        st.volumes()[0] > 0
    })
    .await;
    st.synth.play_key(67, true);
    until("67 has it", || {
        on_screen();
        st.phrase().key == Some(67)
    })
    .await;
    assert_eq!(st.phrase().phrases, 1);
}

/// Whoever stops a run and starts the next one at once is not refused. Seen failing with the stop's answer
/// given before the run had ended.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_asked_for_straight_after_the_stop_starts() {
    let st = Stage::new("stop-start").await;
    let s = &st.r.server;
    let mut refused = Vec::new();
    for round in 0..8 {
        st.agent_runs(plain(json!({}))).await;
        let v = body(&s.stop_trajectory_and_panic().await.unwrap());
        assert_eq!((&v["stopped"], v.get("still_ending")), (&json!(true), None), "round {round}: {v}");
        // What a start asks first.
        refused.extend(s.take_in_progress().map(|why| format!("round {round}: {why}")));
        let again = s.run_policy(run(json!({ "policy": plain(json!({})), "duration_s": 60 }))).await.unwrap();
        if again.is_error == Some(true) {
            refused.push(format!("round {round}: {}", text(&again)));
        } else {
            running(s).await;
            body(&s.stop_trajectory_and_panic().await.unwrap());
        }
        until("nothing runs", || s.take_in_progress().is_none()).await;
    }
    assert!(refused.is_empty(), "{refused:#?}");
}

/// The source of a noise moves while RIGHT's keys are up. Two of this sentence's noises follow one another at
/// once, and there the run lifts the keys for the tick that moves it. Without that lift each of those moves
/// comes under a key in every saying, and with it the wire keeps the order of most of them: so each move has
/// to come once with the keys up, in eight sayings at the most. Seen failing with the lift taken out of the
/// player: three moves came under a key in all eight. With it, 20 runs took four sayings or fewer.
///
/// Not every move of every saying does. Two ticks of the run can reach the synth in one of the worker's,
/// notes first: the source then came 0.1 to 0.4 ms after the strike. Settings written once the worker has
/// taken its commands leave a tick before the notes decided with them: the source then came 9.9 to 11.4 ms
/// before the lift. In one saying at least none is further from its place than two of the worker's ticks.
#[tokio::test(flavor = "multi_thread")]
async fn what_rights_keys_sound_does_not_move_under_them() {
    let st = Stage::new("phrase-source").await;
    st.says("Fresh bread").await;
    let (mut under, mut in_its_place) = (Vec::new(), false);
    // Each move of a saying, as its control, its value and which it is of those from the last one back, and
    // whether it ever came with the keys up.
    let mut keys_up = std::collections::BTreeMap::<(u8, u8, usize), bool>::new();
    for time in 1..=8 {
        let from = st.sent();
        st.synth.play_key(60, true);
        until("it speaks", || st.phrase().phrases == time && st.phrase().playing).await;
        until("it has said it", || !st.phrase().playing).await;
        st.synth.play_key(60, false);
        until("the lift is seen", || st.phrase().key.is_none()).await;
        let (mut down, mut struck, mut source) = (0, 0, std::collections::BTreeMap::new());
        // A move under the keys, with how long after a note, until the next note comes.
        let (mut last, mut open) = (None, Vec::new());
        let mut moves = Vec::new();
        under.clear();
        for (at, m) in st.synth.received_timed()[from..].iter().filter(|(_, m)| m.len() == 3 && m[0] & 0x0F == 2) {
            let (kind, cc, value) = (m[0] & 0xF0, m[1], m[2]);
            if matches!(kind, 0x80 | 0x90) {
                let on = kind == 0x90 && value > 0;
                (down, struck) = (down + if on { 1 } else { -1 }, struck + u32::from(on));
                for (cc, value, since, moved) in open.drain(..) {
                    let off: Duration = at.duration_since(moved).min(since);
                    under.extend((off >= 2 * tick()).then_some((cc, value, off)));
                }
                last = Some(*at);
            } else if kind == 0xB0 && [panel::SG_WAVEFORM, panel::SG_SCALE, panel::SG_MOD_MG1].contains(&cc) {
                let moved = source.insert(cc, value) != Some(value);
                moves.extend(moved.then_some((cc, value, down == 0)));
                open.extend(last.filter(|_| moved && down > 0).map(|n| (cc, value, at.duration_since(n), *at)));
            }
        }
        assert!(down == 0 && struck > 10 && source.len() == 3, "{down} keys down after {struck}, {source:?}");
        in_its_place |= under.is_empty();
        for (i, &(cc, value, up)) in moves.iter().enumerate() {
            let from_the_last = moves[i + 1..].iter().filter(|m| (m.0, m.1) == (cc, value)).count();
            *keys_up.entry((cc, value, from_the_last)).or_default() |= up;
        }
        if in_its_place && keys_up.values().all(|up| *up) {
            return;
        }
    }
    let never: Vec<_> = keys_up.iter().filter(|(_, up)| !**up).map(|(at, _)| at).collect();
    assert!(never.is_empty(), "RIGHT's wave form, footage or depth moves under its keys at the same place in all 8 sayings: {never:?}");
    panic!("RIGHT's wave form, footage or depth moves in the middle of a noise, this far from its strike or its lift: {under:?}");
}

/// A release turned up takes far longer than the planner's.
#[tokio::test(flavor = "multi_thread")]
async fn its_run_ends_once_the_release_in_force_is_over() {
    let st = Stage::new("phrase-tail").await;
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("it sounds", || st.volumes()[0] > 0).await;
    let knob = (0.64_f64 * 127.0).round() as u8;
    st.engine().write(|s| {
        s.set_cc_live(CcTarget::Panel(1), panel::EM_RELEASE, knob);
        s.set_by_hand(CcTarget::Panel(1), panel::EM_RELEASE);
    });
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    until("it is shut", || st.volumes() == [0; 3]).await;
    let lifted = Instant::now();
    st.synth.play_key(60, false);
    ended(&st.r.server, &id).await;
    let back = st.opens_after(lifted).await - lifted;
    // 350 ms to 40 dB down, by the measured curve.
    assert!(back >= Duration::from_millis(340), "CENTER's note was still closing when the sound came back, {back:?} after the lift");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_sentence_is_silent_under_the_key_and_ends_at_the_lift() {
    let st = Stage::new("phrase-rest").await;
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("it sounds", || st.volumes()[0] > 0).await;
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    // In this order: a consonant shuts the volumes for a moment too.
    until("the window hears it waits", || st.phrase().waits_for_the_lift).await;
    until("it is shut", || st.volumes() == [0; 3]).await;
    for _ in 0..60 {
        assert!(st.window.window_policy_ended(&id).is_none() && st.volumes() == [0; 3]);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // Nothing takes the place of a sentence that is ending, and nothing moves it.
    let no = st.window.update_window_policy(&id, said("Fresh bread")).unwrap_err();
    assert!(no.contains("is ending"), "{no}");
    assert!(st.window.move_window_phrase(&id, by(json!({ "say": true }))).unwrap_err().contains("is ending"));
    for _ in 0..30 {
        assert!(st.phrase().waits_for_the_lift && st.volumes() == [0; 3]);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let lifted = Instant::now();
    st.synth.play_key(60, false);
    let job = ended(&st.r.server, &id).await;
    let back = st.opens_after(lifted).await;
    assert!(back - lifted >= NOTES_CLOSE, "the notes were still closing when the sound came back, {:?} after the lift", back - lifted);
    assert_eq!((&job["state"], &job["live"]["phrase"]), (&json!("stopped"), &Value::Null), "{job:#}");
    assert!(st.window.window_policy_ended(&id).unwrap().contains("Stop was pressed"));
    st.home_again().await;
    assert!(!st.window.rest_window_policy(&id, "again"));
}

#[test]
fn it_waits_for_the_last_note_to_close_and_not_for_ever() {
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);
    let [short, long] = [25, 650].map(Duration::from_millis);
    let mut rest = Rest::new(Some("Stop was pressed".into()), t0);
    rest.volumes(Some);
    rest.hands(false, at(0));
    assert!(!rest.over(at(110), short));
    rest.hands(true, at(110));
    rest.hands(false, at(200));
    rest.hands(false, at(210));
    assert!(!rest.over(at(310), short) && rest.over(at(320), short), "counted from the last lift");
    assert!(!rest.over(at(840), long) && rest.over(at(850), long), "a long release takes its own time");
    rest.hands(true, at(320));
    assert!(!rest.over(at(29_990), short) && rest.over(at(30_000), short));
}

/// A worker that is stuck sends the shut late. Seen failing with the shut left out of the count: over at
/// 120 ms.
#[test]
fn it_counts_from_when_the_volumes_shut() {
    let t0 = Instant::now();
    let at = |ms: u64| t0 + Duration::from_millis(ms);
    let short = Duration::from_millis(25);
    let mut rest = Rest::new(None, t0);
    rest.hands(false, at(0));
    rest.volumes(|_| None);
    assert!(!rest.over(at(140), short));
    rest.volumes(|_| Some(at(150)));
    // The player's own volumes leave after that, and move nothing.
    rest.volumes(|_| Some(at(260)));
    assert!(!rest.over(at(260), short) && rest.over(at(270), short));
    let mut never = Rest::new(None, t0);
    never.hands(false, at(0));
    never.volumes(|_| None);
    assert!(!never.over(at(490), short) && never.over(at(500), short));
}

#[test]
fn a_move_goes_with_the_sentence_it_was_made_on() {
    let slot = new_slot(false, false);
    let mut state = lock_slot(&slot);
    state.move_phrase(by(json!({ "say": true })));
    state.move_phrase(by(json!({ "speed": 2.0 })));
    let both = state.phrase_move.unwrap();
    assert!(both.say && both.speed == Some(2.0));
    state.swap_in(said("Fresh bread"), &AudioHub::new());
    assert!(state.phrase && state.phrase_move.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn stopped_a_second_time_it_ends_under_the_key() {
    let st = Stage::new("phrase-twice").await;
    let id = st.says("Black cat").await;
    st.synth.play_key(60, true);
    until("it sounds", || st.volumes()[0] > 0).await;
    assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
    until("it is shut", || st.volumes() == [0; 3]).await;
    assert!(st.window.stop_window_policy(&id, "Stop now was pressed"));
    let job = ended(&st.r.server, &id).await;
    assert_eq!(job["state"], "stopped", "{job:#}");
    until("the return is settled", || !st.engine().policy_return().0).await;
    assert_eq!(st.engine().policy_return().1, 1, "with the key down the exact return is left out, and counted");
    st.synth.play_key(60, false);
}

/// The agent's run has a length. It ends as a stopped one does, and reads as done.
#[tokio::test(flavor = "multi_thread")]
async fn at_its_length_it_waits_for_the_hand_too() {
    let st = Stage::new("phrase-length").await;
    let policy = json!({ "name": "said", "phrase": { "name": "Wash the cup" } });
    let v = body(&st.r.server.run_policy(run(json!({ "policy": policy, "duration_s": 1 }))).await.unwrap());
    let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
    running(&st.r.server).await;
    st.synth.play_key(62, true);
    until("its second is over", || st.phrase().waits_for_the_lift).await;
    until("it is shut", || st.volumes() == [0; 3]).await;
    assert!(st.engine().policy_status().is_some());
    st.synth.play_key(62, false);
    let job = ended(&st.r.server, &id).await;
    assert_eq!((&job["state"], &job["result"]["content"]["stopped"]), (&json!("done"), &Value::Null), "{job:#}");
    st.home_again().await;
}

/// How a key is held with nobody at the synth. No hand lifts it either, so the run does.
#[tokio::test(flavor = "multi_thread")]
async fn a_replay_holds_the_key_and_lets_it_go_at_the_end() {
    let st = Stage::new("phrase-replay").await;
    let recordings = st.r.dir.join("recordings");
    std::fs::create_dir_all(&recordings).unwrap();
    let s = st.r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav"));
    write_replay_fixture(&recordings.join("nothing.wav"), &vec![0.0; 16_000], 16_000);
    let from = st.sent();
    let policy = json!({ "name": "said", "phrase": { "name": "Black cat" } });
    let v = body(&s.replay_voice(replay(json!({ "file": "nothing.wav", "policy": policy, "hold_keys": [57] }))).await.unwrap());
    let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
    until("it sounds", || st.volumes()[0] > 0).await;
    let job = ended(&s, &id).await;
    assert_eq!(job["state"], "done", "{job:#}");
    let left: Vec<_> = st.notes(from).into_iter().filter(|n| n.0 == 0).collect();
    assert_eq!(left, [(0, 57, true), (0, 57, false)]);
    st.home_again().await;
}

/// LEFT's played key goes down on the sentence's patch and not on the player's own. By the order of the
/// send log: seen failing with the key not held back.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_note_waits_for_the_patch() {
    the_first_note_after("phrase-first-note", Duration::ZERO).await;
}

/// The same with the MIDI worker busy for longer than the run waits by its own ticks. Notes leave ahead of
/// the settings that wait with them.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_note_waits_for_the_patch_with_the_worker_late() {
    the_first_note_after("phrase-first-note-late", Duration::from_millis(150)).await;
}

/// A sentence with a key of the app's own held from the start, begun with the worker held for `late`.
async fn the_first_note_after(tag: &str, late: Duration) {
    let st = Stage::new(tag).await;
    let recordings = st.r.dir.join("recordings");
    std::fs::create_dir_all(&recordings).unwrap();
    let s = st.r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(recordings.clone()), vec![]).require_extension("wav"));
    write_replay_fixture(&recordings.join("nothing.wav"), &vec![0.0; 16_000], 16_000);
    let setup = said("Black cat").setup_beside_rules(&st.home.patch());
    let on_left = |cc: u8| setup.iter().any(|&(t, c, _)| (t, c) == (CcTarget::Panel(0), cc));
    let from = st.sent();
    let policy = json!({ "name": "said", "phrase": { "name": "Black cat" } });
    if !late.is_zero() {
        st.engine().hold_worker(late).unwrap();
    }
    let v = body(&s.replay_voice(replay(json!({ "file": "nothing.wav", "policy": policy, "hold_keys": [57] }))).await.unwrap());
    let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v:#}")).to_string();
    until("the key is down", || st.notes(from).contains(&(0, 57, true))).await;
    ended(&s, &id).await;
    let sent = st.synth.received_since(from);
    let note = sent.iter().position(|m| matches!(m[..], [0x90, 57, on] if on > 0)).unwrap();
    // The first message of each control of the patch, while the player's own sound still stood.
    let mut seen = Vec::new();
    let mut last = 0;
    for (i, m) in sent.iter().enumerate().filter(|(_, m)| m.len() == 3 && m[0] == 0xB0 && on_left(m[1])) {
        if !seen.contains(&m[1]) {
            seen.push(m[1]);
            last = last.max(i);
        }
    }
    assert!(seen.len() > 3, "{seen:?} of {setup:?}");
    assert!(last < note, "LEFT's patch is whole at message {last}, and its key went down at {note}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_dials_move_it_and_ask_it_to_speak() {
    let st = Stage::new("phrase-dials").await;
    let id = st.says("Black cat").await;
    let from = st.sent();
    // Two moves between two ticks add up.
    st.window.move_window_phrase(&id, by(json!({ "speed": 2.0 }))).unwrap();
    st.window.move_window_phrase(&id, by(json!({ "say": true, "breath_db": 3.0 }))).unwrap();
    until("it speaks by itself", || st.phrase().playing).await;
    let now = st.phrase();
    let own = ps3300_core::phrase::find("Black cat", None).unwrap().home_key();
    assert_eq!((now.key, now.controls.speed, now.controls.breath_db), (Some(own), 2.0, 3.0));
    until("it is said", || !st.phrase().playing).await;
    until("its keys are up", || st.notes(from).iter().filter(|n| n.0 < 2).count() == 4).await;
    let voices: Vec<_> = st.notes(from).into_iter().filter(|n| n.0 < 2).collect();
    assert_eq!(voices, [(0, own, true), (1, own, true), (0, own, false), (1, own, false)]);
    assert!(st.window.move_window_phrase(&id, by(json!({ "tract": 3.0 }))).unwrap_err().contains("tract 3 is outside"));
    assert!(st.window.rest_window_policy(&id, "enough"));
    ended(&st.r.server, &id).await;
    assert!(st.window.move_window_phrase(&id, by(json!({ "say": true }))).is_err());
    st.home_again().await;
    let chirp = Policy::new(policy::factory("chirp", Singing::default()).unwrap()).unwrap();
    let id = st.window.start_window_policy(chirp, None::<Duration>).unwrap();
    assert_eq!(st.window.move_window_phrase(&id, by(json!({ "say": true }))).unwrap_err(), NO_PHRASE);
    // Any other run stops at once, as it always has.
    assert!(st.window.rest_window_policy(&id, "the next"));
    assert_eq!(ended(&st.r.server, &id).await["state"], "stopped");
}

/// A calibration of the three panels moves each of them by what its key lacks. The start and the report say
/// so, and why not where one of the three is missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_puts_its_sentence_in_tune_by_a_fresh_calibration() {
    let off = [12.0, -9.0, 5.0].map(|fine_cents| Some(TuningCorrection { fine_cents, ..Default::default() }));
    for (tag, by, says) in [
        ("phrase-no-cal", [None; 3], "Not put in tune: there is no calibration."),
        ("phrase-half-cal", [off[0], off[1], None], "Not put in tune: there is no calibration of RIGHT."),
        ("phrase-cal", off, "In tune by the calibration, just made."),
    ] {
        let st = Stage::with(tag, |c| c.pot_law = InUse::CURVE).await;
        let s = &st.r.server;
        st.engine().record_session_tuning(by, Instant::now(), None);
        let v = body(&s.run_policy(run(json!({ "policy": { "name": "said", "phrase": { "name": "Black cat" } }, "duration_s": 60 }))).await.unwrap());
        assert_eq!(v["tuning"], says, "{v:#}");
        let id = v["job_id"].as_str().unwrap();
        running(s).await;
        until("it is shut before a key", || st.volumes() == [0; 3]).await;
        // Without its melody the sentence stays on the key.
        body(&update(s, json!({ "job_id": id, "phrase": { "pitch": 0.0 } })).await);
        st.speaks_under(60).await;
        until("CENTER sounds", || st.volumes()[1] > 0).await;
        let in_tune = says.starts_with("In tune");
        let image = st.synth.edit_buffer().unwrap();
        for (p, off) in off.iter().enumerate().take(2) {
            let [coarse, fine] = [panel::SG_COARSE, panel::SG_FINE].map(|cc| (f64::from(image.ten_bit(CcTarget::Panel(p as u8), cc).unwrap()) - 516.0) / 511.5);
            let want = if in_tune { f64::from(off.unwrap().fine_cents) } else { 0.0 };
            let stands = coarse * 700.0 + fine * 100.0;
            assert!((stands - want).abs() < 1.0, "{tag}: panel {p} stands {stands:.1} cents from its key for {want}");
        }
        assert_eq!(st.phrase().in_tune, in_tune, "{tag}");
        until("get_job says so", || s.job_json(id).unwrap()["live"]["phrase"]["in_tune"] == json!(in_tune)).await;
    }
}

/// A run that says nothing of its own can come to a sentence by update_policy. Whether that one is in tune,
/// and why not, is then in the answer and in the log, as it is of a sentence a run starts with.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_that_update_policy_brings_says_whether_it_is_in_tune() {
    let off = [12.0, -9.0, 5.0].map(|fine_cents| Some(TuningCorrection { fine_cents, ..Default::default() }));
    for (tag, by, says) in [("swap-no-cal", [None; 3], "Not put in tune: there is no calibration."), ("swap-cal", off, "In tune by the calibration, just made.")] {
        let st = Stage::with(tag, |c| c.pot_law = InUse::CURVE).await;
        let s = &st.r.server;
        st.engine().record_session_tuning(by, Instant::now(), None);
        let (lines, _guard) = crate::test_log::capture();
        let v = body(&s.run_policy(run(json!({ "policy": { "name": "moves", "gesture": { "expression": "Breathe" } }, "duration_s": 60 }))).await.unwrap());
        let id = v["job_id"].as_str().unwrap();
        running(s).await;
        assert_eq!((&v["tuning"], lines.with(&["in tune"]).len() + lines.with(&["In tune"]).len()), (&Value::Null, 0), "{v:#}");
        let swapped = body(&update(s, json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Black cat" } } })).await);
        assert!(swapped["tuning"].as_str().is_some_and(|t| t.starts_with(says)), "{tag}: {swapped:#}");
        assert_eq!(lines.with(&["policy said", says]).len(), 1, "{tag}: {:?}", lines.all());
        until("get_job says the same", || s.job_json(id).unwrap()["live"]["phrase"]["in_tune"] == json!(says.starts_with("In tune"))).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_moves_the_sentence_and_makes_no_undo_step() {
    let st = Stage::new("phrase-agent").await;
    let s = &st.r.server;
    let policy = json!({ "name": "said", "phrase": { "name": "Black cat" } });
    let v = body(&s.run_policy(run(json!({ "policy": policy, "duration_s": 30 }))).await.unwrap());
    let id = v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
    running(s).await;
    until("it is shut before a key", || st.volumes() == [0; 3]).await;
    let steps = st.engine().read(|e| e.history.len());
    let moved = body(&update(s, json!({ "job_id": id, "phrase": { "say": true, "pitch": 0.0 } })).await);
    assert_eq!(moved["phrase"]["pitch"], 0.0, "{moved:#}");
    until("it speaks", || st.phrase().playing && st.phrase().controls.pitch == 0.0).await;
    assert_eq!(st.engine().read(|e| e.history.len()), steps);
    until("get_job says where it stands", || s.job_json(&id).unwrap()["live"]["phrase"]["playing"] == json!(true)).await;
    // Another sentence with a move on it.
    let next = json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Fresh bread" } }, "phrase": { "say": true, "speed": 1.5 } });
    body(&update(s, next).await);
    until("the next one speaks", || st.phrase().name == "Fresh bread" && st.phrase().playing && st.phrase().controls.speed == 1.5).await;
    for (more, why) in [
        (json!({ "phrase": { "speed": 9.0 } }), "speed 9 is outside"),
        (json!({ "factory": "chirp", "phrase": { "say": true } }), "says no saved sentence"),
        (json!({ "push": 0.5 }), "has no push"),
    ] {
        let mut call = more;
        call["job_id"] = json!(id);
        let no = text(&update(s, call).await);
        assert!(no.contains(why), "{no}");
    }
    assert_eq!(cancel(s, &id).await["run_ended"], true);
    let id = st.agent_runs(plain(json!({}))).await;
    let no = text(&update(s, json!({ "job_id": id, "phrase": { "say": true } })).await);
    assert!(no.contains("says no saved sentence"), "{no}");
}

/// cancel_job lets a policy's run end itself, so that what the synth held between two MIDI steps goes
/// back too, and the report says it did. A PANIC rounds it, and the report says that.
#[tokio::test(flavor = "multi_thread")]
async fn cancel_job_gives_the_exact_sound_back_and_the_report_says_which_it_was() {
    let st = Stage::new("phrase-cancel").await;
    let s = &st.r.server;
    for policy in [json!({ "name": "said", "phrase": { "name": "Black cat" } }), plain(json!({ "setup": { "all_panels": { "cutoff": 0.9 } } }))] {
        let id = st.agent_runs(policy).await;
        until("the run's patch is on the synth", || st.ten_bits(1, panel::DLPF_CUTOFF) != 701).await;
        let v = cancel(s, &id).await;
        assert_eq!((&v["state"], &v["run_ended"], &v["panic_sent"]), (&json!("cancelled"), &json!(true), &json!(false)), "{v:#}");
        let (exact, line) = report_of(&ended(s, &id).await);
        assert!(exact == "exact" && line.contains("between two MIDI steps included"), "{exact}: {line}");
        st.home_again().await;
    }
    let id = st.agent_says("Black cat").await;
    s.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
    let (exact, line) = report_of(&ended(s, &id).await);
    assert!(exact == "rounded" && line.contains("at most 4 of its 1023 parts"), "{exact}: {line}");
    until("the sound is back at the steps nearest to it", || st.ten_bits(0, panel::SG_FINE) == 540 && st.ten_bits(2, panel::RESO_INT) == 330).await;
}

/// Under a held key it is silent and waits, and says so. The lift gives the exact sound back, and a
/// second cancel_job ends it under the key.
#[tokio::test(flavor = "multi_thread")]
async fn cancelled_under_a_key_it_is_silent_and_a_second_cancel_ends_it() {
    let st = Stage::new("phrase-cancel-key").await;
    let s = &st.r.server;
    for lift in [true, false] {
        let id = st.agent_says("Black cat").await;
        st.speaks_under(60).await;
        let v = cancel(s, &id).await;
        assert_eq!((&v["state"], &v["run_ended"], &v["panic_sent"]), (&json!("cancelling"), &json!(false), &json!(false)), "{v:#}");
        assert!(st.volumes() == [0; 3] && st.phrase().waits_for_the_lift);
        if lift {
            st.synth.play_key(60, false);
            let job = ended(s, &id).await;
            assert_eq!((&job["state"], report_of(&job).0.as_str()), (&json!("cancelled"), "exact"), "{job:#}");
            st.home_again().await;
        } else {
            let v = cancel(s, &id).await;
            assert_eq!(v["panic_sent"], true, "{v:#}");
            let job = ended(s, &id).await;
            assert_eq!((&job["state"], report_of(&job).0.as_str()), (&json!("cancelled"), "rounded"), "{job:#}");
            st.synth.play_key(60, false);
        }
    }
}

/// A sentence that waits for the lift already, at its length or after the window's Stop, is cancelled as
/// one that speaks is: the first cancel_job waits with it and the exact sound comes back, the second
/// ends it with a PANIC.
#[tokio::test(flavor = "multi_thread")]
async fn a_first_cancel_waits_with_a_sentence_that_is_ending() {
    for (stopped, again) in [(false, false), (true, false), (true, true)] {
        let st = Stage::new(&format!("phrase-cancel-ending-{stopped}-{again}")).await;
        let s = &st.r.server;
        let id = if stopped {
            st.says("Wash the cup").await
        } else {
            let policy = json!({ "name": "said", "phrase": { "name": "Wash the cup" } });
            let v = body(&s.run_policy(run(json!({ "policy": policy, "duration_s": 1 }))).await.unwrap());
            v["job_id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string()
        };
        st.synth.play_key(60, true);
        if stopped {
            until("it sounds", || st.volumes()[0] > 0).await;
            assert!(st.window.rest_window_policy(&id, "Stop was pressed"));
        }
        until("it waits for the lift", || st.engine().policy_status().and_then(|p| p.phrase).is_some_and(|p| p.waits_for_the_lift)).await;
        let quiet = |v: &Value| (v["state"].clone(), v["run_ended"].clone(), v["panic_sent"].clone());
        let v = cancel(s, &id).await;
        assert_eq!(quiet(&v), (json!("cancelling"), json!(false), json!(false)), "stopped {stopped}: {v:#}");
        if again {
            let v = cancel(s, &id).await;
            assert_eq!(v["panic_sent"], true, "{v:#}");
        }
        st.synth.play_key(60, false);
        let job = ended(s, &id).await;
        assert_eq!((&job["state"], report_of(&job).0.as_str()), (&json!("cancelled"), if again { "rounded" } else { "exact" }), "{job:#}");
        if !again {
            st.home_again().await;
        }
    }
}

/// The runner does not hold the values from before the run, so a policy with no sentence would play on
/// the sentence's patch with its panels shut.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_is_swapped_for_another_sentence_only() {
    let st = Stage::new("phrase-no-swap").await;
    let s = &st.r.server;
    let id = st.agent_says("Black cat").await;
    let no = text(&update(s, json!({ "job_id": id, "policy": plain(json!({ "setup": { "all_panels": { "cutoff": 0.9 } } })) })).await);
    assert!(no.contains("goes back only as its run ends") && no.contains("unchanged"), "{no}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(st.phrase().name == "Black cat" && st.not_its_patch(&said("Black cat")).is_empty());
    assert_eq!(cancel(s, &id).await["run_ended"], true);
    let st = Stage::new("phrase-no-swap-window").await;
    let id = st.says("Black cat").await;
    let chirp = Policy::new(policy::factory("chirp", Singing::default()).unwrap()).unwrap();
    assert_eq!(st.window.update_window_policy(&id, chirp).unwrap_err(), SENTENCE_STAYS);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(st.phrase().name == "Black cat" && st.not_its_patch(&said("Black cat")).is_empty());
}

/// An agent's call that comes while a sentence is ending is refused before anything of it is laid.
#[tokio::test(flavor = "multi_thread")]
async fn an_agents_call_to_an_ending_sentence_is_refused_and_lays_nothing() {
    let st = Stage::new("phrase-ending").await;
    let s = &st.r.server;
    let gesture = json!({ "expression": { "frame_s": 0.5, "lanes": { "level_db": [0, -6, 0] } } });
    let id = st.agent_runs(json!({ "name": "said", "phrase": { "name": "Black cat" }, "gesture": gesture })).await;
    st.speaks_under(60).await;
    cancel(s, &id).await;
    let clock = || st.synth.edit_buffer().unwrap().cc(CcTarget::Mixer, mixer::SH_CLOCK).unwrap();
    let left = || (clock(), st.engine().read(|e| e.history.len()), s.played_last());
    let was = left();
    assert!(was.0 != unit_to_cc(0.9) && was.2.is_some());
    let next = json!({ "name": "says it", "phrase": { "name": "Fresh bread" }, "setup": { "mixer": { "sh_clock": 0.9 } } });
    for call in [json!({ "policy": next }), json!({ "phrase": { "say": true } }), json!({ "gesture": { "depth": 0.5 } })] {
        let (lines, guard) = crate::test_log::capture();
        let mut call = call;
        call["job_id"] = json!(id);
        let no = update(s, call).await;
        drop(guard);
        assert!(no.is_error == Some(true) && text(&no).contains("is ending"), "{}", text(&no));
        assert!(!lines.with(&["update_policy refused", "is ending"]).is_empty(), "{:?}", lines.all());
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!((left(), st.phrase().name.as_str()), (was, "Black cat"), "nothing is laid, undone or kept with a performance");
    st.synth.play_key(60, false);
    let job = ended(s, &id).await;
    assert_eq!((&job["result"]["content"]["update_not_taken"], &job["result"]["content"]["updates"]), (&Value::Null, &json!(0)), "{job:#}");
    st.home_again().await;
}

/// A sentence ends with the connection its patch went out on, one that came into a run too. Any other
/// policy goes on, as it did.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_synth_ends_an_agents_sentence() {
    for (tag, swapped) in [("phrase-lost", false), ("phrase-lost-swapped", true)] {
        let st = Stage::new(tag).await;
        let s = &st.r.server;
        let id = if swapped { st.agent_runs(plain(json!({}))).await } else { st.agent_says("Black cat").await };
        if swapped {
            st.engine().set_global_channel(4).unwrap();
            let route = st.engine().route_generation();
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert!(route > 0 && st.engine().policy_status().is_some(), "a policy with no sentence goes on");
            body(&update(s, json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Black cat" } } })).await);
            until("the sentence runs", || st.engine().policy_status().is_some_and(|p| p.phrase.is_some())).await;
        }
        st.engine().set_global_channel(5).unwrap();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "failed", "{job:#}");
        assert!(job["result"]["content"]["stopped"].as_str().unwrap().contains("the MIDI connection changed"), "{job:#}");
        assert_eq!(report_of(&job).0, if st.engine().policy_return().1 > 0 { "rounded" } else { "not known" });
    }
}

/// Nothing lays the sentence's patch again, so a sound that takes its place ends the run at once, a key
/// down or not, and stays.
#[tokio::test(flavor = "multi_thread")]
async fn another_sound_under_a_sentence_ends_it_and_stays() {
    let mut preset = HardwarePatch::default();
    preset.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 33);
    preset.set(CcTarget::Panel(2), panel::RESO_1, 77);
    for how in ["a preset", "a program", "undo", "the pad"] {
        let st = Stage::new(&format!("phrase-sound-{}", how.replace(' ', "-"))).await;
        let s = &st.r.server;
        // Undo goes back over the player's own last edit, since the sentence makes no step.
        let own = st.engine().live_patch();
        st.engine().write(|e| drop(e.edit("a knob", |p| p.set(CcTarget::Panel(0), panel::DLPF_PEAK, 90))));
        let id = st.agent_says("Black cat").await;
        st.speaks_under(60).await;
        let sound = if how == "undo" { own } else { preset.clone() };
        st.engine().write(|e| match how {
            "a preset" => drop(e.load_patch("preset", sound.clone())),
            "a program" => drop(e.load_program("program", sound.clone())),
            "undo" => drop(e.undo()),
            _ => drop(e.set_sound_live(&ps3300_core::semantic::SemanticPatch::from_hardware(&sound))),
        });
        let job = ended(s, &id).await;
        assert!(job["result"]["content"]["stopped"].as_str().is_some_and(|why| why.contains("another sound took the place")), "{how}: {job:#}");
        let live = st.engine().live_patch();
        let off: Vec<_> = live.diff(&sound).collect();
        assert!(off.is_empty(), "{how}: {off:?}");
        assert_eq!(s.played_last(), None, "{how}: a performance kept now is that sound, and does not say the sentence");
        st.synth.play_key(60, false);
    }
}

/// A corner with nothing captured holds the sound the pad finds, so there the pad is no other sound: the
/// sentence speaks on, and no undo step holds a moment of it. By the window's pad and by morph_xy.
#[tokio::test(flavor = "multi_thread")]
async fn the_pad_with_nothing_captured_leaves_a_sentence_going() {
    let st = Stage::new("phrase-pad").await;
    let s = &st.r.server;
    let id = st.agent_says("Black cat").await;
    let steps = || st.engine().read(|e| e.history.len());
    let before = steps();
    st.speaks_under(60).await;
    for (x, y) in [(0.5, 0.5), (0.0, 1.0)] {
        let tool = body(&s.morph_xy(Parameters(serde_json::from_value(json!({ "x": x, "y": y })).unwrap())).await.unwrap());
        assert_eq!((&tool["controls_changed"], &tool["undo_label"]), (&json!(0), &Value::Null), "{tool:#}");
        st.engine().write(|e| e.morph_step(Some("XY morph"), x, y));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(st.engine().policy_status().and_then(|p| p.phrase).is_some_and(|p| p.playing), "it speaks on");
    }
    assert_eq!(steps(), before);
    st.synth.play_key(60, false);
    assert_eq!(cancel(s, &id).await["run_ended"], true);
    st.home_again().await;
}

/// A run of a plain policy with `more` in it gives everything back, and with it the history: Redo
/// after it holds what it held before, also with a sentence swapped in on the way.
async fn leaves_the_history(tag: &str, more: Value) {
    let st = Stage::new(tag).await;
    let s = &st.r.server;
    let knob = (CcTarget::Panel(0), panel::DLPF_PEAK);
    st.engine().write(|e| {
        e.edit("a knob", |p| p.set(knob.0, knob.1, 90));
        e.undo().unwrap();
    });
    let own = st.engine().live_patch();
    let steps = || st.engine().read(|e| e.history.len());
    let before = steps();
    let id = st.agent_runs(plain(more)).await;
    assert!(!moved_from(s, &own).is_empty(), "the run moved something");
    assert_eq!(steps(), before, "as it starts");
    body(&update(s, json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Black cat" } } })).await);
    until("the sentence's patch lands", || st.not_its_patch(&said("Black cat")).is_empty()).await;
    assert_eq!(steps(), before, "after the swap");
    assert_eq!(cancel(s, &id).await["run_ended"], true);
    st.home_again().await;
    assert_eq!(st.engine().write(|e| e.redo()).as_deref(), Some("a knob"));
    assert_eq!(st.engine().live_patch().get(knob.0, knob.1), 90);
    st.engine().write(|e| e.undo()).unwrap();
    assert_eq!(moved_from(s, &own), Vec::<String>::new());
}

/// `run_policy` says whether a setup was laid, and neither tool names an undo step, since a run makes
/// none. Seen failing with either tool's old answer back: "Policy plain: setup", or null without a setup.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_is_told_with_no_undo_step() {
    let st = Stage::new("phrase-setup-told").await;
    let s = &st.r.server;
    let with = plain(json!({ "setup": { "all_panels": { "cutoff": 0.9 } } }));
    for (policy, told) in [(plain(json!({})), false), (with.clone(), true)] {
        let started = body(&s.run_policy(run(json!({ "policy": policy, "duration_s": 60 }))).await.unwrap());
        running(s).await;
        let id = &started["job_id"];
        let again = body(&update(s, json!({ "job_id": id, "policy": with })).await);
        assert_eq!((&started["setup"], again.get("setup")), (&json!(told), None));
        cancel(s, id.as_str().unwrap()).await;
        st.home_again().await;
    }
}

/// Seen failing with the setup's own undo step put back: it emptied Redo.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_a_setup_leaves_undo_and_redo_as_it_found_them() {
    leaves_the_history("phrase-steps-setup", json!({ "setup": { "all_panels": { "cutoff": 0.9 } } })).await;
}

/// Seen failing with an undo step made for the detune: it emptied Redo.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_with_a_detune_leaves_undo_and_redo_as_it_found_them() {
    leaves_the_history("phrase-steps-detune", json!({ "panel_detune_cents": [15, 0, -15] })).await;
}

/// A knob the person moved a moment before they press a sentence is a part of the sound they leave, not
/// of the sentence. One they keep as it is stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_sentence_from_the_window_is_whole_after_a_knob_was_moved() {
    let st = Stage::new("phrase-moved").await;
    let left = CcTarget::Panel(0);
    let pinned = (CcTarget::Panel(1), panel::EM_ATTACK);
    st.engine().write(|e| {
        e.hands.touched(left, panel::RESO_INT, Instant::now());
        e.set_cc_live(left, panel::RESO_INT, 111);
        assert!(e.hands.pin(ps3300_core::keep::Pin::Control(pinned.0, pinned.1)));
    });
    until("the knob's value is on the synth", || st.synth.edit_buffer().unwrap().cc(left, panel::RESO_INT) == Some(111)).await;
    let id = st.says("Black cat").await;
    let off = || st.not_its_patch(&said("Black cat")).iter().map(|w| (w.0, w.1)).collect::<Vec<_>>();
    // The CCs of a whole patch take a few ticks.
    let since = Instant::now();
    while off() != [pinned] && since.elapsed() < Duration::from_secs(1) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(off(), [pinned], "all of its patch but what is kept as it is");
    assert!(st.window.rest_window_policy(&id, "enough"));
    ended(&st.r.server, &id).await;
    until("the knob is where the person left it", || st.synth.edit_buffer().unwrap().cc(left, panel::RESO_INT) == Some(111)).await;
}

/// A swap can be taken for the next tick and a stop asked for before that tick comes. The sentence
/// falls silent first, so the swap is not taken up and the report names it. Both are left under one
/// lock here, so that one tick finds them together. Seen failing with the runner taking a swap while
/// the sentence waits for the lift.
#[tokio::test(flavor = "multi_thread")]
async fn a_swap_left_as_the_sentence_is_stopped_is_not_taken_up() {
    let st = Stage::new("phrase-swap-at-stop").await;
    let s = &st.r.server;
    let id = st.agent_says("Black cat").await;
    st.speaks_under(60).await;
    {
        let slot = s.policies().get(&id).unwrap();
        let mut state = lock_slot(&slot);
        state.swap_in(s.on_this_synth(said("Fresh bread")), s.hub());
        state.rest = Some("Stop was pressed".into());
    }
    until("it waits for the lift", || st.engine().policy_status().and_then(|p| p.phrase).is_some_and(|p| p.waits_for_the_lift)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(st.phrase().name, "Black cat", "the sentence that is ending is not replaced");
    st.synth.play_key(60, false);
    let job = ended(s, &id).await;
    let report = &job["result"]["content"];
    assert_eq!(report["updates"], 0, "{job:#}");
    assert!(!report["update_not_taken"].is_null(), "{job:#}");
    st.home_again().await;
}

/// A run started in the window leaves what the person keeps out of its setup, and says in the log
/// what it did not move. The write keeps such a control by itself, so the record is what goes by the
/// run. Seen failing with the setup laid as if nothing were kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_windows_setup_says_what_the_person_keeps() {
    let st = Stage::new("policy-kept-setup").await;
    let kept = (CcTarget::Panel(1), panel::DLPF_CUTOFF);
    st.engine().write(|e| assert!(e.hands.pin(ps3300_core::keep::Pin::Control(kept.0, kept.1))));
    let cc = |p: u8| st.synth.edit_buffer().unwrap().cc(CcTarget::Panel(p), panel::DLPF_CUTOFF).unwrap();
    let was = cc(1);
    let policy = Policy::from_json(&plain(json!({ "setup": { "all_panels": { "cutoff": 0.9 } } }))).unwrap();
    let (lines, guard) = crate::test_log::capture();
    let id = st.window.start_window_policy(policy, None::<Duration>).unwrap();
    drop(guard);
    running(&st.r.server).await;
    until("the setup lands", || cc(0) == unit_to_cc(0.9)).await;
    assert_eq!(cc(1), was, "kept as it is");
    assert!(!lines.with(&["did not move"]).is_empty(), "{:?}", lines.all());
    assert!(st.window.stop_window_policy(&id, "enough"));
    ended(&st.r.server, &id).await;
}

/// A panel's temperament pots go in one dump, so a run started in the window leaves a panel with a
/// kept pot out whole, and detunes the others. Seen failing with the kept pot not looked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_windows_detune_leaves_a_panel_with_a_kept_pot_whole() {
    let st = Stage::new("policy-kept-detune").await;
    let pot = panel::TEMPERAMENT[0];
    st.engine().write(|e| assert!(e.hands.pin(ps3300_core::keep::Pin::Control(CcTarget::Panel(1), pot))));
    let pots = |p: u8| panel::TEMPERAMENT.map(|cc| st.ten_bits(p, cc));
    let was = [pots(0), pots(1)];
    let policy = Policy::from_json(&plain(json!({ "panel_detune_cents": [30, 30, 30] }))).unwrap();
    let id = st.window.start_window_policy(policy, None::<Duration>).unwrap();
    running(&st.r.server).await;
    until("LEFT's pots move", || pots(0) != was[0]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(pots(1), was[1], "CENTER is left out whole");
    assert!(st.window.stop_window_policy(&id, "enough"));
    ended(&st.r.server, &id).await;
}

/// On a synth that sounds every note on all three panels no sentence starts, so none comes into a run.
#[tokio::test(flavor = "multi_thread")]
async fn no_sentence_comes_into_a_run_on_a_single_channel_synth() {
    let synth = FakeSynth::new();
    synth.set_edit_buffer(ProgramImage::from_patch(&Default::default()));
    let r = rig_with("phrase-single", None, |c| {
        c.fake_synth = Some(synth.clone());
        c.layout = ps3300_midi::WireLayout { global_channel: 0, multi_channel: false };
    });
    let s = &r.server;
    s.engine().request_current_dump();
    until("the edit buffer is read", || s.engine().has_edit_buffer()).await;
    let sentence = json!({ "name": "said", "phrase": { "name": "Black cat" } });
    let no = text(&s.run_policy(run(json!({ "policy": sentence, "duration_s": 5 }))).await.unwrap());
    assert!(no.contains("plays notes on CENTER and RIGHT"), "{no}");
    let v = body(&s.run_policy(run(json!({ "policy": plain(json!({})), "duration_s": 5 }))).await.unwrap());
    let id = v["job_id"].as_str().unwrap();
    running(s).await;
    let no = text(&update(s, json!({ "job_id": id, "policy": sentence })).await);
    assert!(no.contains("plays notes on CENTER and RIGHT") && no.contains("unchanged"), "{no}");
    let no = s.new_session().update_window_policy(id, said("Black cat")).unwrap_err();
    assert!(no.contains("plays notes on CENTER and RIGHT"), "{no}");
    assert_eq!(cancel(s, id).await["run_ended"], true);
}

/// The same policy sent again while it speaks, as an agent that moves a setting does, shuts no panel
/// for a tick.
#[tokio::test(flavor = "multi_thread")]
async fn the_whole_policy_sent_again_makes_no_hole_in_a_word() {
    let st = Stage::new("phrase-again").await;
    let s = &st.r.server;
    let id = st.agent_says("Black cat").await;
    let since = Instant::now();
    st.speaks_under(60).await;
    for i in 0..40 {
        let set = json!({ "speed": 0.5 + f64::from(i % 2) * 0.01 });
        body(&update(s, json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Black cat", "set": set } } })).await);
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    st.synth.play_key(60, false);
    // The sentence shuts a panel for a stop consonant for longer than this, and opens it once.
    let volume: Vec<_> = ccs_after(&st.synth, since).into_iter().filter(|w| w.2 == mixer::CH_VOLUME[0]).collect();
    let holes: Vec<_> = volume.windows(3).filter(|w| w[0].3 > 0 && w[1].3 == 0 && w[2].3 > 0 && w[2].0 - w[1].0 < Duration::from_millis(25)).collect();
    assert!(volume.len() > 10 && holes.is_empty(), "{holes:?}");
    cancel(s, &id).await;
}

/// What the keys play is kept with a performance from the tick that takes a policy up. One that a run
/// ends before is not kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_performance_keeps_what_played_and_not_what_was_asked_for() {
    let st = Stage::new("phrase-played").await;
    let s = &st.r.server;
    let id = st.agent_says("Black cat").await;
    let slot = s.policies().get(&id).unwrap();
    let played = || s.played_last().unwrap().says;
    {
        // The runner waits for the slot.
        let mut state = lock_slot(&slot);
        state.swap_in(said("Fresh bread"), s.hub());
        assert_eq!(played(), "the black cat slept on the chair");
    }
    until("the runner takes it up", || st.phrase().name == "Fresh bread").await;
    assert_ne!(played(), "the black cat slept on the chair");
    cancel(s, &id).await;
}

/// A switch that is on puts its old values back as it goes. Over the patch a sentence brings they
/// would stay for the rest of the run.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_policy_before_it_held_does_not_come_back_over_a_sentence() {
    let st = Stage::new("phrase-switch").await;
    let s = &st.r.server;
    let on = json!({ "id": "on", "input": "time_s", "smoothing_ms": 0, "on_at": 0.05, "off_at": 0.01,
        "patch": { "panel_1": { "cutoff": 0.95 }, "panel_3": { "mg1_waveform": "pink_noise", "reso_1": 0.9 } } });
    let before = plain(json!({ "switches": [on] }));
    let id = st.agent_runs(before).await;
    until("the switch is on", || st.synth.edit_buffer().unwrap().cc(CcTarget::Panel(2), panel::RESO_1) == Some(unit_to_cc(0.9))).await;
    body(&update(s, json!({ "job_id": id, "policy": { "name": "said", "phrase": { "name": "Black cat" } } })).await);
    until("the sentence runs", || st.engine().policy_status().is_some_and(|p| p.phrase.is_some())).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let off = st.not_its_patch(&said("Black cat"));
    assert!(off.is_empty(), "{off:?}");
    assert_eq!(cancel(s, &id).await["run_ended"], true);
    st.home_again().await;
}

/// The JSON `text` shows. What stands in braces with a colon is a call or a policy to copy.
fn examples(mut text: &str) -> Vec<Value> {
    let mut found = Vec::new();
    while let Some(at) = text.find('{') {
        text = &text[at..];
        let mut open = 0;
        let end = text.char_indices().find_map(|(i, c)| {
            open += i32::from(c == '{') - i32::from(c == '}');
            (open == 0).then_some(i + 1)
        });
        let (braced, rest) = text.split_at(end.unwrap_or_else(|| panic!("a brace is left open: {text}")));
        if braced.contains(':') {
            found.push(serde_json::from_str(braced).unwrap_or_else(|e| panic!("{braced} is no JSON: {e}")));
        }
        text = rest;
    }
    found
}

/// An agent copies what a text shows it: every example is taken as it is written, and a sentence's
/// settings stand where the server takes them, all of them named.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_texts_show_of_a_policy_is_taken_as_written() {
    let st = Stage::new("phrase-texts").await;
    let s = &st.r.server;
    let field = |schema: rmcp::schemars::Schema, name: &str| schema.to_value()["properties"][name]["description"].as_str().unwrap().to_string();
    let policy_text = field(rmcp::schemars::schema_for!(RunPolicyParams), "policy");
    let (run_text, update_text) = (Ps3300McpServer::RUN_POLICY_DETAILS, Ps3300McpServer::UPDATE_POLICY_DETAILS);
    let policies: Vec<Value> = [policy_text.as_str(), run_text].into_iter().flat_map(examples).collect();
    assert!(policies.iter().any(|p| p["phrase"]["set"].is_object()) && policies.iter().any(|p| p["gesture"].is_object()), "{policies:?}");
    for policy in policies {
        let id = st.agent_runs(policy).await;
        assert_eq!(cancel(s, &id).await["run_ended"], true);
    }
    let gesture = json!({ "expression": "Rising hum" });
    let id = st.agent_runs(json!({ "name": "said", "phrase": { "name": "Black cat" }, "gesture": gesture })).await;
    let calls = examples(update_text);
    assert!(calls.iter().any(|c| c["phrase"].is_object()) && calls.iter().any(|c| c["gesture"].is_object()), "{calls:?}");
    for mut call in calls {
        call["job_id"] = json!(id);
        body(&update(s, call).await);
    }
    assert_eq!(cancel(s, &id).await["run_ended"], true);
    let moves = rmcp::schemars::schema_for!(PhraseMove).to_value();
    let page = include_str!("../../../../../docs/planned-speech.md");
    for name in moves["properties"].as_object().unwrap().keys() {
        let part = |text: &'static str, from: &str| text.split_once(from).unwrap_or_else(|| panic!("no {from}")).1;
        // Nothing has been turned yet on a sentence that starts.
        if name != "as_it_was" {
            assert!(policy_text.split_once("set {").unwrap().1.split_once('}').unwrap().0.contains(name.as_str()), "run_policy's policy: {name}");
            assert!(part(run_text, "A policy with phrase").contains(name.as_str()), "run_policy's details: {name}");
        }
        assert!(part(update_text, "phrase, alone or with a policy").contains(name.as_str()), "update_policy's details: {name}");
        assert!(page.contains(&format!("\n| `{name}` | ")), "docs/planned-speech.md: {name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_synths_edit_buffer_no_sentence_starts() {
    let r = rig("phrase-no-buffer", None);
    let s = &r.server;
    assert!(!s.engine().has_edit_buffer());
    let sentence = json!({ "policy": { "name": "said", "phrase": { "name": "Black cat" } } });
    let mut call = sentence.clone();
    call["duration_s"] = json!(5);
    let no = text(&s.run_policy(run(call)).await.unwrap());
    assert!(no.contains("the way back would not be exact") && no.contains("Nothing was started"), "{no}");
    assert!(s.new_session().start_window_policy(said("Black cat"), None::<Duration>).unwrap_err().contains("edit buffer"));
    assert_eq!(s.budget().takes_used, 0);
    // Nor does one come into a run that started without.
    let v = body(&s.run_policy(run(json!({ "factory": "chirp", "duration_s": 5 }))).await.unwrap());
    let mut swap = sentence;
    swap["job_id"] = v["job_id"].clone();
    let no = text(&update(s, swap).await);
    assert!(no.contains("the way back would not be exact") && no.contains("unchanged"), "{no}");
}

/// Three panels are one voice, so one channel's volume silences it, and the report has to say which.
#[tokio::test(flavor = "multi_thread")]
async fn a_volume_that_silences_the_sentence_is_named() {
    let st = Stage::new("phrase-silent").await;
    let id = st.says("Black cat").await;
    let silent = || st.r.server.job_json(&id).unwrap()["live"]["phrase"]["silent"].clone();
    until("the report has a sentence", || st.r.server.job_json(&id).unwrap()["live"]["phrase"]["name"] == json!("Black cat")).await;
    assert_eq!(silent(), Value::Null);
    let turn = |to: u8| {
        st.engine().write(|s| {
            s.set_cc_live(CcTarget::Mixer, mixer::CH_VOLUME[2], to);
            s.set_by_hand(CcTarget::Mixer, mixer::CH_VOLUME[2]);
        })
    };
    turn(0);
    until("it says why", || silent().as_str().is_some_and(|why| why.contains("the volume of CHANNEL 3 is all the way down"))).await;
    st.synth.play_key(60, true);
    until("it speaks", || st.phrase().playing && st.phrase().progress > 0.3).await;
    assert_eq!(st.volumes(), [0; 3]);
    turn(90);
    until("it is heard", || st.volumes()[0] > 0).await;
    until("it says so no more", || silent() == Value::Null).await;
}

/// The app plays its own sentence and not a file of the same name. Where it lies is named too.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_named_like_one_of_the_apps_own_is_told_of() {
    let st = Stage::new("phrase-left-out").await;
    let s = &st.r.server;
    let kept = st.r.dir.join("phrases");
    std::fs::create_dir_all(&kept).unwrap();
    let mut mine = serde_json::to_value(ps3300_core::phrase::find("Fresh bread", None).unwrap().file()).unwrap();
    mine["says"] = json!("not heard");
    let file = kept.join("Black cat.phrase.json");
    std::fs::write(&file, mine.to_string()).unwrap();
    let says = |name: &str| json!({ "policy": { "name": "said", "phrase": { "name": name } }, "duration_s": 30 });
    let dry = |name: &str| {
        let mut call = says(name);
        call["dry_run"] = json!(true);
        call
    };
    let told = |v: &Value| v["plan"]["phrase"]["left_out"].as_str().map(str::to_owned);
    let why = told(&body(&s.run_policy(run(dry("Black cat"))).await.unwrap())).expect("the file is passed over without a word");
    assert!(why.starts_with(&file.display().to_string()) && why.contains("is not played: the app has its own phrase named"), "{why}");
    assert_eq!(told(&body(&s.run_policy(run(dry("Fresh bread"))).await.unwrap())), None);
    let no = text(&s.run_policy(run(dry("Nobody"))).await.unwrap());
    assert!(no.contains(&format!("read from the folder {}, as <name>.phrase.json", kept.display())), "{no}");
    // The run itself says it too, and so does a swap to it.
    let v = body(&s.run_policy(run(says("Fresh bread"))).await.unwrap());
    assert_eq!(told(&v), None, "{v:#}");
    running(s).await;
    let v = body(&update(s, json!({ "job_id": v["job_id"], "policy": says("Black cat")["policy"] })).await);
    assert_eq!(told(&v), Some(why), "{v:#}");
}

/// The window's swap lays the other sentence's setup from the run itself, with no undo step.
#[tokio::test(flavor = "multi_thread")]
async fn another_sentence_brings_its_own_patch() {
    let st = Stage::new("phrase-swap").await;
    let id = st.says("Black cat").await;
    let steps = st.engine().read(|e| e.history.len());
    // The three built in stand on one patch, so the setup beside this one is what tells them apart.
    let spec = json!({ "name": "says it", "phrase": { "name": "Fresh bread" }, "setup": { "mixer": { "sh_clock": 0.9 } } });
    st.window.update_window_policy(&id, Policy::from_json(&spec).unwrap()).unwrap();
    until("its setup lands", || st.synth.edit_buffer().unwrap().cc(CcTarget::Mixer, mixer::SH_CLOCK) == Some(unit_to_cc(0.9))).await;
    until("it stands ready", || st.phrase().name == "Fresh bread").await;
    assert_eq!(st.engine().read(|e| e.history.len()), steps);
    st.synth.play_key(67, true);
    until("it sounds", || st.volumes()[0] > 0).await;
    st.synth.play_key(67, false);
    assert!(st.window.rest_window_policy(&id, "enough"));
    ended(&st.r.server, &id).await;
    st.home_again().await;
}
