//! What the player keeps as it is ([`crate::keep`]) and a phrase cannot do without. A run goes round
//! what is kept, which suits a mode that plays beside the player's own sound. A phrase is one voice
//! made on all three panels: one it may not move goes on sounding the player's own tone through it.
//! So the run of a phrase takes up what they let go of, whoever does it for them ([`KeptBefore`]).
use super::*;
use crate::hands;
use crate::keep::Pin;

impl Policy {
    /// Those of `pins` that hold something this policy's phrase moves as it plays, or that its patch
    /// sets elsewhere than `on` has it. `on` is the sound the patch is laid on: before a start the
    /// player's, with no run on it (`Engine::patch_under_run`), and once it runs what stands on the
    /// synth, since the patch is laid there then. None for a policy without a phrase.
    pub fn kept_from_its_phrase(&self, pins: &[Pin], on: &HardwarePatch) -> Vec<Pin> {
        if pins.is_empty() || self.phrase.is_none() {
            return Vec::new();
        }
        let laid = self.setup_beside_rules(on);
        let needs = |(target, cc)| self.may_write(target, cc) || laid.iter().any(|&(t, c, _)| (t, c) == (target, cc));
        pins.iter().copied().filter(|p| p.controls().any(needs)).collect()
    }
}

/// What the player kept when a run last looked.
#[derive(Debug, Default)]
pub struct KeptBefore(Vec<Pin>);

impl KeptBefore {
    /// Look again: the controls they have let go of since, less any that is theirs for another reason.
    pub fn let_go(&mut self, hands: &hands::Hands) -> Vec<(CcTarget, u8)> {
        if self.0 == hands.pins() {
            return Vec::new();
        }
        let before = std::mem::replace(&mut self.0, hands.pins().to_vec());
        before.into_iter().flat_map(Pin::controls).filter(|&(target, cc)| !hands.keeps(target, cc)).collect()
    }
}

impl Runner {
    /// The player let go of `controls`, and a phrase cannot do without them. It sends all it moves again
    /// at the next tick: by itself it sends only what changes, and it counts what was kept from it as
    /// sent. Returns what its patch sets on them elsewhere than `live` has it, for the caller to lay. A
    /// knob they turned in it stays as they left it ([`crate::phrase::Turned`]), and one that was stopped
    /// has no use for its patch any more. `None` for any other policy, which goes on as it was.
    pub fn takes_up(&mut self, controls: &[(CcTarget, u8)], live: &HardwarePatch) -> Option<Vec<(CcTarget, u8, u8)>> {
        let now = self.live_phrase()?;
        self.phrase.look_again();
        let mut lay = self.policy.setup_beside_rules(live);
        lay.retain(|&(target, cc, _)| {
            let at = (target, cc);
            !now.waits_for_the_lift && controls.contains(&at) && !now.turned.iter().any(|t| t.on() == at)
        });
        Some(lay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const LEFT: Pin = Pin::Panel(0);
    const ATTACKS: [Pin; 3] = [Pin::Attack(0), Pin::Attack(1), Pin::Attack(2)];

    fn black_cat() -> Policy {
        Policy::from_json(&json!({ "name": "said", "phrase": { "name": "Black cat" } })).unwrap()
    }

    /// Seen failing with only its patch looked at: a kept CENTER cutoff was let through.
    #[test]
    fn what_the_phrase_moves_or_its_patch_sets_is_kept_from_it_and_nothing_else() {
        let (phrase, own) = (black_cat(), HardwarePatch::default());
        let kept = |pins: &[Pin]| phrase.kept_from_its_phrase(pins, &own);
        // Moved as it plays.
        for pin in [LEFT, Pin::Panel(2), Pin::Control(CcTarget::Panel(1), panel::DLPF_CUTOFF), Pin::Control(CcTarget::Mixer, mixer::CH_VOLUME[1])] {
            assert_eq!(kept(&[pin]), [pin]);
        }
        // Set once, by its patch.
        assert_eq!(kept(&ATTACKS), ATTACKS);
        // It has no use for a panel's temperament nor for the clock.
        let free = [Pin::Control(CcTarget::Panel(1), panel::TEMPERAMENT[0]), Pin::Control(CcTarget::Mixer, mixer::SH_CLOCK)];
        assert_eq!(kept(&free), []);
        assert_eq!(kept(&[free[0], LEFT, free[1]]), [LEFT]);
        assert_eq!(kept(&[]), []);
    }

    /// Seen failing with the start patch looked at in place of the player's.
    #[test]
    fn what_stands_where_its_patch_wants_it_is_no_trouble() {
        let phrase = black_cat();
        let mut own = HardwarePatch::default();
        for (target, cc, value) in phrase.setup_beside_rules(&own) {
            own.set(target, cc, value);
        }
        assert_eq!(phrase.kept_from_its_phrase(&ATTACKS, &own), []);
        assert_eq!(phrase.kept_from_its_phrase(&[LEFT], &own), [LEFT], "it moves LEFT as it plays");
    }

    /// Every other mode plays beside what is kept, as pins are meant to work. Seen failing with the
    /// question put to every policy.
    #[test]
    fn a_policy_without_a_phrase_has_nothing_kept_from_it() {
        let opens = json!({ "id": "opens", "input": "time_s", "map": { "kind": "linear", "from": [0, 1], "to": [0.2, 0.8] }, "target": { "field": "cutoff", "panels": [1] } });
        let ruled = Policy::from_json(&json!({ "name": "ruled", "rules": [opens] })).unwrap();
        assert!(ruled.may_write(CcTarget::Panel(0), panel::DLPF_CUTOFF));
        assert_eq!(ruled.kept_from_its_phrase(&[LEFT], &HardwarePatch::default()), []);
        let cutoff = [(CcTarget::Panel(0), panel::DLPF_CUTOFF)];
        assert_eq!(Runner::new(ruled).takes_up(&cutoff, &HardwarePatch::default()), None, "nor does it take it up");
    }

    /// Seen failing with its whole patch laid, and with it laid after the stop.
    #[test]
    fn its_patch_is_laid_on_what_was_let_go_of_until_it_is_stopped() {
        let (mut run, own) = (Runner::new(black_cat()), HardwarePatch::default());
        let (attack, moved) = ((CcTarget::Panel(0), panel::EM_ATTACK), (CcTarget::Panel(0), panel::DLPF_CUTOFF));
        assert_ne!(own.get(attack.0, attack.1), 0);
        assert_eq!(run.takes_up(&[attack, moved], &own), Some(vec![(attack.0, attack.1, 0)]), "the cutoff is moved as it plays");
        assert!(run.hush_phrase());
        assert_eq!(run.takes_up(&[attack, moved], &own), Some(vec![]));
    }

    /// Two pins may hold one control, and one turned on the synth in the run is the player's until it ends.
    /// Seen failing with `keeps` not asked.
    #[test]
    fn a_control_is_let_go_of_once_and_only_when_nothing_else_holds_it() {
        let (attack, cutoff) = ((CcTarget::Panel(0), panel::EM_ATTACK), (CcTarget::Panel(0), panel::DLPF_CUTOFF));
        let (mut hands, mut before) = (hands::Hands::default(), KeptBefore::default());
        assert!(hands.pin(LEFT) && hands.pin(ATTACKS[0]));
        assert_eq!(before.let_go(&hands), [], "it is kept from now on");
        assert!(hands.let_go(ATTACKS[0]));
        assert_eq!(before.let_go(&hands), [], "LEFT holds its attack too");
        assert!(hands.take(cutoff.0, cutoff.1) && hands.let_go(LEFT));
        let free = before.let_go(&hands);
        assert!(free.contains(&attack) && !free.contains(&cutoff));
        assert_eq!(free.len(), LEFT.controls().count() - 1);
        assert_eq!(before.let_go(&hands), [], "it is told once");
    }
}
