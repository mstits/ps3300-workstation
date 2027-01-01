//! A note swoop moves all three COARSE controls by CC, even for a solo note.
//! A CC can only return to 128 of the 1024 positions. Check the published
//! image for the caller and the worker's own copy immediately before use.
//! A batch can be withdrawn through the flush. PANIC, shutdown and a
//! deliberate routing switch release keys and return only owned controls.
//! A new connection discards outstanding starts and the previous glide.
//! Hand or image takeover leaves the affected panel to its new owner.
use super::*;
use crate::operation::Operation;
use ps3300_core::codec::cc_to_ten_bit;

const STRAIGHT: &str = "To play without the glide, use set_note_swoop with 0 semitones.";
const PANELS: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SwoopReview {
    pub(super) spec: NoteSwoop,
    panics: u64,
    route: u64,
    layout: WireLayout,
    loaded: u64,
    coarse: [u8; 3],
    had_image: bool,
}

fn coarse(patch: &HardwarePatch) -> [u8; 3] {
    std::array::from_fn(|p| patch.get(CcTarget::Panel(p as u8), SG_COARSE))
}

fn positions(image: Option<&ProgramImage>, required: bool) -> Result<Option<[u8; 3]>, String> {
    let Some(image) = image else {
        return if required {
            Err(format!("Cannot check LEFT, CENTER and RIGHT COARSE without an edit buffer. {STRAIGHT}"))
        } else {
            Ok(None) // Offline editing, with no instrument to protect.
        };
    };
    let mut cc = [0; 3];
    for (p, name) in PANELS.iter().enumerate() {
        let target = CcTarget::Panel(p as u8);
        let (Some(raw), Some(value)) = (image.ten_bit(target, SG_COARSE), image.cc(target, SG_COARSE)) else {
            return Err(format!("Cannot check {name} COARSE. {STRAIGHT}"));
        };
        let back = cc_to_ten_bit(value);
        if raw != back {
            return Err(format!("{name} COARSE is at 10-bit position {raw}. The glide would return it to {back}. {STRAIGHT}"));
        }
        cc[p] = value;
    }
    Ok(Some(cc))
}

impl Engine {
    pub(super) fn review_swoop(&self) -> Result<Option<SwoopReview>, String> {
        let route = self.route_generation();
        let panics = self.panic_count();
        let Some((spec, loaded, coarse)) = self.read(|s| {
            s.note_swoop.map(|spec| (spec, s.sounds_loaded, coarse(&s.live_patch)))
        }) else {
            return Ok(None);
        };
        let (layout, connected) = {
            let status = self.status.read().unwrap_or_else(|e| e.into_inner());
            (status.layout, status.connection.is_connected())
        };
        if self.program_change_pending().is_some() {
            return Err(format!("Wait for the new program before checking COARSE. {STRAIGHT}"));
        }
        let image = self.image_on_synth();
        positions(image.as_ref(), connected)?;
        Ok(Some(SwoopReview { spec, panics, route, layout, loaded, coarse, had_image: image.is_some() }))
    }
}

impl SwoopReview {
    pub(super) fn check(
        self, engine: &Engine, worker: &Worker, state: &SynthEngineState,
    ) -> Result<Option<[u8; 3]>, String> {
        if self.panics != engine.panic_count() || self.route != engine.route_generation()
            || self.layout != worker.config.layout || self.loaded != state.sounds_loaded
            || Some(self.spec) != state.note_swoop || worker.probe.is_some()
            || engine.program_change_pending().is_some()
        {
            return Err(format!("Playback stopped or the instrument or swoop changed. {STRAIGHT}"));
        }
        let wire = positions(worker.last_dump.as_ref(), self.had_image || worker.linked())?;
        if let Some(hand) = state.hands.on(Instant::now()).iter().find(|h| h.cc == SG_COARSE && h.target != CcTarget::Mixer) {
            return Err(format!("The player took {}. {STRAIGHT}", hand.name()));
        }
        for (p, live) in coarse(&state.live_patch).into_iter().enumerate() {
            // A previous glide can move between admission and a restrike.
            // Only accept movement still accounted for by that glide.
            let ours = worker.swoop.as_ref().is_some_and(|a| {
                a.loaded == self.loaded && a.wrote[p] == Some(live) && a.wire.map(|v| v[p]) == wire.map(|v| v[p])
            });
            if !ours && (live != self.coarse[p] || wire.is_some_and(|v| v[p] != live)) {
                return Err(format!("{} COARSE changed. Check the sound again. {STRAIGHT}", PANELS[p]));
            }
        }
        Ok(wire)
    }
}

/// Notes in a single flush share one pitch move. All its callers must
/// still own the start when that move and the attack leave.
pub(super) struct PendingSwoop {
    review: SwoopReview,
    owners: Vec<Operation>,
}

impl PendingSwoop {
    fn valid(&self, engine: &Engine) -> bool {
        self.review.panics == engine.panic_count() && self.review.route == engine.route_generation()
            && self.owners.iter().all(|op| op.valid(engine))
    }
}

impl Worker {
    // Merely queue the start. A later command, a program reply or a hand
    // edit can still change COARSE in this same worker tick.
    pub(super) fn queue_swoop(&mut self, engine: &Engine, review: SwoopReview, owner: Option<Operation>) -> Result<(), String> {
        engine.read(|s| review.check(engine, self, s))?;
        if self.pending_swoop.as_ref().is_some_and(|old| old.review != review || !old.valid(engine)) {
            tracing::warn!("Withdrawing an earlier note swoop whose setting or owner changed");
            self.withdraw_glide(engine);
            self.pending_swoop = None;
        }
        let batch = self.pending_swoop.get_or_insert_with(|| PendingSwoop { review, owners: Vec::new() });
        batch.owners.extend(owner);
        Ok(())
    }

    fn withdraw_glide(&mut self, engine: &Engine) {
        if self.deferred_notes.is_empty() {
            return;
        }
        self.audition_offs.retain(|&(_, n, p)| {
            !self.deferred_notes.iter().any(|&(key, _, panel)| (key, panel) == (n, p))
        });
        engine.update_status(|s| {
            if s.audition.as_ref().is_some_and(|a| {
                a.notes.iter().all(|n| self.deferred_notes.iter().any(|&(k, _, p)| k == *n && p == a.panel))
            }) {
                s.audition = None;
            }
        });
        self.deferred_notes.clear();
        engine.rejected_starts.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn begin_pending_glide(&mut self, engine: &Engine, now: Instant) -> Option<PendingSwoop> {
        let batch = self.pending_swoop.take()?;
        if self.deferred_notes.is_empty() {
            return None;
        }
        if !batch.valid(engine) {
            tracing::warn!("Audition cancelled before the first COARSE change");
        } else if let Err(why) = self.start_swoop(engine, batch.review, now) {
            tracing::warn!("Audition dropped before the first COARSE change: {why}");
        } else {
            return Some(batch);
        }
        self.withdraw_glide(engine);
        None
    }

    pub(super) fn check_attack(&mut self, engine: &Engine, batch: PendingSwoop) {
        // The scheduler may have run out of budget before COARSE left.
        // Never play a straight attack followed by a late pitch jump.
        let ready = self.swoop.is_some_and(|a| {
            (0..3).all(|p| a.still_ours(self.last_dump.as_ref(), p)
                && a.wire.is_none_or(|wire| a.wrote[p] == Some(wire[p])))
        });
        if !ready {
            tracing::warn!("COARSE did not reach its starting positions. Dropping the pending attack.");
        } else if !batch.valid(engine) {
            tracing::warn!("Audition cancelled while sending COARSE. Dropping the pending attack.");
        } else {
            return;
        }
        self.withdraw_glide(engine);
        self.end_swoop(engine);
    }

    /// Return just the old route's owned pitch controls before switching.
    /// A full flush here could send unrelated edits to the departing port.
    pub(super) fn finish_glide_before_switch(&mut self, engine: &Engine) {
        let Some(active) = self.swoop else { return };
        let owned = engine.read(|s| {
            let live = coarse(&s.live_patch);
            [0, 1, 2].map(|p| {
                active.loaded == s.sounds_loaded && active.wrote[p] == Some(live[p]) && active.still_ours(self.last_dump.as_ref(), p)
                    && active.wire.map_or(live[p], |values| values[p]) != active.base[p]
            })
        });
        self.end_swoop(engine);
        let layout = self.config.layout;
        for (p, changed) in owned.into_iter().enumerate() {
            if changed && engine.read(|s| s.live_patch.get(CcTarget::Panel(p as u8), SG_COARSE)) == active.base[p] {
                let channel = ps3300_core::cc::PANEL_CHANNELS[p];
                self.scheduler.stage(channel, SG_COARSE, active.base[p]);
                if self.scheduler.is_held(channel, SG_COARSE) {
                    continue;
                }
                let wire = layout.encode(messages::control_change(channel, SG_COARSE, active.base[p]));
                self.put_back_this_tick += wire.len();
                for msg in wire {
                    self.send_raw(&msg);
                }
                self.scheduler.mark_sent(channel, SG_COARSE, active.base[p], self.clock.now());
            }
        }
    }
}

impl ActiveSwoop {
    /// A precise edit need not move the displayed knob. Relinquish the
    /// control if the image no longer holds the last value we sent.
    pub(super) fn still_ours(&self, image: Option<&ProgramImage>, p: usize) -> bool {
        match (self.wire, image) {
            (Some(wire), Some(img)) => {
                img.ten_bit(CcTarget::Panel(p as u8), SG_COARSE) == Some(cc_to_ten_bit(wire[p]))
            }
            (None, None) => true,
            _ => false,
        }
    }
}
