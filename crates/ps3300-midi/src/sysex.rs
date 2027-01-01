//! System Exclusive for the Korg PS-3300 (MIDI Implementation rev 1.00):
//! Universal Device Inquiry, and Korg exclusive messages framed
//! `F0 42 3g 00 01 6E <function> <data..> F7`.
//!
//! A program is 640 bytes (Table 1): a 64-byte PSU-3302 block, then three
//! 192-byte PSU-3301 blocks (Table 2) in the order RIGHT, CENTER, LEFT.
//! Continuous values are 10-bit (0 to 1023), little-endian over two bytes.
//! On the wire the 640 bytes are 7-bit packed into 732.

use ps3300_core::cc::{mixer, panel};
use ps3300_core::hardware::{CcTarget, HardwarePatch, PatchMetadata, ProgramSlot};

pub const SYSEX_START: u8 = 0xF0;
pub const SYSEX_END: u8 = 0xF7;
pub const KORG_ID: u8 = 0x42;

/// Universal Device Inquiry, all-call.
pub const DEVICE_INQUIRY: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SysExError {
    #[error("message does not start with F0 and end with F7")]
    Unframed,
    #[error("not a Korg exclusive message")]
    NotKorg,
    #[error("payload byte {0:#04x} has the high bit set")]
    HighBit(u8),
    #[error("message is too short")]
    Short,
}

/// Reply to a Universal Device Inquiry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub device_id: u8,
    pub manufacturer: Vec<u8>,
    pub family: u16,
    pub member: u16,
    pub version: [u8; 4],
}

impl DeviceIdentity {
    pub fn is_korg(&self) -> bool {
        self.manufacturer == [KORG_ID]
    }
}

/// Parse `F0 7E <dev> 06 02 <mfr> <fam lo> <fam hi> <mem lo> <mem hi> <v1..v4> F7`.
pub fn parse_identity_reply(msg: &[u8]) -> Option<DeviceIdentity> {
    if msg.len() < 15 || msg[0] != SYSEX_START || msg[1] != 0x7E || msg[3] != 0x06 || msg[4] != 0x02 {
        return None;
    }
    let (manufacturer, rest) = if msg[5] == 0x00 { (msg[5..8].to_vec(), &msg[8..]) } else { (vec![msg[5]], &msg[6..]) };
    if rest.len() < 9 {
        return None;
    }
    Some(DeviceIdentity {
        device_id: msg[2],
        manufacturer,
        family: u16::from(rest[0]) | (u16::from(rest[1]) << 7),
        member: u16::from(rest[2]) | (u16::from(rest[3]) << 7),
        version: [rest[4], rest[5], rest[6], rest[7]],
    })
}

/// A Korg exclusive message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KorgExclusive {
    /// Global channel `0..=15`, sent as `3g`.
    pub channel: u8,
    /// Model ID bytes (one byte on older Korgs, `00 01 xx` style on newer ones).
    pub model_id: Vec<u8>,
    pub function: u8,
    pub data: Vec<u8>,
}

impl KorgExclusive {
    pub fn encode(&self) -> Result<Vec<u8>, SysExError> {
        let mut out = vec![SYSEX_START, KORG_ID, 0x30 | (self.channel & 0x0F)];
        for &b in self.model_id.iter().chain(std::iter::once(&self.function)).chain(&self.data) {
            if b & 0x80 != 0 {
                return Err(SysExError::HighBit(b));
            }
            out.push(b);
        }
        out.push(SYSEX_END);
        Ok(out)
    }

    /// Decode, given how many model-ID bytes this device uses.
    pub fn decode(msg: &[u8], model_id_len: usize) -> Result<Self, SysExError> {
        if msg.first() != Some(&SYSEX_START) || msg.last() != Some(&SYSEX_END) {
            return Err(SysExError::Unframed);
        }
        if msg.get(1) != Some(&KORG_ID) || msg.get(2).is_none_or(|b| b & 0xF0 != 0x30) {
            return Err(SysExError::NotKorg);
        }
        let body = &msg[3..msg.len() - 1];
        if body.len() < model_id_len + 1 {
            return Err(SysExError::Short);
        }
        if let Some(&b) = body.iter().find(|b| **b & 0x80 != 0) {
            return Err(SysExError::HighBit(b));
        }
        Ok(Self {
            channel: msg[2] & 0x0F,
            model_id: body[..model_id_len].to_vec(),
            function: body[model_id_len],
            data: body[model_id_len + 1..].to_vec(),
        })
    }
}

/// Korg 7-to-8 packing: every 7 data bytes are preceded by one byte holding
/// their high bits.
pub fn pack_7bit(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len().div_ceil(7));
    for chunk in data.chunks(7) {
        let mut msb = 0u8;
        for (i, b) in chunk.iter().enumerate() {
            msb |= (b >> 7) << i;
        }
        out.push(msb);
        out.extend(chunk.iter().map(|b| b & 0x7F));
    }
    out
}

pub fn unpack_7bit(packed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(packed.len());
    for chunk in packed.chunks(8) {
        let Some((&msb, rest)) = chunk.split_first() else { continue };
        for (i, b) in rest.iter().enumerate() {
            out.push(b | (((msb >> i) & 1) << 7));
        }
    }
    out
}

/// PS-3300 model ID bytes after `3g` in a Korg exclusive header.
pub const PS3300_MODEL_ID: [u8; 3] = [0x00, 0x01, 0x6E];
/// Device Inquiry family code `6E 01` as a 14-bit number.
pub const PS3300_FAMILY: u16 = 0x6E | (0x01 << 7);
pub const PS3300_MEMBER: u16 = 0x01;

pub const FUNC_CURRENT_DUMP_REQUEST: u8 = 0x11;
pub const FUNC_PROGRAM_DUMP_REQUEST: u8 = 0x1D;
pub const FUNC_CURRENT_DUMP: u8 = 0x41;
pub const FUNC_PROGRAM_DUMP: u8 = 0x4D;

/// Unpacked program size.
pub const PROGRAM_BYTES: usize = 640;
/// Packed (7-bit) program size on the wire.
pub const PACKED_PROGRAM_BYTES: usize = 732;
const MIXER_BLOCK: usize = 64;
const PANEL_BLOCK: usize = 192;

impl DeviceIdentity {
    pub fn is_ps3300(&self) -> bool {
        self.is_korg() && self.family == PS3300_FAMILY && self.member == PS3300_MEMBER
    }
}

/// Status reply (function `2x`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpStatus {
    LoadCompleted,
    Busy,
    ParameterError,
    NoData,
    Timeout,
    DataError,
    Unknown(u8),
}

impl DumpStatus {
    pub fn from_function(f: u8) -> Option<Self> {
        Some(match f {
            0x23 => Self::LoadCompleted,
            0x24 => Self::Busy,
            0x26 => Self::ParameterError,
            0x27 => Self::NoData,
            0x28 => Self::Timeout,
            0x29 => Self::DataError,
            0x20..=0x2F => Self::Unknown(f),
            _ => return None,
        })
    }

    pub fn is_ack(self) -> bool {
        self == Self::LoadCompleted
    }

    /// The function byte and Korg's name for it, for the log.
    pub fn technical(self) -> String {
        let (function, name) = match self {
            Self::LoadCompleted => (0x23, "data load completed"),
            Self::Busy => (0x24, "busy"),
            Self::ParameterError => (0x26, "parameter error"),
            Self::NoData => (0x27, "no data"),
            Self::Timeout => (0x28, "timeout"),
            Self::DataError => (0x29, "data error"),
            Self::Unknown(f) => (f, "not a status the app knows"),
        };
        format!("status {function:02X}h, {name}")
    }

    /// What the synth said, as one plain sentence for the window. The synth also answers a request
    /// for a stored program with one of these, so a refusal does not say that a sound was sent.
    pub fn sentence(self) -> &'static str {
        match self {
            Self::LoadCompleted => "The synth took the sound.",
            Self::Busy => "The synth was busy and did not do what it was asked. Try again in a moment.",
            Self::ParameterError => "The synth refused a value it was sent.",
            Self::NoData => "The synth has nothing stored in the place it was asked about.",
            Self::Timeout => "The synth ran out of time and did not do what it was asked.",
            Self::DataError => "The synth reported an error in the data and did not do what it was asked.",
            Self::Unknown(_) => "The synth gave an answer the app does not know. The log has its number.",
        }
    }
}

/// A decoded PS-3300 exclusive message.
#[derive(Debug, Clone, PartialEq)]
pub enum Ps3300Exclusive {
    /// Edit buffer contents (function 41).
    CurrentProgram(HardwarePatch),
    /// One stored program (function 4D).
    Program(ProgramSlot, HardwarePatch),
    Status(DumpStatus),
}

fn ps3300(channel: u8, function: u8, data: Vec<u8>) -> Vec<u8> {
    KorgExclusive { channel, model_id: PS3300_MODEL_ID.to_vec(), function, data }
        .encode()
        .unwrap_or_default()
}

/// Ask for the edit buffer. `global` is the zero-based Global channel.
pub fn current_dump_request(global: u8) -> Vec<u8> {
    ps3300(global, FUNC_CURRENT_DUMP_REQUEST, Vec::new())
}

/// True for an edit-buffer request (11h) on any channel, byte for byte as
/// [`current_dump_request`] builds it.
pub fn is_current_dump_request(msg: &[u8]) -> bool {
    match msg {
        [SYSEX_START, KORG_ID, ch, ..] if ch & 0xF0 == 0x30 => msg == current_dump_request(ch & 0x0F).as_slice(),
        _ => false,
    }
}

/// Ask for one stored program.
pub fn program_dump_request(global: u8, slot: ProgramSlot) -> Vec<u8> {
    ps3300(global, FUNC_PROGRAM_DUMP_REQUEST, vec![slot.bank.min(15), slot.program.min(15)])
}

/// Write `patch` into the synth's edit buffer, built from a blank image.
/// Prefer [`current_dump_image`] with the image the synth last sent.
pub fn current_dump(global: u8, patch: &HardwarePatch) -> Vec<u8> {
    current_dump_image(global, &ProgramImage::from_patch(patch))
}

/// Write `image` into the synth's edit buffer.
pub fn current_dump_image(global: u8, image: &ProgramImage) -> Vec<u8> {
    ps3300(global, FUNC_CURRENT_DUMP, pack_7bit(image.as_bytes()))
}

/// Write `image` into internal memory at `slot`. There is no form that takes
/// a patch: a slot is written only from an image, normally the slot's own
/// backup with the changes applied (see [`ProgramImage::with_patch`]).
pub fn program_dump(global: u8, slot: ProgramSlot, image: &ProgramImage) -> Vec<u8> {
    let mut data = vec![slot.bank.min(15), slot.program.min(15)];
    data.extend(pack_7bit(image.as_bytes()));
    ps3300(global, FUNC_PROGRAM_DUMP, data)
}

/// The 640-byte image inside an edit-buffer (41h) or program (4Dh) dump,
/// with the slot for a program dump. `None` for any other message, or for one
/// [`ProgramImage::from_dump`] refuses.
pub fn dump_image(msg: &[u8]) -> Option<(Option<ProgramSlot>, ProgramImage)> {
    ProgramImage::from_dump(msg).ok()
}

/// Decode any PS-3300 exclusive message we understand. A dump (41h or 4Dh) is read through
/// [`ProgramImage::from_dump`], so it decodes here exactly when [`dump_image`] reads it.
pub fn parse_ps3300(msg: &[u8]) -> Option<Ps3300Exclusive> {
    let m = KorgExclusive::decode(msg, PS3300_MODEL_ID.len()).ok()?;
    if m.model_id != PS3300_MODEL_ID {
        return None;
    }
    match m.function {
        FUNC_CURRENT_DUMP | FUNC_PROGRAM_DUMP => match ProgramImage::from_dump(msg).ok()? {
            (None, image) => Some(Ps3300Exclusive::CurrentProgram(image.patch())),
            (Some(slot), image) => Some(Ps3300Exclusive::Program(slot, image.patch())),
        },
        f => DumpStatus::from_function(f).map(Ps3300Exclusive::Status),
    }
}

/// The unpacked 640-byte program inside an edit-buffer dump (41h), or why
/// the message is not one. A program dump (4Dh) writes a stored slot and is
/// always refused here, whatever its length. The length rule is
/// [`ProgramImage::from_dump`]'s.
pub fn edit_buffer_image(msg: &[u8]) -> Result<Vec<u8>, String> {
    let m = KorgExclusive::decode(msg, PS3300_MODEL_ID.len()).map_err(|e| e.to_string())?;
    if m.model_id != PS3300_MODEL_ID {
        return Err(format!("model ID {:02X?} is not the PS-3300's", m.model_id));
    }
    if m.function != FUNC_CURRENT_DUMP {
        return Err(format!("function {:02X}h is not an edit-buffer dump (41h)", m.function));
    }
    ProgramImage::from_dump(msg).map(|(_, image)| image.as_bytes().to_vec())
}

/// Width in bytes of a field kind in the 640-byte image.
fn field_width(kind: Field) -> usize {
    match kind {
        Field::Switch | Field::Index(_) => 1,
        Field::Unit | Field::Centered => 2,
    }
}

/// The control whose value lives at `offset` of the 640-byte image, if the
/// workstation maps that byte.
pub fn mapped_field_at(offset: usize) -> Option<(CcTarget, u8)> {
    let hit = |map: &[(usize, u8, Field)], at: usize| map.iter().find(|(o, _, k)| (*o..*o + field_width(*k)).contains(&at)).map(|(_, cc, _)| *cc);
    if offset < MIXER_BLOCK {
        return hit(&MIXER_MAP, offset).map(|cc| (CcTarget::Mixer, cc));
    }
    if offset >= PROGRAM_BYTES {
        return None;
    }
    let rel = offset - MIXER_BLOCK;
    let panel = 2 - (rel / PANEL_BLOCK) as u8;
    hit(&PANEL_MAP, rel % PANEL_BLOCK).map(|cc| (CcTarget::Panel(panel), cc))
}

/// Where a 10-bit control lives in the 640-byte image: its byte offset and whether it is bipolar
/// (FINE, COARSE, the balances and temperament, 0 on `codec::TEN_BIT_ZERO`). `None` for a switch, a selector or a control the image
/// does not map.
pub fn ten_bit_field(target: CcTarget, cc: u8) -> Option<(usize, bool)> {
    let pick = |map: &[(usize, u8, Field)]| {
        map.iter().find(|(_, c, _)| *c == cc).and_then(|&(at, _, kind)| match kind {
            Field::Unit => Some((at, false)),
            Field::Centered => Some((at, true)),
            Field::Switch | Field::Index(_) => None,
        })
    };
    match target {
        CcTarget::Mixer => pick(&MIXER_MAP),
        CcTarget::Panel(p) if p < 3 => pick(&PANEL_MAP).map(|(at, centered)| (panel_offset(usize::from(p)) + at, centered)),
        CcTarget::Panel(_) => None,
    }
}

/// What one byte of the 640-byte image holds, as far as the workstation knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteClass {
    /// "MXER" or "PNEL": an image without them is not a program.
    Marker,
    /// A byte of a control the workstation maps.
    Mapped { target: CcTarget, cc: u8, part: MappedPart },
    /// The program name (mixer 16 to 47) or a panel's two text fields (160 to 191).
    Text,
    /// A byte the workstation neither reads nor writes.
    Unmapped,
}

/// Which byte of a mapped control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappedPart {
    /// A 0/1 switch.
    Switch,
    /// A selector with this many positions, stored as an index.
    Selector(u8),
    /// The low 8 bits of a 10-bit value.
    TenBitLow,
    /// The byte holding bits 8 and 9 of a 10-bit value; its bits 2 to 7 are spare.
    TenBitHigh,
}

impl MappedPart {
    /// Bits of the byte the control does not use.
    pub fn spare_mask(self) -> u8 {
        match self {
            MappedPart::Switch => 0xFE,
            MappedPart::Selector(n) => !(n.max(1).next_power_of_two().wrapping_sub(1)),
            MappedPart::TenBitLow => 0x00,
            MappedPart::TenBitHigh => 0xFC,
        }
    }
}

/// What the byte at `offset` of the 640-byte image holds; `None` past the end.
pub fn byte_class(offset: usize) -> Option<ByteClass> {
    let part = |map: &[(usize, u8, Field)], at: usize| {
        map.iter().find(|(o, _, k)| (*o..*o + field_width(*k)).contains(&at)).map(|&(o, cc, k)| {
            let part = match k {
                Field::Switch => MappedPart::Switch,
                Field::Index(n) => MappedPart::Selector(n),
                Field::Unit | Field::Centered if at == o => MappedPart::TenBitLow,
                Field::Unit | Field::Centered => MappedPart::TenBitHigh,
            };
            (cc, part)
        })
    };
    if offset >= PROGRAM_BYTES {
        return None;
    }
    if offset < MIXER_BLOCK {
        return Some(if offset < 4 {
            ByteClass::Marker
        } else if (NAME_AT..NAME_AT + NAME_LEN).contains(&offset) {
            ByteClass::Text
        } else if let Some((cc, part)) = part(&MIXER_MAP, offset) {
            ByteClass::Mapped { target: CcTarget::Mixer, cc, part }
        } else {
            ByteClass::Unmapped
        });
    }
    let rel = offset - MIXER_BLOCK;
    let (panel, o) = (2 - (rel / PANEL_BLOCK) as u8, rel % PANEL_BLOCK);
    Some(if o < 4 {
        ByteClass::Marker
    } else if o >= PANEL_TEXT_AT[0] {
        ByteClass::Text
    } else if let Some((cc, part)) = part(&PANEL_MAP, o) {
        ByteClass::Mapped { target: CcTarget::Panel(panel), cc, part }
    } else {
        ByteClass::Unmapped
    })
}

#[derive(Clone, Copy)]
enum Field {
    /// 0/1 switch at one byte.
    Switch,
    /// Selector position index at one byte.
    Index(u8),
    /// 10-bit continuous value over two bytes.
    Unit,
    /// 10-bit bipolar value (FINE, COARSE, the balances and temperament): the same CC map as
    /// `Unit`, 0 on `codec::TEN_BIT_ZERO` (516), where CC 64 lands.
    Centered,
}

/// PSU-3302 fields: (offset in Table 1, CC, kind).
const MIXER_MAP: [(usize, u8, Field); 12] = [
    (8, mixer::SH_SYNCHRO, Field::Switch),
    (9, mixer::GEG_TRIGGER_AUTO, Field::Switch),
    (10, mixer::CH1_ON, Field::Switch),
    (11, mixer::CH2_ON, Field::Switch),
    (12, mixer::CH3_ON, Field::Switch),
    (48, mixer::CH1_VOLUME, Field::Unit),
    (50, mixer::CH2_VOLUME, Field::Unit),
    (52, mixer::CH3_VOLUME, Field::Unit),
    (54, mixer::SH_CLOCK, Field::Unit),
    (56, mixer::GEG_DELAY, Field::Unit),
    (58, mixer::GEG_ATTACK, Field::Unit),
    (60, mixer::GEG_RELEASE, Field::Unit),
];

/// PSU-3301 fields: (offset in Table 2, CC, kind).
const PANEL_MAP: [(usize, u8, Field); 43] = [
    (16, panel::SG_WAVEFORM, Field::Index(6)),
    (17, panel::MG1_WAVEFORM, Field::Index(6)),
    (18, panel::SG_SCALE, Field::Index(4)),
    (19, panel::SG_MOD_REVERSE, Field::Switch),
    (20, panel::SG_MOD_ON, Field::Switch),
    (21, panel::DLPF_MOD_ON, Field::Switch),
    (22, panel::RESO_MG2_MOD, Field::Switch),
    (23, panel::AMP_MOD_ON, Field::Switch),
    (32, panel::SG_PWM, Field::Unit),
    (34, panel::SG_FINE, Field::Centered),
    (36, panel::SG_COARSE, Field::Centered),
    (38, panel::SG_MOD_MG1, Field::Unit),
    (40, panel::SG_MOD_EXT, Field::Unit),
    (48, panel::DLPF_CUTOFF, Field::Unit),
    (50, panel::DLPF_PEAK, Field::Unit),
    (52, panel::DLPF_KBD_BALANCE, Field::Centered),
    (54, panel::DLPF_EXPAND, Field::Unit),
    (56, panel::DLPF_MOD_MG1, Field::Unit),
    (58, panel::DLPF_MOD_EXT, Field::Unit),
    (64, panel::EM_ATTACK, Field::Unit),
    (66, panel::EM_DECAY, Field::Unit),
    (68, panel::EM_SUSTAIN, Field::Unit),
    (70, panel::EM_RELEASE, Field::Unit),
    (72, panel::KBD_VOLUME_BALANCE, Field::Centered),
    (80, panel::RESO_INT, Field::Unit),
    (82, panel::RESO_1, Field::Unit),
    (84, panel::RESO_2, Field::Unit),
    (86, panel::RESO_3, Field::Unit),
    (96, panel::AMP_MOD, Field::Unit),
    (98, panel::MG1_FREQ, Field::Unit),
    (100, panel::MG2_FREQ, Field::Unit),
    (112, panel::TEMPERAMENT[0], Field::Centered),
    (114, panel::TEMPERAMENT[1], Field::Centered),
    (116, panel::TEMPERAMENT[2], Field::Centered),
    (118, panel::TEMPERAMENT[3], Field::Centered),
    (120, panel::TEMPERAMENT[4], Field::Centered),
    (122, panel::TEMPERAMENT[5], Field::Centered),
    (124, panel::TEMPERAMENT[6], Field::Centered),
    (126, panel::TEMPERAMENT[7], Field::Centered),
    (128, panel::TEMPERAMENT[8], Field::Centered),
    (130, panel::TEMPERAMENT[9], Field::Centered),
    (132, panel::TEMPERAMENT[10], Field::Centered),
    (134, panel::TEMPERAMENT[11], Field::Centered),
];

/// Byte offset of a panel block; panel 0 is LEFT, stored last.
fn panel_offset(p: usize) -> usize {
    MIXER_BLOCK + (2 - p.min(2)) * PANEL_BLOCK
}

/// The synth's CC to 10-bit map, the same for every continuous field: `codec::cc_to_ten_bit`.
pub use ps3300_core::codec::cc_to_ten_bit as cc_to_10bit;
/// A bipolar field's 10-bit value (FINE, the pots) to the nearest CC, the inverse of
/// [`cc_to_10bit`]: `codec::ten_bit_to_cc`. A unipolar field reads through
/// `codec::unit_ten_bit_to_cc`; the two differ only halfway between two CCs.
pub use ps3300_core::codec::ten_bit_to_cc as tenbit_to_cc;

/// Write a changed field. A 10-bit field takes the full-scale value of the
/// 7-bit one, the inverse [`get_field`] reads back; the high byte keeps any
/// bits above the two it uses.
fn put_field(buf: &mut [u8], at: usize, kind: Field, cc: u8) {
    match kind {
        Field::Switch => buf[at] = u8::from(cc >= 64),
        Field::Index(n) => buf[at] = ps3300_core::codec::cc_to_selector(cc, n),
        Field::Unit | Field::Centered => {
            let x = cc_to_10bit(cc);
            buf[at] = (x & 0xFF) as u8;
            buf[at + 1] = (buf[at + 1] & !0x03) | (x >> 8) as u8;
        }
    }
}

fn get_field(buf: &[u8], at: usize, kind: Field) -> u8 {
    match kind {
        Field::Switch => if buf[at] != 0 { 127 } else { 0 },
        Field::Index(n) => ps3300_core::codec::selector_to_cc(buf[at].min(n - 1), n),
        Field::Unit | Field::Centered => {
            let x = u16::from(buf[at]) | (u16::from(buf[at + 1] & 0x03) << 8);
            if matches!(kind, Field::Centered) { tenbit_to_cc(x) } else { ps3300_core::codec::unit_ten_bit_to_cc(x) }
        }
    }
}

/// `text` as it would be stored in a field of `len` bytes and read back.
fn sanitized_ascii(text: &str, len: usize) -> String {
    text.bytes().filter(|b| (0x20..0x7F).contains(b)).take(len).map(char::from).collect::<String>().trim().to_string()
}

fn put_ascii(buf: &mut [u8], at: usize, len: usize, text: &str) {
    let bytes: Vec<u8> = text.bytes().filter(|b| (0x20..0x7F).contains(b)).take(len).collect();
    buf[at..at + len].fill(b' ');
    buf[at..at + bytes.len()].copy_from_slice(&bytes);
}

fn get_ascii(buf: &[u8], at: usize, len: usize) -> String {
    buf[at..at + len].iter().filter(|b| (0x20..0x7F).contains(*b)).map(|&b| char::from(b)).collect::<String>().trim().to_string()
}

/// Offset and length of the program name in the mixer block.
const NAME_AT: usize = 16;
const NAME_LEN: usize = 32;
/// Offsets of the two 16-byte text fields in each panel block. The
/// workstation does not know what they hold; it keeps them as read.
const PANEL_TEXT_AT: [usize; 2] = [160, 176];
const PANEL_TEXT_LEN: usize = 16;

/// One program as 640 unpacked bytes (Table 1 and Table 2).
///
/// An image read from the synth keeps every byte it came with: the names,
/// the bytes the workstation does not map, and the low bits of each 10-bit
/// value. [`ProgramImage::with_patch`] changes only the fields whose 7-bit
/// value differs from the patch, so writing a slot from its own backup
/// changes nothing the edit did not touch. Measured on 2026-12-09: the synth
/// keeps whatever 640 bytes it is sent, so the image is what lands in memory.
#[derive(Clone, PartialEq, Eq)]
pub struct ProgramImage([u8; PROGRAM_BYTES]);

impl std::fmt::Debug for ProgramImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProgramImage").field("name", &self.name()).finish_non_exhaustive()
    }
}

impl ProgramImage {
    /// The image in `b`, which must be exactly one program with its MXER and
    /// three PNEL markers.
    pub fn from_bytes(b: &[u8]) -> Option<Self> {
        let bytes: [u8; PROGRAM_BYTES] = b.try_into().ok()?;
        let ok = &bytes[0..4] == b"MXER" && (0..3).all(|p| &bytes[panel_offset(p)..panel_offset(p) + 4] == b"PNEL");
        ok.then_some(Self(bytes))
    }

    /// A program with nothing read from the synth: the block markers, spaces
    /// in the text fields and zeros everywhere else. Modify flags and the
    /// checksum stay 0, as Korg recommends for dumps from a computer. Writing
    /// this to a slot loses what the slot held; use it only where there is
    /// no image to start from.
    pub fn blank() -> Self {
        let mut b = [0u8; PROGRAM_BYTES];
        b[0..4].copy_from_slice(b"MXER");
        b[4] = 2;
        put_ascii(&mut b, NAME_AT, NAME_LEN, "");
        for p in 0..3 {
            let base = panel_offset(p);
            b[base..base + 4].copy_from_slice(b"PNEL");
            for at in PANEL_TEXT_AT {
                put_ascii(&mut b, base + at, PANEL_TEXT_LEN, "");
            }
        }
        Self(b)
    }

    /// [`ProgramImage::blank`] with `patch` applied.
    pub fn from_patch(patch: &HardwarePatch) -> Self {
        Self::blank().with_patch(patch)
    }

    /// The image inside an edit-buffer (41h) or program (4Dh) dump, with the slot for a program
    /// dump, or why the message is not one. This is the one length rule every reader of a dump
    /// goes through ([`dump_image`], [`parse_ps3300`], [`edit_buffer_image`]): after the function
    /// byte (and a 4Dh's two slot bytes) come exactly [`PACKED_PROGRAM_BYTES`] packed bytes, which
    /// unpack to exactly one program with its MXER and PNEL markers. A dump with a byte more or
    /// less is refused by every reader alike, so the patch and the image read from one message
    /// can never be two versions of it.
    pub fn from_dump(msg: &[u8]) -> Result<(Option<ProgramSlot>, ProgramImage), String> {
        let m = KorgExclusive::decode(msg, PS3300_MODEL_ID.len()).map_err(|e| e.to_string())?;
        if m.model_id != PS3300_MODEL_ID {
            return Err(format!("model ID {:02X?} is not the PS-3300's", m.model_id));
        }
        let (slot, packed) = match m.function {
            FUNC_CURRENT_DUMP => (None, &m.data[..]),
            FUNC_PROGRAM_DUMP if m.data.len() >= 2 => (Some(ProgramSlot::new(m.data[0], m.data[1])), &m.data[2..]),
            FUNC_PROGRAM_DUMP => return Err("a program dump (4Dh) without its two slot bytes".into()),
            f => return Err(format!("function {f:02X}h is not a dump (41h or 4Dh)")),
        };
        if packed.len() != PACKED_PROGRAM_BYTES {
            return Err(format!("{} packed program bytes; a dump carries {PACKED_PROGRAM_BYTES}", packed.len()));
        }
        let image = Self::from_bytes(&unpack_7bit(packed)).ok_or("the program inside lacks its MXER and PNEL block markers")?;
        Ok((slot, image))
    }

    pub fn as_bytes(&self) -> &[u8; PROGRAM_BYTES] {
        &self.0
    }

    /// The program name at offset 16, trimmed, printable ASCII only.
    pub fn name(&self) -> String {
        get_ascii(&self.0, NAME_AT, NAME_LEN)
    }

    /// The two text fields of each panel, LEFT first, trimmed.
    pub fn panel_texts(&self) -> [[String; 2]; 3] {
        std::array::from_fn(|p| PANEL_TEXT_AT.map(|at| get_ascii(&self.0, panel_offset(p) + at, PANEL_TEXT_LEN)))
    }

    /// The mapped fields and the name as a patch.
    pub fn patch(&self) -> HardwarePatch {
        let b = &self.0;
        let mut patch = HardwarePatch::default();
        patch.virtual_cables.clear();
        patch.metadata = PatchMetadata { name: self.name(), ..PatchMetadata::default() };
        for (at, cc, kind) in MIXER_MAP {
            patch.set(CcTarget::Mixer, cc, get_field(b, at, kind));
        }
        for p in 0..3 {
            let base = panel_offset(p);
            for (at, cc, kind) in PANEL_MAP {
                patch.set(CcTarget::Panel(p as u8), cc, get_field(b, base + at, kind));
            }
        }
        patch
    }

    /// Apply `patch` in place and return the fields it changed. A field whose
    /// 7-bit value already matches keeps its bytes, low bits included. The
    /// name changes only when the patch has a non-empty one that differs.
    /// Nothing else in the image is touched.
    pub fn apply(&mut self, patch: &HardwarePatch) -> Vec<(CcTarget, u8)> {
        self.apply_with_precision(patch, None)
    }

    /// Keep a confirmed continuous control's exact setting only while it agrees with the
    /// approved patch. Preserve the destination's reserved bits and unrelated fields.
    pub(crate) fn apply_with_precision(&mut self, patch: &HardwarePatch, exact: Option<&Self>) -> Vec<(CcTarget, u8)> {
        let mut changed = Vec::new();
        let name = patch.metadata.name.trim();
        if !name.is_empty() && sanitized_ascii(name, NAME_LEN) != self.name() {
            put_ascii(&mut self.0, NAME_AT, NAME_LEN, name);
        }
        let mut field = |target: CcTarget, at: usize, cc: u8, kind: Field| {
            let want = patch.get(target, cc);
            if let Some(src) = exact
                && matches!(kind, Field::Unit | Field::Centered)
                && get_field(&src.0, at, kind) == want
            {
                if let Some(value) = src.ten_bit(target, cc)
                    && self.ten_bit(target, cc) != Some(value)
                {
                    self.set_ten_bit(target, cc, value);
                    changed.push((target, cc));
                }
            } else if get_field(&self.0, at, kind) != want {
                put_field(&mut self.0, at, kind, want);
                changed.push((target, cc));
            }
        };
        for (at, cc, kind) in MIXER_MAP {
            field(CcTarget::Mixer, at, cc, kind);
        }
        for p in 0..3 {
            let base = panel_offset(p);
            for (at, cc, kind) in PANEL_MAP {
                field(CcTarget::Panel(p as u8), base + at, cc, kind);
            }
        }
        changed
    }

    /// A copy with `patch` applied (see [`ProgramImage::apply`]).
    pub fn with_patch(&self, patch: &HardwarePatch) -> Self {
        let mut out = self.clone();
        out.apply(patch);
        out
    }

    /// The 10-bit value (0 to 1023) of a continuous control, or `None` when
    /// [`ten_bit_field`] has no such field.
    pub fn ten_bit(&self, target: CcTarget, cc: u8) -> Option<u16> {
        let (at, _) = ten_bit_field(target, cc)?;
        Some(u16::from(self.0[at]) | (u16::from(self.0[at + 1] & 0x03) << 8))
    }

    /// Set a continuous control to `x` (clamped to 1023). The high byte keeps
    /// its bits above the 10, as [`ProgramImage::apply`] does. False, with
    /// nothing changed, when [`ten_bit_field`] has no such field.
    pub fn set_ten_bit(&mut self, target: CcTarget, cc: u8, x: u16) -> bool {
        let Some((at, _)) = ten_bit_field(target, cc) else { return false };
        let x = x.min(1023);
        self.0[at] = (x & 0xFF) as u8;
        self.0[at + 1] = (self.0[at + 1] & !0x03) | (x >> 8) as u8;
        true
    }

    /// Set a field as a 7-bit CC of `value` sets it on the synth: a 10-bit field takes the
    /// full-scale value of the CC ([`cc_to_10bit`]), its low bits included, whatever 7-bit value
    /// it read before; a switch or a selector takes its position. Unlike [`ProgramImage::apply`]
    /// it writes the field when the reading already matches. False, with nothing changed, for a
    /// control the image does not map.
    pub fn set_cc(&mut self, target: CcTarget, cc: u8, value: u8) -> bool {
        let (map, base): (&[(usize, u8, Field)], usize) = match target {
            CcTarget::Mixer => (&MIXER_MAP, 0),
            CcTarget::Panel(p) if p < 3 => (&PANEL_MAP, panel_offset(usize::from(p))),
            CcTarget::Panel(_) => return false,
        };
        let Some(&(at, _, kind)) = map.iter().find(|(_, c, _)| *c == cc) else { return false };
        put_field(&mut self.0, base + at, kind, value.min(127));
        true
    }

    /// A field as the CC value that reads nearest it; `None` for a control the image does not map.
    /// Allocates nothing.
    pub fn cc(&self, target: CcTarget, cc: u8) -> Option<u8> {
        let (map, base): (&[(usize, u8, Field)], usize) = match target {
            CcTarget::Mixer => (&MIXER_MAP, 0),
            CcTarget::Panel(p) if p < 3 => (&PANEL_MAP, panel_offset(usize::from(p))),
            CcTarget::Panel(_) => return None,
        };
        map.iter().find(|(_, c, _)| *c == cc).map(|&(at, _, kind)| get_field(&self.0, base + at, kind))
    }

    /// Whether a field already is where a CC of `value` would put it, at 7 bits: the same reading
    /// for a 10-bit field, the same position for a switch or a selector, which many values share.
    /// False for a control the image does not map. Allocates nothing.
    pub fn holds(&self, target: CcTarget, cc: u8, value: u8) -> bool {
        let (map, base): (&[(usize, u8, Field)], usize) = match target {
            CcTarget::Mixer => (&MIXER_MAP, 0),
            CcTarget::Panel(p) if p < 3 => (&PANEL_MAP, panel_offset(usize::from(p))),
            CcTarget::Panel(_) => return false,
        };
        map.iter().find(|(_, c, _)| *c == cc).is_some_and(|&(at, _, kind)| {
            let mut set = [0; 2];
            put_field(&mut set, 0, kind, value.min(127));
            get_field(&set, 0, kind) == get_field(&self.0, base + at, kind)
        })
    }

    /// A copy with the byte at `offset` set to `value`, whatever it holds. `None` for a block
    /// marker (the result would not be a program) and for an offset past the end.
    pub fn with_byte(&self, offset: usize, value: u8) -> Option<Self> {
        if matches!(byte_class(offset)?, ByteClass::Marker) {
            return None;
        }
        let mut out = self.clone();
        out.0[offset] = value;
        Some(out)
    }

    /// Offsets where the two images differ.
    pub fn diff(&self, other: &ProgramImage) -> Vec<usize> {
        (0..PROGRAM_BYTES).filter(|&i| self.0[i] != other.0[i]).collect()
    }

    /// Where a panel's attack hold lives: bit 7 of its EM ATTACK high byte (offset 65 of the
    /// panel's block), a bit outside the 10-bit value. `None` for a panel past 2.
    pub fn attack_hold_offset(panel_index: u8) -> Option<usize> {
        (panel_index < 3).then(|| ten_bit_field(CcTarget::Panel(panel_index), panel::EM_ATTACK)).flatten().map(|(at, _)| at + 1)
    }

    /// Whether a panel's attack hold is set. Measured on the unit on 2026-12-13
    /// (reference/measured-response.md): keys struck while it is set stay silent, 69 dB down
    /// over 4 s, and come in at full level when it is cleared; keys already sounding ignore it.
    pub fn attack_hold(&self, panel_index: u8) -> bool {
        Self::attack_hold_offset(panel_index).is_some_and(|at| self.0[at] & 0x80 != 0)
    }

    /// A copy with a panel's attack hold set or cleared; every other bit as it was. Unchanged
    /// for a panel past 2.
    pub fn with_attack_hold(&self, panel_index: u8, on: bool) -> Self {
        let mut out = self.clone();
        if let Some(at) = Self::attack_hold_offset(panel_index) {
            out.0[at] = if on { out.0[at] | 0x80 } else { out.0[at] & 0x7F };
        }
        out
    }
}

/// Build the 640-byte program from a blank image (see [`ProgramImage::blank`]).
pub fn encode_program(patch: &HardwarePatch) -> Vec<u8> {
    ProgramImage::from_patch(patch).as_bytes().to_vec()
}

/// Read a 640-byte program. Returns `None` for any other length, and when the
/// block markers are wrong ([`ProgramImage::from_bytes`]).
pub fn decode_program(b: &[u8]) -> Option<HardwarePatch> {
    ProgramImage::from_bytes(b).map(|i| i.patch())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn korg_round_trip() {
        let m = KorgExclusive { channel: 2, model_id: vec![0x00, 0x01, 0x23], function: 0x40, data: vec![1, 2, 3] };
        let bytes = m.encode().unwrap();
        assert_eq!(&bytes[..3], &[0xF0, 0x42, 0x32]);
        assert_eq!(*bytes.last().unwrap(), 0xF7);
        assert_eq!(KorgExclusive::decode(&bytes, 3).unwrap(), m);
        assert_eq!(KorgExclusive::decode(&DEVICE_INQUIRY, 1), Err(SysExError::NotKorg));
        let bad = KorgExclusive { data: vec![0x80], ..m };
        assert_eq!(bad.encode(), Err(SysExError::HighBit(0x80)));
    }

    #[test]
    fn identity_reply() {
        let reply = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x42, 0x10, 0x01, 0x05, 0x00, 1, 0, 0, 0, 0xF7];
        let id = parse_identity_reply(&reply).unwrap();
        assert!(id.is_korg());
        assert_eq!(id.family, 0x90);
        assert_eq!(id.member, 5);
        assert!(parse_identity_reply(&DEVICE_INQUIRY).is_none());
    }

    #[test]
    fn seven_bit_packing_round_trips() {
        let data: Vec<u8> = (0..=255u8).collect();
        let packed = pack_7bit(&data);
        assert!(packed.iter().all(|b| b & 0x80 == 0));
        assert_eq!(unpack_7bit(&packed), data);
    }

    #[test]
    fn program_layout_matches_table_1_and_2() {
        let mut p = HardwarePatch::default();
        p.metadata.name = "Slow Keys".into();
        p.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 127); // LEFT
        p.set(CcTarget::Panel(2), panel::DLPF_CUTOFF, 0); // RIGHT
        p.set(CcTarget::Panel(1), panel::SG_WAVEFORM, 127); // CENTER PWM
        let b = encode_program(&p);
        assert_eq!(b.len(), PROGRAM_BYTES);
        assert_eq!(&b[0..4], b"MXER");
        assert_eq!(&b[16..25], b"Slow Keys");
        // RIGHT block first, LEFT last.
        assert_eq!(&b[64..68], b"PNEL");
        assert_eq!((b[64 + 48], b[64 + 49]), (0, 0));
        assert_eq!((b[448 + 48], b[448 + 49]), (0xFF, 0x03));
        assert_eq!(b[256 + 16], 5, "VCO WAVE index 5 is PWM");
        assert_eq!(pack_7bit(&b).len(), PACKED_PROGRAM_BYTES);
    }

    #[test]
    fn program_round_trips_through_sysex() {
        let mut p = ps3300_core::factory::classic_ufo_hover().to_hardware();
        p.virtual_cables.clear();
        p.metadata.name = "UFO".into();
        let msg = program_dump(0, ProgramSlot::new(9, 3), &ProgramImage::from_patch(&p));
        assert_eq!(&msg[..7], &[0xF0, 0x42, 0x30, 0x00, 0x01, 0x6E, 0x4D]);
        assert_eq!(msg.len(), 7 + 2 + PACKED_PROGRAM_BYTES + 1);
        let Some(Ps3300Exclusive::Program(slot, back)) = parse_ps3300(&msg) else { panic!("not decoded") };
        assert_eq!(slot, ProgramSlot::new(9, 3));
        assert!(back.same_sound(&p), "{:?}", back.diff(&p).collect::<Vec<_>>());
        assert_eq!(back.metadata.name, "UFO");
    }

    /// An image like the spike's R1: names, unmapped bytes and 10-bit low
    /// bits all set, and the two values the spike saw rounded (4 and 133).
    fn r1_like() -> ProgramImage {
        let mut b = *crate::fake_synth::filled_image(7, "Init Program").as_bytes();
        // LEFT CUTOFF = 4 and RIGHT PEAK = 133: neither is on the 7-bit grid.
        // CUTOFF's high byte also carries bits above the 10 (0xA8 & 0x03 = 0).
        (b[448 + 48], b[448 + 49]) = (4, 0xA8);
        (b[64 + 50], b[64 + 51]) = (133, 0);
        b[448 + 160..448 + 176].copy_from_slice(b"LEFT TEXT A     ");
        ProgramImage::from_bytes(&b).unwrap()
    }

    #[test]
    fn an_unchanged_patch_round_trips_byte_for_byte() {
        let r1 = r1_like();
        let slot = ProgramSlot::new(2, 6);
        let patch = parse_ps3300(&program_dump(0, slot, &r1)).map(|m| match m {
            Ps3300Exclusive::Program(_, p) => p,
            other => panic!("{other:?}"),
        });
        let patch = patch.expect("decoded");
        let out = r1.with_patch(&patch);
        assert_eq!(out.diff(&r1), Vec::<usize>::new(), "no byte moves");
        assert_eq!(program_dump(0, slot, &out), program_dump(0, slot, &r1), "the same message on the wire");
        let (back_slot, back) = dump_image(&program_dump(0, slot, &out)).unwrap();
        assert_eq!((back_slot, back), (Some(slot), r1.clone()));
        // The zero-based encoder loses what the synth sent; this is the measured defect.
        let blank = ProgramImage::from_bytes(&encode_program(&patch)).unwrap();
        assert!(blank.diff(&r1).len() > 100, "{}", blank.diff(&r1).len());
    }

    #[test]
    fn an_edit_changes_only_the_bytes_of_the_fields_it_touches() {
        let r1 = r1_like();
        let mut patch = r1.patch();
        assert_eq!(patch.get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 0, "4 of 1023 reads as CC 0");
        patch.set(CcTarget::Panel(0), panel::DLPF_CUTOFF, 100);
        patch.set(CcTarget::Mixer, mixer::CH2_ON, if patch.get(CcTarget::Mixer, mixer::CH2_ON) >= 64 { 0 } else { 127 });
        let mut out = r1.clone();
        let changed = out.apply(&patch);
        assert_eq!(changed, vec![(CcTarget::Mixer, mixer::CH2_ON), (CcTarget::Panel(0), panel::DLPF_CUTOFF)]);
        let moved = out.diff(&r1);
        assert!(moved.iter().all(|&o| o == 11 || o == 448 + 48 || o == 448 + 49), "{moved:?}");
        assert!(moved.contains(&11) && moved.contains(&(448 + 48)));
        let x = cc_to_10bit(100);
        assert_eq!(out.as_bytes()[448 + 48], (x & 0xFF) as u8, "a changed value takes the full-scale 10-bit value");
        assert_eq!(out.as_bytes()[448 + 49] & 0x03, (x >> 8) as u8);
        assert_eq!(out.as_bytes()[448 + 49] & !0x03, r1.as_bytes()[448 + 49] & !0x03, "bits above the 10 are kept");
        assert_eq!(out.patch().get(CcTarget::Panel(0), panel::DLPF_CUTOFF), 100);
        // RIGHT PEAK was not edited: 133 stays 133, not the 130 that 7-bit rounding gives.
        assert_eq!((out.as_bytes()[64 + 50], out.as_bytes()[64 + 51]), (133, 0));
        assert_eq!(out.panel_texts()[0][0], "LEFT TEXT A");
        assert_eq!(out.name(), "Init Program");
    }

    #[test]
    fn a_name_changes_only_when_the_patch_names_something_else() {
        let r1 = r1_like();
        let mut patch = r1.patch();
        patch.metadata.name = String::new();
        assert!(r1.with_patch(&patch).diff(&r1).is_empty(), "an unnamed patch leaves the name");
        patch.metadata.name = "Slow Brass".into();
        let out = r1.with_patch(&patch);
        assert_eq!(out.name(), "Slow Brass");
        assert!(out.diff(&r1).iter().all(|o| (16..48).contains(o)), "only the name field moves");
    }

    #[test]
    fn the_blank_image_is_the_old_zero_based_program() {
        let mut p = ps3300_core::factory::classic_ufo_hover().to_hardware();
        p.metadata.name = "UFO".into();
        let b = ProgramImage::from_patch(&p);
        assert_eq!(b.patch().diff(&p).count(), 0);
        assert_eq!(b.panel_texts(), std::array::from_fn(|_| [String::new(), String::new()]));
        assert_eq!(b.as_bytes()[4..8], [2, 0, 0, 0], "unmapped header bytes are zero in a blank image");
        assert!(ProgramImage::from_bytes(&[0u8; PROGRAM_BYTES]).is_none(), "no markers");
        assert!(ProgramImage::from_bytes(&b.as_bytes()[..639]).is_none(), "one byte short");
    }

    #[test]
    fn ten_bit_scaling_keeps_endpoints_and_centre() {
        for v in 0..=127u8 {
            assert_eq!(tenbit_to_cc(cc_to_10bit(v)), v);
        }
        assert_eq!(cc_to_10bit(64), 516);
        assert_eq!(cc_to_10bit(127), 1023);
    }

    /// A FINE or temperament CC lands in the image where the synth puts it: CC 64 on 516, as the
    /// 2026-12-10 FINE ladder measured, so a dump built after a CC keeps the CC's pitch. Seen
    /// failing with the 512-centred map: FINE CC 64 went in at 512, CC 68 at 544, CC 100 at 804.
    #[test]
    fn a_bipolar_cc_sets_the_value_the_synth_holds() {
        let mut image = ProgramImage::blank();
        for (v, want) in [(40u8, 322u16), (64, 516), (68, 548), (100, 806)] {
            assert!(image.set_cc(CcTarget::Panel(0), panel::SG_FINE, v));
            assert!(image.set_cc(CcTarget::Panel(1), panel::TEMPERAMENT[9], v));
            assert_eq!(image.ten_bit(CcTarget::Panel(0), panel::SG_FINE), Some(want), "FINE CC {v}");
            assert_eq!(image.ten_bit(CcTarget::Panel(1), panel::TEMPERAMENT[9]), Some(want), "pot A CC {v}");
        }
    }

    #[test]
    fn only_an_edit_buffer_dump_passes_the_guard() {
        let p = HardwarePatch::default();
        let dump = current_dump(3, &p);
        assert_eq!(edit_buffer_image(&dump).unwrap(), encode_program(&p));

        // A real program dump: slot bytes make it two bytes longer.
        let write = program_dump(3, ProgramSlot::new(0, 0), &ProgramImage::from_patch(&p));
        assert!(edit_buffer_image(&write).is_err());
        // A 4Dh shaped exactly like a 41h (no slot bytes) is refused on its function alone.
        let shaped = KorgExclusive { channel: 3, model_id: PS3300_MODEL_ID.to_vec(), function: FUNC_PROGRAM_DUMP, data: pack_7bit(&encode_program(&p)) }
            .encode()
            .unwrap();
        let err = edit_buffer_image(&shaped).unwrap_err();
        assert!(err.contains("4Dh"), "{err}");

        let mut short = dump.clone();
        short.remove(20);
        assert!(edit_buffer_image(&short).is_err(), "a truncated dump");
        let mut other = dump.clone();
        other[5] = 0x6F;
        assert!(edit_buffer_image(&other).is_err(), "another model");
        assert!(edit_buffer_image(&current_dump_request(3)).is_err(), "a request is not a dump");
    }

    /// One length rule for a dump. A 41h or 4Dh whose packed program is a byte or more
    /// too long or too short is refused by every reader alike, so no reader takes a patch from a
    /// message another reader refuses. Seen failing with `parse_ps3300` reading through
    /// `decode_program` on a buffer cut to 640 bytes again: a 41h one byte long parsed as a patch
    /// while `dump_image` refused it.
    #[test]
    fn every_reader_takes_or_refuses_a_dump_by_one_length_rule() {
        let image = r1_like();
        let slot = ProgramSlot::new(3, 9);
        for (kind, good) in [("41h", current_dump_image(2, &image)), ("4Dh", program_dump(2, slot, &image))] {
            let want_slot = (kind == "4Dh").then_some(slot);
            assert_eq!(ProgramImage::from_dump(&good), Ok((want_slot, image.clone())), "{kind}");
            for extra in 1..=8usize {
                let mut long = good.clone();
                for _ in 0..extra {
                    long.insert(long.len() - 1, 0x00);
                }
                let mut short = good.clone();
                for _ in 0..extra {
                    short.remove(short.len() - 2);
                }
                for (how, m) in [("long", &long), ("short", &short)] {
                    let what = format!("{kind} {extra} bytes {how}");
                    assert!(parse_ps3300(m).is_none(), "{what}: parse_ps3300 read it as {:?}", parse_ps3300(m).map(|_| "a program"));
                    assert!(dump_image(m).is_none(), "{what}: dump_image");
                    assert!(edit_buffer_image(m).is_err(), "{what}: edit_buffer_image");
                    let err = ProgramImage::from_dump(m).unwrap_err();
                    assert!(err.contains("packed program bytes"), "{what}: {err}");
                }
            }
        }
        assert!(decode_program(&[image.as_bytes().as_slice(), &[0]].concat()).is_none(), "a 641-byte program is not a program");
        assert_eq!(decode_program(image.as_bytes()), Some(image.patch()));
    }

    #[test]
    fn mapped_fields_are_found_by_byte_offset() {
        // LEFT is the last panel block (448); CUTOFF is a two-byte field at 48.
        assert_eq!(mapped_field_at(448 + 48), Some((CcTarget::Panel(0), panel::DLPF_CUTOFF)));
        assert_eq!(mapped_field_at(448 + 49), Some((CcTarget::Panel(0), panel::DLPF_CUTOFF)));
        assert_eq!(mapped_field_at(64 + 16), Some((CcTarget::Panel(2), panel::SG_WAVEFORM)), "RIGHT is first");
        assert_eq!(mapped_field_at(256 + 134), Some((CcTarget::Panel(1), panel::TEMPERAMENT[11])));
        assert_eq!(mapped_field_at(60), Some((CcTarget::Mixer, mixer::GEG_RELEASE)));
        for unmapped in [0, 5, 13, 62, 64 + 24, 64 + 42, 64 + 136, 64 + 160, 448 + 191, 640] {
            assert_eq!(mapped_field_at(unmapped), None, "offset {unmapped}");
        }
    }

    /// Every byte of the image falls in exactly one class, and the counts match Table 1 and 2 as
    /// the maps hold them: 16 marker bytes, 128 text bytes, 253 mapped, 243 unmapped (9 in the
    /// mixer, 78 per panel). Seen failing with the panel text test starting at 176 (the text
    /// count read 80 against 128) and with `with_byte` refusing text instead of a marker
    /// ("marker 0").
    #[test]
    fn every_image_byte_has_one_class_and_markers_cannot_be_set() {
        let classes: Vec<ByteClass> = (0..PROGRAM_BYTES).map(|o| byte_class(o).expect("in range")).collect();
        let count = |f: &dyn Fn(&ByteClass) -> bool| classes.iter().filter(|c| f(c)).count();
        assert_eq!(count(&|c| matches!(c, ByteClass::Marker)), 16);
        assert_eq!(count(&|c| matches!(c, ByteClass::Text)), 32 + 3 * 32);
        assert_eq!(count(&|c| matches!(c, ByteClass::Mapped { .. })), 5 + 7 * 2 + 3 * (8 + 35 * 2));
        assert_eq!(count(&|c| matches!(c, ByteClass::Unmapped)), 243);
        let unmapped_mixer: Vec<usize> = (0..64).filter(|&o| classes[o] == ByteClass::Unmapped).collect();
        assert_eq!(unmapped_mixer, vec![4, 5, 6, 7, 13, 14, 15, 62, 63]);
        assert!(byte_class(PROGRAM_BYTES).is_none());
        // Agrees with mapped_field_at and with the high-byte layout put_field writes.
        for (o, class) in classes.iter().enumerate() {
            assert_eq!(matches!(class, ByteClass::Mapped { .. }), mapped_field_at(o).is_some(), "offset {o}");
        }
        assert_eq!(
            byte_class(448 + 49),
            Some(ByteClass::Mapped { target: CcTarget::Panel(0), cc: panel::DLPF_CUTOFF, part: MappedPart::TenBitHigh })
        );
        assert_eq!(byte_class(64 + 16), Some(ByteClass::Mapped { target: CcTarget::Panel(2), cc: panel::SG_WAVEFORM, part: MappedPart::Selector(6) }));
        assert_eq!(MappedPart::Selector(6).spare_mask(), 0xF8);
        assert_eq!(MappedPart::Selector(4).spare_mask(), 0xFC);
        assert_eq!(MappedPart::TenBitHigh.spare_mask(), 0xFC);

        let r1 = r1_like();
        for marker in [0, 3, 64, 256 + 2, 448 + 3] {
            assert!(r1.with_byte(marker, 0).is_none(), "marker {marker}");
        }
        assert!(r1.with_byte(PROGRAM_BYTES, 0).is_none());
        let set = r1.with_byte(448 + 140, r1.as_bytes()[448 + 140] ^ 0xFF).unwrap();
        assert_eq!(set.diff(&r1), vec![448 + 140]);
    }

    /// The attack hold is bit 7 of offset 65 in each panel's block (LEFT 513, CENTER 321, RIGHT
    /// 129, as the archaeology run found them), and setting it touches nothing else.
    #[test]
    fn the_attack_hold_is_bit_7_of_each_panels_attack_high_byte() {
        assert_eq!([0, 1, 2, 3].map(ProgramImage::attack_hold_offset), [Some(513), Some(321), Some(129), None]);
        let r1 = r1_like();
        let mut b = *r1.as_bytes();
        for at in [513, 321, 129] {
            b[at] = 0x01;
        }
        let r1 = ProgramImage::from_bytes(&b).unwrap();
        let held = r1.with_attack_hold(0, true);
        assert!(held.attack_hold(0) && !held.attack_hold(1));
        assert_eq!(held.diff(&r1), vec![513]);
        assert_eq!(held.as_bytes()[513], 0x81);
        assert_eq!(held.ten_bit(CcTarget::Panel(0), panel::EM_ATTACK), r1.ten_bit(CcTarget::Panel(0), panel::EM_ATTACK), "the 10-bit value is the same");
        assert_eq!(held.with_attack_hold(0, false), r1);
        assert_eq!(r1.with_attack_hold(3, true), r1);
    }

    #[test]
    fn a_ten_bit_field_is_read_and_written_in_place() {
        // LEFT CUTOFF at 448 + 48, a unit field; CENTER FINE at 256 + 34, centred; switches have none.
        assert_eq!(ten_bit_field(CcTarget::Panel(0), panel::DLPF_CUTOFF), Some((448 + 48, false)));
        assert_eq!(ten_bit_field(CcTarget::Panel(1), panel::SG_FINE), Some((256 + 34, true)));
        assert_eq!(ten_bit_field(CcTarget::Panel(2), panel::TEMPERAMENT[11]), Some((64 + 134, true)));
        assert_eq!(ten_bit_field(CcTarget::Mixer, mixer::CH1_VOLUME), Some((48, false)));
        assert_eq!(ten_bit_field(CcTarget::Panel(0), panel::SG_MOD_ON), None);
        assert_eq!(ten_bit_field(CcTarget::Panel(0), panel::SG_WAVEFORM), None);
        assert_eq!(ten_bit_field(CcTarget::Panel(3), panel::DLPF_CUTOFF), None);

        let r1 = r1_like();
        assert_eq!(r1.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF), Some(4), "the low bits the 7-bit view loses");
        let mut out = r1.clone();
        assert!(out.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, 0x2A5));
        assert_eq!(out.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF), Some(0x2A5));
        assert_eq!(out.diff(&r1), vec![448 + 48, 448 + 49]);
        assert_eq!(out.as_bytes()[448 + 49] & !0x03, 0xA8, "bits above the 10 are kept");
        assert!(out.set_ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF, 5000));
        assert_eq!(out.ten_bit(CcTarget::Panel(0), panel::DLPF_CUTOFF), Some(1023), "clamped");
        let before = out.clone();
        assert!(!out.set_ten_bit(CcTarget::Panel(0), panel::SG_MOD_ON, 1));
        assert_eq!(out, before, "a switch is not written");
    }

    /// An image holds every CC value that leads to the position or the reading it has, and no other:
    /// after `set_cc` with any value of any control it holds that value, and setting a value it holds
    /// changes no reading. Seen failing with `holds` comparing the field's reading to the value
    /// itself: "Mixer CC 16 at 1".
    #[test]
    fn an_image_holds_each_value_that_reads_as_it_does() {
        let mut image = r1_like();
        let controls = mixer::ALL.iter().map(|&cc| (CcTarget::Mixer, cc)).chain((0..3).flat_map(|p| panel::ALL.iter().map(move |&cc| (CcTarget::Panel(p), cc))));
        for (target, cc) in controls {
            let mut readings = Vec::new();
            for value in 0..128 {
                assert!(image.set_cc(target, cc, value));
                assert!(image.holds(target, cc, value), "{target:?} CC {cc} at {value}");
                readings.push(image.patch().get(target, cc));
            }
            // Left at 127.
            for value in 0..128u8 {
                assert_eq!(image.holds(target, cc, value), readings[usize::from(value)] == readings[127], "{target:?} CC {cc}: 127 and {value}");
            }
        }
        assert!(!image.holds(CcTarget::Mixer, 3, 0) && !image.holds(CcTarget::Panel(3), panel::SG_FINE, 0), "not in the image");
    }

    #[test]
    fn requests_and_status() {
        assert_eq!(current_dump_request(0), vec![0xF0, 0x42, 0x30, 0x00, 0x01, 0x6E, 0x11, 0xF7]);
        assert_eq!(program_dump_request(2, ProgramSlot::new(1, 15)), vec![0xF0, 0x42, 0x32, 0x00, 0x01, 0x6E, 0x1D, 1, 15, 0xF7]);
        let ack = [0xF0, 0x42, 0x30, 0x00, 0x01, 0x6E, 0x23, 0xF7];
        assert_eq!(parse_ps3300(&ack), Some(Ps3300Exclusive::Status(DumpStatus::LoadCompleted)));
        let ps = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x42, 0x6E, 0x01, 0x01, 0x00, 0, 1, 1, 0, 0xF7];
        assert!(parse_identity_reply(&ps).unwrap().is_ps3300());
    }
}
