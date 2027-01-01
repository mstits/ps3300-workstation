//! The low bits of a sound that was gone back to.
//!
//! A sound goes back by control changes, and each lands on one of 128 steps, while a stored program
//! or a knob set by hand stands anywhere between two. One 41h built on the worker's own copy of the
//! edit buffer puts the missing three bits back, on the controls that already read as they did. What
//! reads otherwise, a panel left alone or a knob moved since, is sent as the synth has it.
//!
//! A dump replaces the whole edit buffer, so it goes only when nothing else plays or writes, by the
//! policy's own rule for its return ([`Worker::busy`]). It does not go either while it would carry
//! a knob turned on the synth: that knob's control change does not tell its low bits, and the dump
//! would round it to a step. The answer says why.
use super::fine_return::others_play;
use super::*;
use ps3300_core::cc::{mixer, panel};

/// Why no low bits were sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoLowBits {
    pub why: String,
    /// It passes by itself within a few ticks, so a caller can ask again.
    pub passes: bool,
}

/// How many controls got their low bits back, or why none did.
pub type LowBits = Result<usize, NoLowBits>;

const WRITING: &str = "a program is being written";

fn not_now(why: &str) -> LowBits {
    Err(NoLowBits { why: why.into(), passes: true })
}

fn no(why: impl Into<String>) -> NoLowBits {
    NoLowBits { why: why.into(), passes: false }
}

impl Engine {
    /// Put the low bits `sound` has back on every control of the edit buffer that reads as it does
    /// there. The receiver gets how many that were (none when they are all there), or why nothing
    /// was sent.
    pub fn return_low_bits(&self, sound: ProgramImage) -> Result<Receiver<LowBits>, String> {
        let (tx, rx) = mpsc::channel();
        self.command(Command::LowBits(Box::new(sound), tx))?;
        Ok(rx)
    }
}

impl Worker {
    pub(super) fn low_bits(&mut self, engine: &Engine, sound: &ProgramImage) -> LowBits {
        if !self.linked() {
            return Err(no("the synth is not connected"));
        }
        if others_play(engine) {
            return Err(no("a key is down or something plays"));
        }
        let st = engine.state_read();
        // Two of the reasons [`Self::busy`] knows do not pass in a few ticks, and have their own words.
        if !st.limiter.speaker_saver {
            return Err(no("the speaker saver is off, and no dump goes without it"));
        }
        if engine.slot_write_busy.load(Ordering::SeqCst) {
            return Err(no(WRITING));
        }
        if st.run_going() || self.fine_return.is_some() {
            return not_now("a run is still ending");
        }
        if self.busy(engine, &st) || self.scheduler.pending() != 0 || self.owners.iter().flatten().any(|&owner| owner != 0) {
            return not_now("controls or notes are still on their way");
        }
        let mut image = self.last_dump.clone().ok_or_else(|| no("the app has no copy of the edit buffer"))?;
        // The one knob a dump cannot round is one the sound puts on a value of its own.
        let own = |f: &Followed| image.cc(f.target, f.cc) == sound.cc(f.target, f.cc) && image.ten_bit(f.target, f.cc) != sound.ten_bit(f.target, f.cc);
        if self.ccs_followed.iter().any(|f| f.knob && f.edit > self.copy_exact_at && !own(f)) {
            return Err(no("a knob was turned on the synth, which tells the app no more than its step"));
        }
        if (0..3).any(|i| image.attack_hold(i)) || st.live_patch.diff(&image.patch()).next().is_some() {
            return not_now("the synth does not have the whole sound yet");
        }
        // Under a measured table the pots have their own way back at 10 bits ([`Engine::write_pots`]).
        let table = engine.pot_law.table();
        let on_mixer = mixer::ALL.into_iter().map(|cc| (CcTarget::Mixer, cc));
        let on_panels = (0..3u8).flat_map(|p| panel::ALL.into_iter().map(move |cc| (CcTarget::Panel(p), cc)));
        let mut back = 0;
        for (target, cc) in on_mixer.chain(on_panels).filter(|(_, cc)| !(table && panel::TEMPERAMENT.contains(cc))) {
            let Some(x) = sound.ten_bit(target, cc) else { continue };
            if image.cc(target, cc) == sound.cc(target, cc) && image.ten_bit(target, cc) != Some(x) {
                back += usize::from(image.set_ten_bit(target, cc, x));
            }
        }
        if back == 0 {
            return Ok(0);
        }
        // Every control reads as it did in the live patch, so the speaker saver has nothing to judge.
        let _slot = engine.try_lock_slot_write().ok_or_else(|| no(WRITING))?;
        let bytes = sysex::current_dump_image(self.config.layout.global_channel, &image);
        let count = self.taken.0;
        self.wire(&bytes);
        self.sent_at(true, 1, count).map_err(no)?;
        self.dumped(image);
        // Before the answer, and not at the tick's end: who went back may read this copy at once, as
        // the sound to go back to the next time.
        engine.publish_fine_on_synth(self.last_dump.as_ref(), self.armed.as_ref().map_or([false; 3], |a| a.held), &mut self.ccs_held, false);
        tracing::info!("sent the low bits of {back} controls to the current edit buffer");
        Ok(back)
    }
}
