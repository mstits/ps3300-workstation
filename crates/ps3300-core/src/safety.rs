//! Speaker saver: keeps stacked filter and resonator peaks from blowing
//! tweeters by soft-clamping the affected mixer channels.

use serde::{Deserialize, Serialize};

use crate::cc::{mixer, panel};
use crate::hardware::HardwarePatch;
use crate::semantic::SemanticPatch;

/// CC value at which a peak or resonator intensity counts as extreme (`> 0.75`).
pub const EXTREME_THRESHOLD: u8 = 96;
/// Mixer volume cap when one or two panels are in extreme dual resonance.
pub const CAP_SINGLE: u8 = 100;
/// Mixer volume cap when all three panels are in extreme dual resonance.
pub const CAP_STACKED: u8 = 88;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyLimiter {
    pub speaker_saver: bool,
}

impl Default for SafetyLimiter {
    fn default() -> Self {
        Self { speaker_saver: true }
    }
}

impl SafetyLimiter {
    /// Indices of active panels in extreme dual resonance.
    pub fn hot_panels(patch: &HardwarePatch) -> Vec<usize> {
        (0..3).filter(|&p| Self::is_hot(patch, p)).collect()
    }

    fn is_hot(patch: &HardwarePatch, p: usize) -> bool {
        let active = patch.mixer[usize::from(mixer::CH_ON[p])] >= 64;
        let row = &patch.panels[p];
        active && row[usize::from(panel::DLPF_PEAK)] >= EXTREME_THRESHOLD && row[usize::from(panel::RESO_INT)] >= EXTREME_THRESHOLD
    }

    /// The highest value each mixer channel's volume may hold with `patch` as it is, `None` for a
    /// channel with no cap.
    pub fn ceilings(&self, patch: &HardwarePatch) -> [Option<u8>; 3] {
        if !self.speaker_saver {
            return [None; 3];
        }
        let hot = [0, 1, 2].map(|p| Self::is_hot(patch, p));
        let cap = if hot == [true; 3] { CAP_STACKED } else { CAP_SINGLE };
        hot.map(|h| h.then_some(cap))
    }

    /// Clamp in place. Returns one warning per channel that was turned down.
    pub fn enforce(&self, patch: &mut HardwarePatch) -> Vec<String> {
        let mut warnings = Vec::new();
        for (p, cap) in self.ceilings(patch).into_iter().enumerate() {
            let Some(cap) = cap else { continue };
            let idx = usize::from(mixer::CH_VOLUME[p]);
            let before = patch.mixer[idx];
            if before > cap {
                patch.mixer[idx] = cap;
                warnings.push(format!(
                    "Speaker saver: panel {} ({}) has DLPF peak and resonator intensity both above 0.75; \
                     mixer CH {} volume clamped from {:.2} to {:.2}. Lower peak or reso_intensity, \
                     or disable the speaker saver, to go louder.",
                    p + 1,
                    crate::cc::PANEL_NAMES[p],
                    p + 1,
                    f32::from(before) / 127.0,
                    f32::from(cap) / 127.0,
                ));
            }
        }
        warnings
    }

    /// [`Self::enforce`] on a patch in musical units: the same panels, read on the same CCs, held
    /// to the same volumes, with every other field left as fine as it was. A volume a fraction of
    /// a CC over the cap is held too, with no notice, since it is sent as the cap.
    pub fn enforce_sound(&self, sound: &mut SemanticPatch) -> Vec<String> {
        let mut hw = sound.to_hardware(Default::default());
        let warnings = self.enforce(&mut hw);
        for (p, cap) in self.ceilings(&hw).into_iter().enumerate() {
            if let Some(cap) = cap {
                let (_, volume) = sound.mixer.channel_mut(p);
                *volume = volume.min(crate::codec::cc_to_unit(cap));
            }
        }
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::{PartialPanelParams, PartialSemanticPatch};

    fn screaming(panels: &[usize]) -> HardwarePatch {
        let mut p = PartialSemanticPatch {
            mixer: Some(crate::semantic::PartialMixerParams {
                ch1_volume: Some(1.0),
                ch2_volume: Some(1.0),
                ch3_volume: Some(1.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        for &i in panels {
            *p.panel_mut(i) = PartialPanelParams { peak: Some(0.9), reso_intensity: Some(0.95), ..Default::default() };
        }
        SemanticPatch::default().applied(&p).to_hardware(Default::default())
    }

    #[test]
    fn clamps_all_three_to_88_when_fully_stacked() {
        let mut hw = screaming(&[0, 1, 2]);
        let w = SafetyLimiter::default().enforce(&mut hw);
        assert_eq!(w.len(), 3);
        for cc in mixer::CH_VOLUME {
            assert_eq!(hw.mixer[usize::from(cc)], CAP_STACKED);
        }
    }

    #[test]
    fn clamps_single_panel_to_100_and_leaves_others() {
        let mut hw = screaming(&[1]);
        let w = SafetyLimiter::default().enforce(&mut hw);
        assert_eq!(w.len(), 1);
        assert_eq!(hw.mixer[usize::from(mixer::CH2_VOLUME)], CAP_SINGLE);
        assert_eq!(hw.mixer[usize::from(mixer::CH1_VOLUME)], 127);
    }

    /// In musical units the saver holds what it holds on the CCs, whichever panels are hot, and
    /// changes nothing but those volumes.
    #[test]
    fn a_sound_is_held_as_its_ccs_are() {
        for hot in [&[][..], &[1], &[0, 2], &[0, 1, 2]] {
            let mut hw = screaming(hot);
            let mut sound = SemanticPatch::from_hardware(&hw);
            sound.panels[0].cutoff = 0.50012;
            let mut expected = sound;
            let warnings = SafetyLimiter::default().enforce_sound(&mut sound);
            assert_eq!(warnings, SafetyLimiter::default().enforce(&mut hw));
            for p in 0..3 {
                *expected.mixer.channel_mut(p).1 = f32::from(hw.mixer[usize::from(mixer::CH_VOLUME[p])]) / 127.0;
            }
            assert_eq!(sound, expected, "hot panels {hot:?}");
        }
    }

    #[test]
    fn muted_panels_do_not_count() {
        let mut hw = screaming(&[0, 1, 2]);
        hw.mixer[usize::from(mixer::CH3_ON)] = 0;
        SafetyLimiter::default().enforce(&mut hw);
        assert_eq!(hw.mixer[usize::from(mixer::CH1_VOLUME)], CAP_SINGLE);
        assert_eq!(hw.mixer[usize::from(mixer::CH3_VOLUME)], 127);
    }

    #[test]
    fn disabled_limiter_is_a_no_op() {
        let mut hw = screaming(&[0, 1, 2]);
        let w = SafetyLimiter { speaker_saver: false }.enforce(&mut hw);
        assert!(w.is_empty());
        assert_eq!(hw.mixer[usize::from(mixer::CH1_VOLUME)], 127);
    }

    #[test]
    fn quiet_channels_are_not_raised() {
        let mut hw = screaming(&[0, 1, 2]);
        hw.mixer[usize::from(mixer::CH1_VOLUME)] = 40;
        let w = SafetyLimiter::default().enforce(&mut hw);
        assert_eq!(hw.mixer[usize::from(mixer::CH1_VOLUME)], 40);
        assert_eq!(w.len(), 2);
    }
}
