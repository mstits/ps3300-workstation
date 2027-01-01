//! An agent's writes and starts beside the person at the window.
//!
//! The control the person moved last in the window is theirs for [`HAND_HOLD`], and one they keep as
//! it is (`ps3300_core::keep`) is theirs until they let it go. A write that would move it moves
//! everything else and leaves it ([`Ps3300McpServer::edit`]), and the call's answer names it under
//! kept_by_hand. A call that needs the control for as long as it runs (a gesture, a MIDI file that
//! moves it, a search over it) is refused instead, before anything plays. Two differ: a run, a
//! gesture on the CC grid and a MIDI file leave a kept control at every tick, so for one of those
//! they play and name it ([`Ps3300McpServer::runs_free`]).
//!
//! What an agent's write did move is noted, so that the person can take that back alone.
//!
//! Every sound an agent starts goes through [`Ps3300McpServer::start_playback`] or
//! [`Ps3300McpServer::strike`], and its jobs and takes are registered as its work, so a touch in
//! the window knows whose they are.

use std::time::{Duration, Instant};

use ps3300_core::cc::panel;
use ps3300_core::hands::{HAND_HOLD, HandOn, HeldBack, Hold};
use ps3300_core::hardware::{CcTarget, HardwarePatch};
use ps3300_core::keep::{TakenBack, said};
use ps3300_core::semantic::{PartialSemanticPatch, SemanticPatch};
use ps3300_core::state::SynthEngineState;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};

use crate::jobs::JobFuture;
use crate::server::Ps3300McpServer;

/// What a call did not get because of the person's hand, until its answer says so.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    /// By name, as `panel_1.cutoff`.
    controls: Vec<String>,
    /// Whether one of them was moved in the window, whose hold runs out.
    moved: bool,
    /// Why the others are the person's, as [`said`] has it.
    longer: Vec<String>,
    /// The speaker saver's, of the patch with the person's values in it.
    warnings: Vec<String>,
}

impl Kept {
    /// `pins` are what the person keeps now.
    fn add(&mut self, held: &HeldBack, pins: &[ps3300_core::keep::Pin]) {
        let (moved, longer): (Vec<HandOn>, Vec<HandOn>) = held.controls.iter().partition(|h| h.by == Hold::Moved);
        self.moved |= !moved.is_empty();
        add_new(&mut self.controls, held.controls.iter().map(HandOn::name));
        add_new(&mut self.longer, (!longer.is_empty()).then(|| said(&longer, pins)));
        add_new(&mut self.warnings, held.warnings.iter().cloned());
    }

    /// `verb` and why, with `moved` for what was moved in the window.
    fn why(&self, verb: &str, moved: &str) -> String {
        let moved = self.moved.then(|| moved.to_string());
        format!("{verb}: {}", moved.into_iter().chain(self.longer.iter().cloned()).collect::<Vec<_>>().join("; "))
    }

    /// Into the answer `v`: the controls under kept_by_hand with `why`, the warnings among its
    /// safety_warnings.
    fn put(self, v: &mut Value, why: &str) {
        if !self.controls.is_empty() {
            v["kept_by_hand"] = json!({ "controls": self.controls, "why": why });
        }
        if !self.warnings.is_empty() {
            let mut said: Vec<String> = serde_json::from_value(v["safety_warnings"].take()).unwrap_or_default();
            add_new(&mut said, self.warnings);
            v["safety_warnings"] = json!(said);
        }
    }
}

/// What an agent's write with no undo step of its own is called: the step a search or a sweep
/// opened, which each of its candidates goes on under, or else the tool.
fn change_name(s: &SynthEngineState) -> String {
    let open = s.history.recent_labels(1).pop().filter(|step| ["Search: ", "Explore: "].iter().any(|job| step.starts_with(job)));
    open.unwrap_or_else(|| s.assistant_banner.last_tool.clone())
}

/// Lay the setup of a run on `s` with `edit`. One the person started, `theirs`, leaves what they
/// keep: a knob they moved a moment before is a part of the sound they started it on. An agent's
/// leaves that too, while it is theirs.
pub(crate) fn beside_hands_of_a_run<R>(theirs: bool, s: &mut SynthEngineState, edit: impl FnOnce(&mut SynthEngineState) -> R) -> (R, HeldBack) {
    if theirs { s.around_kept(edit) } else { s.around_hands(Instant::now(), edit) }
}

/// The controls that [`beside_hands_of_a_run`] leaves in `s` as it is now.
pub(crate) fn left_by_a_run(theirs: bool, s: &SynthEngineState) -> Vec<HandOn> {
    if theirs { s.hands.kept() } else { s.hands.on(Instant::now()) }
}

fn add_new(to: &mut Vec<String>, more: impl IntoIterator<Item = String>) {
    for one in more {
        if !to.contains(&one) {
            to.push(one);
        }
    }
}

impl Ps3300McpServer {
    /// `held` in one line, a pin by its name.
    fn said(&self, held: &[HandOn]) -> String {
        self.engine().read(|s| said(held, s.hands.pins()))
    }

    /// Change the live sound for this session. An agent's change leaves every control under the
    /// person's hand as it is.
    pub(crate) fn edit<R>(&self, edit: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        let under_run = self.engine().patch_under_run();
        let (done, held) = self.engine().write(|s| self.beside_hands_yours_first(s, under_run, edit));
        self.held_back(&held);
        done
    }

    /// [`Self::beside_hands`] on the live sound itself. The sound from before an assistant's first
    /// change is kept, so the person can go back to it (`crate::operations`). `under_run` is what
    /// `Engine::patch_under_run` read just before the write: it cannot be read inside one.
    pub(crate) fn beside_hands_yours_first<R>(&self, s: &mut SynthEngineState, under_run: HardwarePatch, edit: impl FnOnce(&mut SynthEngineState) -> R) -> (R, HeldBack) {
        if self.principal().is_window() { self.beside_hands(s, edit) } else { self.yours_first(s, under_run, |s| self.beside_hands(s, edit)) }
    }

    /// [`Self::edit`] inside a write already open. Give what it left alone to
    /// [`Self::held_back`] once the write is over.
    pub(crate) fn beside_hands<R>(&self, s: &mut SynthEngineState, edit: impl FnOnce(&mut SynthEngineState) -> R) -> (R, HeldBack) {
        if self.principal().is_window() {
            return (edit(s), HeldBack::default());
        }
        let name = change_name(s);
        s.by_assistant(&name, |s| s.around_hands(Instant::now(), edit))
    }

    /// [`Self::edit`] for a job of this session's that puts back what it moved. It goes past what
    /// the person came to keep while the job ran and leaves what they moved themselves
    /// ([`SynthEngineState::around_moved`]).
    pub(crate) fn edit_back<R>(&self, edit: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        if self.principal().is_window() {
            return self.engine().write(edit);
        }
        let (done, held) = self.engine().write(|s| s.assistant_puts_back(|s| s.around_moved(Instant::now(), edit)));
        self.held_back(&held);
        done
    }

    /// The controls that `patch` would move and that are the person's by now, with why, in one line.
    /// A search or a sweep sets one patch after another: with one of these in the next, what would
    /// play is not what it asked for.
    pub(crate) fn theirs_by_now(&self, patch: &PartialSemanticPatch) -> Option<String> {
        if self.principal().is_window() {
            return None;
        }
        let (held, live) = self.engine().read(|s| (s.hands.on(Instant::now()), s.own_patch()));
        // Both ways through the knobs' units, so a switch that stands between two of its places
        // does not count as asked for.
        let (now, mut stands, mut asked) = (SemanticPatch::from_hardware(&live), live.clone(), live);
        now.write_into(&mut stands);
        now.applied(patch).write_into(&mut asked);
        let theirs: Vec<HandOn> = held.into_iter().filter(|h| stands.get(h.target, h.cc) != asked.get(h.target, h.cc)).collect();
        (!theirs.is_empty()).then(|| self.said(&theirs))
    }

    /// Refuse to score `patch` once [`Self::theirs_by_now`] finds a control of it. Asked before a
    /// take, and after it for a knob turned while it played.
    pub(crate) fn still_plays(&self, patch: &PartialSemanticPatch) -> Result<(), String> {
        let Some(theirs) = self.theirs_by_now(patch) else { return Ok(()) };
        tracing::warn!("{} stopped its search or sweep, which moves {theirs}", self.session_label());
        Err(format!("it moves {theirs}, so what plays is not the sound it would score. Start again without that control, or once it is free"))
    }

    /// [`Self::edit`] for an undo or a redo. It brings back what was there, so it is no change of
    /// the assistant's own: noted as one, undoing the assistant's change would make it again. The
    /// person can still go back to the sound they had before it.
    pub(crate) fn step_edit<R>(&self, step: impl FnOnce(&mut SynthEngineState) -> R) -> R {
        let window = self.principal().is_window();
        let under_run = self.engine().patch_under_run();
        let (done, held) = self.engine().write(|s| {
            if window { (step(s), HeldBack::default()) } else { self.yours_first(s, under_run, |s| s.around_hands(Instant::now(), step)) }
        });
        self.held_back(&held);
        done
    }

    /// [`Self::beside_hands`] for the setup of a run, which leaves what the person keeps also when
    /// they started it themselves in the window.
    pub(crate) fn beside_hands_in_a_run<R>(&self, s: &mut SynthEngineState, edit: impl FnOnce(&mut SynthEngineState) -> R) -> (R, HeldBack) {
        beside_hands_of_a_run(self.principal().is_window(), s, edit)
    }

    /// The controls that [`Self::beside_hands_in_a_run`] leaves in `s` as it is now.
    pub(crate) fn left_to_them(&self, s: &SynthEngineState) -> Vec<HandOn> {
        left_by_a_run(self.principal().is_window(), s)
    }

    /// Take back the newest change of the assistant's that still stands, and nothing else.
    /// `None` with nothing of it left.
    pub(crate) fn undo_assistant(&self) -> Option<TakenBack> {
        let back = self.step_edit(|s| self.change_desk().undo_assistants(s));
        let done = back.as_ref()?;
        tracing::info!("{} undid the assistant's change \"{}\": {} controls put back", self.session_label(), done.label, done.put_back.len());
        back
    }

    /// Keep what a write did not get, and what the speaker saver said of it, for the call's answer.
    pub(crate) fn held_back(&self, held: &HeldBack) {
        if !held.controls.is_empty() {
            tracing::warn!("{} did not move {}", self.session_label(), self.said(&held.controls));
        }
        let pins = self.engine().read(|s| s.hands.pins().to_vec());
        crate::poison::lock(self.kept_by_hand(), "controls kept by hand").add(held, &pins);
    }

    /// `warnings` and the speaker saver's of this call's writes with the person's values in them.
    pub(crate) fn with_kept_warnings(&self, warnings: &[String]) -> Vec<String> {
        let mut said = warnings.to_vec();
        add_new(&mut said, crate::poison::lock(self.kept_by_hand(), "controls kept by hand").warnings.iter().cloned());
        said
    }

    /// `result` with the controls its call left alone named in it, and the speaker saver's words
    /// on what they stand at among its safety_warnings.
    pub(crate) fn name_kept(&self, mut result: CallToolResult) -> CallToolResult {
        let kept = std::mem::take(&mut *crate::poison::lock(self.kept_by_hand(), "controls kept by hand"));
        if kept == Kept::default() {
            return result;
        }
        let why = kept.why(
            "not moved",
            &format!(
                "the person at the workstation moved it in the window, and it is theirs for {} s after its last move. \
                 Set it again after that if it still matters",
                HAND_HOLD.as_secs()
            ),
        );
        let body = result.content.first().and_then(|c| c.as_text()).and_then(|t| serde_json::from_str::<Value>(&t.text).ok());
        match body {
            Some(mut v) if v.is_object() => {
                kept.put(&mut v, &why);
                result.content[0] = ContentBlock::text(serde_json::to_string_pretty(&v).unwrap_or_default());
            }
            _ => {
                if !kept.controls.is_empty() {
                    result.content.push(ContentBlock::text(format!("{}: {why}", kept.controls.join(", "))));
                }
                result.content.extend(kept.warnings.into_iter().map(ContentBlock::text));
            }
        }
        result
    }

    /// `held`, what a trial of a write would not get, put into the trial's answer `v`.
    pub(crate) fn would_keep(&self, v: &mut Value, held: &HeldBack) {
        let mut kept = Kept::default();
        kept.add(held, &self.engine().read(|s| s.hands.pins().to_vec()));
        let left = held.controls.iter().map(|h| h.left).max().unwrap_or_default().as_secs() + 1;
        let why = kept.why(
            "would be left alone",
            &format!(
                "the person at the workstation moved it in the window, and it is theirs for {} s after its last move, {left} s \
                 more here",
                HAND_HOLD.as_secs()
            ),
        );
        kept.put(v, &why);
    }

    /// Refuse `what` when any of `edits`, made one after another, would move a control under the
    /// person's hand.
    pub(crate) fn free_of_hands<F: FnOnce(&mut SynthEngineState)>(&self, what: &str, edits: impl IntoIterator<Item = F>) -> Result<(), String> {
        self.refuse_held(what, self.engine().read(|s| s.hands_in_the_way(Instant::now(), edits)))
    }

    /// [`Self::free_of_hands`] for `patches`, set one after another.
    pub(crate) fn patches_free<'a>(&self, what: &str, patches: impl IntoIterator<Item = &'a PartialSemanticPatch>) -> Result<(), String> {
        self.free_of_hands(what, patches.into_iter().map(|p| |trial: &mut SynthEngineState| drop(trial.apply_semantic("trial", p))))
    }

    /// Refuse `what`, which writes the controls `wants` picks, when one is under the person's hand.
    pub(crate) fn free_controls(&self, what: &str, wants: impl Fn(CcTarget, u8) -> bool) -> Result<(), String> {
        let held = self.engine().read(|s| s.hands.on(Instant::now()));
        self.refuse_held(what, held.into_iter().filter(|h| wants(h.target, h.cc)).collect())
    }

    /// [`Self::free_of_hands`] for a run, a gesture on the CC grid or a MIDI file. Each of its ticks
    /// leaves what the person keeps ([`SynthEngineState::beside_kept`],
    /// [`SynthEngineState::set_run_ccs`]), so that is named for the answer and does not refuse it.
    pub(crate) fn runs_free<F: FnOnce(&mut SynthEngineState)>(&self, what: &str, edits: impl IntoIterator<Item = F>) -> Result<(), String> {
        self.refuse_moved(what, self.engine().read(|s| s.hands_in_the_way(Instant::now(), edits)))
    }

    /// [`Self::free_controls`] for what [`Self::runs_free`] is for.
    pub(crate) fn run_controls(&self, what: &str, wants: impl Fn(CcTarget, u8) -> bool) -> Result<(), String> {
        let held = self.engine().read(|s| s.hands.on(Instant::now()));
        self.refuse_moved(what, held.into_iter().filter(|h| wants(h.target, h.cc)).collect())
    }

    fn refuse_moved(&self, what: &str, held: Vec<HandOn>) -> Result<(), String> {
        let (moved, kept): (Vec<HandOn>, Vec<HandOn>) = held.into_iter().partition(|h| h.by == Hold::Moved);
        self.refuse_held(what, moved)?;
        if !kept.is_empty() && !self.principal().is_window() {
            self.held_back(&HeldBack { controls: kept, warnings: Vec::new() });
        }
        Ok(())
    }

    /// Refuse `what`, which strikes keys, when the note swoop would move a COARSE under the
    /// person's hand on each of them.
    pub(crate) fn swoop_free(&self, what: &str) -> Result<(), String> {
        if self.engine().read(|s| s.note_swoop.is_none()) {
            return Ok(());
        }
        self.free_controls(&format!("the note swoop {what} plays with"), |t, cc| t != CcTarget::Mixer && cc == panel::SG_COARSE)
    }

    /// Refuse `what`, which sets the TEMPERAMENT pots of `panels` together, when one is under the
    /// person's hand.
    pub(crate) fn pots_free(&self, what: &str, panels: &[usize]) -> Result<(), String> {
        self.free_controls(what, |t, cc| panel::TEMPERAMENT.contains(&cc) && panels.iter().any(|&p| t == CcTarget::Panel(p as u8)))
    }

    fn refuse_held(&self, what: &str, held: Vec<HandOn>) -> Result<(), String> {
        // A session without control is told that by admit, which comes next.
        let acting = self.principal();
        if held.is_empty() || acting.is_window() || acting.check().is_err() {
            return Ok(());
        }
        let names = self.said(&held);
        tracing::warn!("{} refused: {what} would move {names}", self.session_label());
        let or_wait = if held.iter().any(|h| h.by == Hold::Moved) { ", or call again when it is free" } else { "" };
        Err(format!("{what} would move {names}. Nothing was played or changed. Leave it out{or_wait}"))
    }

    /// Start a trajectory or a MIDI file through `start` as this session's, so a touch in the
    /// window finds whose it is. Refused when the window took control since the call was let in.
    pub(crate) fn start_playback<R>(&self, start: impl FnOnce() -> R) -> Result<R, String> {
        if self.principal().is_window() {
            return Ok(start());
        }
        self.engine().start_playback_for(&self.claimant(), start).map_err(|why| self.too_late(&why))
    }

    /// Strike keys held for `hold` as this session's ([`Self::start_playback`]).
    pub(crate) fn strike(&self, hold: Duration, strike: impl FnOnce() -> Result<Vec<u8>, String>) -> Result<Vec<u8>, String> {
        if self.principal().is_window() {
            return strike();
        }
        self.engine().strike_for(&self.claimant(), hold, strike).unwrap_or_else(|why| Err(self.too_late(&why)))
    }

    fn too_late(&self, why: &ps3300_midi::Refusal) -> String {
        tracing::warn!("{} played nothing: {why}", self.session_label());
        why.to_string()
    }

    /// `call`, a job of this session, as the session's work until it ends, with what it left alone
    /// named in its result.
    pub(crate) fn as_work(&self, call: JobFuture) -> JobFuture {
        let work = self.engine().begin_work(&self.claimant());
        let this = self.clone();
        Box::pin(async move {
            let _work = work;
            call.await.map(|result| this.name_taken(this.name_kept(result)))
        })
    }

    /// `result`, a job's, with the controls the person turned on the synth while it moved them. Read
    /// before the job's work ends: the worker lets go of them at its next tick after that.
    fn name_taken(&self, mut result: CallToolResult) -> CallToolResult {
        let controls = self.engine().read(|s| s.hands.yielded());
        if controls.is_empty() {
            return result;
        }
        let why = "the person turned it on the synth while this job moved it, so the job left it where they put it from there on";
        let body = result.content.first().and_then(|c| c.as_text()).and_then(|t| serde_json::from_str::<Value>(&t.text).ok());
        match body {
            Some(mut v) if v.is_object() => {
                v["taken_by_hand"] = json!({ "controls": controls, "why": why });
                result.content[0] = ContentBlock::text(serde_json::to_string_pretty(&v).unwrap_or_default());
            }
            _ => result.content.push(ContentBlock::text(format!("{}: {why}", controls.join(", ")))),
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use ps3300_core::cc::mixer;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};

    use super::*;
    use crate::server::Use;

    struct Rig {
        s: Ps3300McpServer,
        dir: PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.s.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// An offline synth, and a MIDI file with one key down for 10 s.
    fn rig(tag: &str) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("hand-hold-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        // 1920 ticks at 96 a beat and 120 BPM.
        let track = [0, 0x90, 60, 100, 0x8F, 0, 0x80, 60, 0, 0, 0xFF, 0x2F, 0];
        let mut midi = b"MThd\0\0\0\x06\0\0\0\x01\0\x60MTrk".to_vec();
        midi.extend((track.len() as u32).to_be_bytes());
        midi.extend(track);
        std::fs::write(dir.join("long.mid"), midi).unwrap();
        ps3300_audio::wav::write_mono(&dir.join("reference.wav"), &[0.0; 800], 8000).unwrap();
        let engine: Arc<Engine> = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        // Give just this test client access to its generated MIDI file, so a folder
        // refusal cannot mask the independent hands-on control check.
        let hub = Arc::new(ps3300_audio::AudioHub::new());
        hub.set_agent_input_from_window(Some(&dir)).unwrap();
        Rig { s: Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.clone()), hub), dir }
    }

    /// The person moves a control in the window to `value`, `ago` before now.
    fn moved(s: &Ps3300McpServer, target: CcTarget, cc: u8, value: u8, ago: Duration) {
        s.engine().write(|st| {
            st.hands.touched(target, cc, Instant::now().checked_sub(ago).unwrap());
            st.set_cc_live(target, cc, value);
        });
    }

    /// `name` called by an MCP client over an in-process pipe, as an agent calls it: whether it was
    /// refused, and what it said.
    async fn call(s: &Ps3300McpServer, name: &str, args: Value) -> (bool, String) {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParams;
        let (server_end, client_end) = tokio::io::duplex(1 << 16);
        let served = s.clone();
        tokio::spawn(async move {
            if let Ok(r) = served.serve(server_end).await {
                let _ = r.waiting().await;
            }
        });
        let client = ().serve(client_end).await.unwrap();
        let r = client.call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(args.as_object().cloned().unwrap_or_default())).await;
        let _ = client.cancel().await;
        let r = r.unwrap_or_else(|e| panic!("{name}: {e}"));
        (r.is_error == Some(true), r.content[0].as_text().unwrap().text.clone())
    }

    const LEFT: CcTarget = CcTarget::Panel(0);

    /// An agent's edit, preset, undo and XY morph leave the cutoff the person moved in the window,
    /// move the same knob on the other panels and every other knob, and name it in the answer and
    /// the log. Once the hold is over the knob is open again.
    #[tokio::test]
    async fn an_agent_s_write_leaves_the_held_control_and_names_it() {
        let r = rig("edit");
        let live = |t, cc| r.s.engine().live_patch().get(t, cc);
        moved(&r.s, LEFT, panel::DLPF_CUTOFF, 90, Duration::ZERO);
        let edit = json!({"patch_name": "Dark", "patch": {"all_panels": {"cutoff": 0.1, "reso_1": 0.7}}});
        let (lines, guard) = crate::test_log::capture();
        let (refused, said) = call(&r.s, "apply_semantic_patch", edit.clone()).await;
        assert!(!refused, "{said}");
        assert_eq!(live(LEFT, panel::DLPF_CUTOFF), 90, "the person's knob");
        assert!(live(CcTarget::Panel(1), panel::DLPF_CUTOFF) < 20, "the same knob on CENTER is open");
        assert!(live(LEFT, panel::RESO_1) > 60, "LEFT's other knobs are open");
        let v: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(v["kept_by_hand"]["controls"], json!(["panel_1.cutoff"]), "{said}");
        assert!(v["kept_by_hand"]["why"].as_str().unwrap().contains("10 s"), "{said}");
        assert_eq!(lines.with(&["WARN", "did not move panel_1.cutoff"]).len(), 1);
        drop(guard);

        for (tool, args) in [("undo_or_redo", json!({"direction": "undo"})), ("morph_xy", json!({"x": 0.3, "y": 0.6}))] {
            let (refused, said) = call(&r.s, tool, args).await;
            assert!(!refused && live(LEFT, panel::DLPF_CUTOFF) == 90, "{tool}: {said}");
        }
        let window = r.s.window_session();
        window.edit(|s| s.set_cc_live(LEFT, panel::DLPF_CUTOFF, 91));
        assert_eq!(live(LEFT, panel::DLPF_CUTOFF), 91, "the window's own tools are the person's");

        moved(&r.s, LEFT, panel::DLPF_CUTOFF, 90, HAND_HOLD);
        let (_, said) = call(&r.s, "apply_semantic_patch", edit).await;
        assert!(live(LEFT, panel::DLPF_CUTOFF) < 20 && !said.contains("kept_by_hand"), "{said}");
    }

    /// What a search writes is called by the step it opened, in the window and in the undo, not by
    /// the tool that marks each take. On a step of the player's own it is the tool's.
    #[tokio::test]
    async fn a_searchs_change_goes_by_its_step() {
        let r = rig("named");
        let change = |step: &str, cutoff: f32| {
            r.s.engine().write(|s| {
                s.begin_gesture(step);
                s.assistant_banner.last_tool = "measure".into();
            });
            let patch = serde_json::from_value(json!({"panel_1": {"cutoff": cutoff}})).unwrap();
            crate::search_tools::set_candidate(&r.s, &patch);
            r.s.engine().read(|s| s.assistants_change().map(str::to_string))
        };
        assert_eq!(change("Search: bright", 0.1).as_deref(), Some("Search: bright"));
        assert_eq!(change("LEFT CUTOFF", 0.3).as_deref(), Some("measure"));
    }

    /// What would write a held control for as long as it runs is refused by name before anything
    /// plays or changes, with a line in the log; the same call plays when it leaves that control.
    #[tokio::test]
    async fn what_would_go_on_writing_a_held_control_is_refused() {
        let r = rig("refused");
        moved(&r.s, LEFT, panel::DLPF_CUTOFF, 90, Duration::ZERO);
        let sweep = |panel: &str| json!({"trajectory": {"name": "sweep", "duration_ms": 400,
            "keyframes": [{"time_norm": 1.0, "patch_target": {panel: {"cutoff": 0.05}}}]}});
        let file = |field: &str| json!({"path": r.dir.join("long.mid").display().to_string(), "note_automation":
            [{"track": 0, "panel": 1, "at_onset": {field: 0.1}, "after_ms": 100, "min_hold_ms": 200, "delayed": {field: 0.4}}]});
        let rule = |panel: u8| json!({"policy": {"name": "open", "rules": [{"id": "a", "input": "time_s",
            "map": {"kind": "linear", "from": [0.0, 1.0], "to": [0.1, 0.2]}, "target": {"field": "cutoff", "panels": [panel]}}]}, "duration_s": 1.0});
        let search = json!({"params": [{"field": "panel_1.cutoff"}], "compare_gesture": {"reference_wav": "reference.wav", "ref_start_s": 0.0, "ref_end_s": 1.0, "note": {"midi": 60}}});
        let before = r.s.engine().live_patch();
        for (tool, args) in [("play_trajectory", sweep("panel_1")), ("play_midi_file", file("cutoff")), ("run_policy", rule(1)), ("search_patch", search), ("compare_with_stored", json!({"show": "stored"}))] {
            let (lines, guard) = crate::test_log::capture();
            let (refused, said) = call(&r.s, tool, args).await;
            drop(guard);
            assert!(refused && said.contains("would move panel_1.cutoff") && said.contains("Nothing was played or changed"), "{tool}: {said}");
            assert_eq!(lines.with(&["WARN", "refused", "panel_1.cutoff"]).len(), 1, "{tool}");
        }
        let st = r.s.engine().status();
        assert!(st.trajectory.is_none() && st.midi_playback.is_none() && r.s.jobs().running().is_none());
        assert_eq!(r.s.engine().live_patch(), before);
        for (tool, args) in [("play_trajectory", sweep("panel_2")), ("play_midi_file", file("reso_1")), ("run_policy", rule(2))] {
            r.s.engine().stop_and_panic();
            let (refused, said) = call(&r.s, tool, args).await;
            assert!(!refused, "{tool}: {said}");
        }
    }

    /// A run that detunes the panels sets all their pots, whatever its rules write, so one pot under
    /// the person's hand refuses it, on a panel no rule names too. Without the detune it runs.
    #[tokio::test]
    async fn a_policy_that_detunes_the_panels_waits_for_a_held_pot() {
        let r = rig("detune");
        moved(&r.s, LEFT, panel::TEMPERAMENT[3], 90, Duration::ZERO);
        let mut policy = json!({"name": "wide", "rules": [{"id": "a", "input": "time_s",
            "map": {"kind": "linear", "from": [0.0, 1.0], "to": [0.1, 0.2]}, "target": {"field": "cutoff", "panels": [2]}}]});
        let plain = policy.clone();
        policy["panel_detune_cents"] = json!([10.0, 0.0, -10.0]);
        let before = r.s.engine().live_patch();
        let (lines, guard) = crate::test_log::capture();
        let (refused, said) = call(&r.s, "run_policy", json!({"policy": policy, "duration_s": 1.0})).await;
        drop(guard);
        assert!(refused && said.contains("panel detune of policy wide would move panel_1.temperament"), "{said}");
        assert_eq!(lines.with(&["WARN", "refused", "panel_1.temperament"]).len(), 1);
        assert_eq!(r.s.engine().live_patch(), before);
        let (refused, said) = call(&r.s, "run_policy", json!({"policy": plain, "duration_s": 1.0})).await;
        assert!(!refused, "{said}");
    }

    /// The speaker saver still lowers a volume the person holds when an agent's edit makes the panel
    /// hot. The answer names the volume, which is not the one asked for, and has the saver's words
    /// on it, and so has the window's banner.
    #[tokio::test]
    async fn an_answer_says_what_the_speaker_saver_did_to_a_held_volume() {
        let r = rig("saver");
        r.s.engine().write(|s| s.set_cc_live(CcTarget::Mixer, mixer::CH2_ON, 127));
        moved(&r.s, CcTarget::Mixer, mixer::CH2_VOLUME, 127, Duration::ZERO);
        let hot = json!({"patch_name": "Hot", "patch": {"panel_2": {"peak": 0.95, "reso_intensity": 0.95}, "mixer": {"ch2_volume": 0.15}}});
        let (refused, said) = call(&r.s, "apply_semantic_patch", hot).await;
        assert!(!refused, "{said}");
        assert_eq!(r.s.engine().live_patch().get(CcTarget::Mixer, mixer::CH2_VOLUME), 100, "the saver's cap");
        let v: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(v["kept_by_hand"]["controls"], json!(["mixer.ch2_volume"]), "{said}");
        let about_it = |list: &[String]| list.iter().filter(|w| w.contains("CH 2 volume")).count();
        assert_eq!(about_it(&serde_json::from_value::<Vec<String>>(v["safety_warnings"].clone()).unwrap()), 1, "{said}");
        assert_eq!(about_it(&r.s.engine().read(|s| s.assistant_banner.safety_warnings.clone())), 1);
    }

    /// A dry run leaves the held control alone as the call does, sends nothing for it and names it.
    #[tokio::test]
    async fn a_dry_run_leaves_the_held_control_out_too() {
        let r = rig("dry");
        moved(&r.s, LEFT, panel::DLPF_CUTOFF, 90, Duration::ZERO);
        let before = r.s.engine().live_patch();
        let mut edit = json!({"patch_name": "Dark", "dry_run": true, "patch": {"all_panels": {"cutoff": 0.1}}});
        let (refused, said) = call(&r.s, "apply_semantic_patch", edit.clone()).await;
        let dry: Value = serde_json::from_str(&said).unwrap();
        assert!(!refused && dry["would_send"].as_array().unwrap().len() == 2, "CENTER and RIGHT: {said}");
        assert_eq!(dry["kept_by_hand"]["controls"], json!(["panel_1.cutoff"]), "{said}");
        assert!(dry["kept_by_hand"]["why"].as_str().unwrap().starts_with("would be left alone"), "{said}");
        assert_eq!(r.s.engine().live_patch(), before);
        edit["dry_run"] = json!(false);
        let real: Value = serde_json::from_str(&call(&r.s, "apply_semantic_patch", edit).await.1).unwrap();
        assert_eq!(real["kept_by_hand"]["controls"], dry["kept_by_hand"]["controls"]);
    }

    /// With the note swoop on, a chord moves COARSE on every key, so it waits for a COARSE under
    /// the person's hand; a mixer volume under it stops no chord.
    #[tokio::test]
    async fn a_swooping_chord_waits_for_a_held_coarse() {
        let r = rig("swoop");
        r.s.engine().write(|s| s.note_swoop = Some(ps3300_core::trajectory::NoteSwoop { semitones: 5.0, time_ms: 100, easing: Default::default() }));
        let chord = json!({"midi_notes": [60]});
        moved(&r.s, CcTarget::Mixer, mixer::CH1_VOLUME, 80, Duration::ZERO);
        assert!(!call(&r.s, "audition_chord", chord.clone()).await.0);
        moved(&r.s, LEFT, panel::SG_COARSE, 70, Duration::ZERO);
        let (refused, said) = call(&r.s, "audition_chord", chord).await;
        assert!(refused && said.contains("panel_1.coarse"), "{said}");
    }

    /// A MIDI file an agent played through its tool goes on past a touch when it only plays notes
    /// and stops when it moves a knob, with control given back in between. Afterwards the agent
    /// asks again and may change what the person is not holding.
    #[tokio::test]
    async fn a_file_of_notes_alone_outlives_a_touch_and_one_that_moves_a_knob_does_not() {
        for automation in [false, true] {
            let r = rig(if automation { "moves" } else { "notes" });
            let mut args = json!({"path": r.dir.join("long.mid").display().to_string()});
            if automation {
                args["note_automation"] = json!([{"track": 0, "panel": 1, "at_onset": {"reso_1": 0.1}, "after_ms": 100, "min_hold_ms": 200, "delayed": {"reso_1": 0.4}}]);
            }
            let (refused, said) = call(&r.s, "play_midi_file", args).await;
            assert!(!refused, "{said}");
            assert!(r.s.engine().status().midi_playback.is_some());
            r.s.release_lease();
            let panics = r.s.engine().panic_count();
            let act = r.s.engine().window_touched("LEFT CUTOFF");
            assert_eq!((act.plays_on, act.stopped.is_some()), (!automation, automation));
            assert_eq!(r.s.engine().status().midi_playback.is_some(), !automation);
            assert_eq!(r.s.engine().panic_count() - panics, u64::from(automation));
            moved(&r.s, LEFT, panel::DLPF_CUTOFF, 90, Duration::ZERO);

            let edit = json!({"patch_name": "Dark", "patch": {"panel_1": {"cutoff": 0.1, "reso_1": 0.7}}});
            let (refused, said) = call(&r.s, "apply_semantic_patch", edit.clone()).await;
            assert!(refused && said.contains("LEFT CUTOFF"), "{said}");
            assert!(!call(&r.s, "acquire_control", json!({})).await.0, "no lockout: the agent may ask at once");
            assert!(!call(&r.s, "apply_semantic_patch", edit).await.0);
            let live = r.s.engine().live_patch();
            assert!(live.get(LEFT, panel::DLPF_CUTOFF) == 90 && live.get(LEFT, panel::RESO_1) > 60);
        }
    }

    /// A take an agent was admitted to and a job it launched are its work: a touch ends each with a
    /// panic, control given back or not, and once it is over a touch ends nothing.
    #[tokio::test]
    async fn a_touch_ends_an_agent_s_take_and_its_job() {
        let r = rig("work");
        let e = r.s.engine().clone();
        let touched = || e.window_touched("LEFT CUTOFF").stopped;
        let take = r.s.admit(Use::Record(Duration::from_secs(1))).unwrap();
        r.s.release_lease();
        assert_eq!(touched(), Some("The agent's work"));
        drop(take);
        let job = r.s.as_work(Box::pin(std::future::pending()));
        assert_eq!(touched(), Some("The agent's work"));
        drop(job);
        let job = r.s.as_work(Box::pin(std::future::pending()));
        drop(job);
        assert_eq!(touched(), None);
    }

    /// The tools that move knobs for as long as they run, or the whole sound at once, look for the
    /// person's hand before they take control.
    #[test]
    fn every_tool_that_cannot_leave_one_knob_out_looks_for_the_hand_first() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for (file, name, look) in [
            ("server.rs", "compare_gesture", "self.check_trajectory("),
            ("server.rs", "calibrate_tuning", "self.free_controls("),
            ("server.rs", "play_spectrum", "self.pots_free("),
            ("cord_tools.rs", "start_cords", "self.free_of_hands("),
            ("region_tools.rs", "start_region", "self.patches_free("),
            ("beat_tools.rs", "start_drone", "self.free_controls("),
            ("modulation_tools.rs", "explore_modulation", "self.patches_free("),
            ("policy_tools.rs", "update_policy", "self.policy_free_of_hands("),
            ("policy_tools.rs", "run_policy", "self.run_free_of_hands("),
            ("policy_tools.rs", "replay_voice", "self.run_free_of_hands("),
            ("panel_tools.rs", "program_change", "self.free_controls("),
            ("scene_tools.rs", "scenes", "self.free_controls("),
        ] {
            let text = std::fs::read_to_string(src.join(file)).unwrap();
            let body = text.split(&format!("fn {name}(&self")).nth(1).unwrap_or_else(|| panic!("{file} has no {name}"));
            let takes = [body.find("self.admit("), body.find("take_for_job()")].into_iter().flatten().min().expect(name);
            assert!(body[..takes].contains(look), "{file} {name} takes control before {look}");
        }
    }

    /// Every trajectory, MIDI file and chord a tool starts remembers whose it is. The takes in
    /// `measure.rs`, Check the sound's among them, and the jobs, a held beat among them, are remembered
    /// as work instead.
    #[test]
    fn every_sound_a_tool_starts_is_its_session_s() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut seen = 0;
        for file in std::fs::read_dir(&src).unwrap().map(|f| f.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "rs")) {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&file).unwrap();
            let code = text.split("\n#[cfg(test)]\nmod ").next().unwrap();
            for start in ["engine.play_trajectory", "engine.play_sequence", "engine.audition", "engine.try_audition", "engine().play_", "engine().audition", "engine().try_audition", "engine.sustain", "engine().sustain"] {
                for (at, _) in code.match_indices(start) {
                    let before: String = code[..at].chars().rev().take(700).collect::<Vec<_>>().into_iter().rev().collect();
                    let owned = before.contains("self.start_playback(") || before.contains("self.strike(");
                    seen += usize::from(owned);
                    let work = name == "measure.rs" || name == "beat_tools.rs" && start.ends_with("sustain");
                    assert!(owned || work, "{name}: {}", code[at..].lines().next().unwrap());
                }
            }
        }
        assert!(seen >= 4, "the scan found the starts: {seen}");
    }
}
