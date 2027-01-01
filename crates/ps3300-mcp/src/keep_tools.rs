//! keep: what stays as it is while others change the sound, a movement the person shows on the
//! synth, and a variation of everything they do not keep. On its own router (`keep_router`), joined
//! to the main one in `server.rs`, with the assistant's part of undo_or_redo.
//!
//! The rules are the core's: `ps3300_core::keep` for what a pin covers and what an undo of the
//! assistant's change takes back, `demonstrate` for a shown movement and `vary` for a variation.
//! `hand_hold` is where every other tool meets them.
//!
//! Keeping something takes no control of the synth, since it only holds changes back: the person
//! asks for it just after they touched the window, which ends an agent's control. Letting go and
//! varying take it, as any edit does.

use std::time::Instant;

use ps3300_core::demonstrate::Shown;
use ps3300_core::keep::Pin;
use ps3300_core::phrase::Turned;
use ps3300_midi::Engine;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{Ps3300McpServer, Use, fail, ok};

/// The name a shown movement plays under.
const SHOWN: &str = "Shown on the synth";

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WatchStep {
    /// The person is about to turn knobs: keep what the synth sends from here.
    Start,
    /// They have shown it: give it back as paths.
    Done,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeepParams {
    /// Kept from here: "left", "center" or "right" for a whole panel, "left attack", "attack" for all three, "left envelope", or
    /// a control as a patch names it, "panel_1.cutoff".
    #[serde(default)]
    pub keep: Vec<String>,
    /// Let go again, in the same words, or "all". Only what the person says.
    #[serde(default)]
    pub let_go: Vec<String>,
    /// Vary the tone of everything not kept, 0.0 to 1.0 of the way (1.0 is up to half a knob's range). One undo step.
    #[serde(default)]
    pub vary: Option<f32>,
    /// Which variation: the same seed on the same sound gives the same one. Default: a new one, named in the result.
    #[serde(default)]
    pub seed: Option<u32>,
    /// "start" as the person says watch me, "done" when they have shown it.
    #[serde(default)]
    pub watch: Option<WatchStep>,
    /// Name for a copy of the sentence playing, or played last, as the person turned it. A taken one gets a number.
    #[serde(default)]
    pub phrase: Option<String>,
}

/// `name`, or the next free "`name` 2" while `taken` has it, as a kept performance is numbered.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> Result<String, String> {
    (1..=999u32)
        .map(|n| {
            let number = if n == 1 { String::new() } else { format!(" {n}") };
            let room = ps3300_core::phrase::NAME_MAX - number.len();
            format!("{}{number}", name.chars().take(room).collect::<String>().trim_end())
        })
        .find(|got| !taken(got))
        .ok_or_else(|| format!("there are 999 called {name:?}. Give this one another name"))
}

fn pins(said: &[String]) -> Result<Vec<Pin>, String> {
    let one = |s: &String| {
        Pin::parse(s).map_err(|e| {
            // "Keep the attack from take two" asks for a sound that is not the one here now.
            if s.to_ascii_lowercase().contains("take") {
                format!("this holds the sound as it is now, and {s:?} is of an earlier one. apply_semantic_patch with keep brings a part of a take back")
            } else {
                e
            }
        })
    };
    Ok(said.iter().map(one).collect::<Result<Vec<_>, _>>()?.concat())
}

/// A shown movement for an answer, with the trajectory that plays it when there is one.
fn shown_json(shown: &Shown) -> Value {
    let mut v = shown.json();
    match shown.trajectory(SHOWN) {
        Ok(t) => {
            v["trajectory"] = json!(t);
            v["next"] = json!("Change the points as asked and give trajectory to play_trajectory. It plays no notes of its own");
        }
        Err(why) => v["next"] = json!(why),
    }
    v
}

/// What the person keeps and what a job lost to their hand, for this tool's answers and the status.
pub(crate) fn kept_json(engine: &Engine) -> Value {
    engine.read(|s| {
        json!({
            "kept": s.kept_names(),
            "theirs_until_the_job_ends": s.hands.taken_names(),
            "assistants_change_to_undo": s.assistants_change(),
        })
    })
}

impl Ps3300McpServer {
    /// The sentence that plays, or played last, and the knobs the person turned on it on the synth.
    /// `None` when none was turned.
    pub fn turned_phrase(&self) -> Option<(String, Vec<Turned>)> {
        self.policies().played.turned_phrase()
    }

    /// Keep the sentence that plays, or played last, as the person turned it on the synth: a copy under
    /// `name`, or under the next free "`name` 2" when that is taken, with those knobs in it. It plays so
    /// from a key with no mic, file or agent. The one it was made from stays as it is. Returns the name
    /// it got and the knobs.
    pub fn keep_turned_phrase(&self, name: &str) -> Result<(String, Vec<Turned>), String> {
        let kept = || {
            ps3300_core::phrase::check_name(name)?;
            let store = self.phrases().ok_or("this server has no phrases folder to keep it in")?;
            let (turned, file) = self.policies().played.as_turned()?;
            let got = free_name(name, |n| store.has(n))?;
            store.save_new(&got, &file)?;
            Ok((got, turned))
        };
        kept()
            .inspect(|(got, turned)| tracing::info!("{} kept {got:?}, a sentence with {} knobs turned", self.session_label(), turned.len()))
            .inspect_err(|e| tracing::warn!("the sentence was not kept as turned: {e}"))
    }

    /// undo_or_redo with only "assistant": up to `steps` of the assistant's changes, newest first.
    /// `stopped` is the movement that was stopped for it, by name.
    pub(crate) fn undo_only_the_assistants(&self, steps: u8, stopped: Option<String>) -> Result<CallToolResult, ErrorData> {
        let undone: Vec<Value> = std::iter::from_fn(|| self.undo_assistant())
            .take(usize::from(steps))
            .map(|back| {
                json!({
                    "change": back.label,
                    "put_back": back.put_back.iter().map(|(field, from, to)| json!({ "control": field, "from_cc": from, "to_cc": to })).collect::<Vec<_>>(),
                    "left_where_the_person_put_it": back.stays.iter().map(|(field, at)| json!({ "control": field, "cc": at })).collect::<Vec<_>>(),
                    "left_because_the_person_keeps_it": back.kept,
                    "safety_warnings": back.warnings,
                })
            })
            .collect();
        if undone.is_empty() && stopped.is_none() {
            return fail("no change of the assistant's is left standing, so there is nothing to undo. Nothing was changed.");
        }
        ok(json!({ "direction": "undo", "only": "assistant", "stopped_movement": stopped, "undone": undone, "note": "Each is one undo step. A plain undo takes it back. Only knobs and switches go back: the patch's name and its drawn cords stay." }))
    }
}

#[tool_router(router = keep_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    #[tool(
        description = "Keep a panel, an attack, an envelope or a control as it is now while you change the rest: edits, runs, gestures \
            and files leave it until the person lets it go or the app closes. That saves nothing: for another day use performances \
            or save_preset, for a part of an earlier take apply_semantic_patch with keep. The person's own hand still moves it. vary \
            changes the tone of the rest a little. watch start, then done, gives back the knobs the person turned as paths for \
            play_trajectory. phrase saves a copy of the sentence with those turned on it. With no fields it lists what is kept.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    pub(crate) async fn keep(&self, params: Parameters<KeepParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("keep");
        let p = params.0;
        let all = p.let_go.iter().any(|s| s.trim().eq_ignore_ascii_case("all"));
        let (keep, let_go) = match (pins(&p.keep), if all { Ok(Vec::new()) } else { pins(&p.let_go) }) {
            (Ok(keep), Ok(let_go)) => (keep, let_go),
            (Err(e), _) | (_, Err(e)) => return fail(format!("{e}. Nothing was changed.")),
        };
        if let Some(amount) = p.vary.filter(|v| !(0.0..=1.0).contains(v)) {
            return fail(format!("vary is 0.0 to 1.0, not {amount}. Nothing was changed."));
        }
        if (!p.let_go.is_empty() || p.vary.is_some())
            && let Err(e) = self.admit(Use::Edit)
        {
            return fail(e);
        }
        let mut out = json!({});
        if let Some(name) = p.phrase.as_deref().map(str::trim) {
            match self.keep_turned_phrase(name) {
                Ok((got, turned)) => out["phrase"] = json!({ "name": got, "turned": turned }),
                Err(e) => return fail(format!("{e}. Nothing was changed.")),
            }
        }
        if !p.let_go.is_empty() {
            let gone: Vec<String> = self.engine().write(|s| {
                let going = if all { s.hands.pins().to_vec() } else { let_go };
                going.into_iter().filter(|&pin| s.hands.let_go(pin)).map(Pin::name).collect()
            });
            tracing::info!("{} let go of {}", self.session_label(), if gone.is_empty() { "nothing".to_string() } else { gone.join(", ") });
            out["let_go"] = json!(gone);
        }
        if !keep.is_empty() {
            let new: Vec<String> = self.engine().write(|s| keep.into_iter().filter(|&pin| s.keep(pin)).map(Pin::name).collect());
            tracing::info!("{} keeps {} as it is", self.session_label(), if new.is_empty() { "nothing new".to_string() } else { new.join(", ") });
            out["newly_kept"] = json!(new);
        }
        if let Some(amount) = p.vary {
            let seed = p.seed.unwrap_or_else(|| crate::clock::unix_ms() as u32);
            let label = self.undo_label(&format!("Vary {:.0}% (seed {seed})", amount * 100.0));
            let done = self.edit(|s| s.vary(label, amount, u64::from(seed)));
            out["varied"] = json!({
                "amount": amount, "seed": seed, "controls_moved": done.changed_ccs,
                "each_by_at_most_cc_steps": (f64::from(amount) * ps3300_core::vary::WIDEST).round(),
                "safety_warnings": self.with_kept_warnings(&done.warnings),
                "undo": "undo_or_redo undo takes it back in one step",
            });
        }
        match p.watch {
            Some(WatchStep::Start) => {
                self.engine().write(|s| s.watch(Instant::now()));
                tracing::info!("{} watches the synth's knobs", self.session_label());
                out["watching"] = json!("the synth's knobs, for up to 60 s. Call again with watch \"done\"");
            }
            Some(WatchStep::Done) => match self.engine().write(|s| s.watched()) {
                Some(shown) => {
                    tracing::info!("{} was shown {} controls in {} ms", self.session_label(), shown.paths.len(), shown.ms);
                    out["shown"] = shown_json(&shown);
                }
                None => return fail("nothing was being watched. Call with watch \"start\" first."),
            },
            None => {}
        }
        out["now"] = kept_json(self.engine());
        ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use ps3300_core::cc::panel;
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{EngineConfig, FakeSynth};

    use super::*;

    const LEFT: CcTarget = CcTarget::Panel(0);
    const CENTER: CcTarget = CcTarget::Panel(1);

    struct Rig {
        s: Ps3300McpServer,
        synth: FakeSynth,
        dir: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.s.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            let dir = ps3300_core::test_dir::fresh(&format!("keep-{tag}"));
            std::fs::create_dir_all(&dir).unwrap();
            let synth = FakeSynth::new();
            let engine: Arc<Engine> = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(synth.clone()), ..Default::default() });
            let hub = Arc::new(ps3300_audio::AudioHub::new());
            Rig { s: Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.clone()), hub), synth, dir }
        }

        fn live(&self, target: CcTarget, cc: u8) -> u8 {
            self.s.engine().live_patch().get(target, cc)
        }

        /// `cc` of `target` as the synth holds it: the last control change sent to it.
        fn on_synth(&self, target: CcTarget, cc: u8) -> Option<u8> {
            self.synth.received().iter().rev().find(|m| m.len() == 3 && m[0] == 0xB0 | target.channel() && m[1] == cc).map(|m| m[2])
        }

        /// Call `tool` as an MCP client does; whether it was refused, and its answer.
        async fn call(&self, tool: &str, args: Value) -> (bool, Value) {
            use rmcp::ServiceExt;
            use rmcp::model::CallToolRequestParams;
            let (server_end, client_end) = tokio::io::duplex(1 << 16);
            let served = self.s.clone();
            tokio::spawn(async move {
                if let Ok(r) = served.serve(server_end).await {
                    let _ = r.waiting().await;
                }
            });
            let client = ().serve(client_end).await.unwrap();
            let r = client.call_tool(CallToolRequestParams::new(tool.to_string()).with_arguments(args.as_object().cloned().unwrap_or_default())).await;
            let _ = client.cancel().await;
            let r = r.unwrap_or_else(|e| panic!("{tool}: {e}"));
            let said = r.content[0].as_text().unwrap().text.clone();
            (r.is_error == Some(true), serde_json::from_str(&said).unwrap_or(json!(said)))
        }

        async fn until(&self, what: &str, mut done: impl FnMut(&Self) -> bool) {
            for _ in 0..400 {
                if done(self) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("never: {what}");
        }
    }

    /// Keep this attack, then an agent's edit, a preset's worth of moves and a gesture: the attack's
    /// three controls stay on the synth and in the patch, the rest moves, and the answer and the log
    /// name what was left.
    #[tokio::test]
    async fn an_agent_leaves_a_kept_attack_and_says_so() {
        let r = Rig::new("attack");
        let mine = json!({"patch_name": "Mine", "patch": {"panel_1": {"em_attack": 0.3, "em_decay": 0.4, "expand": 0.5}}});
        assert!(!r.call("apply_semantic_patch", mine).await.0);
        let attack = |r: &Rig| [panel::EM_ATTACK, panel::EM_DECAY, panel::DLPF_EXPAND].map(|cc| r.live(LEFT, cc));
        let was = attack(&r);
        let (refused, said) = r.call("keep", json!({"keep": ["left attack"]})).await;
        assert!(!refused && said["now"]["kept"] == json!(["LEFT attack"]), "{said}");

        let (lines, guard) = crate::test_log::capture();
        let edit = json!({"patch_name": "Soft", "patch": {"all_panels": {"em_attack": 0.9, "em_decay": 0.9, "expand": 0.9, "cutoff": 0.2}}});
        let (refused, said) = r.call("apply_semantic_patch", edit).await;
        drop(guard);
        assert!(!refused, "{said}");
        assert_eq!(attack(&r), was);
        assert_eq!((r.live(CENTER, panel::EM_ATTACK), r.live(LEFT, panel::DLPF_CUTOFF)), (114, 25), "the rest moved");
        assert_eq!(said["kept_by_hand"]["controls"], json!(["panel_1.expand", "panel_1.em_attack", "panel_1.em_decay"]), "{said}");
        assert!(said["kept_by_hand"]["why"].as_str().unwrap().contains("LEFT attack, which the person keeps as it is"), "{said}");
        assert_eq!(lines.with(&["WARN", "did not move LEFT attack"]).len(), 1);

        let sweep = json!({"trajectory": {"name": "sweep", "duration_ms": 200, "keyframes":
            [{"time_norm": 1.0, "patch_target": {"panel_1": {"em_attack": 1.0, "reso_1": 0.1}}}]}});
        let (refused, said) = r.call("play_trajectory", sweep.clone()).await;
        assert!(!refused, "it plays the rest: {said}");
        assert_eq!(said["kept_by_hand"]["controls"], json!(["panel_1.em_attack"]), "{said}");
        r.until("the gesture ends", |r| r.s.engine().status().trajectory.is_none()).await;
        assert_eq!((attack(&r), r.live(LEFT, panel::RESO_1)), (was, 13));
        r.until("the synth has the rest", |r| r.on_synth(LEFT, panel::RESO_1) == Some(13)).await;
        assert_ne!(r.on_synth(LEFT, panel::EM_ATTACK), Some(127), "nothing of the attack went out");

        let mut fine = sweep;
        fine["resolution"] = json!("fine");
        let (refused, said) = r.call("play_trajectory", fine).await;
        assert!(refused && said.as_str().unwrap().contains("would move LEFT attack"), "a dump cannot leave one out: {said}");
        let (refused, said) = r.call("program_change", json!({"slot": "B-03"})).await;
        assert!(refused && said.as_str().unwrap().contains("which the person keeps"), "nor can a program: {said}");

        assert_eq!(r.call("keep", json!({"let_go": ["all"]})).await.1["let_go"], json!(["LEFT attack"]));
        assert!(!r.call("apply_semantic_patch", json!({"patch_name": "Soft", "patch": {"panel_1": {"em_attack": 0.9}}})).await.0);
        assert_eq!(r.live(LEFT, panel::EM_ATTACK), 114);
    }

    /// "Keep the attack from take two" is not what this keeps: the refusal names the call that
    /// brings it back, and nothing is kept. The description says how long a part is kept and what
    /// saves one.
    #[tokio::test]
    async fn a_part_of_a_take_is_sent_to_the_call_that_brings_it_back() {
        let r = Rig::new("take");
        let (refused, said) = r.call("keep", json!({"keep": ["left", "the attack from Take 2"]})).await;
        let words = said.as_str().unwrap();
        assert!(refused && words.contains("apply_semantic_patch with keep") && words.ends_with("Nothing was changed."), "{said}");
        assert_eq!(r.call("keep", json!({})).await.1["now"]["kept"], json!([]));
        let (refused, said) = r.call("keep", json!({"keep": ["the bass"]})).await;
        assert!(refused && said.as_str().unwrap().contains("Say left, center or right"), "{said}");

        let tools = Ps3300McpServer::tool_definitions();
        let keep = tools.iter().find(|t| t.name == "keep").unwrap().description.as_deref().unwrap();
        assert!(keep.contains("or the app closes") && keep.contains("performances or save_preset") && keep.contains("apply_semantic_patch"), "{keep}");
    }

    /// The assistant's change is undone alone: a control the person turned on the synth since stays,
    /// the synth gets the rest back, and a plain undo brings the change in again.
    #[tokio::test]
    async fn only_the_assistants_change_goes_back() {
        let r = Rig::new("undo");
        let (cutoff, reso) = (r.live(LEFT, panel::DLPF_CUTOFF), r.live(LEFT, panel::RESO_1));
        let edit = json!({"patch_name": "Dark", "patch": {"panel_1": {"cutoff": 0.1, "reso_1": 0.9, "em_release": 0.7}}});
        assert!(!r.call("apply_semantic_patch", edit).await.0);
        r.until("the change is on the synth", |r| r.on_synth(LEFT, panel::DLPF_CUTOFF) == Some(13)).await;
        // Past the echo guard: the knob is turned a while later.
        tokio::time::sleep(Duration::from_millis(80)).await;
        r.synth.send_cc(0, panel::RESO_1, 55);
        r.until("the knob is read", |r| r.live(LEFT, panel::RESO_1) == 55).await;

        let undo = json!({"direction": "undo", "only": "assistant"});
        let (refused, said) = r.call("undo_or_redo", undo.clone()).await;
        assert!(!refused, "{said}");
        assert_eq!(said["undone"][0]["change"], "Dark", "{said}");
        assert_eq!(said["undone"][0]["left_where_the_person_put_it"][0]["control"], "panel_1.reso_1", "{said}");
        assert_eq!((r.live(LEFT, panel::DLPF_CUTOFF), r.live(LEFT, panel::RESO_1)), (cutoff, 55));
        assert_ne!(reso, 55);
        r.until("the synth has it back", |r| r.on_synth(LEFT, panel::DLPF_CUTOFF) == Some(cutoff)).await;
        let (refused, said) = r.call("undo_or_redo", undo).await;
        assert!(refused && said.as_str().unwrap().contains("nothing to undo"), "{said}");
        assert!(r.call("undo_or_redo", json!({"direction": "redo", "only": "assistant"})).await.0);
        assert!(!r.call("undo_or_redo", json!({"direction": "undo"})).await.0);
        assert_eq!((r.live(LEFT, panel::DLPF_CUTOFF), r.live(LEFT, panel::RESO_1)), (13, 55), "a plain undo of the undo");
    }

    /// Kept while a run has the cutoff somewhere else, it stands there until the run ends. Then the
    /// value the person had is back, in the patch and on the synth.
    #[tokio::test]
    async fn what_is_kept_during_a_run_goes_back_as_it_ends() {
        let r = Rig::new("run");
        let mine = json!({"patch_name": "Mine", "patch": {"panel_1": {"cutoff": 0.6}}});
        assert!(!r.call("apply_semantic_patch", mine).await.0);
        let own = r.live(LEFT, panel::DLPF_CUTOFF);
        let close = json!({"policy": {"name": "Close", "rules": [{"id": "close", "input": "time_s",
            "map": {"kind": "linear", "from": [0.0, 1.0], "to": [0.5, 0.2]}, "target": {"field": "cutoff", "panels": [1]}}]}, "duration_s": 2.0});
        let (refused, said) = r.call("run_policy", close).await;
        assert!(!refused, "{said}");
        r.until("the run closes it", |r| r.live(LEFT, panel::DLPF_CUTOFF) < 60).await;
        assert!(!r.call("keep", json!({"keep": ["left"]})).await.0);
        let at = r.live(LEFT, panel::DLPF_CUTOFF);
        assert!(at < 60, "Keep moves nothing: {at}");
        r.until("the run ends", |r| r.live(LEFT, panel::DLPF_CUTOFF) != at).await;
        assert_eq!(r.live(LEFT, panel::DLPF_CUTOFF), own);
        r.until("the synth has it", |r| r.on_synth(LEFT, panel::DLPF_CUTOFF) == Some(own)).await;
    }

    /// A cutoff turned on the synth during an agent's gesture is the person's for the rest of it.
    #[tokio::test]
    async fn a_knob_on_the_synth_wins_over_an_agents_gesture() {
        let r = Rig::new("yield");
        let sweep = json!({"trajectory": {"name": "sweep", "duration_ms": 1500, "keyframes": [
            {"time_norm": 0.0, "patch_target": {"panel_1": {"cutoff": 0.4, "reso_1": 0.0}}},
            {"time_norm": 1.0, "patch_target": {"panel_1": {"cutoff": 1.0, "reso_1": 1.0}}}]}});
        let (refused, said) = r.call("play_trajectory", sweep).await;
        assert!(!refused, "{said}");
        r.until("the sweep is under way", |r| r.live(LEFT, panel::DLPF_CUTOFF) > 60).await;
        r.synth.send_cc(0, panel::DLPF_CUTOFF, 9);
        r.until("the knob is read", |r| r.live(LEFT, panel::DLPF_CUTOFF) == 9).await;
        assert_eq!(r.call("keep", json!({})).await.1["now"]["theirs_until_the_job_ends"], json!(["panel_1.cutoff"]));
        r.until("the gesture ends", |r| r.s.engine().status().trajectory.is_none()).await;
        assert_eq!((r.live(LEFT, panel::DLPF_CUTOFF), r.live(LEFT, panel::RESO_1)), (9, 127));
        r.until("the control is open again", |r| r.s.engine().read(|s| s.hands.kept().is_empty())).await;
    }

    /// A job that lost a control to the person's hand says so in its result.
    #[tokio::test]
    async fn a_jobs_result_names_what_was_taken_from_it() {
        let r = Rig::new("job");
        let engine = r.s.engine().clone();
        let run = async move {
            let ticket = engine.arm_restore();
            for k in 0..60u8 {
                engine.write_restorable(ticket, &[(LEFT, panel::DLPF_CUTOFF, 60 + k), (LEFT, panel::RESO_1, 60 + k)], &[]).unwrap();
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            engine.finish_restore(ticket);
            ok(json!({ "ran": true }))
        };
        let job = tokio::spawn(r.s.as_work(Box::pin(run)));
        r.until("the job is under way", |r| r.live(LEFT, panel::DLPF_CUTOFF) > 70).await;
        r.synth.send_cc(0, panel::DLPF_CUTOFF, 9);
        let result = job.await.unwrap().unwrap();
        let said: Value = serde_json::from_str(&result.content[0].as_text().unwrap().text).unwrap();
        assert_eq!(said["taken_by_hand"]["controls"], json!(["panel_1.cutoff"]), "{said}");
        assert_eq!((said["ran"].clone(), r.live(LEFT, panel::DLPF_CUTOFF)), (json!(true), 9));
    }

    /// An assistant's plain undo is no change of its own, whether it took back its own edit or one
    /// the person made: undoing the assistant's change after it brings neither back.
    #[tokio::test]
    async fn an_undo_is_no_change_of_the_assistants() {
        let r = Rig::new("plain");
        let was = r.live(LEFT, panel::DLPF_CUTOFF);
        let only = json!({"direction": "undo", "only": "assistant"});
        assert!(!r.call("apply_semantic_patch", json!({"patch_name": "Dark", "patch": {"panel_1": {"cutoff": 0.1}}})).await.0);
        assert!(!r.call("undo_or_redo", json!({"direction": "undo"})).await.0);
        assert!(r.call("undo_or_redo", only.clone()).await.0, "nothing of it stands");
        r.s.engine().write(|s| s.edit("The person's", |hw| hw.set(LEFT, panel::DLPF_CUTOFF, 99)));
        assert!(!r.call("undo_or_redo", json!({"direction": "undo"})).await.0);
        assert_eq!(r.live(LEFT, panel::DLPF_CUTOFF), was);
        assert!(r.call("undo_or_redo", only).await.0, "it was the person's change that went");
        assert_eq!(r.live(LEFT, panel::DLPF_CUTOFF), was);
    }

    /// The player's sound is given back over a start state and a change that wrote RESO 1 to the value
    /// the player has, by plain undos and by restore: the status offers no change to undo, and asking
    /// for it moves nothing.
    #[tokio::test]
    async fn a_sound_given_back_leaves_nothing_to_undo_of_the_assistants() {
        for (tag, back) in [("undone", json!({"direction": "undo", "steps": 2})), ("restored", json!({"direction": "restore"}))] {
            let r = Rig::new(tag);
            r.s.engine().write(|s| s.edit("The person's", |hw| hw.set(LEFT, panel::RESO_1, 0)));
            let mine = r.s.engine().live_patch();
            for (name, on) in [("Start state", json!({"cutoff": 0.1, "reso_1": 0.9})), ("Pulse take", json!({"cutoff": 0.8, "reso_1": 0.0}))] {
                assert!(!r.call("apply_semantic_patch", json!({"patch_name": name, "patch": {"panel_1": on}})).await.0);
            }
            let offered = || async { r.call("get_synth_status_and_patch", json!({})).await.1["keep"]["assistants_change_to_undo"].clone() };
            assert_eq!(offered().await, "Pulse take", "{tag}");
            let (refused, said) = r.call("undo_or_redo", back).await;
            assert!(!refused && r.s.engine().live_patch().same_sound(&mine), "{tag}: {said}");
            assert_eq!(offered().await, Value::Null, "{tag}");
            let (refused, said) = r.call("undo_or_redo", json!({"direction": "undo", "only": "assistant"})).await;
            assert!(refused && said.as_str().unwrap().contains("nothing to undo"), "{tag}: {said}");
            assert!(r.s.engine().live_patch().same_sound(&mine), "{tag}");
        }
    }

    /// Watch me: what the person turned comes back as a path and a trajectory that play_trajectory
    /// takes as it is, and it moves the knob the same way.
    #[tokio::test]
    async fn what_was_shown_plays_back() {
        let r = Rig::new("watch");
        assert!(r.call("keep", json!({"watch": "done"})).await.0, "nothing was being watched");
        assert!(!r.call("keep", json!({"watch": "start"})).await.0);
        for v in 70..=100u8 {
            r.synth.send_cc(1, panel::DLPF_CUTOFF, v);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        r.until("the last move is read", |r| r.live(CENTER, panel::DLPF_CUTOFF) == 100).await;
        let (_, said) = r.call("keep", json!({"watch": "done"})).await;
        let path = &said["shown"]["paths"][0];
        assert_eq!((&path["control"], &path["way"]), (&json!("panel_2.cutoff"), &json!("followed as it turned")), "{said}");
        r.s.engine().write(|s| s.set_cc_live(CENTER, panel::DLPF_CUTOFF, 0));
        let (refused, played) = r.call("play_trajectory", json!({"trajectory": said["shown"]["trajectory"]})).await;
        assert!(!refused, "{played}");
        let mut seen = Vec::new();
        r.until("it ends", |r| {
            seen.push(r.live(CENTER, panel::DLPF_CUTOFF));
            r.s.engine().status().trajectory.is_none()
        })
        .await;
        assert_eq!(r.live(CENTER, panel::DLPF_CUTOFF), 100);
        assert!(seen.iter().any(|v| (75..95).contains(v)), "it goes the way between: {seen:?}");
    }

    /// A MIDI file's control changes leave what the person keeps, and turn the rest.
    #[tokio::test]
    async fn a_midi_file_leaves_what_is_kept() {
        let r = Rig::new("file");
        let was = r.live(LEFT, panel::EM_ATTACK);
        assert!(!r.call("keep", json!({"keep": ["left attack"]})).await.0);
        // ATTACK and cutoff on channel 1, then a note half a second long.
        let track =
            [0, 0xB0, panel::EM_ATTACK, 120, 0, 0xB0, panel::DLPF_CUTOFF, 11, 0, 0x90, 60, 90, 96, 0x80, 60, 0, 0, 0xFF, 0x2F, 0];
        let mut file = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk\0\0\0".to_vec();
        file.push(track.len() as u8);
        file.extend(track);
        let path = r.dir.join("turns.mid");
        std::fs::write(&path, file).unwrap();
        r.s.hub().set_agent_input_from_window(Some(&r.dir)).unwrap();
        let (refused, said) = r.call("play_midi_file", json!({"path": path.display().to_string(), "channel_routing": true})).await;
        assert!(!refused, "{said}");
        assert_eq!(said["kept_by_hand"]["controls"], json!(["panel_1.em_attack"]), "{said}");
        r.until("the file turns the cutoff", |r| r.on_synth(LEFT, panel::DLPF_CUTOFF) == Some(11)).await;
        r.until("the file ends", |r| r.s.engine().status().midi_playback.is_none()).await;
        assert_eq!(r.live(LEFT, panel::EM_ATTACK), was);
        assert_ne!(r.on_synth(LEFT, panel::EM_ATTACK), Some(120), "nothing of the attack went out");
    }

    /// A gesture in fine steps sends whole dumps. A cutoff turned on the synth while it plays stands
    /// in every dump that follows as the person left it, and the rest of the gesture goes on.
    #[tokio::test]
    async fn a_gesture_in_fine_steps_leaves_what_was_taken_from_it() {
        let r = Rig::new("fine");
        r.synth.set_edit_buffer(ps3300_midi::fake_synth::filled_image(11, "Pad"));
        r.s.engine().request_current_dump();
        r.until("the synth is read", |r| r.s.engine().last_edit_buffer_dump().is_some()).await;
        let to = |cutoff: f32, reso_1: f32| json!({"panel_2": {"cutoff": cutoff, "reso_1": reso_1}});
        let sweep = json!({"resolution": "fine", "trajectory": {"name": "sweep", "duration_ms": 1200, "keyframes":
            [{"time_norm": 0.0, "patch_target": to(0.5, 0.1)}, {"time_norm": 1.0, "patch_target": to(0.9, 0.6)}]}});
        let (refused, said) = r.call("play_trajectory", sweep).await;
        assert!(!refused, "{said}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        r.synth.send_cc(1, panel::DLPF_CUTOFF, 20);
        r.until("the cutoff is theirs", |r| r.s.engine().read(|s| !s.hands.kept().is_empty())).await;
        let from = r.synth.received().len();
        r.until("the rest goes on to its end", |r| r.synth.edit_buffer().is_some_and(|i| i.patch().get(CENTER, panel::RESO_1) == 76)).await;
        let dumps = r.synth.received()[from..].iter().filter_map(|m| ps3300_midi::sysex::dump_image(m)).map(|(_, i)| i.patch()).collect::<Vec<_>>();
        let cutoffs: Vec<u8> = dumps.iter().map(|p| p.get(CENTER, panel::DLPF_CUTOFF)).collect();
        assert!(cutoffs.len() > 2 && cutoffs.iter().all(|&v| v == 20), "{cutoffs:?}");
    }

    /// A variation moves what is free by its seed and nothing kept, in one undo step.
    #[tokio::test]
    async fn a_variation_leaves_what_is_kept() {
        let r = Rig::new("vary");
        let before = r.s.engine().live_patch();
        let (refused, said) = r.call("keep", json!({"keep": ["left", "center envelope"], "vary": 0.4, "seed": 11})).await;
        assert!(!refused && said["varied"]["seed"] == 11, "{said}");
        let varied = r.s.engine().live_patch();
        let moved: Vec<(CcTarget, u8)> = varied.diff(&before).map(|(t, cc, _)| (t, cc)).collect();
        assert!(moved.len() > 8, "{moved:?}");
        assert!(moved.iter().all(|&(t, cc)| t != LEFT && !(t == CENTER && (45..=48).contains(&cc))), "{moved:?}");
        assert!(!r.call("undo_or_redo", json!({"direction": "undo"})).await.0);
        assert!(r.s.engine().live_patch().same_sound(&before), "one step");
        for bad in [json!({"keep": ["left wobble"]}), json!({"vary": 1.5}), json!({"let_go": ["everything"]})] {
            let (refused, said) = r.call("keep", bad.clone()).await;
            assert!(refused && said.as_str().unwrap().contains("Nothing was changed"), "{bad}: {said}");
        }
        assert_eq!(r.call("keep", json!({})).await.1["now"]["kept"], json!(["LEFT", "CENTER envelope"]), "still kept");
    }
}
