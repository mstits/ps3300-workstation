//! A variation of the sound that plays: each free tone control moves a little, by a seed, so the
//! same seed on the same sound gives the same variation.
//!
//! It moves the filter, the envelope, the resonators, the pulse width, the speeds of the two
//! modulation generators and the depths of a modulation that is switched on. It never moves pitch,
//! tuning, a switch, a selector or the mixer. A control the person keeps or just moved stays
//! ([`crate::hands::Hands::on`]), and its draw is spent all the same, so what they keep changes
//! nothing about the others.
//!
//! It stays on this side of the speaker saver: a panel whose PEAK and resonator INTENSITY are not
//! both at the saver's threshold is not brought there, and on one that is neither goes up.

use std::time::Instant;

use crate::cc::panel;
use crate::character::splitmix64;
use crate::hardware::{CcTarget, HardwarePatch};
use crate::safety::EXTREME_THRESHOLD;
use crate::state::{EditOutcome, SynthEngineState};

/// The controls a variation moves, each with the switch that must be on for it to be heard.
const VARIED: [(u8, Option<u8>); 16] = [
    (panel::SG_PWM, None),
    (panel::DLPF_CUTOFF, None),
    (panel::DLPF_PEAK, None),
    (panel::DLPF_EXPAND, None),
    (panel::EM_ATTACK, None),
    (panel::EM_DECAY, None),
    (panel::EM_SUSTAIN, None),
    (panel::EM_RELEASE, None),
    (panel::RESO_INT, None),
    (panel::RESO_1, None),
    (panel::RESO_2, None),
    (panel::RESO_3, None),
    (panel::MG1_FREQ, None),
    (panel::MG2_FREQ, None),
    (panel::DLPF_MOD_MG1, Some(panel::DLPF_MOD_ON)),
    (panel::AMP_MOD, Some(panel::AMP_MOD_ON)),
];

/// How far the largest amount moves a control either way, in steps: half its range.
pub const WIDEST: f64 = 64.0;
/// A variation closes no filter below this, or below where it stands when that is lower.
const LOWEST_CUTOFF: u8 = 24;

/// `from` varied by `amount`, 0 to 1, leaving each control `held` picks.
pub fn varied(from: &HardwarePatch, amount: f32, seed: u64, held: impl Fn(CcTarget, u8) -> bool) -> HardwarePatch {
    let mut rng = seed;
    let mut draw = || (splitmix64(&mut rng) >> 11) as f64 / (1u64 << 53) as f64;
    let reach = f64::from(amount.clamp(0.0, 1.0)) * WIDEST;
    let mut to = from.clone();
    for p in 0..3 {
        let target = CcTarget::Panel(p);
        for (cc, switch) in VARIED {
            // Two draws: small moves are the most likely.
            let by = ((draw() + draw() - 1.0) * reach).round();
            let was = from.get(target, cc);
            if held(target, cc) || switch.is_some_and(|s| from.get(target, s) < 64) {
                continue;
            }
            let low = if cc == panel::DLPF_CUTOFF { LOWEST_CUTOFF.min(was) } else { 0 };
            to.set(target, cc, (f64::from(was) + by).clamp(f64::from(low), 127.0) as u8);
        }
        // The saver's pair, whichever of the two is free.
        let pair = [panel::RESO_INT, panel::DLPF_PEAK];
        let hot = |patch: &HardwarePatch| pair.iter().all(|&cc| patch.get(target, cc) >= EXTREME_THRESHOLD);
        if hot(&to) {
            for cc in pair.into_iter().filter(|&cc| !held(target, cc)) {
                let was = from.get(target, cc);
                let most = if hot(from) { was } else { was.max(EXTREME_THRESHOLD - 1) };
                to.set(target, cc, to.get(target, cc).min(most));
            }
        }
    }
    to
}

impl SynthEngineState {
    /// Vary the sound that plays by `amount`, 0 to 1, and `seed`, as one undo step labelled
    /// `label`.
    pub fn vary(&mut self, label: impl Into<String>, amount: f32, seed: u64) -> EditOutcome {
        let held = self.hands.on(Instant::now());
        self.edit(label, |hw| *hw = varied(hw, amount, seed, |t, cc| held.iter().any(|h| (h.target, h.cc) == (t, cc))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cc::mixer;
    use crate::keep::Pin;

    /// A sound with everything a variation moves in the middle and every modulation on.
    fn middle() -> HardwarePatch {
        let mut patch = HardwarePatch::default();
        for p in 0..3 {
            for (cc, switch) in VARIED {
                patch.set(CcTarget::Panel(p), cc, 64);
                switch.iter().for_each(|&s| patch.set(CcTarget::Panel(p), s, 127));
            }
        }
        patch
    }

    /// The same seed gives the same variation and another a different one, a larger amount goes
    /// further, and nothing but the tone controls moves.
    #[test]
    fn a_seed_gives_one_variation_of_the_tone_alone() {
        let from = middle();
        let of = |amount, seed| varied(&from, amount, seed, |_, _| false);
        assert_eq!(of(0.3, 7), of(0.3, 7));
        assert_ne!(of(0.3, 7), of(0.3, 8));
        assert_eq!(of(0.0, 7), from);
        let far = |to: &HardwarePatch| to.diff(&from).map(|(t, cc, v)| v.abs_diff(from.get(t, cc))).max().unwrap();
        assert!((1..=13).contains(&far(&of(0.2, 7))) && far(&of(1.0, 7)) > 26, "{} and {}", far(&of(0.2, 7)), far(&of(1.0, 7)));
        for (t, cc, _) in of(1.0, 7).diff(&from) {
            assert!(t != CcTarget::Mixer && VARIED.iter().any(|v| v.0 == cc), "{t:?} {cc}");
        }
        let mut off = from.clone();
        off.set(CcTarget::Panel(0), panel::DLPF_MOD_ON, 0);
        assert_eq!(varied(&off, 1.0, 7, |_, _| false).get(CcTarget::Panel(0), panel::DLPF_MOD_MG1), 64, "a depth nobody hears");
    }

    /// What is pinned stays, everything else gets the value it gets with nothing pinned, and the
    /// whole of it is one undo step.
    #[test]
    fn a_variation_keeps_what_is_pinned() {
        let mut s = SynthEngineState::default();
        let from = middle();
        s.load_patch("middle", from.clone());
        s.keep(Pin::Panel(0));
        s.keep(Pin::Attack(1));
        let steps = s.history.len().0;
        s.vary("Vary", 0.5, 3);
        let free = varied(&from, 0.5, 3, |_, _| false);
        let mut moved = 0;
        for (ch, cc, now) in s.live_patch.implemented_ccs() {
            let t = HardwarePatch::route_incoming(ch, cc).unwrap();
            let pinned = s.hands.pinned(t, cc);
            assert_eq!(now, if pinned { from.get(t, cc) } else { free.get(t, cc) }, "{t:?} {cc}");
            moved += usize::from(now != from.get(t, cc));
        }
        assert!(moved > 20, "{moved} controls moved");
        assert_eq!(s.history.len().0, steps + 1);
        s.undo();
        assert!(s.live_patch.same_sound(&from));
    }

    /// Whatever the seed, no variation brings a panel to the saver's pair or takes a hot one
    /// further, and the saver lowers no volume for one.
    #[test]
    fn a_variation_stays_under_the_speaker_saver() {
        let mut from = middle();
        for (p, peak, intensity) in [(0, 90, 90), (1, 110, 100), (2, 120, 60)] {
            from.set(CcTarget::Panel(p), panel::DLPF_PEAK, peak);
            from.set(CcTarget::Panel(p), panel::RESO_INT, intensity);
            from.set(CcTarget::Mixer, mixer::CH_ON[usize::from(p)], 127);
            from.set(CcTarget::Mixer, mixer::CH_VOLUME[usize::from(p)], 100);
        }
        let mut raised = 0;
        for seed in 0..500 {
            // RIGHT's PEAK is kept, so the intensity alone has to stop short.
            let to = varied(&from, 1.0, seed, |t, cc| (t, cc) == (CcTarget::Panel(2), panel::DLPF_PEAK));
            let pair = |p| [panel::DLPF_PEAK, panel::RESO_INT].map(|cc| to.get(CcTarget::Panel(p), cc));
            for p in [0, 2] {
                assert!(pair(p).iter().any(|&v| v < EXTREME_THRESHOLD), "seed {seed}, panel {p}: {:?}", pair(p));
            }
            if pair(1).iter().all(|&v| v >= EXTREME_THRESHOLD) {
                assert!(pair(1)[0] <= 110 && pair(1)[1] <= 100, "seed {seed}: {:?}", pair(1));
            }
            raised += usize::from(pair(0).contains(&(EXTREME_THRESHOLD - 1)));
        }
        assert!(raised > 5, "the limit was met: {raised}");
    }
}
