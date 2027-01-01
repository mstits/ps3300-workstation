//! Cancellation boundary for a single, non-renewable window pair.
//!
//! No public start path. The existing sustain, timed send and trim APIs do
//! not carry this ownership. Never lower this command to any of those APIs.
//! In particular, connect release and worker exit can drain raw bytes without
//! taking another command. Keep the pair intact or refuse it instead.

use super::*;
use ps3300_core::cc::{NOTE_MAX, NOTE_MIN, PANEL_CHANNELS};

pub(super) enum Source<'a> {
    Ordinary,
    Strike(&'a Engine, &'a Pair),
    Release,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum End {
    Silent,
    Released,
    Unconfirmed,
}

/// The window owns this, including during asynchronous setup. A guard can
/// retain a clone of the cancellation flag without keeping the owner alive.
/// Cancellation requests never wait on a port. Only an explicit End from
/// the worker confirms retirement. A closed channel is not a successful stop.
pub(super) struct Owner {
    pub(super) cancel: Arc<AtomicBool>,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) done: Receiver<End>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// Sole, non-cloneable authority to strike this pair. The original channels
/// are retained for release. No gesture, patch change, lease or global reset.
pub(super) struct Pair {
    epoch: u64,
    cancel: Arc<AtomicBool>,
    done: Sender<End>,
    until: Instant,
    keys: [(u8, u8); 2],
    pub(super) sent: usize,
}

impl Engine {
    pub(super) fn invalidate_pulse(&self) {
        self.pulse_epoch.fetch_add(1, Ordering::SeqCst);
    }

    // Deliberately private until input identity, guard lifetime and exclusive
    // note/trim ownership can be admitted together. Capture before setup.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn prepare_pair(&self, now: Instant, notes: [(u8, u8); 2]) -> Option<(Owner, Command)> {
        let epoch = self.pulse_epoch.load(Ordering::SeqCst);
        if self.read(|s| s.run_going()) || notes[0].0 == notes[1].0 || notes.iter().any(|&(panel, key)| panel > 2 || !(NOTE_MIN..=NOTE_MAX).contains(&key)) {
            return None;
        }
        let (done, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let pair = Pair {
            epoch,
            cancel: cancel.clone(),
            done,
            until: now + Duration::from_millis(MAX_HOLD_MS),
            keys: notes.map(|(panel, key)| (PANEL_CHANNELS[usize::from(panel)], key)),
            sent: 0,
        };
        Some((Owner { cancel, done: rx }, Command::Pulse(pair)))
    }
}

impl Pair {
    pub(super) fn live(&self, engine: &Engine, now: Instant) -> bool {
        now < self.until && self.epoch == engine.pulse_epoch.load(Ordering::SeqCst) && !self.cancel.load(Ordering::SeqCst)
    }

    pub(super) fn overlaps(&self, bytes: &[u8]) -> bool {
        is_note_message(bytes) && self.keys.contains(&(bytes[0] & 15, bytes[1]))
    }
}

impl Worker {
    fn pair_ready(&self, engine: &Engine) -> bool {
        if engine.read(|s| s.run_going())
            || !self.linked()
            || !self.config.layout.multi_channel
            || self.probe.is_some()
            || self.notes_held.is_some()
            || !self.notes_released.is_empty()
            || !self.outbox.is_empty()
            || self.retune_waits
            || self.fine.is_some()
            || engine.program_change_pending().is_some()
            || self.runner.is_some()
            || self.sequence.is_some()
            || self.armed.is_some()
            || !self.audition_offs.is_empty()
            || !self.sustain_offs.is_empty()
            || !self.deferred_notes.is_empty()
            || !self.note_queue.is_empty()
        {
            return false;
        }
        let st = engine.status.read().unwrap_or_else(|e| e.into_inner());
        st.mode_detected
            && st.layout == self.config.layout
            && matches!(st.connection, ConnectionStatus::Connected { .. })
            && st.keyboard_notes_seen.held.is_empty()
    }

    pub(super) fn accept_pulse(&mut self, engine: &Engine, pair: Pair) {
        if self.pulse.is_some() || !self.pair_ready(engine) || !pair.live(engine, self.clock.now()) {
            let _ = pair.done.send(End::Silent);
        } else {
            self.pulse = Some(pair);
        }
    }

    pub(super) fn cancel_pulse(&mut self, engine: &Engine) {
        engine.invalidate_pulse();
        self.finish_pulse(false);
    }

    pub(super) fn reap_pulse(&mut self, engine: &Engine) {
        if self.pulse.as_ref().is_some_and(|p| !self.linked() || !p.live(engine, self.clock.now())) {
            self.finish_pulse(false);
        }
    }

    /// Only a grid tick can strike, after commands, scan, incoming edits and
    /// the ordinary sends. No strike from a deadline wake or shutdown flush.
    pub(super) fn pulse_step(&mut self, engine: &Engine) {
        let Some(mut pair) = self.pulse.take() else { return };
        if !self.pair_ready(engine) || !pair.live(engine, self.clock.now()) {
            self.retire(pair, false);
            return;
        }
        if pair.sent == 0 {
            if self.notes_spent + 2 > MAX_NOTE_MESSAGES_PER_TICK {
                self.retire(pair, false);
                return;
            }
            for (channel, key) in pair.keys {
                // Last validity check inside wire_checked commits ONE send.
                // Cancellation after that point can race this hand-off, never
                // its successor. Retirement waits for the hand-off to return.
                match self.wire_checked(&messages::note_on(channel, key, 64), Source::Strike(engine, &pair)) {
                    Some(Outcome::Accepted | Outcome::Demo) => {
                        pair.sent += 1;
                        self.notes_spent += 1;
                    }
                    other => {
                        self.retire(pair, other.is_some());
                        return;
                    }
                }
            }
        }
        if pair.live(engine, self.clock.now()) {
            self.pulse = Some(pair);
        } else {
            self.retire(pair, false);
        }
    }

    pub(super) fn finish_pulse(&mut self, link_lost: bool) {
        if let Some(pair) = self.pulse.take() {
            self.retire(pair, link_lost);
        }
    }

    fn retire(&mut self, pair: Pair, link_lost: bool) {
        let mut end = if link_lost { End::Unconfirmed } else { End::Silent };
        if pair.sent > 0 {
            end = End::Unconfirmed;
            if !link_lost && self.linked() {
                end = End::Released;
                // Safety releases bypass spacing. Never defer them to a
                // replacement port or a later owner's use of this key.
                for &(ch, key) in &pair.keys[..pair.sent] {
                    if !matches!(self.wire_checked(&messages::note_off(ch, key), Source::Release), Some(Outcome::Accepted | Outcome::Demo)) {
                        end = End::Unconfirmed;
                    }
                }
            }
        }
        // Completion linearizes here: no ticket in the worker or any byte
        // queue can still strike, and all attempted offs have returned.
        let _ = pair.done.send(end);
    }
}
