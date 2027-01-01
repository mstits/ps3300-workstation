//! Raw MIDI channel-voice message builders.

use ps3300_core::cc;

pub fn control_change(channel: u8, cc: u8, value: u8) -> [u8; 3] {
    [0xB0 | (channel & 0x0F), cc & 0x7F, value & 0x7F]
}

pub fn note_on(channel: u8, note: u8, velocity: u8) -> [u8; 3] {
    [0x90 | (channel & 0x0F), note & 0x7F, velocity.clamp(1, 127)]
}

pub fn note_off(channel: u8, note: u8) -> [u8; 3] {
    [0x80 | (channel & 0x0F), note & 0x7F, 0]
}

/// 14-bit NRPN write: CC 99/98 select the parameter, CC 6/38 carry the value.
pub fn nrpn(channel: u8, param: u16, value: u16) -> Vec<[u8; 3]> {
    vec![
        control_change(channel, cc::CC_NRPN_MSB, ((param >> 7) & 0x7F) as u8),
        control_change(channel, cc::CC_NRPN_LSB, (param & 0x7F) as u8),
        control_change(channel, cc::CC_DATA_ENTRY_MSB, ((value >> 7) & 0x7F) as u8),
        control_change(channel, cc::CC_DATA_ENTRY_LSB, (value & 0x7F) as u8),
    ]
}

/// A decoded incoming channel message we care about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incoming {
    ControlChange { channel: u8, cc: u8, value: u8 },
    ProgramChange { channel: u8, program: u8 },
    /// A key went down on the synth's own keyboard.
    NoteOn { channel: u8, note: u8, velocity: u8 },
    /// A key came up. A note-on at velocity 0 is read as this.
    NoteOff { channel: u8, note: u8, velocity: u8 },
    Other,
}

pub fn parse(bytes: &[u8]) -> Incoming {
    match bytes {
        [status, cc, value, ..] if status & 0xF0 == 0xB0 => {
            Incoming::ControlChange { channel: status & 0x0F, cc: cc & 0x7F, value: value & 0x7F }
        }
        [status, program, ..] if status & 0xF0 == 0xC0 => {
            Incoming::ProgramChange { channel: status & 0x0F, program: program & 0x7F }
        }
        [status, note, velocity, ..] if status & 0xF0 == 0x90 && velocity & 0x7F != 0 => {
            Incoming::NoteOn { channel: status & 0x0F, note: note & 0x7F, velocity: velocity & 0x7F }
        }
        [status, note, velocity, ..] if matches!(status & 0xF0, 0x80 | 0x90) => {
            Incoming::NoteOff { channel: status & 0x0F, note: note & 0x7F, velocity: velocity & 0x7F }
        }
        _ => Incoming::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_build() {
        assert_eq!(parse(&control_change(2, 39, 100)), Incoming::ControlChange { channel: 2, cc: 39, value: 100 });
        assert_eq!(parse(&[0xC0, 5]), Incoming::ProgramChange { channel: 0, program: 5 });
        assert_eq!(parse(&[0xF8]), Incoming::Other);
        assert_eq!(note_on(1, 60, 0)[2], 1);
        assert_eq!(nrpn(0, 300, 1000)[0], [0xB0, 99, 2]);
    }

    #[test]
    fn parses_notes_from_the_keyboard() {
        assert_eq!(parse(&[0x92, 60, 100]), Incoming::NoteOn { channel: 2, note: 60, velocity: 100 });
        assert_eq!(parse(&[0x80, 61, 64]), Incoming::NoteOff { channel: 0, note: 61, velocity: 64 });
        // Running-status keyboards send a note-on at velocity 0 for a release.
        assert_eq!(parse(&[0x9F, 62, 0]), Incoming::NoteOff { channel: 15, note: 62, velocity: 0 });
        assert_eq!(parse(&[0x90, 60]), Incoming::Other, "a truncated note is not a note");
    }
}
