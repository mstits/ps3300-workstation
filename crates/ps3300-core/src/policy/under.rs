//! What lies under a run: each control as the sound has it, whatever a policy of the run has written
//! over it. A gesture moves around that, and a swap gives it back.
//!
//! - A control the run writes: where it stood before the run's first write to it, with the run's
//!   setup on. One that is no longer where the run left it was moved by somebody else, and is the
//!   sound's own from there.
//! - A volume: as it is set (`run_mixer`), or as the policy's own setup asked for it, until somebody
//!   sets it, an undo brings one back, a sound is loaded or a policy with another setup takes over.
//!   The volume the run reads back is its own last ask, and says nothing of the sound.
//! - A policy with another setup takes over: what that setup says, and the rest as before.
//! - A sound loaded in the run: that sound, whole.

use super::*;
use crate::run_mixer::RunSees;

/// A control the run wrote.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Written {
    target: CcTarget,
    cc: u8,
    own: u8,
    /// Where the run left it.
    left: u8,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Under {
    written: Vec<Written>,
    volumes: [u8; 3],
    /// The volumes as set and the count of sounds loaded at the last tick; none before the first, and
    /// for a runner ticked with no state behind it, which reads a volume like any other control.
    seen: Option<([u8; 3], u64)>,
}

impl Under {
    /// Before a tick: what the state says of the volumes as set and of sounds loaded.
    pub(super) fn sees(&mut self, sees: &RunSees) {
        let was = self.seen.replace((sees.set, sees.loaded));
        let loaded = was.is_some_and(|w| w.1 != sees.loaded);
        if loaded {
            self.written.clear();
        }
        for (p, own) in self.volumes.iter_mut().enumerate() {
            match was {
                Some((set, _)) if !loaded && set[p] == sees.set[p] => {}
                // The setup is on by the first tick.
                None if sees.limits[p] == 127 => *own = sees.asked.get(CcTarget::Mixer, mixer::CH_VOLUME[p]),
                _ => *own = sees.set[p],
            }
        }
    }

    /// A swap laid another setup over the sound, and `says` is what it has for a control. That is the
    /// sound's own there from now on, also where it is just what the run had left the control at, which
    /// [`Self::look`] cannot tell from the run's own write. A volume it leaves alone is as it is set.
    pub(super) fn laid_over(&mut self, says: impl Fn(CcTarget, u8) -> Option<u8>) {
        for w in &mut self.written {
            w.own = says(w.target, w.cc).unwrap_or(w.own);
        }
        if let Some((set, _)) = self.seen {
            self.volumes = std::array::from_fn(|p| says(CcTarget::Mixer, mixer::CH_VOLUME[p]).unwrap_or(set[p]));
        }
    }

    /// Before a tick: take in what somebody else moved since the run's last write.
    pub(super) fn look(&mut self, live: &HardwarePatch) {
        for w in &mut self.written {
            let now = live.get(w.target, w.cc);
            if now != w.left {
                (w.own, w.left) = (now, now);
            }
        }
    }

    /// After a tick: the run makes these writes on `live`.
    pub(super) fn note(&mut self, live: &HardwarePatch, writes: &[Write]) {
        for &Write { target, cc, value } in writes {
            match self.written.iter_mut().find(|w| (w.target, w.cc) == (target, cc)) {
                Some(w) => w.left = value,
                None => self.written.push(Written { target, cc, own: live.get(target, cc), left: value }),
            }
        }
    }

    /// `cc` of `target` as the sound has it. A volume set by hand is the most the run's mixer lets
    /// the panel reach, so a run asks there for a full one.
    pub(super) fn own(&self, live: &HardwarePatch, by_hand: [u8; 3], target: CcTarget, cc: u8) -> u8 {
        let volume = mixer::CH_VOLUME.iter().position(|&v| (CcTarget::Mixer, v) == (target, cc));
        match volume {
            Some(p) if by_hand[p] < 127 => 127,
            Some(p) if self.seen.is_some() => self.volumes[p],
            _ => self.written.iter().find(|w| (w.target, w.cc) == (target, cc)).map_or_else(|| live.get(target, cc), |w| w.own),
        }
    }
}

#[cfg(test)]
mod tests;
