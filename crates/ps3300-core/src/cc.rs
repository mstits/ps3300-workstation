//! Korg PS-3300 FS MIDI Implementation Chart v1.00, multi-channel mode.
//!
//! Channel 1 carries PSU-3301 LEFT plus the PSU-3302 mixer and utility unit.
//! Channel 2 carries PSU-3301 CENTER, channel 3 carries PSU-3301 RIGHT.
//! Mixer CC numbers (16..=28) never collide with panel CC numbers (33..=95),
//! so channel 1 can carry both without ambiguity.

/// Zero-based MIDI channel for each PSU-3301 panel (LEFT, CENTER, RIGHT).
pub const PANEL_CHANNELS: [u8; 3] = [0, 1, 2];
/// Zero-based MIDI channel that carries the PSU-3302 mixer and utility unit.
pub const MIXER_CHANNEL: u8 = 0;

/// Lowest note of the 49-key PS-3010 keyboard (C3).
pub const NOTE_MIN: u8 = 48;
/// Highest note of the 49-key PS-3010 keyboard (C7).
pub const NOTE_MAX: u8 = 96;

pub const CC_BANK_SELECT_MSB: u8 = 0;
pub const CC_DATA_ENTRY_MSB: u8 = 6;
pub const CC_BANK_SELECT_LSB: u8 = 32;
pub const CC_DATA_ENTRY_LSB: u8 = 38;
pub const CC_NRPN_LSB: u8 = 98;
pub const CC_NRPN_MSB: u8 = 99;
pub const CC_ALL_SOUND_OFF: u8 = 120;
pub const CC_ALL_NOTES_OFF: u8 = 123;

/// PSU-3302 mixer and utility controls (channel 1 only).
pub mod mixer {
    pub const SH_SYNCHRO: u8 = 16;
    pub const GEG_TRIGGER_AUTO: u8 = 17;
    pub const CH1_ON: u8 = 18;
    pub const CH2_ON: u8 = 19;
    pub const CH3_ON: u8 = 20;
    pub const CH1_VOLUME: u8 = 22;
    pub const CH2_VOLUME: u8 = 23;
    pub const CH3_VOLUME: u8 = 24;
    pub const SH_CLOCK: u8 = 25;
    pub const GEG_DELAY: u8 = 26;
    pub const GEG_ATTACK: u8 = 27;
    pub const GEG_RELEASE: u8 = 28;

    /// Signal mixer ON switch per panel, indexed 0..3.
    pub const CH_ON: [u8; 3] = [CH1_ON, CH2_ON, CH3_ON];
    /// Signal mixer volume per panel, indexed 0..3.
    pub const CH_VOLUME: [u8; 3] = [CH1_VOLUME, CH2_VOLUME, CH3_VOLUME];

    /// Every mixer CC the hardware implements.
    pub const ALL: [u8; 12] = [
        SH_SYNCHRO,
        GEG_TRIGGER_AUTO,
        CH1_ON,
        CH2_ON,
        CH3_ON,
        CH1_VOLUME,
        CH2_VOLUME,
        CH3_VOLUME,
        SH_CLOCK,
        GEG_DELAY,
        GEG_ATTACK,
        GEG_RELEASE,
    ];
}

/// PSU-3301 synthesizer unit controls (identical on channels 1, 2 and 3).
pub mod panel {
    pub const SG_WAVEFORM: u8 = 88;
    pub const SG_PWM: u8 = 33;
    pub const SG_FINE: u8 = 34;
    pub const SG_COARSE: u8 = 35;
    pub const SG_SCALE: u8 = 90;
    pub const SG_MOD_REVERSE: u8 = 91;
    pub const SG_MOD_ON: u8 = 92;
    pub const SG_MOD_MG1: u8 = 36;
    pub const SG_MOD_EXT: u8 = 37;
    pub const DLPF_CUTOFF: u8 = 39;
    pub const DLPF_PEAK: u8 = 40;
    pub const DLPF_KBD_BALANCE: u8 = 41;
    pub const DLPF_EXPAND: u8 = 42;
    pub const DLPF_MOD_ON: u8 = 93;
    pub const DLPF_MOD_MG1: u8 = 43;
    pub const DLPF_MOD_EXT: u8 = 44;
    pub const EM_ATTACK: u8 = 45;
    pub const EM_DECAY: u8 = 46;
    pub const EM_SUSTAIN: u8 = 47;
    pub const EM_RELEASE: u8 = 48;
    pub const KBD_VOLUME_BALANCE: u8 = 49;
    pub const RESO_INT: u8 = 50;
    pub const RESO_1: u8 = 51;
    pub const RESO_2: u8 = 52;
    pub const RESO_3: u8 = 53;
    pub const RESO_MG2_MOD: u8 = 94;
    pub const AMP_MOD: u8 = 54;
    pub const AMP_MOD_ON: u8 = 95;
    pub const MG1_WAVEFORM: u8 = 89;
    pub const MG1_FREQ: u8 = 55;
    pub const MG2_FREQ: u8 = 56;

    /// Temperament trimpots for pitch classes C, C#, D, D#, E, F, F#, G, G#, A, A#, B.
    pub const TEMPERAMENT: [u8; 12] = [57, 58, 59, 60, 61, 62, 80, 81, 82, 83, 84, 85];

    /// Every panel CC the hardware implements, temperament pots included.
    pub const ALL: [u8; 43] = [
        SG_WAVEFORM,
        SG_PWM,
        SG_FINE,
        SG_COARSE,
        SG_SCALE,
        SG_MOD_REVERSE,
        SG_MOD_ON,
        SG_MOD_MG1,
        SG_MOD_EXT,
        DLPF_CUTOFF,
        DLPF_PEAK,
        DLPF_KBD_BALANCE,
        DLPF_EXPAND,
        DLPF_MOD_ON,
        DLPF_MOD_MG1,
        DLPF_MOD_EXT,
        EM_ATTACK,
        EM_DECAY,
        EM_SUSTAIN,
        EM_RELEASE,
        KBD_VOLUME_BALANCE,
        RESO_INT,
        RESO_1,
        RESO_2,
        RESO_3,
        RESO_MG2_MOD,
        AMP_MOD,
        AMP_MOD_ON,
        MG1_WAVEFORM,
        MG1_FREQ,
        MG2_FREQ,
        TEMPERAMENT[0],
        TEMPERAMENT[1],
        TEMPERAMENT[2],
        TEMPERAMENT[3],
        TEMPERAMENT[4],
        TEMPERAMENT[5],
        TEMPERAMENT[6],
        TEMPERAMENT[7],
        TEMPERAMENT[8],
        TEMPERAMENT[9],
        TEMPERAMENT[10],
        TEMPERAMENT[11],
    ];
}

/// Pitch class names in temperament-pot order.
pub const PITCH_CLASS_NAMES: [&str; 12] =
    ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

/// Panel display names in channel order.
pub const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_and_panel_ccs_never_collide_on_channel_one() {
        for m in mixer::ALL {
            assert!(!panel::ALL.contains(&m), "CC {m} is claimed twice on channel 1");
        }
    }

    #[test]
    fn panel_ccs_are_unique() {
        let mut seen = [false; 128];
        for cc in panel::ALL {
            assert!(!seen[cc as usize], "duplicate panel CC {cc}");
            seen[cc as usize] = true;
        }
    }
}
