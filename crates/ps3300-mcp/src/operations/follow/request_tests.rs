//! One request that keeps a part of a take, follows a movement and leaves a panel alone, on a synth
//! that follows every message: what it was sent, what it holds at 10 bits, and the way back.

use std::path::PathBuf;

use ps3300_core::cc::panel;
use ps3300_core::pot_law::InUse;
use ps3300_core::preset::PresetLibrary;
use ps3300_midi::{EngineConfig, FakeSynth, ProgramImage};

use super::*;
use crate::governor::Limits;
use crate::server::Use;

const LEFT: CcTarget = CcTarget::Panel(0);
const RIGHT_CHANNEL: u8 = 2;

/// An assistant's session and the window's, on a synth whose sound was set by hand: every control
/// stands between two steps of a control change, as on a real one.
struct Stage {
    agent: Ps3300McpServer,
    window: Ps3300McpServer,
    synth: FakeSynth,
    dir: PathBuf,
}

impl Drop for Stage {
    /// A run outlives a test that fails, and the test's runtime waits for it.
    fn drop(&mut self) {
        let _ = self.agent.engine().panic_confirmed(Duration::from_secs(2));
        self.agent.engine().shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Every control that takes 10 bits.
fn continuous() -> impl Iterator<Item = (CcTarget, u8)> {
    let mixer = mixer::ALL.into_iter().map(|cc| (CcTarget::Mixer, cc));
    mixer.chain((0..3).flat_map(|p| panel::ALL.into_iter().map(move |cc| (CcTarget::Panel(p), cc))))
}

/// The sound at the start, by hand: no continuous control on a step.
fn by_hand() -> ProgramImage {
    let mut sound = HardwarePatch::default();
    for p in 0..3u8 {
        sound.set(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)], 90);
        sound.set(CcTarget::Mixer, mixer::CH_ON[usize::from(p)], 127);
        sound.set(CcTarget::Panel(p), panel::DLPF_CUTOFF, 70);
        sound.set(CcTarget::Panel(p), panel::EM_ATTACK, 20);
    }
    let mut image = ProgramImage::from_patch(&sound);
    for (target, cc) in continuous() {
        let Some(x) = image.ten_bit(target, cc) else { continue };
        let off = if x > 1000 { x - 3 } else { x + 3 };
        let seven = image.cc(target, cc);
        image.set_ten_bit(target, cc, off);
        if image.cc(target, cc) != seven {
            image.set_ten_bit(target, cc, x);
        }
    }
    image
}

async fn until(what: &str, mut is: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !is() {
        assert!(Instant::now() < end, "not in 10 s: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The pot table that ships, under which the pots go by a dump of their own.
fn shipped_table() -> InUse {
    let table = InUse::read(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(ps3300_core::pot_law::TABLE_PATH));
    assert!(table.table(), "{:?}", table.error());
    table
}

impl Stage {
    async fn new(tag: &str) -> Self {
        Self::with(tag, Limits::default(), |_| ()).await
    }

    async fn with(tag: &str, governor: Limits, set: impl FnOnce(&mut EngineConfig)) -> Self {
        let dir = ps3300_core::test_dir::fresh(&format!("follow-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let synth = FakeSynth::with_panel_response(by_hand());
        let mut config = EngineConfig { midi_enabled: false, fake_synth: Some(synth), adopt_edit_buffer: true, pot_law: InUse::CURVE, ..Default::default() };
        set(&mut config);
        let (synth, per_panel) = (config.fake_synth.clone().unwrap(), config.layout.multi_channel);
        let engine = Engine::start(config);
        if !per_panel {
            // Only the look for the panels' own channels reads the sound by itself.
            engine.request_current_dump();
        }
        let hub = Arc::new(ps3300_audio::AudioHub::new());
        hub.set_agent_input_from_window(Some(&dir)).unwrap();
        let agent = Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), hub).with_governor(governor);
        let stage = Self { window: agent.window_session(), agent, synth, dir };
        until("the sound is read", || stage.agent.engine().image_on_synth() == Some(by_hand())).await;
        until("the synth's channels are known", || stage.agent.midi_mode().require_per_panel().is_ok() == per_panel).await;
        stage
    }

    /// `name` called by an MCP client over an in-process pipe, as an assistant calls it.
    async fn call(&self, name: &str, args: Value) -> Result<Value, String> {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParams;
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        let served = self.agent.clone();
        tokio::spawn(async move {
            if let Ok(running) = served.serve(server_end).await {
                let _ = running.waiting().await;
            }
        });
        let client = ().serve(client_end).await.unwrap();
        let args = args.as_object().cloned().unwrap_or_default();
        let r = client.call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(args)).await;
        let _ = client.cancel().await;
        let r = r.unwrap_or_else(|e| panic!("{name}: {e}"));
        let text = r.content[0].as_text().unwrap().text.clone();
        if r.is_error == Some(true) { Err(text) } else { Ok(serde_json::from_str(&text).unwrap()) }
    }

    /// Two takes of an assistant's on LEFT and CENTER: the first comes in at once, the second slowly.
    async fn two_takes(&self) {
        for (name, attack, cc) in [("Quick", 0.05, 6), ("Slow", 0.6, 76)] {
            let before = self.notes().0;
            let on = json!({ "em_attack": attack });
            self.call("apply_semantic_patch", json!({"patch_name": name, "patch": {"panel_1": on, "panel_2": on}})).await.unwrap();
            self.call("audition_chord", json!({"midi_notes": [57], "hold_ms": 50})).await.unwrap();
            until("the take was played", || matches!(self.notes(), (on, off) if on > before && off >= on)).await;
            until("with its attack", || (0..2).all(|p| self.at(CcTarget::Panel(p), panel::EM_ATTACK) == cc)).await;
        }
    }

    /// The notes the synth was told to start, and those it was told to end.
    fn notes(&self) -> (usize, usize) {
        let notes: Vec<bool> = self.synth.received().iter().filter(|m| matches!(m[0] & 0xF0, 0x80 | 0x90)).map(|m| m[0] & 0xF0 == 0x90 && m[2] > 0).collect();
        let on = notes.iter().filter(|on| **on).count();
        (on, notes.len() - on)
    }

    fn holds(&self) -> ProgramImage {
        self.synth.edit_buffer().unwrap()
    }

    fn at(&self, target: CcTarget, cc: u8) -> u8 {
        self.holds().cc(target, cc).unwrap()
    }

    fn messages(&self) -> usize {
        self.synth.received().len()
    }

    /// What reached RIGHT since message `from`: on its own channel, or its volume and switch on the
    /// mixer's.
    fn to_right_since(&self, from: usize) -> Vec<Vec<u8>> {
        let on_mixer = [mixer::CH_ON[2], mixer::CH_VOLUME[2]];
        let global = CcTarget::Mixer.channel();
        self.synth
            .received()
            .into_iter()
            .skip(from)
            .filter(|m| m[0] < 0xF0 && (m[0] & 0x0F == RIGHT_CHANNEL || (m[0] == 0xB0 | global && on_mixer.contains(&m[1]))))
            .collect()
    }

    /// The controls the synth holds otherwise than `was`, at 10 bits.
    fn differ(&self, was: &ProgramImage) -> Vec<String> {
        let now = self.holds();
        continuous().filter(|&(t, cc)| (now.ten_bit(t, cc), now.cc(t, cc)) != (was.ten_bit(t, cc), was.cc(t, cc))).map(|(t, cc)| field_name(t, cc)).collect()
    }

    async fn moves(&self) {
        until("LEFT moves", || self.at(LEFT, panel::DLPF_CUTOFF) != 70 || self.at(CcTarget::Mixer, mixer::CH_VOLUME[0]) < 60).await;
    }

    async fn key(&self, down: bool) {
        self.synth.play_key(60, down);
        until("the key is heard", || self.agent.engine().status().keyboard_notes_seen.held.is_empty() != down).await;
    }

    /// A key played until LEFT moved, and let go.
    async fn play_until_it_moves(&self) {
        self.key(true).await;
        self.moves().await;
        self.key(false).await;
    }

    fn steps(&self) -> (usize, usize) {
        self.agent.engine().read(|s| s.history.len())
    }
}

/// "Keep the attack from take one, follow the rising hum, leave RIGHT alone."
fn sentence() -> Value {
    json!({"patch_name": "Quick hum", "keep": "attack from take 1", "follow": "Rising hum", "leave": [3]})
}

/// "Keep the attack from take one, follow the rising hum, leave RIGHT alone", in one call. The look
/// says it all and changes nothing. Done, the attack is there on LEFT and CENTER and they move with
/// a key. One way back brings every control to where it stood.
#[tokio::test(flavor = "multi_thread")]
async fn one_request_keeps_follows_and_leaves_and_has_one_way_back() {
    let st = Stage::new("whole").await;
    st.two_takes().await;
    let (slow, from) = (st.holds(), st.messages());
    let ask = sentence();
    let mut look = ask.clone();
    look["dry_run"] = json!(true);
    // "Take one" is how it is said.
    let mut spoken = look.clone();
    spoken["keep"] = json!("attack from take one");
    let looked = st.call("apply_semantic_patch", look).await.unwrap();
    assert_eq!(st.call("apply_semantic_patch", spoken).await.unwrap(), looked);
    assert_eq!(looked["says"], "This changes 2 controls on LEFT and CENTER, and LEFT and CENTER follow Rising hum. RIGHT stays as it is. Attack from take 1.", "{looked:#}");
    assert_eq!(looked["follow"]["panels"], json!([1, 2]), "{looked:#}");
    let row = &looked["follow"]["controls"][0];
    assert_eq!((&row["control"], row["highest"].as_f64() > row["lowest"].as_f64()), (&json!("mixer.ch1_volume"), true), "{looked:#}");
    assert_eq!((st.messages(), st.differ(&slow)), (from, vec![]), "a look sends nothing");

    let made = st.call("apply_semantic_patch", ask).await.unwrap();
    assert!(made["says"].as_str().unwrap().starts_with("Changed 2 controls on LEFT and CENTER, and LEFT and CENTER follow Rising hum. RIGHT stays"), "{made:#}");
    assert_eq!((&made["controls"], &made["follow"]["controls"]), (&looked["controls"], &looked["follow"]["controls"]), "as the look said");
    until("the attack is there", || [0, 1].iter().all(|&p| st.at(CcTarget::Panel(p), panel::EM_ATTACK) == 6)).await;
    let last = &st.call("get_synth_status_and_patch", json!({})).await.unwrap()["changes"]["last_change"];
    assert_eq!((&last["made"], &last["follows"], &last["says"]), (&json!(true), &json!("Rising hum"), &made["says"]), "{last:#}");
    st.play_until_it_moves().await;
    let back = st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    assert!(back["says"].as_str().unwrap().contains("on LEFT and CENTER. Rising hum was stopped, or it would move the controls again."), "{back:#}");
    assert_eq!(st.agent.follows(), None);
    assert_eq!(st.differ(&by_hand()), Vec::<String>::new(), "every control is where it stood, to its last bit, when the call returns");
    assert_eq!(st.to_right_since(from).len(), 0, "{:02X?}", st.to_right_since(from));
}

/// The same sentence, looked at by the assistant and made by the person with "Do it", and the way
/// back pressed in the window.
#[tokio::test(flavor = "multi_thread")]
async fn the_window_makes_the_same_request_and_goes_back() {
    let st = Stage::new("window").await;
    st.two_takes().await;
    let from = st.messages();
    let mut ask = sentence();
    ask["dry_run"] = json!(true);
    let looked = st.call("apply_semantic_patch", ask).await.unwrap();
    let asked = st.window.asked_now().unwrap();
    assert_eq!(asked.change.says(), looked["says"], "the strip says what the tool says");
    let made = st.window.carry_out(&asked.ask).unwrap();
    assert_eq!(made.moves, asked.change.moves);
    let swings = |c: &Change| c.follows.clone().unwrap().controls;
    assert_eq!(swings(&made), swings(&asked.change));
    assert_eq!(st.window.follows().as_deref(), Some("Rising hum"));
    st.key(true).await;
    st.moves().await;
    // A key pressed on screen names one take of this sound, wherever the movement has the knobs.
    let filter = || st.at(LEFT, panel::DLPF_CUTOFF);
    let on_screen = || st.window.change_desk().played(st.window.engine(), "you", &[60], false);
    let (take, was) = (on_screen(), filter());
    until("the filter moves on", || filter() != was).await;
    assert_eq!((on_screen(), st.window.change_desk().takes()[0].patch.get(LEFT, panel::DLPF_CUTOFF)), (take, 70));
    st.key(false).await;
    assert_eq!(st.to_right_since(from).len(), 0, "{:02X?}", st.to_right_since(from));
    let refused = st.call("undo_or_redo", json!({"direction": "undo"})).await.unwrap_err();
    assert!(refused.contains("the window wins") && st.window.follows().is_some(), "an assistant does not end what the person started: {refused}");
    let back = st.window.back_to_yours([false; 3]).unwrap();
    assert!(back.says().contains("on LEFT and CENTER. Rising hum was stopped, or it would move the controls again."), "{}", back.says());
    assert_eq!(st.differ(&by_hand()), Vec::<String>::new());
    assert_eq!((st.window.follows(), st.window.asked_now()), (None, None));
}

/// What cannot be followed is refused in words, by a look too, before a knob, the history or the desk
/// changes: a movement there is not, a depth out of range, every panel left alone, and anything else
/// that runs, whoever started it.
#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_followed_changes_nothing() {
    let st = Stage::new("refused").await;
    st.two_takes().await;
    // Every panel left alone is refused for the kept part too, in words of its own.
    let ask = |follow: &str, leave: Value, dry: bool| {
        let keep = (leave != json!([1, 2, 3])).then_some("attack from take 1");
        json!({"patch_name": "No", "keep": keep, "follow": follow, "leave": leave, "dry_run": dry})
    };
    let before = (st.steps(), st.window.asked_now());
    let (from, slow) = (st.messages(), st.holds());
    for (follow, leave, why) in [
        ("My hum", json!([3]), "There are: Rising hum, Breathe"),
        ("Rising hum, 1.5", json!([3]), "depth 1.5 is outside 0 to 1"),
        ("Rising hum, deep", json!([3]), "how deep, 0 to 1"),
        ("Rising hum", json!([1, 2, 3]), "Every panel stays as it is, so nothing can follow Rising hum"),
    ] {
        for dry in [true, false] {
            let e = st.call("apply_semantic_patch", ask(follow, leave.clone(), dry)).await.unwrap_err();
            assert!(e.contains(why) && e.ends_with("Nothing was changed."), "{follow}: {e}");
        }
    }
    assert_eq!((st.messages(), st.differ(&slow)), (from, vec![]));

    let refused = |e: String, why: &str| assert!(e.contains(why) && e.contains("Nothing was"), "{e}");
    let the_window = || {
        let mut ask = st.window.change_desk().keep(&[Part::Attack], "1", [false, false, true]).unwrap();
        ask.follow = Some(Follow { name: "Rising hum".into(), depth: None });
        st.window.carry_out(&ask).unwrap_err()
    };
    let the_assistant = || async { st.call("apply_semantic_patch", ask("Rising hum", json!([3]), false)).await.unwrap_err() };
    let other = json!({"policy": {"name": "Another", "gesture": {"expression": "Breathe"}}, "duration_s": 60});
    let job = st.call("run_policy", other).await.unwrap()["job_id"].as_str().unwrap().to_string();
    until("it runs", || st.agent.engine().policy_status().is_some()).await;
    refused(the_assistant().await, "Rising hum cannot play: job ");
    refused(the_window(), "Rising hum cannot play: job ");
    assert!(st.agent.window_policy_ended(&job).is_none(), "what ran goes on");
    st.call("cancel_job", json!({"job_id": job})).await.unwrap();
    until("it has ended", || st.agent.run_still_lives().or(st.agent.take_in_progress()).is_none()).await;

    let job = st.window.start_window_policy(Policy::from_json(&json!({"name": "Theirs", "gesture": {"expression": "Breathe"}})).unwrap(), None).unwrap();
    until("it runs", || st.agent.engine().policy_status().is_some()).await;
    refused(the_assistant().await, "the window wins");
    assert!(st.window.stop_window_policy(&job, "the test is over"));
    until("it has ended", || st.agent.run_still_lives().or(st.agent.take_in_progress()).is_none()).await;

    let admitted = st.agent.admit(Use::Play(Duration::from_secs(5))).unwrap();
    let drone = Box::pin(async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        ok(json!({}))
    });
    let job = st.agent.launch_admitted_job(&admitted, "hold_beating_drone", Duration::from_secs(5), drone, None).unwrap();
    refused(the_assistant().await, "(hold_beating_drone) is running");
    refused(the_window(), "(hold_beating_drone) is running");
    st.call("cancel_job", json!({"job_id": job})).await.unwrap();

    assert_eq!((st.steps(), st.window.asked_now()), before);
    assert_eq!([0, 1, 2].map(|p| st.at(CcTarget::Panel(p), panel::EM_ATTACK)), [76, 76, 20]);
    assert_eq!(st.window.follows(), None);
}

/// One request, one undo: it stops the movement and takes the change back. A redo brings the change
/// and not the movement. A movement asked for alone is a step of its own, which leaves the history as
/// it was.
#[tokio::test(flavor = "multi_thread")]
async fn undo_takes_the_whole_request_back() {
    let st = Stage::new("undo").await;
    st.two_takes().await;
    let (slow, steps) = (st.holds(), st.steps());
    st.call("apply_semantic_patch", sentence()).await.unwrap();
    st.play_until_it_moves().await;
    let undone = st.call("undo_or_redo", json!({"direction": "undo"})).await.unwrap();
    assert_eq!((&undone["stopped_movement"], undone["reverted"].as_array().unwrap().len()), (&json!("Rising hum"), 1), "{undone:#}");
    until("the slow attack is back", || st.at(LEFT, panel::EM_ATTACK) == 76).await;
    assert_eq!((st.differ(&slow), st.steps().0, st.agent.follows()), (vec![], steps.0, None));
    let redone = st.call("undo_or_redo", json!({"direction": "redo"})).await.unwrap();
    assert_eq!((&redone["stopped_movement"], st.agent.follows()), (&Value::Null, None), "{redone:#}");
    until("the quick attack is there", || st.at(LEFT, panel::EM_ATTACK) == 6).await;
    st.call("undo_or_redo", json!({"direction": "undo"})).await.unwrap();
    until("the slow attack is back", || st.at(LEFT, panel::EM_ATTACK) == 76).await;

    for (args, taken) in [
        (json!({"direction": "undo"}), 0),
        (json!({"direction": "undo", "only": "assistant"}), 0),
        (json!({"direction": "undo", "steps": 2}), 1),
    ] {
        let name = || st.agent.engine().read(sound_name);
        let (steps, was) = (st.steps().0, name());
        let made = st.call("apply_semantic_patch", json!({"patch_name": "Breathing", "follow": "rising hum"})).await.unwrap();
        assert_eq!((&made["says"], st.steps().0), (&json!("LEFT, CENTER and RIGHT follow Rising hum."), steps), "{made:#}");
        assert_eq!(name(), was, "the sound keeps its name");
        st.play_until_it_moves().await;
        let undone = st.call("undo_or_redo", args.clone()).await.unwrap();
        assert_eq!((&undone["stopped_movement"], st.steps().0), (&json!("Rising hum"), steps - taken), "{args}: {undone:#}");
        assert_eq!((st.agent.follows(), st.window.asked_now()), (None, None), "{args}");
    }
}

/// Undo goes by control changes, as every undo does: a knob the change itself had moved stands on a
/// step afterwards, and not where the hand had left it between two. What only the movement moved is
/// exact. The way back in its place is exact for all of them.
#[tokio::test(flavor = "multi_thread")]
async fn undo_leaves_what_the_change_moved_on_its_step_and_restore_does_not() {
    for (direction, on_a_step) in [("undo", vec![field_name(LEFT, panel::EM_RELEASE)]), ("restore", vec![])] {
        let st = Stage::new(&format!("{direction}-on-a-step")).await;
        let softer = json!({"patch_name": "Softer", "patch": {"panel_1": {"em_release": 0.5}}, "follow": "Rising hum", "leave": [3]});
        st.call("apply_semantic_patch", softer).await.unwrap();
        st.play_until_it_moves().await;
        st.call("undo_or_redo", json!({"direction": direction})).await.unwrap();
        until("the release reads as it did", || st.holds().cc(LEFT, panel::EM_RELEASE) == by_hand().cc(LEFT, panel::EM_RELEASE)).await;
        assert_eq!(st.differ(&by_hand()), on_a_step, "{direction}");
    }
}

/// A change made while the movement has the knobs somewhere else, by the assistant or by the
/// person's own hand in the window. One undo stops the movement and takes back that change, and no
/// knob lands where the movement had it at that moment.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_made_while_it_plays_is_undone_to_where_the_knobs_stand() {
    const CENTER: CcTarget = CcTarget::Panel(1);
    for by_hand_too in [false, true] {
        let st = Stage::new(if by_hand_too { "turned" } else { "changed" }).await;
        let mut hum = json!({"patch_name": "Hum", "follow": "Rising hum"});
        if by_hand_too {
            hum["dry_run"] = json!(true);
        }
        st.call("apply_semantic_patch", hum).await.unwrap();
        if by_hand_too {
            st.window.carry_out(&st.window.asked_now().unwrap().ask).unwrap();
        }
        st.key(true).await;
        until("the pitch and the filter are elsewhere", || [panel::SG_FINE, panel::DLPF_CUTOFF].iter().all(|&cc| st.at(LEFT, cc) != by_hand().cc(LEFT, cc).unwrap())).await;
        if by_hand_too {
            st.window.engine().write(|s| {
                s.hands.touched(CENTER, panel::EM_ATTACK, Instant::now());
                s.begin_gesture("ATTACK");
                s.set_cc_live(CENTER, panel::EM_ATTACK, 64);
                s.set_by_hand(CENTER, panel::EM_ATTACK);
            });
        } else {
            // The filter is one of the knobs that move. What the answer says it moved from is where it stands.
            let softer = json!({"patch_name": "Softer", "patch": {"panel_2": {"em_attack": 0.5, "cutoff": 0.4}}});
            let mut look = softer.clone();
            look["dry_run"] = json!(true);
            let looked = st.call("apply_semantic_patch", look).await.unwrap();
            let made = st.call("apply_semantic_patch", softer).await.unwrap();
            assert_eq!(made["controls"], looked["controls"], "as the look said");
            let filter = made["controls"].as_array().unwrap().iter().find(|c| c["control"] == "panel_2.cutoff").unwrap();
            assert_eq!(filter["from"], 0.551, "70 of 127: {filter:#}");
        }
        until("CENTER has the new attack", || st.at(CENTER, panel::EM_ATTACK) > 60).await;
        st.key(false).await;
        assert_eq!(st.window.follows().as_deref(), Some("Rising hum"), "it plays on");
        if by_hand_too {
            let (stopped, steps) = st.window.clear_for_a_step(true, 1);
            assert_eq!((stopped.as_deref(), steps), (Some("Rising hum"), 1));
            assert_eq!(st.window.engine().write(|s| st.window.change_desk().step(s, true, steps)), ["ATTACK"]);
        } else {
            let undone = st.call("undo_or_redo", json!({"direction": "undo"})).await.unwrap();
            assert_eq!((&undone["stopped_movement"], undone["reverted"].as_array().unwrap().len()), (&json!("Rising hum"), 1), "{undone:#}");
        }
        until("CENTER has its attack", || st.at(CENTER, panel::EM_ATTACK) == 20).await;
        let settled = || st.agent.engine().live_patch() == st.holds().patch();
        until("the synth has the whole sound", settled).await;
        let off: Vec<_> = st.holds().patch().diff(&by_hand().patch()).map(|(t, cc, v)| (field_name(t, cc), v)).collect();
        assert_eq!(off, vec![], "by hand {by_hand_too}");
    }
}

/// "Make it breathe", then "softer", then "back to my sound": that sound was never on the synth by
/// itself since the movement began, and it comes back to its last bit. Under any other run the desk
/// has no copy of it, and it does not take the one of a movement that is over.
#[tokio::test(flavor = "multi_thread")]
async fn the_way_back_from_a_change_made_while_it_plays_is_exact_too() {
    let st = Stage::new("beneath").await;
    let hum = json!({"patch_name": "Hum", "follow": "Rising hum"});
    let softer = json!({"patch_name": "Softer", "patch": {"panel_2": {"em_attack": 0.5, "cutoff": 0.4}}});
    st.call("apply_semantic_patch", hum.clone()).await.unwrap();
    st.key(true).await;
    st.moves().await;
    st.call("apply_semantic_patch", softer.clone()).await.unwrap();
    st.key(false).await;
    let back = st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    assert!(back["says"].as_str().unwrap().contains("Rising hum was stopped"), "{back:#}");
    assert_eq!(st.differ(&by_hand()), Vec::<String>::new(), "{back:#}");

    st.call("apply_semantic_patch", hum).await.unwrap();
    st.play_until_it_moves().await;
    st.agent.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
    until("it is over", || st.agent.follows().is_none() && st.agent.run_still_lives().or(st.agent.take_in_progress()).is_none()).await;
    // The person turns a knob away and back in the window: it stands on a step now.
    let release = by_hand().cc(LEFT, panel::EM_RELEASE).unwrap();
    for v in [release + 20, release] {
        st.window.engine().write(|s| drop(s.set_cc_live(LEFT, panel::EM_RELEASE, v)));
        until("the synth has it", || st.at(LEFT, panel::EM_RELEASE) == v).await;
    }
    let on_a_step = st.holds().ten_bit(LEFT, panel::EM_RELEASE);
    assert_ne!(on_a_step, by_hand().ten_bit(LEFT, panel::EM_RELEASE));
    let other = json!({"policy": {"name": "Another", "gesture": {"expression": "Breathe"}}, "duration_s": 60});
    let job = st.call("run_policy", other).await.unwrap()["job_id"].as_str().unwrap().to_string();
    until("it runs", || st.agent.engine().policy_status().is_some()).await;
    st.call("apply_semantic_patch", softer).await.unwrap();
    st.call("cancel_job", json!({"job_id": job})).await.unwrap();
    until("it has ended", || st.agent.run_still_lives().or(st.agent.take_in_progress()).is_none()).await;
    st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    until("the change is gone", || st.holds().patch().same_sound(&by_hand().patch())).await;
    assert_eq!(st.holds().ten_bit(LEFT, panel::EM_RELEASE), on_a_step, "where the person put it");
    // Changed once more and set back by hand, it is their own sound, also while a run has its knobs
    // somewhere else.
    st.call("apply_semantic_patch", json!({"patch_name": "Softer", "patch": {"panel_2": {"em_attack": 0.5}}})).await.unwrap();
    assert!(st.window.way_back().is_some());
    st.window.engine().write(|s| drop(s.set_cc_live(CcTarget::Panel(1), panel::EM_ATTACK, 20)));
    assert_eq!(st.window.way_back(), None);
    st.call("run_policy",json!({"policy": {"name": "A third", "gesture": {"expression": "Rising hum"}}, "duration_s": 60})).await.unwrap();
    until("it runs", || st.agent.engine().policy_status().is_some()).await;
    st.key(true).await;
    until("the filter is elsewhere", || st.at(LEFT, panel::DLPF_CUTOFF) != 70).await;
    assert_eq!((st.window.way_back(), st.window.engine().read(|s| s.run_going())), (None, true));
    st.key(false).await;
}

/// "Undo only what the assistant did", when that was a movement and the person has turned a knob
/// since: the movement stops, their knob stays, and the answer says both.
#[tokio::test(flavor = "multi_thread")]
async fn undoing_only_the_assistants_part_stops_its_movement_and_keeps_the_persons_knob() {
    let st = Stage::new("only").await;
    st.call("apply_semantic_patch", json!({"patch_name": "Hum", "follow": "Rising hum"})).await.unwrap();
    assert_eq!(st.window.way_back().map(|w| w.by), Some("rmcp".into()), "a movement alone has a way back");
    st.window.engine().write(|s| {
        s.begin_gesture("ATTACK");
        s.set_cc_live(LEFT, panel::EM_ATTACK, 64);
        s.set_by_hand(LEFT, panel::EM_ATTACK);
    });
    let steps = st.steps();
    let undone = st.call("undo_or_redo", json!({"direction": "undo", "only": "assistant"})).await.unwrap();
    assert_eq!((&undone["stopped_movement"], &undone["undone"]), (&json!("Rising hum"), &json!([])), "{undone:#}");
    until("LEFT has their attack", || st.at(LEFT, panel::EM_ATTACK) == 64).await;
    assert_eq!((st.window.follows(), st.steps()), (None, steps));
}

/// While A/B plays the stored sound nothing follows a movement, whoever asks: its first level would
/// end A/B, with the person's own sound known to a step only. A/B goes on, and live again it plays.
#[tokio::test(flavor = "multi_thread")]
async fn on_the_stored_sound_nothing_follows_a_movement() {
    let st = Stage::new("stored").await;
    let mut hum = json!({"patch_name": "Hum", "follow": "Rising hum", "dry_run": true});
    st.call("apply_semantic_patch", hum.clone()).await.unwrap();
    hum["dry_run"] = json!(false);
    let quicker = json!({"patch_name": "Hum", "patch": {"panel_1": {"em_attack": 0.5}}, "follow": "Rising hum"});
    st.call("compare_with_stored", json!({"show": "stored"})).await.unwrap();
    let heard = || st.window.engine().read(SynthEngineState::showing_stored);
    let steps = st.steps();
    let mut refused = vec![st.window.carry_out(&st.window.asked_now().unwrap().ask).unwrap_err()];
    for ask in [&hum, &quicker] {
        refused.push(st.call("apply_semantic_patch", ask.clone()).await.unwrap_err());
    }
    for e in refused {
        assert_eq!(e, format!("{STORED}. Nothing was changed."));
    }
    assert_eq!((st.window.follows(), heard(), st.steps()), (None, true, steps));

    st.call("compare_with_stored", json!({"show": "live"})).await.unwrap();
    until("the live sound is back", || st.holds().patch().same_sound(&by_hand().patch())).await;
    st.call("apply_semantic_patch", hum).await.unwrap();
    assert_eq!(st.window.follows().as_deref(), Some("Rising hum"));
}

/// What the person keeps does not move, whether it was named to be left alone or not, and is not
/// said to.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_person_keeps_does_not_move() {
    let st = Stage::new("kept").await;
    st.agent.engine().write(|s| [Pin::Panel(2), Pin::Control(LEFT, panel::DLPF_CUTOFF)].map(|pin| s.hands.pin(pin)));
    let from = st.messages();
    let made = st.call("apply_semantic_patch", json!({"patch_name": "Hum", "follow": "Rising hum"})).await.unwrap();
    assert_eq!(made["says"], "LEFT and CENTER follow Rising hum. RIGHT stays as it is.", "{made:#}");
    let named: Vec<&str> = made["follow"]["controls"].as_array().unwrap().iter().map(|c| c["control"].as_str().unwrap()).collect();
    assert!(!named.contains(&"panel_1.cutoff") && named.contains(&"panel_2.cutoff"), "{named:?}");
    st.key(true).await;
    until("CENTER's filter moves", || st.at(CcTarget::Panel(1), panel::DLPF_CUTOFF) != 70).await;
    st.key(false).await;
    st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    assert_eq!(st.to_right_since(from).len(), 0, "{:02X?}", st.to_right_since(from));
    let left: Vec<_> = st.synth.received().into_iter().skip(from).filter(|m| m[..2] == [0xB0 | LEFT.channel(), panel::DLPF_CUTOFF]).collect();
    assert_eq!((left, st.differ(&by_hand())), (vec![], vec![]));
}

/// The person's hand in the window and a PANIC end the movement as they end any run. The change
/// stays, the desk says the movement is over, and the way back is still there and still exact.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_in_the_window_and_a_panic_end_it_and_the_change_stays() {
    for panic in [false, true] {
        let st = Stage::new(if panic { "panic" } else { "hand" }).await;
        st.two_takes().await;
        st.call("apply_semantic_patch", sentence()).await.unwrap();
        st.play_until_it_moves().await;
        if panic {
            st.agent.engine().panic_confirmed(Duration::from_secs(2)).unwrap();
        } else {
            st.window.engine().window_touched("PEAK");
        }
        until("it is over", || st.agent.follows().is_none()).await;
        until("the volume is back", || st.at(CcTarget::Mixer, mixer::CH_VOLUME[0]) == 90 && st.at(LEFT, panel::DLPF_CUTOFF) == 70).await;
        assert_eq!(st.at(LEFT, panel::EM_ATTACK), 6, "the change stays");
        let said = st.window.asked_now().unwrap().change.says();
        assert!(said.starts_with("Changed 2 controls on LEFT and CENTER. Rising hum is over. RIGHT stays as it is."), "{said}");
        let back = st.window.back_to_yours([false; 3]).unwrap();
        assert!(back.says().starts_with("Changed "), "{}", back.says());
        assert_eq!(st.differ(&by_hand()), Vec::<String>::new());
    }
}

/// A second movement takes the place of the first, on the sound as it stands and not as the first
/// had it at that moment. The way back is from both.
#[tokio::test(flavor = "multi_thread")]
async fn another_movement_takes_its_place() {
    let st = Stage::new("another").await;
    st.two_takes().await;
    let first = st.call("apply_semantic_patch", sentence()).await.unwrap();
    st.play_until_it_moves().await;
    let second = json!({"patch_name": "Breathing", "follow": "Breathe, 0.5", "leave": [3]});
    let mut look = second.clone();
    look["dry_run"] = json!(true);
    let looked = st.call("apply_semantic_patch", look).await.unwrap();
    assert_eq!((&looked["says"], st.agent.follows().as_deref()), (&json!("LEFT and CENTER follow Breathe, 50 % as deep. RIGHT stays as it is."), Some("Rising hum")));
    let made = st.call("apply_semantic_patch", second).await.unwrap();
    assert_eq!(made["says"], "LEFT and CENTER follow Breathe, 50 % as deep. Rising hum was stopped for it. RIGHT stays as it is.", "{made:#}");
    assert_eq!(made["follow"]["controls"], looked["follow"]["controls"]);
    let stands = |v: &Value| v["follow"]["controls"].as_array().unwrap().iter().find(|c| c["control"] == "mixer.ch1_volume").unwrap()["stands_at"].clone();
    assert_eq!(stands(&made), stands(&first));
    assert_eq!(st.window.follows().as_deref(), Some("Breathe"));
    st.play_until_it_moves().await;
    st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    assert_eq!((st.differ(&by_hand()), st.agent.follows()), (vec![], None));
}

/// A second movement the governor has no room for is refused before the first one is stopped for it:
/// that one plays on. The person's own press is not the governor's, and the way back from both is
/// exact.
#[tokio::test(flavor = "multi_thread")]
async fn a_movement_the_governor_refuses_leaves_the_one_that_plays() {
    let st = Stage::with("room", Limits { takes: 1, ..Limits::default() }, |_| ()).await;
    st.call("apply_semantic_patch", json!({"patch_name": "Hum", "follow": "Rising hum"})).await.unwrap();
    st.play_until_it_moves().await;
    let steps = st.steps();
    let mut second = json!({"patch_name": "Breathing", "patch": {"panel_1": {"em_attack": 0.5}}, "follow": "Breathe", "dry_run": true});
    st.call("apply_semantic_patch", second.clone()).await.unwrap();
    second["dry_run"] = json!(false);
    let refused = st.call("apply_semantic_patch", second).await.unwrap_err();
    assert!(refused.starts_with("Breathe cannot play: the governor allows 1 takes") && refused.ends_with(" s. Nothing was changed."), "{refused}");
    assert_eq!((st.window.follows().as_deref(), st.steps(), st.at(LEFT, panel::EM_ATTACK)), (Some("Rising hum"), steps, 20));
    st.play_until_it_moves().await;

    let made = st.window.carry_out(&st.window.asked_now().unwrap().ask).unwrap();
    assert_eq!(made.says(), "Changed 1 control on LEFT, and LEFT, CENTER and RIGHT follow Breathe. Rising hum was stopped for it.");
    st.play_until_it_moves().await;
    st.window.back_to_yours([false; 3]).unwrap();
    assert_eq!((st.differ(&by_hand()), st.window.follows()), (vec![], None));
}

/// So is one this synth cannot play: Rising hum strikes its keys again on CENTER and RIGHT, and here
/// one channel sounds all three panels. Breathe strikes none.
#[tokio::test(flavor = "multi_thread")]
async fn a_movement_this_synth_cannot_play_leaves_the_one_that_plays() {
    let one_channel = FakeSynth::new();
    one_channel.set_edit_buffer(by_hand());
    let st = Stage::with("one-channel", Limits::default(), |c| (c.fake_synth, c.layout.multi_channel) = (Some(one_channel), false)).await;
    st.call("apply_semantic_patch", json!({"patch_name": "Breathing", "follow": "Breathe"})).await.unwrap();
    let refused = st.call("apply_semantic_patch", json!({"patch_name": "Hum", "follow": "Rising hum"})).await.unwrap_err();
    assert!(refused.starts_with("Rising hum cannot play: the policy plays notes on CENTER and RIGHT") && refused.ends_with(" Nothing was changed."), "{refused}");
    assert_eq!(st.window.follows().as_deref(), Some("Breathe"));
}

/// With a key down no dump goes out, so the way back stands on the steps of a control change and
/// says so. LEFT, left alone then, keeps the attack the change gave it, and is not sent its pitch.
/// RIGHT, which nothing ever moved, is sent nothing: a control change would round what it has.
#[tokio::test(flavor = "multi_thread")]
async fn with_a_key_down_the_way_back_stands_on_steps_and_says_so() {
    let st = Stage::new("held").await;
    st.two_takes().await;
    let from = st.messages();
    st.call("apply_semantic_patch", sentence()).await.unwrap();
    st.key(true).await;
    st.moves().await;
    let back = st.call("undo_or_redo", json!({"direction": "restore", "leave": [1]})).await.unwrap();
    let said = back["says"].as_str().unwrap();
    assert!(said.ends_with("Every knob is within one step of where it was, not on it to the last bit: a key is down or something plays."), "{said}");
    until("CENTER has its attack", || st.at(CcTarget::Panel(1), panel::EM_ATTACK) == 20).await;
    until("the volumes stand", || (0..3).all(|p| st.at(CcTarget::Mixer, mixer::CH_VOLUME[p]) == 90)).await;
    assert_eq!(st.at(LEFT, panel::EM_ATTACK), 6);
    let dumps = st.synth.received().iter().filter(|m| m[0] == 0xF0 && m.len() > 100).count();
    assert_eq!(dumps, 0, "none under a key");
    let pots = |p: u8| st.synth.received().iter().skip(from).filter(|m| m[0] == 0xB0 | CcTarget::Panel(p).channel() && panel::TEMPERAMENT.contains(&m[1])).count();
    until("CENTER has its pitch again", || pots(1) == 12).await;
    assert_eq!((pots(0), st.to_right_since(from).len()), (0, 0), "{:02X?}", st.to_right_since(from));
    st.key(false).await;
}

/// The way back leaves what stays to its last bit: a panel left alone, and a control the person
/// keeps, each on the same step as in the sound before and on another of its eight values.
#[tokio::test(flavor = "multi_thread")]
async fn what_stays_on_the_way_back_keeps_its_low_bits_too() {
    const CENTER: CcTarget = CcTarget::Panel(1);
    let st = Stage::new("bits").await;
    let on = json!({"em_attack": 0.5});
    st.call("apply_semantic_patch", json!({"patch_name": "Softer", "patch": {"panel_1": on, "panel_2": on, "panel_3": on}})).await.unwrap();
    let release = by_hand().cc(LEFT, panel::EM_RELEASE).unwrap();
    let turned = [LEFT, CENTER, CcTarget::Panel(2)];
    for v in [release + 20, release] {
        st.window.engine().write(|s| turned.iter().for_each(|&t| drop(s.set_cc_live(t, panel::EM_RELEASE, v))));
        until("the synth has it", || turned.iter().all(|&t| st.at(t, panel::EM_RELEASE) == v)).await;
    }
    st.agent.engine().write(|s| s.hands.pin(Pin::Control(CENTER, panel::EM_RELEASE)));
    let on_a_step = st.holds().ten_bit(LEFT, panel::EM_RELEASE);
    assert_ne!(on_a_step, by_hand().ten_bit(LEFT, panel::EM_RELEASE));
    st.call("undo_or_redo", json!({"direction": "restore", "leave": [1]})).await.unwrap();
    let left = [(LEFT, panel::EM_ATTACK), (LEFT, panel::EM_RELEASE), (CENTER, panel::EM_RELEASE)].map(|(t, cc)| field_name(t, cc));
    assert_eq!(st.differ(&by_hand()), left, "and RIGHT has all of its own again");
    assert_eq!([LEFT, CENTER].map(|t| st.holds().ten_bit(t, panel::EM_RELEASE)), [on_a_step; 2]);
}

/// The synth was switched off and on, so the connect read a sound nobody made. An assistant takes that
/// read back, moves a pot onto its step by a change and its undo, reads the synth and changes the sound.
/// The way back is then to what the synth held as that change came, and not to what the connect read.
#[tokio::test(flavor = "multi_thread")]
async fn a_read_an_assistant_undid_is_no_sound_to_go_back_to() {
    let st = Stage::with("read", Limits::default(), |c| c.pot_law = shipped_table()).await;
    let settled = || st.agent.engine().live_patch().same_sound(&st.holds().patch()) && st.agent.engine().image_on_synth() == Some(st.holds());
    st.call("undo_or_redo", json!({"direction": "undo"})).await.unwrap();
    until("the sound from before the read is on the synth", settled).await;
    let offered = st.window.way_back();

    let cents = |c: f32| json!({"patch_name": "Resend", "patch": {"panel_1": {"temperament_cents": [c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]}}});
    st.call("apply_semantic_patch", cents(20.0)).await.unwrap();
    until("the pot moved", || st.at(LEFT, panel::TEMPERAMENT[0]) != 64 && settled()).await;
    st.call("undo_or_redo", json!({"direction": "undo"})).await.unwrap();
    until("the pot is back", || st.at(LEFT, panel::TEMPERAMENT[0]) == 64 && settled()).await;
    st.call("pull_edit_buffer", json!({})).await.unwrap();
    until("the read is in", settled).await;

    let start = st.holds();
    st.call("apply_semantic_patch", json!({"patch_name": "Softer", "patch": {"panel_1": {"em_attack": 0.7}}})).await.unwrap();
    until("the change is on the synth", || st.at(LEFT, panel::EM_ATTACK) == 89 && settled()).await;
    st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
    assert_eq!(st.differ(&start), Vec::<String>::new());
    assert_eq!(offered, None, "nobody made the sound that was read");
}

/// A knob the person turned after the read, or a step of their own over it, is their work: an
/// assistant that undoes the read leaves the way back to it.
#[tokio::test(flavor = "multi_thread")]
async fn the_persons_work_on_a_sound_that_was_read_is_kept_when_the_read_is_undone() {
    for (tag, own_step) in [("read-turned", false), ("read-step", true)] {
        let st = Stage::new(tag).await;
        st.window.engine().write(|s| {
            if own_step {
                s.begin_gesture("ATTACK");
            }
            s.set_cc_live(LEFT, panel::EM_ATTACK, 90);
        });
        until("the synth has it", || st.at(LEFT, panel::EM_ATTACK) == 90).await;
        let mine = st.agent.engine().live_patch();
        st.call("undo_or_redo", json!({"direction": "undo", "steps": 1 + u8::from(own_step)})).await.unwrap();
        assert!(st.window.way_back().is_some(), "{tag}");
        st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
        assert!(st.agent.engine().live_patch().same_sound(&mine), "{tag}");
    }
}

/// Pots a change moved go back at 10 bits too, by the dump they have under a measured table and with
/// the others under the curve.
#[tokio::test(flavor = "multi_thread")]
async fn the_pots_go_back_to_their_last_bit_under_a_table_and_under_the_curve() {
    for (tag, law) in [("table", shipped_table()), ("curve", InUse::CURVE)] {
        let st = Stage::with(tag, Limits::default(), |c| c.pot_law = law).await;
        let detuned = json!({"patch_name": "Detuned", "patch": {"panel_2": {"temperament_cents": [10, -10, 10, -10, 10, -10, 10, -10, 10, -10, 10, -10], "fine_cents": 12}}, "follow": "Rising hum", "leave": [3]});
        st.call("apply_semantic_patch", detuned).await.unwrap();
        until("the pots moved", || st.at(CcTarget::Panel(1), panel::TEMPERAMENT[0]) != 64).await;
        st.play_until_it_moves().await;
        let back = st.call("undo_or_redo", json!({"direction": "restore"})).await.unwrap();
        assert_eq!(st.differ(&by_hand()), Vec::<String>::new(), "{tag}: {back:#}");
    }
}
