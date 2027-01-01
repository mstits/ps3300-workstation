//! Translation between the canonical CC layout used inside the workstation
//! and what actually goes over the wire, per the Korg PS-3300 MIDI
//! Implementation rev 1.00.
//!
//! Canonical layout (what `HardwarePatch` and the scheduler use): mixer CCs on
//! channel 1, panel CCs on channel 1 (LEFT), 2 (CENTER) and 3 (RIGHT).
//!
//! On the wire:
//! - PSU-3302 CCs, bank select and program change use the Global channel `n`
//!   set on the synth (MIDI channel setting mode, 1 to 16).
//! - Multi-channel MIDI ON: panel CCs go on fixed channels 1, 2, 3
//!   (LEFT, CENTER, RIGHT) and notes on channel m play one PSU-3301.
//! - Multi-channel MIDI OFF (single): panel parameters are NRPN on the Global
//!   channel: CC 99 = unit (0 RIGHT, 1 CENTER, 2 LEFT), CC 98 = the panel CC
//!   number, CC 6 = value. Notes on the Global channel play all three units.

use ps3300_core::cc::{self, mixer, panel};
use serde::Serialize;

use crate::messages::control_change;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct WireLayout {
    /// Zero-based Global channel (0 = MIDI channel 1).
    pub global_channel: u8,
    /// Mirrors the synth's Global mode setting "Multi-channel MIDI" (PROG 11).
    pub multi_channel: bool,
}

impl Default for WireLayout {
    fn default() -> Self {
        Self { global_channel: 0, multi_channel: true }
    }
}

/// NRPN MSB for a panel index `0..=2` (LEFT, CENTER, RIGHT). Korg numbers the
/// units the other way round in single-channel mode.
pub fn nrpn_unit(panel_index: u8) -> u8 {
    2 - panel_index.min(2)
}

impl WireLayout {
    fn global(&self) -> u8 {
        self.global_channel & 0x0F
    }

    /// Wire messages for one canonical control change.
    pub fn encode(&self, canonical: [u8; 3]) -> Vec<[u8; 3]> {
        let ch = canonical[0] & 0x0F;
        let (num, value) = (canonical[1], canonical[2]);
        if ch == cc::MIXER_CHANNEL && mixer::ALL.contains(&num) {
            return vec![control_change(self.global(), num, value)];
        }
        if ch < 3 && panel::ALL.contains(&num) {
            return if self.multi_channel {
                vec![control_change(ch, num, value)]
            } else {
                let g = self.global();
                vec![
                    control_change(g, cc::CC_NRPN_MSB, nrpn_unit(ch)),
                    control_change(g, cc::CC_NRPN_LSB, num),
                    control_change(g, cc::CC_DATA_ENTRY_MSB, value),
                ]
            };
        }
        vec![canonical]
    }

    /// A panel's note, given on its own channel, on the channel the synth takes it on: in
    /// single-channel mode every note is on the Global channel and plays all three units.
    pub fn panel_note(&self, m: [u8; 3]) -> [u8; 3] {
        if self.multi_channel { m } else { [m[0] & 0xF0 | self.global(), m[1], m[2]] }
    }

    /// Channels that receive notes meant for all three units.
    pub fn note_channels(&self) -> Vec<u8> {
        if self.multi_channel { vec![0, 1, 2] } else { vec![self.global()] }
    }

    /// Bank Select MSB 0, LSB = bank (0..=15), Program Change = program (0..=15).
    pub fn program_select(&self, bank: u8, program: u8) -> Vec<Vec<u8>> {
        let g = self.global();
        vec![
            control_change(g, cc::CC_BANK_SELECT_MSB, 0).to_vec(),
            control_change(g, cc::CC_BANK_SELECT_LSB, bank.min(15)).to_vec(),
            vec![0xC0 | g, program.min(15)],
        ]
    }

    /// All Notes Off and All Sound Off on every channel that can sound.
    pub fn panic_messages(&self) -> Vec<[u8; 3]> {
        let mut chans = vec![0u8, 1, 2];
        if !chans.contains(&self.global()) {
            chans.push(self.global());
        }
        chans
            .into_iter()
            .flat_map(|ch| [control_change(ch, cc::CC_ALL_NOTES_OFF, 0), control_change(ch, cc::CC_ALL_SOUND_OFF, 0)])
            .collect()
    }

    /// Bytes a canonical message costs on the wire (for the tick budget).
    pub fn messages_per_panel_cc(&self) -> usize {
        if self.multi_channel { 1 } else { 3 }
    }
}

/// Turns incoming wire CCs back into canonical `(channel, cc, value)`,
/// assembling single-channel NRPN sequences.
#[derive(Debug, Default, Clone)]
pub struct WireDecoder {
    nrpn_msb: Option<u8>,
    nrpn_lsb: Option<u8>,
}

impl WireDecoder {
    pub fn decode(&mut self, layout: &WireLayout, channel: u8, num: u8, value: u8) -> Option<(u8, u8, u8)> {
        let g = layout.global();
        if channel == g {
            match num {
                cc::CC_NRPN_MSB => {
                    self.nrpn_msb = Some(value);
                    return None;
                }
                cc::CC_NRPN_LSB => {
                    self.nrpn_lsb = Some(value);
                    return None;
                }
                cc::CC_DATA_ENTRY_MSB => {
                    let (Some(unit), Some(param)) = (self.nrpn_msb, self.nrpn_lsb) else { return None };
                    return (unit <= 2 && panel::ALL.contains(&param)).then(|| (nrpn_unit(unit), param, value));
                }
                _ if mixer::ALL.contains(&num) => return Some((cc::MIXER_CHANNEL, num, value)),
                _ => {}
            }
        }
        (layout.multi_channel && channel < 3 && panel::ALL.contains(&num)).then_some((channel, num, value))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_channel_puts_mixer_on_global_and_panels_on_fixed_channels() {
        let l = WireLayout { global_channel: 5, multi_channel: true };
        assert_eq!(l.encode([0xB0, mixer::CH1_VOLUME, 90]), vec![[0xB5, mixer::CH1_VOLUME, 90]]);
        assert_eq!(l.encode([0xB2, panel::DLPF_CUTOFF, 70]), vec![[0xB2, panel::DLPF_CUTOFF, 70]]);
        assert_eq!(l.note_channels(), vec![0, 1, 2]);
    }

    #[test]
    fn single_channel_uses_nrpn_with_reversed_units() {
        let l = WireLayout { global_channel: 0, multi_channel: false };
        // LEFT panel (canonical channel 1) is NRPN unit 2.
        assert_eq!(l.encode([0xB0, panel::DLPF_CUTOFF, 70]), vec![[0xB0, 99, 2], [0xB0, 98, 39], [0xB0, 6, 70]]);
        // RIGHT panel is unit 0.
        assert_eq!(l.encode([0xB2, panel::SG_WAVEFORM, 25])[0], [0xB0, 99, 0]);
        assert_eq!(l.note_channels(), vec![0]);
    }

    #[test]
    fn program_select_matches_the_chart() {
        let l = WireLayout { global_channel: 0, multi_channel: true };
        // J-04: bank 9, program 3.
        assert_eq!(l.program_select(9, 3), vec![vec![0xB0, 0, 0], vec![0xB0, 32, 9], vec![0xC0, 3]]);
    }

    #[test]
    fn decoder_round_trips_both_modes() {
        let single = WireLayout { global_channel: 3, multi_channel: false };
        let mut d = WireDecoder::default();
        let mut got = None;
        for m in single.encode([0xB1, panel::RESO_INT, 99]) {
            got = d.decode(&single, m[0] & 0x0F, m[1], m[2]).or(got);
        }
        assert_eq!(got, Some((1, panel::RESO_INT, 99)));
        assert_eq!(d.decode(&single, 3, mixer::GEG_ATTACK, 10), Some((0, mixer::GEG_ATTACK, 10)));

        let multi = WireLayout { global_channel: 3, multi_channel: true };
        let mut d = WireDecoder::default();
        assert_eq!(d.decode(&multi, 2, panel::DLPF_PEAK, 5), Some((2, panel::DLPF_PEAK, 5)));
        assert_eq!(d.decode(&multi, 0, mixer::CH1_VOLUME, 5), None, "mixer lives on the global channel");
    }

    #[test]
    fn panic_includes_the_global_channel() {
        let l = WireLayout { global_channel: 9, multi_channel: true };
        let chans: Vec<u8> = l.panic_messages().iter().map(|m| m[0] & 0x0F).collect();
        assert!(chans.contains(&9) && chans.contains(&2));
    }
}
