//! The controls that are the person's: no agent's write reaches one of them
//! ([`SynthEngineState::around_hands`]). Every other control is open. A control is theirs when
//!
//! - they moved it last in the window, for [`HAND_HOLD`]. Only a single knob, switch, selector or
//!   pot counts, each on its own panel. A preset load, a macro, Undo and the XY pad move the whole
//!   sound and hold no control back.
//! - they turned it on the synth while an agent's job went on, whether or not the job had moved it
//!   yet, until that job ends ([`Hands::take`]). A knob turned there with no job running holds
//!   nothing.
//! - they said it stays as it is, until they let it go ([`crate::keep`]).

use std::time::{Duration, Instant};

use crate::hardware::CcTarget;
use crate::keep::Pin;
use crate::policy::field_name;
use crate::state::SynthEngineState;

/// How long after its last move a control stays the person's. A starting value, not a measured
/// one: tune it by use.
pub const HAND_HOLD: Duration = Duration::from_secs(10);

/// Why a control is the person's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// They moved it in the window a moment ago.
    Moved,
    /// They turned it on the synth while an agent's job went on.
    Taken,
    /// They keep it as it is.
    Pinned,
}

/// One control the person holds, and for how much longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandOn {
    pub target: CcTarget,
    pub cc: u8,
    /// Zero for one that goes by no clock: only [`Hold::Moved`] runs out.
    pub left: Duration,
    pub by: Hold,
}

impl HandOn {
    /// The control as a patch names it: `panel_2.cutoff`.
    pub fn name(&self) -> String {
        field_name(self.target, self.cc)
    }
}

/// What an agent's write did not get, because of the person's hand.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeldBack {
    /// The held controls that stand at another value than the write asked for: the person's, or a
    /// volume the speaker saver lowered from it.
    pub controls: Vec<HandOn>,
    /// What the speaker saver said of the patch once the person's values were back in it.
    pub warnings: Vec<String>,
}

/// What the person holds.
#[derive(Debug, Clone, Default)]
pub struct Hands {
    /// When they last moved each control in the window.
    moved: Vec<(CcTarget, u8, Instant)>,
    /// What they keep as it is, in the order they said so.
    pins: Vec<Pin>,
    /// What they took on the synth from the job running now.
    taken: Vec<(CcTarget, u8)>,
    /// What that job tried to move and did not get, and whether [`Self::take_news`] told of it.
    tried: Vec<(HandOn, bool)>,
}

impl Hands {
    /// The person moves this control in the window at `now`.
    pub fn touched(&mut self, target: CcTarget, cc: u8, now: Instant) {
        self.moved.retain(|&(t, c, at)| (t, c) != (target, cc) && now.saturating_duration_since(at) < HAND_HOLD);
        self.moved.push((target, cc, now));
    }

    /// The controls that are the person's at `now`, each once.
    pub fn on(&self, now: Instant) -> Vec<HandOn> {
        let mut on = self.kept();
        for &(target, cc, at) in &self.moved {
            let left = HAND_HOLD.saturating_sub(now.saturating_duration_since(at));
            if !left.is_zero() && !self.keeps(target, cc) {
                on.push(HandOn { target, cc, left, by: Hold::Moved });
            }
        }
        on
    }

    /// The controls a running job leaves as they are: the pinned ones and those taken from it. One
    /// just moved in the window is not here. A job starts clear of those, and a move in the window
    /// ends an agent's job.
    pub fn kept(&self) -> Vec<HandOn> {
        let mut kept: Vec<HandOn> = Vec::new();
        let pinned = self.pins.iter().flat_map(|p| p.controls()).map(|c| (c, Hold::Pinned));
        for ((target, cc), by) in pinned.chain(self.taken.iter().map(|&c| (c, Hold::Taken))) {
            if !kept.iter().any(|h| (h.target, h.cc) == (target, cc)) {
                kept.push(HandOn { target, cc, left: Duration::ZERO, by });
            }
        }
        kept
    }

    /// This control as a running job finds it, when it leaves it as it is.
    pub fn held(&self, target: CcTarget, cc: u8) -> Option<HandOn> {
        let taken = || self.taken.contains(&(target, cc)).then_some(Hold::Taken);
        let by = self.pinned(target, cc).then_some(Hold::Pinned).or_else(taken)?;
        Some(HandOn { target, cc, left: Duration::ZERO, by })
    }

    /// Whether a running job leaves this control as it is.
    pub fn keeps(&self, target: CcTarget, cc: u8) -> bool {
        self.held(target, cc).is_some()
    }

    /// Whether the person keeps this control as it is.
    pub fn pinned(&self, target: CcTarget, cc: u8) -> bool {
        self.pins.iter().any(|p| p.covers(target, cc))
    }

    pub fn pins(&self) -> &[Pin] {
        &self.pins
    }

    /// Keep `pin` as it is from here. False when it was kept already.
    pub fn pin(&mut self, pin: Pin) -> bool {
        let new = !self.pins.contains(&pin);
        if new {
            self.pins.push(pin);
        }
        new
    }

    /// Let `pin` go. False when it was not kept; another pin may cover its controls still.
    pub fn let_go(&mut self, pin: Pin) -> bool {
        let before = self.pins.len();
        self.pins.retain(|p| *p != pin);
        self.pins.len() < before
    }

    /// The person turns this control on the synth while a job goes on: it is theirs until
    /// [`Self::job_over`], one they keep too, so that the job's restore leaves it where they put it.
    /// False when they had turned it before.
    pub fn take(&mut self, target: CcTarget, cc: u8) -> bool {
        let new = !self.turned(target, cc);
        if new {
            self.taken.push((target, cc));
        }
        new
    }

    /// Whether the person turned this control on the synth during the job running now.
    pub fn turned(&self, target: CcTarget, cc: u8) -> bool {
        self.taken.contains(&(target, cc))
    }

    /// The controls the person moved themselves: in the window, as of `now`, or on the synth during
    /// the job running now. A job that puts back what it moved leaves these and no others. One that
    /// is only kept is not here: a job never moves what was kept before it, so where one stands off
    /// its start, the job had moved it before they said so.
    pub fn moved_by_them(&self, now: Instant) -> Vec<HandOn> {
        let taken = self.taken.iter().map(|&(target, cc)| HandOn { target, cc, left: Duration::ZERO, by: Hold::Taken });
        let moved = self.moved.iter().filter(|m| !self.turned(m.0, m.1)).filter_map(|&(target, cc, at)| {
            let left = HAND_HOLD.saturating_sub(now.saturating_duration_since(at));
            (!left.is_zero()).then_some(HandOn { target, cc, left, by: Hold::Moved })
        });
        taken.chain(moved).collect()
    }

    /// What the person keeps that the job running now asked to move, each pin once by its name.
    pub fn kept_from_the_job(&self) -> Vec<String> {
        let tried = |p: &Pin| self.tried.iter().any(|(h, _)| h.by == Hold::Pinned && p.covers(h.target, h.cc));
        self.pins.iter().filter(|p| tried(p)).map(|p| p.name()).collect()
    }

    /// The controls taken from the job running now, by name.
    pub fn taken_names(&self) -> Vec<String> {
        self.taken.iter().map(|&(t, cc)| field_name(t, cc)).collect()
    }

    /// What the job running now went on asking for after the person turned it on the synth, by name.
    pub fn yielded(&self) -> Vec<String> {
        self.tried.iter().filter(|(h, _)| h.by == Hold::Taken).map(|(h, _)| h.name()).collect()
    }

    /// No job moves a control any more: what was taken from it is open again.
    pub fn job_over(&mut self) {
        self.taken.clear();
        self.tried.clear();
    }

    /// Whether [`Self::job_over`] has something to do.
    pub fn from_a_job(&self) -> bool {
        !self.taken.is_empty() || !self.tried.is_empty()
    }

    /// The job running now tried to move this control, which it leaves as it is.
    pub(crate) fn job_tried(&mut self, held: HandOn) {
        self.tried_to_move(held, false);
    }

    fn tried_to_move(&mut self, held: HandOn, told: bool) {
        if !self.tried.iter().any(|(h, _)| (h.target, h.cc, h.by) == (held.target, held.cc, held.by)) {
            self.tried.push((held, told));
        }
    }

    /// What the job running now tried to move and did not get, since this was last asked.
    pub fn take_news(&mut self) -> Vec<HandOn> {
        self.tried.iter_mut().filter(|(_, told)| !told).map(|(h, told)| (*told = true, *h).1).collect()
    }
}

impl SynthEngineState {
    /// Run an agent's `edit` and put back each control under the person's hand at `now`. Returns
    /// what `edit` returned and what it did not get. The speaker saver judges the patch again
    /// after that, and it alone may still lower a volume the person set.
    pub fn around_hands<R>(&mut self, now: Instant, edit: impl FnOnce(&mut Self) -> R) -> (R, HeldBack) {
        self.around(self.hands.on(now), edit)
    }

    /// [`Self::around_hands`] for the setup of a run the person started themselves: it leaves what
    /// each of its ticks leaves ([`Hands::kept`]).
    pub fn around_kept<R>(&mut self, edit: impl FnOnce(&mut Self) -> R) -> (R, HeldBack) {
        let (done, back) = self.around(self.hands.kept(), edit);
        // The caller logs these. The window names them with what the ticks leave.
        back.controls.iter().for_each(|&h| self.hands.tried_to_move(h, true));
        (done, back)
    }

    /// [`Self::around_hands`] for a job that puts back what it moved: it leaves only what the person
    /// moved themselves ([`Hands::moved_by_them`]). Keep pressed while the job had a control
    /// somewhere else then costs them nothing.
    pub fn around_moved<R>(&mut self, now: Instant, edit: impl FnOnce(&mut Self) -> R) -> (R, HeldBack) {
        self.around(self.hands.moved_by_them(now), edit)
    }

    fn around<R>(&mut self, held: Vec<HandOn>, edit: impl FnOnce(&mut Self) -> R) -> (R, HeldBack) {
        // Each as the player has it, and where it stands: a policy running now may hold it elsewhere.
        let now = |s: &Self, h: &HandOn| (s.setting(h.target, h.cc), s.stands_at(h.target, h.cc));
        let was: Vec<(HandOn, (u8, u8))> = held.into_iter().map(|h| (h, now(self, &h))).collect();
        let over: Vec<(CcTarget, u8, u8)> =
            was.iter().filter(|(h, _)| self.run_holds(h.target, h.cc)).map(|&(h, (_, sounds))| (h.target, h.cc, sounds)).collect();
        let (loaded, marks) = (self.sounds_loaded, self.by_hand.marks);
        let done = edit(self);
        // Each as the edit left it.
        let asked: Vec<(HandOn, (u8, u8))> = was.iter().map(|&(h, _)| (h, now(self, &h))).collect();
        if was == asked && loaded == self.sounds_loaded {
            was.iter().for_each(|(h, _)| self.mark_again(h.target, h.cc, &marks));
            return (done, HeldBack::default());
        }
        let mut warnings = Vec::new();
        if was != asked {
            warnings = self.set_ccs_live(&was.iter().map(|(h, v)| (h.target, h.cc, v.0)).collect::<Vec<_>>());
            // One the policy held sounds there again, on the sound it was held over.
            if loaded == self.sounds_loaded {
                self.held_again(&over);
            }
            if !warnings.is_empty() {
                self.assistant_banner.safety_warnings.clone_from(&warnings);
            }
        }
        // It is still theirs, on a sound the edit loaded too.
        was.iter().for_each(|(h, _)| self.still_by_hand(h.target, h.cc, &marks));
        let controls = asked.into_iter().filter(|(h, v)| now(self, h) != *v).map(|(h, _)| h).collect();
        (done, HeldBack { controls, warnings })
    }

    /// The controls under the person's hand that any of `edits`, made one after another, would
    /// move. Nothing changes.
    pub fn hands_in_the_way<F: FnOnce(&mut Self)>(&self, now: Instant, edits: impl IntoIterator<Item = F>) -> Vec<HandOn> {
        self.in_the_way(self.hands.on(now), edits)
    }

    /// [`Self::hands_in_the_way`] for a job that puts back what it moved ([`Self::around_moved`]).
    pub fn moved_in_the_way<F: FnOnce(&mut Self)>(&self, now: Instant, edits: impl IntoIterator<Item = F>) -> Vec<HandOn> {
        self.in_the_way(self.hands.moved_by_them(now), edits)
    }

    fn in_the_way<F: FnOnce(&mut Self)>(&self, mut free: Vec<HandOn>, edits: impl IntoIterator<Item = F>) -> Vec<HandOn> {
        if free.is_empty() {
            return free;
        }
        let (mut trial, mut moved) = (self.clone(), Vec::new());
        for edit in edits {
            edit(&mut trial);
            free.retain(|h| {
                let now = |s: &Self| (s.setting(h.target, h.cc), s.stands_at(h.target, h.cc));
                let still = now(&trial) == now(self);
                if !still {
                    moved.push(*h);
                }
                still
            });
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::{mixer, panel};
    use crate::hardware::HardwarePatch;

    const CUTOFF: u8 = panel::DLPF_CUTOFF;
    const CENTER: CcTarget = CcTarget::Panel(1);

    fn names(held: &HeldBack) -> Vec<String> {
        held.controls.iter().map(HandOn::name).collect()
    }

    fn all_to(v: u8) -> impl FnOnce(&mut SynthEngineState) {
        move |s| {
            s.edit("agent", |hw: &mut HardwarePatch| {
                for p in 0..3 {
                    hw.set(CcTarget::Panel(p), CUTOFF, v);
                }
            });
        }
    }

    /// An agent's write keeps off the one control the person moved, on that panel alone, until
    /// ten seconds after its last move.
    #[test]
    fn a_control_is_the_hand_s_until_the_hold_is_over_and_no_other_is() {
        let mut s = SynthEngineState::default();
        let t0 = Instant::now();
        s.set_cc_live(CENTER, CUTOFF, 40);
        s.hands.touched(CENTER, CUTOFF, t0);
        let last = t0 + Duration::from_secs(5);
        s.hands.touched(CENTER, CUTOFF, last);
        let before_the_end = last + HAND_HOLD - Duration::from_millis(1);
        assert_eq!(s.hands_in_the_way(before_the_end, [all_to(100), all_to(40)]).len(), 1, "though it ends where it was");
        let ((), kept) = s.around_hands(before_the_end, all_to(100));
        assert_eq!(names(&kept), ["panel_2.cutoff"]);
        let cutoffs = |s: &SynthEngineState| [0, 1, 2].map(|p| s.live_patch.get(CcTarget::Panel(p), CUTOFF));
        assert_eq!(cutoffs(&s), [100, 40, 100]);
        assert_eq!(s.around_hands(last + HAND_HOLD, all_to(90)).1, HeldBack::default());
        assert_eq!(cutoffs(&s), [90, 90, 90]);
    }

    /// The speaker saver still lowers a volume under the person's hand. The write is told so and
    /// that the volume is not the one it asked for, unless it asked for the one the saver left.
    #[test]
    fn the_speaker_saver_still_lowers_a_volume_under_the_hand() {
        let volume = (CcTarget::Mixer, mixer::CH2_VOLUME);
        for (asked, named) in [(20, true), (crate::safety::CAP_SINGLE, false)] {
            let mut s = SynthEngineState::default();
            let now = Instant::now();
            s.set_ccs_live(&[(CcTarget::Mixer, mixer::CH2_ON, 127), (volume.0, volume.1, 127)]);
            s.hands.touched(volume.0, volume.1, now);
            let hot = |s: &mut SynthEngineState| {
                s.set_ccs_live(&[(CENTER, panel::DLPF_PEAK, 120), (CENTER, panel::RESO_INT, 120), (volume.0, volume.1, asked)]);
            };
            let ((), kept) = s.around_hands(now, hot);
            assert_eq!(s.live_patch.get(volume.0, volume.1), crate::safety::CAP_SINGLE);
            assert_eq!(names(&kept), if named { vec!["mixer.ch2_volume"] } else { vec![] }, "asked for {asked}");
            assert!(kept.warnings.len() == 1 && kept.warnings[0].contains("CH 2 volume"), "{:?}", kept.warnings);
        }
    }
}
