//! A gesture in a running policy: what moves its depth, speed and direction, its plan on the sound
//! there is, and how a take's movement is kept for one (`ps3300_core::expression`).
//!
//! A gesture adds no work of its own to a run. It ends as any policy does: at its length, on
//! cancel_job or PANIC, by the level guard, when a trajectory or MIDI file starts and when the window
//! takes control. A lost synth ends one beside a phrase, which holds the run to its connection. An
//! agent's gesture without a phrase goes on. The engine's restore puts back what it moved.
//! Its moves go to the runner through the slot, add up between two ticks, and end with the policy
//! they were made on.

use super::*;
use ps3300_audio::consent::Source;
use ps3300_audio::voice::{FRAME_HOP_S, VoiceAnalysis};
use ps3300_core::expression::{Expression, Heard, Store, Take};

/// Why a move of the gesture is refused by a run that has none.
pub(super) const NO_GESTURE: &str = "this policy has no gesture, so there is none to move. A policy with a gesture section has one";

impl SlotState {
    /// Leave a move of the gesture for the runner's next tick, over any it has not taken yet.
    pub(super) fn move_gesture(&mut self, by: GestureMove) {
        if let Some(waiting) = &mut self.gesture {
            *waiting = waiting.then(&by);
            if self.next.is_none() {
                self.played.gesture_moved(&by);
            }
        }
    }
}

impl Ps3300McpServer {
    /// Where the movements of takes are kept, for the window's list of them.
    pub fn expressions(&self) -> Option<&Store> {
        self.expressions.as_ref()
    }

    /// Move the gesture of the window's run `id`, from its next tick on, as `move_window_phrase` moves
    /// its sentence. Nothing starts again. `Err` for a run that has stopped or has no gesture, and for
    /// a value out of range.
    pub fn move_window_gesture(&self, id: &str, by: GestureMove) -> Result<(), String> {
        by.check()?;
        let slot = self.policies().get(id).ok_or("the window's policy has stopped")?;
        let mut state = lock_slot(&slot);
        if state.ended {
            return Err("the window's policy has stopped".into());
        }
        if state.gesture.is_none() {
            return Err(NO_GESTURE.into());
        }
        state.move_gesture(by);
        Ok(())
    }

    /// `policy`'s plan, with the values its gesture sends on the sound there is now.
    pub(super) fn plan_here(&self, policy: &Policy) -> Value {
        self.with_the_file_left_out(policy, policy.plan_on(&self.engine().read(|s| s.run_view())))
    }

    /// update_policy's answer where its move of the gesture is wrong, or is all there is to do.
    pub(super) fn gesture_moved(&self, id: &str, p: &UpdatePolicyParams) -> Option<Result<CallToolResult, ErrorData>> {
        let by = p.gesture?;
        let refused = |why: String| {
            tracing::warn!(job = %id, "update_policy refused: {why}");
            Some(fail(format!("{why}. The running policy is unchanged")))
        };
        if let Err(e) = by.check() {
            return refused(format!("gesture: {e}"));
        }
        if p.factory.is_some() || p.policy.is_some() {
            return None;
        }
        if p.push.is_some() || p.phrase.is_some() {
            return refused("give gesture by itself, or with a policy".into());
        }
        let Some(slot) = self.policies().get(id) else {
            return refused(format!("no running policy has job id {id}. get_job lists the jobs kept"));
        };
        if lock_slot(&slot).gesture.is_none() {
            return refused(NO_GESTURE.into());
        }
        if let Err(e) = self.admit(Use::Edit) {
            return refused(e.to_string());
        }
        let mut state = lock_slot(&slot);
        if let Some(why) = state.closed() {
            return refused(format!("the policy of job {id} {why}"));
        }
        state.move_gesture(by);
        drop(state);
        Some(ok(json!({
            "job_id": id,
            "gesture": by,
            "note": "The runner takes it at its next tick, within 10 ms, and a new depth is there within 0.15 s. get_job's gesture says where it stands.",
        })))
    }

    /// Keep how a take moved as the expression `name`: what a policy's gesture plays. The take's
    /// sound is not kept, nor what its file is called: every client can read an expression, also one
    /// that may not list the person's takes, and a performance carries it along.
    pub(crate) fn keep_expression(&self, name: &str, take: Source, v: &VoiceAnalysis) -> Result<Value, String> {
        let store = self.expressions.as_ref().ok_or("no folder to keep an expression in is set up")?;
        let made = expression_of(name, kind_of_take(take), v)?;
        let path = store.save_new(&made)?;
        tracing::info!("kept how {} moves as the expression {:?}", made.made_from, made.name);
        Ok(json!({
            "name": made.name,
            "file": path,
            "seconds": made.seconds(),
            "lanes": made.has(),
            "strikes": made.lanes.strikes,
            "decay_s": made.lanes.decay_s,
            "next": { "tool": "run_policy", "policy": { "name": made.name, "gesture": { "expression": made.name } } },
        }))
    }
}

/// What an expression says it was taken from.
fn kind_of_take(take: Source) -> &'static str {
    match take {
        Source::Microphone => "a take from the microphone",
        Source::Synth => "a take of the synth",
        Source::Replay => "a take played back in the app",
        Source::Unclassified => "a recording",
    }
}

/// How the take `v` was read from moves. `made_from` is kept with it, for anyone to read.
pub fn expression_of(name: &str, made_from: &str, v: &VoiceAnalysis) -> Result<Expression, String> {
    let steps: Vec<Heard> = v.frames.iter().map(|f| Heard { level_dbfs: f.level_dbfs, centroid_hz: f.centroid_hz, midi: f.midi }).collect();
    let notes: Vec<(f32, f32)> = v.notes.iter().map(|n| (n.start_s, n.midi)).collect();
    Expression::from_take(name.trim(), made_from, &Take { steps: &steps, step_s: f64::from(FRAME_HOP_S), gate_dbfs: v.gate_dbfs, notes: &notes })
}
