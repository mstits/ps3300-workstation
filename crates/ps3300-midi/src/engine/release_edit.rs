//! One guarded edit-buffer message. No retry or deferred send on another connection.
//! The caller checks the result against a separate hardware read before offering a return.
use super::*;
use ps3300_core::cc::{mixer, panel};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ExactDial {
    #[default]
    Attack,
    Decay,
    Sustain,
    Release,
    Intensity,
    R1,
    R2,
    R3,
    Level,
}

impl ExactDial {
    pub fn field(self, i: usize) -> (CcTarget, u8) {
        use ExactDial::*;
        let cc = match self {
            Attack => panel::EM_ATTACK,
            Decay => panel::EM_DECAY,
            Sustain => panel::EM_SUSTAIN,
            Release => panel::EM_RELEASE,
            Intensity => panel::RESO_INT,
            R1 => panel::RESO_1,
            R2 => panel::RESO_2,
            R3 => panel::RESO_3,
            Level => return (CcTarget::Mixer, mixer::CH_VOLUME[i]),
        };
        (CcTarget::Panel(i as u8), cc)
    }

    pub fn read(self, image: &ProgramImage, i: usize) -> u16 {
        let (target, cc) = self.field(i);
        image.ten_bit(target, cc).expect("continuous control")
    }
}

/// Change only the selected continuous fields of an otherwise unchanged edit buffer.
pub struct DialEdit {
    pub dial: ExactDial,
    pub expected: ProgramImage,
    pub values: [Option<u16>; 3],
    pub route: u64,
    pub panic: u64,
    pub revision: u64,
    pub valid_until: Instant,
}

pub(super) struct Verification {
    pub sent: Instant,
    pub reply: Sender<Result<ProgramImage, String>>,
}

impl Engine {
    /// Require an isolated reply without turning a matching check into a patch load.
    pub fn verify_current_image(
        &self,
        route: u64,
    ) -> Result<Receiver<Result<ProgramImage, String>>, String> {
        let (tx, rx) = mpsc::channel();
        self.command(Command::VerifyImage(route, tx))?;
        Ok(rx)
    }

    /// Check the worker's edit buffer on this route without pulling a patch into the editor.
    pub fn verify_probe_image(
        &self,
        route: u64,
    ) -> Result<Receiver<Result<ProgramImage, String>>, String> {
        let (tx, rx) = mpsc::channel();
        self.command(Command::VerifyProbeImage(route, tx))?;
        Ok(rx)
    }

    /// The receipt confirms port handoff only. It does not confirm that the synth kept the dump.
    pub fn send_exact_edit(&self, edit: DialEdit) -> Result<Receiver<SentAt>, String> {
        let (tx, rx) = mpsc::channel();
        self.command(Command::ExactEdit(Box::new(edit), tx))?;
        Ok(rx)
    }
}

impl Worker {
    pub(super) fn verify_image(
        &mut self,
        engine: &Engine,
        route: u64,
        reply: Sender<Result<ProgramImage, String>>,
        passive: bool,
    ) {
        let msg = sysex::current_dump_request(self.config.layout.global_channel);
        let now = self.clock.now();
        self.expire_asks(now);
        if engine.route_generation() != route
            || !self.hardware_linked()
            || self.probe.is_some()
            || engine.program_change_pending().is_some()
            || (passive && (self.last_dump.is_none() || self.scheduler.pending() != 0))
            || !self.dump_asks.is_empty()
            || !self.late_asks.is_empty()
            || !self.outbox.is_empty()
            || self.spacing_due(&msg).is_some_and(|due| due > now)
        {
            let _ = reply.send(Err(
                "Instrument busy or changed. Wait and review again.".into()
            ));
            return;
        }
        self.send_raw(&msg);
        if let Some(ask) = self.dump_asks.front_mut() {
            if passive {
                ask.passive = Some((route, self.config.layout.global_channel));
            }
            self.verification = Some(Verification {
                sent: ask.left,
                reply,
            });
        }
    }

    /// Consume only the oldest request, in the same order as `edit_buffer_reply`. A cord
    /// check never loads a patch or retries a stale read. The program-change path still
    /// handles an older epoch, counting that reply against its outstanding requests.
    pub(super) fn passive_reply(&mut self, engine: &Engine, at: Instant, bytes: &[u8]) -> bool {
        let Some(ask) = self.late_asks.front().or_else(|| self.dump_asks.front()).copied() else {
            return false;
        };
        let Some((route, channel)) = ask.passive else { return false };
        if ask.epoch != self.program_epoch && at.saturating_duration_since(ask.since) < LATE_REPLY_WAIT {
            return false;
        }
        // A reply already waiting at send time, or from a different channel, cannot answer
        // this request. Leave the tag in place to consume the real reply as well.
        let paired = at >= ask.left && bytes[2] & 15 == channel;
        if paired {
            self.next_ask();
        }
        let Some(check) = self.verification.take() else {
            tracing::warn!("Discarded a late cord check reply without loading the edit buffer");
            return true;
        };
        let result = if !paired || ask.left != check.sent || at - ask.left >= crate::mode_probe::REPLY_TIMEOUT
            || ask.edits != self.edits_sent || ask.epoch != self.program_epoch
            || route != engine.route_generation() || self.config.layout.global_channel != channel
            || self.probe.is_some() || engine.program_change_pending().is_some() || !self.linked()
        {
            Err("The edit buffer reply is stale or the MIDI connection changed. Review the sound again.".to_string())
        } else if let Some((None, image)) = sysex::dump_image(bytes)
            && self.last_dump.as_ref() == Some(&image)
        {
            Ok(image)
        } else {
            Err("Edit buffer differs. Check the current sound and save any edits before PULL.".to_string())
        };
        if let Err(why) = &result {
            tracing::warn!("Cord check refused. {why}");
        }
        let _ = check.reply.send(result);
        true
    }

    pub(super) fn exact_edit(&mut self, engine: &Engine, edit: DialEdit) -> SentAt {
        let _guard = engine
            .try_lock_slot_write()
            .ok_or("Program write in progress")?;
        let status = engine.status();
        if !self.hardware_linked()
            || self.probe.is_some()
            || engine.program_change_pending().is_some()
            || self.last_dump.as_ref() != Some(&edit.expected)
            || self.runner.is_some()
            || self.sequence.is_some()
            || self.fine.is_some()
            || self.armed.is_some()
            || self.pulse.is_some()
            || !self.audition_offs.is_empty()
            || !self.sustain_offs.is_empty()
            || self.owners.iter().flatten().any(|&v| v != 0)
            || !status.keyboard_notes_seen.held.is_empty()
            || status.trajectory.is_some()
            || status.midi_playback.is_some()
            || engine.policy_status().is_some()
            || engine.control_status().lease.is_some()
            || self.scheduler.pending() != 0
            || (0..3).any(|i| edit.expected.attack_hold(i))
        {
            return Err(
                "Edit refused. Check the patch and wait for keys and playback to stop.".into(),
            );
        }
        let mut next = edit.expected.clone();
        for (i, value) in edit.values.iter().enumerate() {
            let (target, cc) = edit.dial.field(i);
            if let Some(x) = value
                && (*x > 1023 || !next.set_ten_bit(target, cc, *x))
            {
                return Err("Invalid control value".into());
            }
        }
        let before = edit.expected.patch();
        let after = next.patch();
        let bytes = sysex::current_dump_image(self.config.layout.global_channel, &next);
        let mut st = engine.state_write();
        if next == edit.expected
            || st.run_going()
            || !st.limiter.speaker_saver
            || st.history.revision() != edit.revision
            || st.live_patch.diff(&before).next().is_some()
        {
            return Err("Patch changed or no change requested".into());
        }
        let mut checked = after.clone();
        st.limiter.enforce(&mut checked);
        if checked != after
            || engine.route_generation() != edit.route
            || engine.panic_count() != edit.panic
        {
            return Err("Safety, PANIC or connection changed. Review again.".into());
        }
        if Instant::now() >= edit.valid_until {
            return Err("Edit request expired. Review the current sound.".into());
        }
        let count = self.taken.0;
        self.wire(&bytes);
        let at = self.sent_at(true, 1, count)?;
        self.dumped(next);
        st.edit("Find exact edit", |live| {
            for (target, cc, v) in after.diff(&before) {
                live.set(target, cc, v);
                self.scheduler.mark_sent(target.channel(), cc, v, at);
            }
        });
        drop(st);
        engine.touch();
        tracing::info!(
            "Sent exact edit on route {}. Waiting for hardware readback.",
            edit.route
        );
        Ok(at)
    }
}
