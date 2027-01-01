//! A voice run can finish on the starting CC while losing the low bits of
//! any continuous control. Save only off-grid settings the worker sees
//! under an owned write. Table-based temperament has its own return. The ordinary
//! restore releases notes and restores CCs.
//! At the end of that drain one 41h can repair the lost bits on this connection.
//! No separate job, command or retry. A hand edit wins. An unrelated dump,
//! new sound, run, route, program, PANIC, busy instrument or interrupted drain abandons
//! the repair. Shutdown can complete it only during the existing stop flush.
use super::*;
use std::collections::HashMap;

/// The worker alone publishes this. A job can have ended while its last
/// CCs and note releases are still draining. Never use it to admit a write.
#[derive(Default)]
pub(super) struct Progress {
    pending: AtomicBool,
    skipped: AtomicU64,
}

impl Progress {
    pub(super) fn read(&self) -> (bool, u64) {
        (self.pending.load(Ordering::Acquire), self.skipped.load(Ordering::Relaxed))
    }
}

pub(super) struct Saved {
    ticket: RestoreTicket,
    route: u64,
    program: u64,
    loaded: u64,
    panic: u64,
    // Preserve the original CC alongside the raw value. Centered and unit
    // fields round differently at the boundaries between two CCs.
    before: HashMap<(CcTarget, u8), (u8, u16)>,
    vetoed: bool,
    waits: u8,
    progress: Arc<Progress>,
    complete: bool,
}

impl Drop for Saved {
    fn drop(&mut self) {
        if !self.complete && !self.before.is_empty() {
            self.progress.skipped.fetch_add(1, Ordering::Relaxed);
        }
        self.progress.pending.store(false, Ordering::Release);
    }
}

impl Saved {
    /// An accepted physical turn carries no low bits. A whole-image
    /// return could quantize even a field that the policy never touched.
    pub(super) fn hand_turn(&mut self) {
        if !self.vetoed {
            self.vetoed = true;
            tracing::warn!("skipped the policy's 10-bit return after a physical control moved");
        }
    }

    fn current(&self, engine: &Engine, program: u64, loaded: u64) -> bool {
        self.ticket.0 == engine.restore_tickets.load(Ordering::SeqCst)
            && self.route == engine.route_generation()
            && self.program == program
            && self.loaded == loaded
            && self.panic == engine.panic_count()
    }
}

/// Whether a key is down or a trajectory, a file or an audition sounds.
pub(super) fn others_play(engine: &Engine) -> bool {
    let status = engine.status.read().unwrap_or_else(|e| e.into_inner());
    status.trajectory.is_some()
        || status.midi_playback.is_some()
        // The last audition remains visible as history after its timed
        // release. Guard a newly admitted hold before its command lands.
        // The worker checks actual releases too, even past this time.
        || status.audition.as_ref().is_some_and(|a| now_ms() < a.until_ms)
        || !status.keyboard_notes_seen.held.is_empty()
}

impl Worker {
    /// A channel volume ruled out as an echo by value can still fall inside
    /// the time guard during the restore. Follow the knob as during the run,
    /// but send no 41h over it: its CC doesn't tell us the pot's low bits.
    /// Keep the drain until it ends so later steps of the turn count too.
    pub(super) fn veto_return_for_volume(&mut self, engine: &Engine) -> bool {
        let Some(saved) = &mut self.fine_return else { return false };
        let st = engine.state_read();
        if st.run_going() || !saved.current(engine, self.program_epoch, st.sounds_loaded) {
            return false;
        }
        saved.hand_turn();
        true
    }

    /// Whether anything but a policy's own last notes stands in the way of a 41h that replaces the
    /// whole edit buffer.
    pub(super) fn busy(&self, engine: &Engine, st: &SynthEngineState) -> bool {
        !self.linked()
            || !st.limiter.speaker_saver
            || self.probe.is_some()
            || self.armed.is_some()
            || self.fine.is_some()
            || self.sequence.is_some()
            || self.runner.is_some()
            || self.pulse.is_some()
            || self.dump_in_span
            || self.notes_held.is_some()
            || !self.notes_released.is_empty()
            || !self.note_queue.is_empty()
            || !self.outbox.is_empty()
            || !self.dump_asks.is_empty()
            || !self.late_asks.is_empty()
            || engine.program_change_pending().is_some()
            || engine.slot_write_busy.load(Ordering::SeqCst)
            || !self.audition_offs.is_empty()
            || !self.sustain_offs.is_empty()
            || !self.deferred_notes.is_empty()
            || self.owners.iter().flatten().any(|&owner| owner & !POLICY_OWNERS != 0)
    }

    pub(super) fn discard_fine_return(&mut self, why: &str) {
        if self.fine_return.take().is_some() {
            tracing::warn!(why, "skipped the policy's 10-bit return");
        }
    }

    /// Under the same state and run write locks as the live patch snapshot.
    /// Never seed from a patch converted back to 10 bits.
    pub(super) fn observe_run_fine(&mut self, engine: &Engine, st: &SynthEngineState, runs: &RunWrites, mut reassert: Option<&mut Vec<(u8, u8)>>) {
        if self.fine_return.as_ref().is_some_and(|s| !s.current(engine, self.program_epoch, st.sounds_loaded)) {
            self.discard_fine_return("run or destination changed");
        }
        if !self.linked() || self.fine.is_some() || self.fine_return.as_ref().is_some_and(|s| s.vetoed) {
            return;
        }
        let Some(image) = &self.last_dump else { return };
        let current = engine.restore_tickets.load(Ordering::SeqCst);
        let table = engine.pot_law.table();
        for w in runs.0.iter().filter(|w| !table || !w.is_pot()) {
            let Some(ticket) = w.by else { continue };
            if ticket.0 != current {
                continue;
            }
            let field = (w.target, w.cc);
            let owned = w.set && w.stands_in(&st.live_patch);
            // The normal scheduler already sends changes. If a named pitch
            // is between grid points at this very reading, stage its CC too.
            // Recompute each flush until sent, so a held or budgeted CC
            // never needs an independent command that could outlive the run.
            if let Some(reassert) = reassert.as_mut()
                && owned && self.config.layout.multi_channel
                && (w.cc == ps3300_core::cc::panel::SG_FINE || w.is_pot())
                && w.value == Some(w.under)
                && image.cc(w.target, w.cc) == w.value
                && image.ten_bit(w.target, w.cc).is_some_and(|x| x != sysex::cc_to_10bit(w.under))
            {
                reassert.push((w.target.channel(), w.cc));
            }
            if let Some(saved) = &mut self.fine_return {
                if owned && saved.before.get(&field).is_some_and(|&(cc, _)| cc == w.under) {
                    continue;
                }
                saved.before.remove(&field);
            }
            if !owned {
                continue;
            }
            let Some(x) = image.ten_bit(w.target, w.cc) else { continue };
            if x == sysex::cc_to_10bit(w.under) || image.cc(w.target, w.cc) != Some(w.under) {
                continue;
            }
            let saved = self.fine_return.get_or_insert_with(|| {
                engine.fine_progress.pending.store(true, Ordering::Release);
                Saved {
                    ticket,
                    route: engine.route_generation(),
                    program: self.program_epoch,
                    loaded: st.sounds_loaded,
                    panic: engine.panic_count(),
                    before: HashMap::new(),
                    vetoed: false,
                    waits: 0,
                    progress: engine.fine_progress.clone(),
                    complete: false,
                }
            });
            saved.before.insert(field, (w.under, x));
        }
    }

    pub(super) fn return_fine(&mut self, engine: &Engine) {
        let Some(saved) = self.fine_return.take() else { return };
        if let Err(why) = self.try_return_fine(engine, saved) {
            tracing::warn!(why, "kept the policy's CC restore without a 10-bit return");
        }
    }

    fn try_return_fine(&mut self, engine: &Engine, mut saved: Saved) -> Result<(), String> {
        // A start can be visible here before its command reaches the worker.
        let playback = engine.playback_epoch.load(Ordering::SeqCst);
        if others_play(engine) {
            return Err("another player is using the instrument".into());
        }
        let st = engine.state_read();
        if !saved.current(engine, self.program_epoch, st.sounds_loaded) || st.run_going() {
            return Err("run or destination changed".into());
        }
        if self.busy(engine, &st) {
            return Err("instrument busy or disconnected".into());
        }
        let mut image = self.last_dump.clone().ok_or("no current edit buffer")?;
        if (0..3).any(|i| image.attack_hold(i)) {
            return Err("attack hold in edit buffer".into());
        }
        // The stop may have queued the last policy note-off just after
        // this tick's commands. Allow at most ten ticks for that release
        // and the ordinary CC drain. No other note owner can wait here.
        if self.scheduler.pending() != 0 || self.owners.iter().flatten().any(|&owner| owner != 0) {
            if saved.waits >= 10 {
                return Err("control or note release still pending".into());
            }
            saved.waits += 1;
            self.fine_return = Some(saved);
            return Ok(());
        }
        if saved.vetoed || saved.before.is_empty() {
            return Ok(());
        }
        let mut patch = image.patch();
        if st.live_patch.diff(&patch).next().is_some() {
            return Err("current edit buffer differs from restored patch".into());
        }
        if !st.limiter.enforce(&mut patch).is_empty() {
            return Err("speaker saver would change the edit buffer".into());
        }
        let mut changed = false;
        {
            let runs = engine.run_writes();
            for w in runs.runs_in(&st.live_patch) {
                let Some(&(cc, x)) = saved.before.get(&(w.target, w.cc)) else { continue };
                if w.by.is_none() && w.under == cc && w.value == Some(cc)
                    && image.ten_bit(w.target, w.cc) == Some(sysex::cc_to_10bit(cc)) {
                    changed |= image.set_ten_bit(w.target, w.cc, x);
                }
            }
        }
        if !changed {
            saved.complete = true;
            return Ok(());
        }
        let _slot = engine.try_lock_slot_write().ok_or("program write in progress")?;
        let bytes = sysex::current_dump_image(self.config.layout.global_channel, &image);
        if !saved.current(engine, self.program_epoch, st.sounds_loaded) || playback != engine.playback_epoch.load(Ordering::SeqCst) {
            return Err("connection or run changed before send".into());
        }
        let count = self.taken.0;
        self.wire(&bytes);
        self.sent_at(true, 1, count)?;
        self.dumped(image);
        saved.complete = true;
        tracing::info!("sent the policy's 10-bit return to the current edit buffer");
        Ok(())
    }
}
