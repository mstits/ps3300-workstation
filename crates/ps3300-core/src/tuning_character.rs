//! The tuning character: one choice that sets how even or uneven the instrument's own tuning is.
//!
//! - Natural: as the instrument is. The pots and FINE stay, or go back, where they were before a
//!   character was chosen, to the 10-bit value.
//! - Steady: every key at its equal-tempered pitch, as the panel's calibration measured it.
//! - Spread: an amount in cents on top of what the instrument already does. Each key has its own
//!   offset, no two keys of a panel share one, and one key never has the same offset on two panels.
//!
//! [`pitch_of`] is the one function that turns a choice into the 12 TEMPERAMENT pots and the FINE a
//! panel gets. A pot serves every octave of its key, so octaves share an offset, and the notes one
//! panel plays cannot be moved apart from each other in any other way than by key.

use serde::Serialize;

use crate::pot_law::PotLaw;
use crate::scala::{TuningCorrection, plan_pots};

/// The most a spread moves a key, cents either way.
pub const MAX_SPREAD_CENTS: f32 = 25.0;
/// What a pot and FINE reach, cents either way.
const RANGE_CENTS: f32 = 100.0;

/// The choice.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "character", rename_all = "snake_case")]
pub enum TuningCharacter {
    Natural,
    Steady,
    /// The widest key moves by `cents`; `seed` recalls the same spread.
    Spread { cents: f32, seed: u32 },
}

impl TuningCharacter {
    pub fn name(self) -> &'static str {
        match self {
            Self::Natural => "Natural",
            Self::Steady => "Steady",
            Self::Spread { .. } => "Spread",
        }
    }
}

/// What sets one panel's pitch from key to key: its 12 pots, C to B, and its FINE, cents sent.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize)]
pub struct PanelPitch {
    pub pots: [f32; 12],
    pub fine: f32,
}

fn next(state: &mut u32) -> u32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    *state
}

/// Each panel's order of the 12 keys, 0 to 11. A panel's keys all differ, and no key has the same
/// place on two panels.
fn orders(seed: u32) -> [[usize; 12]; 3] {
    let mut state = seed ^ 0x9E37_79B9;
    if state == 0 {
        state = 0x1234_5678;
    }
    let mut out: [[usize; 12]; 3] = [std::array::from_fn(|k| k); 3];
    for panel in 0..3 {
        // About one shuffle in three shares no place with one panel, one in eight with two.
        loop {
            let mut order: [usize; 12] = std::array::from_fn(|k| k);
            for k in (1..12).rev() {
                order.swap(k, next(&mut state) as usize % (k + 1));
            }
            if (0..panel).all(|p: usize| (0..12).all(|k| out[p][k] != order[k])) {
                out[panel] = order;
                break;
            }
        }
    }
    out
}

/// The offset of each key on `panel` (0 to 2), cents: twelve even steps from `-cents` to `cents`,
/// dealt to the keys by `seed`. They sum to zero, so the panel as a whole stays where it was.
pub fn spread_offsets(cents: f32, seed: u32, panel: usize) -> [f32; 12] {
    let width = if cents.is_finite() { cents.abs().min(MAX_SPREAD_CENTS) } else { 0.0 };
    orders(seed)[panel.min(2)].map(|place| width * (2.0 * place as f32 - 11.0) / 11.0)
}

/// The pots and FINE of panel `panel` (0 to 2) for `character`. `natural` is what the panel was
/// sent before any character was chosen, and Natural gives it back untouched. Steady reads the
/// calibration, and is refused without one.
pub fn pitch_of(character: TuningCharacter, panel: usize, natural: &PanelPitch, law: PotLaw, correction: Option<&TuningCorrection>) -> Result<PanelPitch, String> {
    match character {
        TuningCharacter::Natural => Ok(*natural),
        TuningCharacter::Steady => {
            let c = correction.ok_or("no calibration")?;
            let plan = plan_pots(law, &[0.0; 12], true, Some(c));
            Ok(PanelPitch { pots: plan.temperament_cents, fine: plan.fine_cents.unwrap_or(natural.fine) })
        }
        TuningCharacter::Spread { cents, seed } => {
            let by = spread_offsets(cents, seed, panel);
            Ok(PanelPitch { pots: std::array::from_fn(|k| (natural.pots[k] + by[k]).clamp(-RANGE_CENTS, RANGE_CENTS)), fine: natural.fine })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seen failing with every key given `cents`, and with one order used for all three panels.
    #[test]
    fn a_spread_gives_every_key_its_own_offset_and_no_key_the_same_on_two_panels() {
        for seed in [0, 1, 1977, 0x9E37_79B9, u32::MAX] {
            let panels: [[f32; 12]; 3] = std::array::from_fn(|p| spread_offsets(12.0, seed, p));
            for (p, offsets) in panels.iter().enumerate() {
                for a in 0..12 {
                    for b in a + 1..12 {
                        assert!((offsets[a] - offsets[b]).abs() > 2.0, "seed {seed} panel {p}: keys {a} and {b}: {offsets:?}");
                    }
                    for other in &panels[p + 1..] {
                        assert!((offsets[a] - other[a]).abs() > 2.0, "seed {seed} key {a} on two panels");
                    }
                }
                assert!(offsets.iter().sum::<f32>().abs() < 1e-3, "the panel stays where it was");
                assert!(offsets.iter().all(|c| c.abs() <= 12.001) && offsets.iter().any(|c| c.abs() > 11.9));
                assert_eq!(*offsets, spread_offsets(12.0, seed, p), "the seed recalls it");
            }
        }
        assert_ne!(spread_offsets(12.0, 1, 0), spread_offsets(12.0, 2, 0));
        assert_eq!(spread_offsets(f32::NAN, 1, 0), [0.0; 12]);
        assert!(spread_offsets(400.0, 1, 0).iter().all(|c| c.abs() <= MAX_SPREAD_CENTS));
    }

    /// Seen failing with Natural giving zeros.
    #[test]
    fn natural_is_the_pitch_the_panel_had() {
        let had = PanelPitch { pots: std::array::from_fn(|k| k as f32 * 1.37 - 6.0), fine: 7.241 };
        let c = TuningCorrection { fine_cents: 9.8, pot_cents: [-2.0; 12], ..Default::default() };
        assert_eq!(pitch_of(TuningCharacter::Natural, 1, &had, PotLaw::Curve, Some(&c)), Ok(had));
        let spread = pitch_of(TuningCharacter::Spread { cents: 6.0, seed: 3 }, 1, &had, PotLaw::Curve, None).unwrap();
        assert_eq!(spread.fine, had.fine);
        let by = spread_offsets(6.0, 3, 1);
        assert!((0..12).all(|k| (spread.pots[k] - had.pots[k] - by[k]).abs() < 1e-4), "on top of what was there");
    }

    #[test]
    fn steady_is_the_calibration_and_needs_one() {
        let had = PanelPitch { pots: [31.0; 12], fine: -40.0 };
        assert!(pitch_of(TuningCharacter::Steady, 0, &had, PotLaw::Curve, None).is_err());
        let c = TuningCorrection { fine_cents: 9.8, pot_cents: std::array::from_fn(|k| k as f32 - 5.0), ..Default::default() };
        let steady = pitch_of(TuningCharacter::Steady, 0, &had, PotLaw::Curve, Some(&c)).unwrap();
        assert_eq!(steady.fine, 9.8);
        assert!((0..12).all(|k| (steady.pots[k] - c.pot_cents[k]).abs() < 0.2), "{steady:?}");
    }

    #[test]
    fn a_pot_stops_at_its_end() {
        let had = PanelPitch { pots: [98.0; 12], fine: 0.0 };
        let p = pitch_of(TuningCharacter::Spread { cents: 25.0, seed: 1 }, 2, &had, PotLaw::Curve, None).unwrap();
        assert!(p.pots.iter().all(|c| c.abs() <= 100.0));
    }
}
