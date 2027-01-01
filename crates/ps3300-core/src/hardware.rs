//! Raw CC state exactly as the hardware sees it.

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::cables::VirtualCable;
use crate::cc;

/// A bank/program slot: 16 banks (`A..=P`) of 16 programs (`01..=16`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProgramSlot {
    /// Bank index `0..=15`, shown as letters `A..=P`.
    pub bank: u8,
    /// Program index `0..=15`, shown as `01..=16`.
    pub program: u8,
}

impl ProgramSlot {
    pub fn new(bank: u8, program: u8) -> Self {
        Self { bank: bank.min(15), program: program.min(15) }
    }

    /// Absolute slot `0..=255`.
    pub fn absolute(self) -> u8 {
        self.bank.min(15) * 16 + self.program.min(15)
    }

    /// 7-segment style label such as `A-01` or `P-16`.
    pub fn label(self) -> String {
        format!("{}-{:02}", char::from(b'A' + self.bank.min(15)), self.program.min(15) + 1)
    }

    /// Parse a label such as `C-07`.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        let mut chars = s.chars();
        let bank = chars.next()?.to_ascii_uppercase();
        if !('A'..='P').contains(&bank) {
            return None;
        }
        let rest: String = chars.filter(|c| c.is_ascii_digit()).collect();
        let program: u8 = rest.parse().ok()?;
        if !(1..=16).contains(&program) {
            return None;
        }
        Some(Self::new(bank as u8 - b'A', program - 1))
    }
}

/// Descriptive data carried with a patch.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct PatchMetadata {
    /// Patch name shown in the GUI and preset library.
    pub name: String,
    /// Why the patch sounds the way it does; shown in the sound designer banner.
    #[serde(default)]
    pub rationale: String,
    /// Who made the last change.
    #[serde(default)]
    pub author: String,
    /// Hardware program slot this patch was loaded from or saved to.
    #[serde(default)]
    pub program_slot: Option<ProgramSlot>,
}

/// The complete hardware state: every CC on every channel plus cables.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwarePatch {
    /// CC values for PSU-3301 LEFT, CENTER, RIGHT.
    #[serde(with = "panels_serde")]
    pub panels: [[u8; 128]; 3],
    /// CC values for the PSU-3302 mixer and utility unit (sent on channel 1).
    #[serde(with = "row_serde")]
    pub mixer: [u8; 128],
    #[serde(default)]
    pub virtual_cables: Vec<VirtualCable>,
    #[serde(default)]
    pub metadata: PatchMetadata,
}

impl Default for HardwarePatch {
    fn default() -> Self {
        crate::semantic::SemanticPatch::default().to_hardware(PatchMetadata {
            name: "Init".into(),
            ..Default::default()
        })
    }
}

/// Which CC row a value lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CcTarget {
    /// PSU-3301 panel index `0..=2`.
    Panel(u8),
    /// PSU-3302 mixer and utility unit.
    Mixer,
}

impl CcTarget {
    /// Zero-based MIDI channel that carries this row.
    pub fn channel(self) -> u8 {
        match self {
            CcTarget::Panel(p) => cc::PANEL_CHANNELS[usize::from(p.min(2))],
            CcTarget::Mixer => cc::MIXER_CHANNEL,
        }
    }
}

impl HardwarePatch {
    pub fn get(&self, target: CcTarget, cc: u8) -> u8 {
        match target {
            CcTarget::Panel(p) => self.panels[usize::from(p.min(2))][usize::from(cc & 0x7f)],
            CcTarget::Mixer => self.mixer[usize::from(cc & 0x7f)],
        }
    }

    pub fn set(&mut self, target: CcTarget, cc: u8, value: u8) {
        let value = value.min(127);
        match target {
            CcTarget::Panel(p) => self.panels[usize::from(p.min(2))][usize::from(cc & 0x7f)] = value,
            CcTarget::Mixer => self.mixer[usize::from(cc & 0x7f)] = value,
        }
    }

    /// Map an incoming `(channel, cc)` to the row it controls. Channel 1
    /// carries both the LEFT panel and the mixer; the CC number decides.
    pub fn route_incoming(channel: u8, cc: u8) -> Option<CcTarget> {
        if channel == cc::MIXER_CHANNEL && cc::mixer::ALL.contains(&cc) {
            return Some(CcTarget::Mixer);
        }
        if cc::panel::ALL.contains(&cc) {
            return cc::PANEL_CHANNELS
                .iter()
                .position(|&c| c == channel)
                .map(|p| CcTarget::Panel(p as u8));
        }
        None
    }

    /// Every implemented `(channel, cc, value)` triple, mixer first.
    pub fn implemented_ccs(&self) -> impl Iterator<Item = (u8, u8, u8)> + '_ {
        let mixer = cc::mixer::ALL.iter().map(|&c| (cc::MIXER_CHANNEL, c, self.mixer[usize::from(c)]));
        let panels = (0..3usize).flat_map(move |p| {
            cc::panel::ALL
                .iter()
                .map(move |&c| (cc::PANEL_CHANNELS[p], c, self.panels[p][usize::from(c)]))
        });
        mixer.chain(panels)
    }

    /// Implemented CCs whose value differs from `other`.
    pub fn diff<'a>(&'a self, other: &'a HardwarePatch) -> impl Iterator<Item = (CcTarget, u8, u8)> + 'a {
        let mixer = cc::mixer::ALL
            .iter()
            .filter(move |&&c| self.mixer[usize::from(c)] != other.mixer[usize::from(c)])
            .map(move |&c| (CcTarget::Mixer, c, self.mixer[usize::from(c)]));
        let panels = (0..3u8).flat_map(move |p| {
            cc::panel::ALL
                .iter()
                .filter(move |&&c| self.panels[usize::from(p)][usize::from(c)] != other.panels[usize::from(p)][usize::from(c)])
                .map(move |&c| (CcTarget::Panel(p), c, self.panels[usize::from(p)][usize::from(c)]))
        });
        mixer.chain(panels)
    }

    /// True when the sound-producing CCs match (cables and metadata ignored).
    pub fn same_sound(&self, other: &HardwarePatch) -> bool {
        self.diff(other).next().is_none()
    }
}

mod row_serde {
    use super::*;

    pub fn serialize<S: Serializer>(row: &[u8; 128], s: S) -> Result<S::Ok, S::Error> {
        row.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 128], D::Error> {
        let v: Vec<u8> = Vec::deserialize(d)?;
        let len = v.len();
        v.try_into()
            .map_err(|_| serde::de::Error::custom(format!("expected 128 CC values, got {len}")))
    }
}

mod panels_serde {
    use super::*;

    pub fn serialize<S: Serializer>(rows: &[[u8; 128]; 3], s: S) -> Result<S::Ok, S::Error> {
        let v: Vec<&[u8]> = rows.iter().map(|r| r.as_slice()).collect();
        v.serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[[u8; 128]; 3], D::Error> {
        let v: Vec<Vec<u8>> = Vec::deserialize(d)?;
        if v.len() != 3 {
            return Err(serde::de::Error::custom("expected 3 panel rows"));
        }
        let mut out = [[0u8; 128]; 3];
        for (i, row) in v.into_iter().enumerate() {
            let len = row.len();
            out[i] = row
                .try_into()
                .map_err(|_| serde::de::Error::custom(format!("expected 128 CC values, got {len}")))?;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_slot_labels() {
        assert_eq!(ProgramSlot::new(0, 0).label(), "A-01");
        assert_eq!(ProgramSlot::new(15, 15).label(), "P-16");
        assert_eq!(ProgramSlot::parse("c-07"), Some(ProgramSlot::new(2, 6)));
        assert_eq!(ProgramSlot::parse("Q-01"), None);
        assert_eq!(ProgramSlot::new(15, 15).absolute(), 255);
    }

    #[test]
    fn channel_one_routes_by_cc_number() {
        assert_eq!(HardwarePatch::route_incoming(0, cc::mixer::CH1_VOLUME), Some(CcTarget::Mixer));
        assert_eq!(HardwarePatch::route_incoming(0, cc::panel::DLPF_CUTOFF), Some(CcTarget::Panel(0)));
        assert_eq!(HardwarePatch::route_incoming(2, cc::panel::DLPF_CUTOFF), Some(CcTarget::Panel(2)));
        assert_eq!(HardwarePatch::route_incoming(1, cc::mixer::CH1_VOLUME), None);
        assert_eq!(HardwarePatch::route_incoming(5, cc::panel::DLPF_CUTOFF), None);
    }

    #[test]
    fn json_round_trip() {
        let p = HardwarePatch::default();
        let s = serde_json::to_string(&p).unwrap();
        let back: HardwarePatch = serde_json::from_str(&s).unwrap();
        assert_eq!(p, back);
    }
}
