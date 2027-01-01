//! Virtual model of the 1/4" patch cords on the PS-3300 front panel.
//!
//! The hardware does not report cable state over MIDI, so cables are
//! documentation: prescribed by an agent or drawn by the user, then confirmed
//! by the human who plugs in the real cord. A cord into a PSU-3301 input can
//! also be checked by ear: `JackId::capability` says how its path is switched
//! in and out and what reading moves when it is in, and `call_feature` and
//! `call_cord` decide plugged, unplugged or unclear from measured takes.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cc::PANEL_NAMES;
use crate::codec::{OctaveFootage, SgWaveform};
use crate::semantic::PanelParams;

/// A physical patch jack, named as on the front panel (owner's manual
/// sections 1-1 to 1-13 and 2). PSU-3301 panel numbers are `1..=3`
/// (LEFT, CENTER, RIGHT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JackId {
    /// PSU-3301 SIGNAL OUT: the panel's audio, before the signal mixer.
    SignalOut(u8),
    /// PSU-3301 MG1 OUT: modulation generator 1 control voltage.
    Mg1Out(u8),
    /// PSU-3301 MG2 OUT: modulation generator 2 (triangle) control voltage.
    Mg2Out(u8),
    /// PSU-3301 EXTERNAL FREQUENCY CONTROL: pitch CV in, depth set by sg_mod_ext.
    #[serde(alias = "ext_freq_mod_in", alias = "ext_fm_in")]
    ExtFreqControl(u8),
    /// PSU-3301 EXTERNAL PWM CONTROL: replaces MG2 as the PWM source when patched.
    #[serde(alias = "pwm_in")]
    ExtPwmControl(u8),
    /// PSU-3301 EXTERNAL CUT OFF FREQUENCY CONTROL: filter CV in, depth set by cutoff_mod_ext.
    #[serde(alias = "ext_cutoff_mod_in", alias = "ext_vcf_in")]
    ExtCutoffControl(u8),
    /// PSU-3301 EXTERNAL ATTACK CONTROL: attack time CV (a foot controller, for example).
    ExtAttackControl(u8),
    /// PSU-3301 EXTERNAL RELEASE CONTROL: release time CV (a foot switch acts like a damper).
    ExtReleaseControl(u8),
    /// PSU-3301 EXTERNAL MG1 LEVEL CONTROL: MG1 depth CV; full depth when unpatched.
    ExtMg1LevelControl(u8),
    /// PSU-3301 EXTERNAL MG1 FREQ CONTROL: MG1 rate CV.
    ExtMg1FreqControl(u8),
    /// PSU-3301 EXTERNAL PEAK FREQUENCY CONTROL: resonator peak frequency CV.
    ExtPeakFreqControl(u8),

    /// PSU-3302 SIGNAL MIXER CHANNEL 1-3 EXT INPUT: audio into a mixer channel instead of its PSU-3301.
    MixerExtInput(u8),
    /// PSU-3302 EXT. SWITCH input 1-3: gate that switches a mixer channel on and off.
    ExtSwitchInput(u8),
    /// PSU-3302 CHANNEL 1-3 OUT: independent channel outputs after the channel VCA.
    ChannelOut(u8),
    /// PSU-3302 EXTERNAL LEVEL CONTROL for the three channel VCAs together.
    ChannelLevelControl,
    /// PSU-3302 EXTERNAL LEVEL CONTROL for the total VCA (overall volume CV).
    #[serde(alias = "total_volume_in", alias = "total_vol_in")]
    TotalLevelControl,
    /// PSU-3302 PARALLEL JUNCTION jack 1-8 (1-4 are one multiple, 5-8 the other).
    Junction(u8),
    /// PSU-3302 SAMPLE & HOLD INPUT.
    #[serde(alias = "sh_in")]
    SampleHoldIn,
    /// PSU-3302 SAMPLE & HOLD OUT, first jack.
    #[serde(alias = "sh_out1")]
    SampleHoldOut1,
    /// PSU-3302 SAMPLE & HOLD OUT, second jack (same signal).
    #[serde(alias = "sh_out2")]
    SampleHoldOut2,
    /// PSU-3302 GENERAL ENVELOPE GENERATOR OUT 1-3 (three polarities of one envelope).
    GegOut(u8),
    /// PSU-3302 GEG EXTERNAL TRIGGER INPUT 1-2.
    GegTriggerIn(u8),
    /// PSU-3302 VOLTAGE PROCESSOR INPUT.
    VoltageProcessorIn,
    /// PSU-3302 VOLTAGE PROCESSOR OUT (range and polarity set by LIMITER A and B).
    VoltageProcessorOut,

    /// PS-3010 TRIG OUT 1-3 (key triggers, single or multiple per KBD TRIGGER SELECT).
    KbdTrigOut(u8),
    /// PS-3010 slide switch output 1-3 (on/off gates).
    KbdSwitchOut(u8),
    /// PS-3010 MOMENTARY switch output.
    MomentaryOut,
    /// PS-3010 AFTERTOUCH output.
    #[serde(alias = "kbd_aftertouch_out")]
    AftertouchOut,
    /// PS-3010 X-Y MANIPULATOR X output.
    #[serde(rename = "xy_manipulator_x", alias = "xy_out_x")]
    XyManipulatorX,
    /// PS-3010 X-Y MANIPULATOR Y output.
    #[serde(rename = "xy_manipulator_y", alias = "xy_out_y")]
    XyManipulatorY,
}

/// Which physical unit a jack is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JackUnit {
    Psu3301(u8),
    Psu3302,
    Ps3010,
}

impl JackId {
    /// The 11 jacks of one PSU-3301 in panel order.
    pub fn panel_jacks(p: u8) -> [JackId; 11] {
        use JackId::*;
        [
            SignalOut(p),
            ExtFreqControl(p),
            ExtPwmControl(p),
            ExtCutoffControl(p),
            ExtAttackControl(p),
            ExtReleaseControl(p),
            Mg1Out(p),
            ExtMg1LevelControl(p),
            ExtMg1FreqControl(p),
            Mg2Out(p),
            ExtPeakFreqControl(p),
        ]
    }

    /// Every jack on the instrument.
    pub fn all() -> Vec<JackId> {
        use JackId::*;
        let mut v: Vec<JackId> = (1..=3).flat_map(Self::panel_jacks).collect();
        for n in 1..=3 {
            v.extend([MixerExtInput(n), ExtSwitchInput(n), ChannelOut(n)]);
        }
        v.extend([ChannelLevelControl, TotalLevelControl]);
        v.extend((1..=8).map(Junction));
        v.extend([SampleHoldIn, SampleHoldOut1, SampleHoldOut2]);
        v.extend((1..=3).map(GegOut));
        v.extend((1..=2).map(GegTriggerIn));
        v.extend([VoltageProcessorIn, VoltageProcessorOut]);
        v.extend((1..=3).map(KbdTrigOut));
        v.extend((1..=3).map(KbdSwitchOut));
        v.extend([MomentaryOut, AftertouchOut, XyManipulatorX, XyManipulatorY]);
        v
    }

    /// The jack's number and its valid range, for numbered jacks.
    fn number(self) -> Option<(u8, u8)> {
        use JackId::*;
        match self {
            SignalOut(n) | Mg1Out(n) | Mg2Out(n) | ExtFreqControl(n) | ExtPwmControl(n) | ExtCutoffControl(n)
            | ExtAttackControl(n) | ExtReleaseControl(n) | ExtMg1LevelControl(n) | ExtMg1FreqControl(n)
            | ExtPeakFreqControl(n) | MixerExtInput(n) | ExtSwitchInput(n) | ChannelOut(n) | GegOut(n)
            | KbdTrigOut(n) | KbdSwitchOut(n) => Some((n, 3)),
            GegTriggerIn(n) => Some((n, 2)),
            Junction(n) => Some((n, 8)),
            _ => None,
        }
    }

    pub fn unit(self) -> JackUnit {
        use JackId::*;
        match self {
            SignalOut(p) | Mg1Out(p) | Mg2Out(p) | ExtFreqControl(p) | ExtPwmControl(p) | ExtCutoffControl(p)
            | ExtAttackControl(p) | ExtReleaseControl(p) | ExtMg1LevelControl(p) | ExtMg1FreqControl(p)
            | ExtPeakFreqControl(p) => JackUnit::Psu3301(p),
            KbdTrigOut(_) | KbdSwitchOut(_) | MomentaryOut | AftertouchOut | XyManipulatorX | XyManipulatorY => {
                JackUnit::Ps3010
            }
            _ => JackUnit::Psu3302,
        }
    }

    /// Panel number `1..=3` for PSU-3301 jacks, `None` otherwise.
    pub fn panel(self) -> Option<u8> {
        match self.unit() {
            JackUnit::Psu3301(p) => Some(p),
            _ => None,
        }
    }

    /// Parallel junction jacks pass signal both ways.
    pub fn is_junction(self) -> bool {
        matches!(self, JackId::Junction(_))
    }

    /// Whether this jack sources a signal.
    pub fn is_output(self) -> bool {
        use JackId::*;
        self.is_junction()
            || matches!(
                self,
                SignalOut(_)
                    | Mg1Out(_)
                    | Mg2Out(_)
                    | ChannelOut(_)
                    | SampleHoldOut1
                    | SampleHoldOut2
                    | GegOut(_)
                    | VoltageProcessorOut
                    | KbdTrigOut(_)
                    | KbdSwitchOut(_)
                    | MomentaryOut
                    | AftertouchOut
                    | XyManipulatorX
                    | XyManipulatorY
            )
    }

    /// Whether this jack accepts a signal.
    pub fn is_input(self) -> bool {
        self.is_junction() || !self.is_output()
    }

    /// Silkscreen-style label. A jack of a PSU-3301 begins with its panel, LEFT, CENTER or RIGHT; a
    /// panel number outside 1 to 3, which [`VirtualCable::validate`] refuses, is printed as it is.
    pub fn label(self) -> String {
        use JackId::*;
        let on = |p: u8, jack: &str| match PANEL_NAMES.get(usize::from(p).wrapping_sub(1)) {
            Some(panel) => format!("{panel} {jack}"),
            None => format!("PANEL {p} {jack}"),
        };
        match self {
            SignalOut(p) => on(p, "SIGNAL OUT"),
            Mg1Out(p) => on(p, "MG1 OUT"),
            Mg2Out(p) => on(p, "MG2 OUT"),
            ExtFreqControl(p) => on(p, "EXT FREQUENCY CONTROL"),
            ExtPwmControl(p) => on(p, "EXT PWM CONTROL"),
            ExtCutoffControl(p) => on(p, "EXT CUT OFF FREQ CONTROL"),
            ExtAttackControl(p) => on(p, "EXT ATTACK CONTROL"),
            ExtReleaseControl(p) => on(p, "EXT RELEASE CONTROL"),
            ExtMg1LevelControl(p) => on(p, "EXT MG1 LEVEL CONTROL"),
            ExtMg1FreqControl(p) => on(p, "EXT MG1 FREQ CONTROL"),
            ExtPeakFreqControl(p) => on(p, "EXT PEAK FREQUENCY CONTROL"),
            MixerExtInput(n) => format!("MIXER CH{n} EXT INPUT"),
            ExtSwitchInput(n) => format!("MIXER CH{n} EXT SWITCH"),
            ChannelOut(n) => format!("CHANNEL {n} OUT"),
            ChannelLevelControl => "CHANNEL EXT LEVEL CONTROL".into(),
            TotalLevelControl => "TOTAL EXT LEVEL CONTROL".into(),
            Junction(n) => format!("JUNCTION {n}"),
            SampleHoldIn => "S&H INPUT".into(),
            SampleHoldOut1 => "S&H OUT 1".into(),
            SampleHoldOut2 => "S&H OUT 2".into(),
            GegOut(n) => format!("GEG OUT {n}"),
            GegTriggerIn(n) => format!("GEG EXT TRIGGER {n}"),
            VoltageProcessorIn => "VP INPUT".into(),
            VoltageProcessorOut => "VP OUT".into(),
            KbdTrigOut(n) => format!("KBD TRIG OUT {n}"),
            KbdSwitchOut(n) => format!("KBD SWITCH OUT {n}"),
            MomentaryOut => "MOMENTARY OUT".into(),
            AftertouchOut => "AFTERTOUCH OUT".into(),
            XyManipulatorX => "X-Y MANIPULATOR X".into(),
            XyManipulatorY => "X-Y MANIPULATOR Y".into(),
        }
    }
}

/// One patch cord between two jacks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VirtualCable {
    /// Stable identifier. Leave empty and the engine assigns one such as "cable-3".
    #[serde(default)]
    pub id: String,
    /// Source jack: an output such as mg1_out, geg_out, sample_hold_out1 or xy_manipulator_x, or a junction.
    pub from: JackId,
    /// Destination jack: an input such as ext_freq_control, ext_cutoff_control or ext_peak_freq_control, or a junction.
    pub to: JackId,
    /// Cable colour as #RRGGBB, for example "#e0533a".
    #[serde(default = "default_color")]
    pub color_hex: String,
    /// What this cord does musically, shown to the human in the checklist.
    #[serde(default)]
    pub purpose: String,
    /// Set to true once the human has physically plugged the cord in.
    #[serde(default, alias = "acknowledged")]
    pub acknowledged_by_user: bool,
}

fn default_color() -> String {
    "#e0533a".into()
}

/// Reasons a cable is rejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CableError {
    #[error("jack number {0} is out of range for {1}")]
    BadNumber(u8, String),
    #[error("{0} is not an output jack")]
    NotOutput(String),
    #[error("{0} is not an input jack")]
    NotInput(String),
    #[error("a cable cannot connect a jack to itself")]
    SelfLoop,
}

impl VirtualCable {
    pub fn new(from: JackId, to: JackId, purpose: impl Into<String>) -> Self {
        Self { id: String::new(), from, to, color_hex: default_color(), purpose: purpose.into(), acknowledged_by_user: false }
    }

    pub fn with_color(mut self, hex: &str) -> Self {
        self.color_hex = hex.into();
        self
    }

    pub fn validate(&self) -> Result<(), CableError> {
        for j in [self.from, self.to] {
            if let Some((n, max)) = j.number()
                && !(1..=max).contains(&n)
            {
                return Err(CableError::BadNumber(n, j.label()));
            }
        }
        if self.from == self.to {
            return Err(CableError::SelfLoop);
        }
        if !self.from.is_output() {
            return Err(CableError::NotOutput(self.from.label()));
        }
        if !self.to.is_input() {
            return Err(CableError::NotInput(self.to.label()));
        }
        Ok(())
    }

    /// Parsed `color_hex`, falling back to the default orange.
    pub fn rgb(&self) -> [u8; 3] {
        let h = self.color_hex.trim_start_matches('#');
        if h.len() == 6
            && let Ok(v) = u32::from_str_radix(h, 16)
        {
            return [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        }
        [0xe0, 0x53, 0x3a]
    }
}

// ---------------------------------------------------------------------------
// What a cord into a panel jack does, and how a probe hears that it is in
// ---------------------------------------------------------------------------
//
// None of the probe settings below come from a measurement of the EXT jacks: the sweep that would
// measure them needs cords from an audio interface output into the jacks and has not been run
// (reference/measured-response.md, Phase 0, "Not run, need a person"). The knob values are taken
// from the measured tables where one exists (named at each constant); the thresholds are design
// values, stated as such in the tool's result.

/// How the effect of a cord into an input jack is scaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Depth {
    /// A knob on the panel sets the depth, sent as this CC; at 0 the cord does nothing.
    Knob { field: &'static str, cc: u8 },
    /// No knob: whatever is plugged in acts at once.
    AlwaysLive,
}

/// A reading taken from one held note of a probe take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// Median pitch of the held note against the expected pitch, cents.
    PitchCents,
    /// Pitch wobble over the held note: the sine-equivalent depth of the measure path's vibrato reading, cents.
    PitchWobbleCents,
    /// Median spectral centroid over the held note, cents (1200 log2 of the centroid in Hz).
    BrightnessCents,
    /// Spread of the centroid over the held note, 10th to 90th percentile after a straight line is taken out, cents.
    BrightnessSpreadCents,
    /// The 10 to 90 % rise of the note, log2 of milliseconds (1.0 is twice as long).
    AttackLog2Ms,
    /// Note-off to the release depth, log2 of milliseconds.
    ReleaseLog2Ms,
}

impl Feature {
    /// The name the JSON uses.
    pub fn name(self) -> &'static str {
        match self {
            Feature::PitchCents => "pitch_cents",
            Feature::PitchWobbleCents => "pitch_wobble_cents",
            Feature::BrightnessCents => "brightness_cents",
            Feature::BrightnessSpreadCents => "brightness_spread_cents",
            Feature::AttackLog2Ms => "attack_log2_ms",
            Feature::ReleaseLog2Ms => "release_log2_ms",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Feature::PitchCents | Feature::PitchWobbleCents | Feature::BrightnessCents | Feature::BrightnessSpreadCents => "cents",
            Feature::AttackLog2Ms | Feature::ReleaseLog2Ms => "log2 ms",
        }
    }
}

/// Which way a cord that is in moves a feature away from the control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Up or down: a still source shifts the reading one way or the other.
    Either,
    /// Only up: a moving source widens a spread, it cannot narrow it.
    Up,
}

/// One reading a probe compares, and how far it has to move to count as a cord.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Signature {
    pub feature: Feature,
    pub change: Change,
    /// The move, in the feature's unit, that separates a cord from no cord. A design value: see the note above.
    pub threshold: f64,
}

/// The depth knobs a probe can sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DepthKnob {
    /// [SG FREQ MOD] EXT INTENSITY, with the section's ON switch true and its MG1 knob at 0.
    SgModExt,
    /// [DLPF CUTOFF MOD] EXT, with the section's ON switch true and its MG1 knob at 0.
    CutoffModExt,
}

/// How a probe switches a cord's path in and out, everything else held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Probe {
    /// The jack's depth knob at 0 for the control and at the probe depth for the probe.
    Depth(DepthKnob),
    /// RESONANCE INT at 0 for the control, which takes the resonator and its peak out of the sound, and at
    /// `RESO_GATE_ON` for the probe. Only a moving source shows as a spread: a still one only moves the peak, and
    /// the resonator coming in moves the brightness anyway.
    ResonatorGate,
    /// Nothing on the panel switches the path, so the control is the same note on another panel with no cord into
    /// the same jack, both panels on the probe voice. Panel-to-panel envelope differences on this unit have not
    /// been measured; the threshold has to cover them.
    Twin,
}

/// What a cord into one PSU-3301 input jack does, and how verify_cords probes it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct JackCapability {
    pub depth: Depth,
    /// What the cord does when it is in, in a few words.
    pub effect: &'static str,
    /// None when no probe can tell the cord is in; `no_probe` says why.
    pub probe: Option<Probe>,
    pub signature: &'static [Signature],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_probe: Option<&'static str>,
}

/// Depth a Depth probe sets when the call gives none. Not measured: the EXT jacks' response is not.
pub const PROBE_DEPTH: f32 = 0.5;
/// RESONANCE INT for the probe side of a ResonatorGate: +8.8 dB at the band (measured-response.md, Resonators).
pub const RESO_GATE_ON: f32 = 0.75;
/// RESONATOR 1 to 3 for a ResonatorGate probe: about 809 to 821 Hz (measured-response.md, Phase 0 spike d).
pub const RESO_GATE_BANDS: f32 = 0.5;
/// MG1 FREQUENCY on a source panel whose MG1 OUT is probed: 7.1 Hz (measured-response.md, Modulation), inside the
/// 1.5 to 12 Hz the measure path's vibrato reading searches.
pub const MG1_PROBE_FREQ: f32 = 0.45;
/// MG2 FREQUENCY on a source panel whose MG2 OUT is probed: 5.8 Hz (measured-response.md, Modulation).
pub const MG2_PROBE_FREQ: f32 = 0.3;
/// ATTACK for a Twin probe of EXT ATTACK: a 35 ms rise (measured-response.md, Envelope), with room either way.
pub const TWIN_ATTACK: f32 = 0.4;
/// RELEASE for a Twin probe of EXT RELEASE: about 150 ms to -40 dB (measured-response.md, Envelope).
pub const TWIN_RELEASE: f32 = 0.5;

const PITCH: &[Signature] = &[
    Signature { feature: Feature::PitchCents, change: Change::Either, threshold: 25.0 },
    Signature { feature: Feature::PitchWobbleCents, change: Change::Up, threshold: 10.0 },
];
const CUTOFF: &[Signature] = &[
    Signature { feature: Feature::BrightnessCents, change: Change::Either, threshold: 100.0 },
    Signature { feature: Feature::BrightnessSpreadCents, change: Change::Up, threshold: 100.0 },
];
const PEAK: &[Signature] = &[Signature { feature: Feature::BrightnessSpreadCents, change: Change::Up, threshold: 100.0 }];
const ATTACK: &[Signature] = &[Signature { feature: Feature::AttackLog2Ms, change: Change::Either, threshold: 0.5 }];
const RELEASE: &[Signature] = &[Signature { feature: Feature::ReleaseLog2Ms, change: Change::Either, threshold: 0.5 }];

/// Where a cord's signal comes from, for what a null can prove.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Runs on its own at a rate set on its panel (MG1 OUT, MG2 OUT): a null means no signal arrives.
    FreeRunning,
    /// Moves only when something else does (a key, a hand, a clock, another input), so it may sit still through a
    /// probe: a null cannot rule the cord out.
    MayRest,
}

impl JackId {
    /// What a cord into this jack does and how to probe it, for the PSU-3301 inputs. None for every other jack.
    pub fn capability(self) -> Option<JackCapability> {
        use JackId::*;
        let knob = |field, cc| Depth::Knob { field, cc };
        let none = |depth, effect, why| JackCapability { depth, effect, probe: None, signature: &[], no_probe: Some(why) };
        Some(match self {
            ExtFreqControl(_) => JackCapability {
                depth: knob("sg_mod_ext", crate::cc::panel::SG_MOD_EXT),
                effect: "the source bends the panel's pitch",
                probe: Some(Probe::Depth(DepthKnob::SgModExt)),
                signature: PITCH,
                no_probe: None,
            },
            ExtCutoffControl(_) => JackCapability {
                depth: knob("cutoff_mod_ext", crate::cc::panel::DLPF_MOD_EXT),
                effect: "the source moves the panel's low-pass cutoff",
                probe: Some(Probe::Depth(DepthKnob::CutoffModExt)),
                signature: CUTOFF,
                no_probe: None,
            },
            ExtPeakFreqControl(_) => JackCapability {
                depth: Depth::AlwaysLive,
                effect: "the source moves the resonator peaks",
                probe: Some(Probe::ResonatorGate),
                signature: PEAK,
                no_probe: None,
            },
            ExtAttackControl(_) => JackCapability {
                depth: Depth::AlwaysLive,
                effect: "the source lengthens or shortens the attack",
                probe: Some(Probe::Twin),
                signature: ATTACK,
                no_probe: None,
            },
            ExtReleaseControl(_) => JackCapability {
                depth: Depth::AlwaysLive,
                effect: "the source lengthens or shortens the release",
                probe: Some(Probe::Twin),
                signature: RELEASE,
                no_probe: None,
            },
            ExtPwmControl(_) => none(
                knob("sg_pwm_intensity", crate::cc::panel::SG_PWM),
                "the source replaces MG2 as the pulse-width modulator",
                "PWM is modulated with the cord in or out (MG2 when it is out), so no reading separates the two",
            ),
            ExtMg1LevelControl(_) => none(
                Depth::AlwaysLive,
                "the source sets MG1's depth (full depth when nothing is plugged in)",
                "no control: MG1's depth differs between panels, so another panel cannot stand in",
            ),
            ExtMg1FreqControl(_) => none(
                Depth::AlwaysLive,
                "the source moves MG1's rate",
                "no control: nothing on the panel switches the rate CV out",
            ),
            _ => return None,
        })
    }

    /// Whether this output runs on its own. A junction is resolved through the cords by `source_of`.
    pub fn source_kind(self) -> SourceKind {
        match self {
            JackId::Mg1Out(_) | JackId::Mg2Out(_) => SourceKind::FreeRunning,
            _ => SourceKind::MayRest,
        }
    }

    /// The multiple a junction belongs to: jacks 1 to 4 are one, 5 to 8 the other.
    fn junction_group(self) -> Option<u8> {
        match self {
            JackId::Junction(n) => Some((n.saturating_sub(1)) / 4),
            _ => None,
        }
    }
}

/// Put one panel on the probe voice for a cord into `jack`: a held sawtooth at 8' through a half-open filter, with
/// every modulation path off, so control and probe differ only in the cord's path. FINE, COARSE and the
/// temperament pots are left alone. Attack 0.2 rises in 10 ms, sustain 0.9 holds at 0 dB and release 0.3 falls in
/// about 50 ms (measured-response.md, Envelope); a Twin probe sets the knob it reads to `TWIN_ATTACK` or
/// `TWIN_RELEASE`, and a ResonatorGate sets the three bands to `RESO_GATE_BANDS`.
pub fn probe_voice(p: &mut PanelParams, jack: JackId) {
    p.sg_waveform = SgWaveform::Sawtooth;
    p.scale = OctaveFootage::Ft8;
    (p.sg_mod_on, p.sg_mod_reverse, p.sg_mod_mg1, p.sg_mod_ext) = (false, false, 0.0, 0.0);
    (p.cutoff, p.peak, p.kbd_filter_balance, p.expand) = (0.4, 0.0, 0.0, 0.0);
    (p.cutoff_mod_on, p.cutoff_mod_mg1, p.cutoff_mod_ext) = (false, 0.0, 0.0);
    (p.em_attack, p.em_decay, p.em_sustain, p.em_release) = (0.2, 0.4, 0.9, 0.3);
    p.kbd_volume_balance = 0.0;
    (p.reso_intensity, p.reso_mg2_mod_on) = (0.0, false);
    (p.amp_mod_on, p.amp_mod) = (false, 0.0);
    match jack {
        JackId::ExtAttackControl(_) => p.em_attack = TWIN_ATTACK,
        JackId::ExtReleaseControl(_) => p.em_release = TWIN_RELEASE,
        JackId::ExtPeakFreqControl(_) => (p.reso_1, p.reso_2, p.reso_3) = (RESO_GATE_BANDS, RESO_GATE_BANDS, RESO_GATE_BANDS),
        _ => {}
    }
}

impl Probe {
    /// Switch the probed path in (`probe` true) or out on a panel already on the probe voice. A Twin changes
    /// nothing here: its control is another panel.
    pub fn set(self, p: &mut PanelParams, probe: bool, depth: f32) {
        let depth = if probe { depth } else { 0.0 };
        match self {
            Probe::Depth(DepthKnob::SgModExt) => (p.sg_mod_on, p.sg_mod_mg1, p.sg_mod_ext) = (true, 0.0, depth),
            Probe::Depth(DepthKnob::CutoffModExt) => (p.cutoff_mod_on, p.cutoff_mod_mg1, p.cutoff_mod_ext) = (true, 0.0, depth),
            Probe::ResonatorGate => p.reso_intensity = if probe { RESO_GATE_ON } else { 0.0 },
            Probe::Twin => {}
        }
    }
}

/// The output feeding `cable`: its own `from`, or, for a cord from a junction, the non-junction output plugged into
/// the same multiple among `all`. None for a junction nothing feeds.
pub fn source_of(cable: &VirtualCable, all: &[VirtualCable]) -> Option<JackId> {
    let Some(group) = cable.from.junction_group() else { return Some(cable.from) };
    all.iter().find(|c| c.to.junction_group() == Some(group) && !c.from.is_junction()).map(|c| c.from)
}

/// What a probe decided about one cord, or one feature of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CordVerdict {
    Plugged,
    Unplugged,
    Unclear,
}

/// One feature's readings on both sides and the call made from them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FeatureCall {
    pub feature: Feature,
    pub unit: &'static str,
    /// Control takes, in order; null where the take had no reading.
    pub control: Vec<Option<f64>>,
    pub probe: Vec<Option<f64>>,
    /// Probe mean minus control mean; its size for a feature that may move either way.
    pub effect: Option<f64>,
    /// Pooled standard deviation of the takes on each side about their own mean, floored at a tenth of the threshold.
    pub noise_sd: Option<f64>,
    /// Twice the noise times sqrt(1/n_control + 1/n_probe): about two standard errors of the effect.
    pub margin: Option<f64>,
    pub threshold: f64,
    pub verdict: CordVerdict,
    pub why: String,
}

/// Fewest readings each side needs for a call.
pub const MIN_TAKES_PER_SIDE: usize = 2;

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Call one feature from its control and probe readings (None where a take had none).
///
/// The effect is the probe mean minus the control mean (its size when the feature may move either way). The noise
/// is the pooled standard deviation of the readings about their own side's mean, floored at a tenth of the
/// threshold so two takes that agree by chance do not claim a zero noise; the margin is twice that times
/// sqrt(1/n_c + 1/n_p). Plugged when the effect clears the threshold by more than the margin, unplugged when it
/// stays under the threshold by more than the margin, unclear inside the margin. When every control take has a
/// reading and no probe take does, the probe lost the note the control kept: plugged.
pub fn call_feature(sig: &Signature, control: &[Option<f64>], probe: &[Option<f64>]) -> FeatureCall {
    let c: Vec<f64> = control.iter().flatten().copied().filter(|x| x.is_finite()).collect();
    let p: Vec<f64> = probe.iter().flatten().copied().filter(|x| x.is_finite()).collect();
    let mut out = FeatureCall {
        feature: sig.feature,
        unit: sig.feature.unit(),
        control: control.to_vec(),
        probe: probe.to_vec(),
        effect: None,
        noise_sd: None,
        margin: None,
        threshold: sig.threshold,
        verdict: CordVerdict::Unclear,
        why: String::new(),
    };
    if c.len() >= MIN_TAKES_PER_SIDE && c.len() == control.len() && p.is_empty() && probe.len() >= MIN_TAKES_PER_SIDE {
        out.verdict = CordVerdict::Plugged;
        out.why = "every control take had a reading and no probe take did: the probe lost the note the control kept".into();
        return out;
    }
    if c.len() < MIN_TAKES_PER_SIDE || p.len() < MIN_TAKES_PER_SIDE {
        out.why = format!("{} control and {} probe takes had a reading; a call needs {MIN_TAKES_PER_SIDE} on each side", c.len(), p.len());
        return out;
    }
    let (mc, mp) = (mean(&c), mean(&p));
    let ss: f64 = c.iter().map(|x| (x - mc).powi(2)).sum::<f64>() + p.iter().map(|x| (x - mp).powi(2)).sum::<f64>();
    let sd = (ss / (c.len() + p.len() - 2) as f64).sqrt().max(sig.threshold / 10.0);
    let margin = 2.0 * sd * (1.0 / c.len() as f64 + 1.0 / p.len() as f64).sqrt();
    let effect = match sig.change {
        Change::Either => (mp - mc).abs(),
        Change::Up => mp - mc,
    };
    let (t, u) = (sig.threshold, sig.feature.unit());
    (out.effect, out.noise_sd, out.margin) = (Some(effect), Some(sd), Some(margin));
    (out.verdict, out.why) = if effect - margin > t {
        (CordVerdict::Plugged, format!("moved {effect:.2} {u}, over the {t} {u} threshold by more than the {margin:.2} margin"))
    } else if effect + margin < t {
        (CordVerdict::Unplugged, format!("moved {effect:.2} {u}, under the {t} {u} threshold by more than the {margin:.2} margin"))
    } else {
        (CordVerdict::Unclear, format!("moved {effect:.2} {u}, within the {margin:.2} margin of the {t} {u} threshold"))
    };
    out
}

/// Combine a cord's feature calls: plugged when any feature says so, unplugged when every feature does and the
/// source runs on its own, unclear otherwise. Returns the verdict and why.
pub fn call_cord(features: &[FeatureCall], source: SourceKind) -> (CordVerdict, String) {
    if let Some(f) = features.iter().find(|f| f.verdict == CordVerdict::Plugged) {
        return (CordVerdict::Plugged, format!("{}: {}", f.feature.name(), f.why));
    }
    if features.is_empty() {
        return (CordVerdict::Unclear, "nothing was measured".into());
    }
    if features.iter().all(|f| f.verdict == CordVerdict::Unplugged) {
        return match source {
            SourceKind::FreeRunning => (CordVerdict::Unplugged, "no feature moved: no signal reaches the jack".into()),
            SourceKind::MayRest => (
                CordVerdict::Unclear,
                "no feature moved, but the source may be sitting still (a key, a hand, a clock or another input moves it), \
                 so a null does not rule the cord out. Move the source during the probe, or probe from MG1 OUT or MG2 OUT"
                    .into(),
            ),
        };
    }
    let unclear: Vec<String> = features.iter().filter(|f| f.verdict == CordVerdict::Unclear).map(|f| format!("{}: {}", f.feature.name(), f.why)).collect();
    (CordVerdict::Unclear, unclear.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation() {
        assert!(VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "").validate().is_ok());
        assert_eq!(
            VirtualCable::new(JackId::Mg1Out(4), JackId::ExtPwmControl(1), "").validate(),
            Err(CableError::BadNumber(4, "PANEL 4 MG1 OUT".into()))
        );
        assert!(VirtualCable::new(JackId::GegTriggerIn(3), JackId::GegOut(1), "").validate().is_err());
        assert!(VirtualCable::new(JackId::ExtPwmControl(1), JackId::ExtPwmControl(2), "").validate().is_err());
        assert!(VirtualCable::new(JackId::Mg1Out(1), JackId::Mg2Out(2), "").validate().is_err());
        // Junctions pass signal both ways.
        assert!(VirtualCable::new(JackId::Mg2Out(1), JackId::Junction(1), "").validate().is_ok());
        assert!(VirtualCable::new(JackId::Junction(2), JackId::ExtPeakFreqControl(3), "").validate().is_ok());
        assert!(VirtualCable::new(JackId::Junction(9), JackId::ExtPeakFreqControl(3), "").validate().is_err());
    }

    #[test]
    fn json_shape_and_old_names() {
        let c = VirtualCable::new(JackId::SampleHoldOut1, JackId::ExtFreqControl(2), "random pitch");
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains(r#""from":"sample_hold_out1""#), "{s}");
        assert!(s.contains(r#""to":{"ext_freq_control":2}"#), "{s}");
        let back: VirtualCable = serde_json::from_str(r#"{"from":{"mg2_out":1},"to":{"ext_cutoff_mod_in":3}}"#).unwrap();
        assert_eq!(back.to, JackId::ExtCutoffControl(3));
        assert_eq!(back.rgb(), [0xe0, 0x53, 0x3a]);
        let alias: VirtualCable =
            serde_json::from_str(r#"{"from":"sh_out1","to":{"ext_fm_in":2},"acknowledged":true}"#).unwrap();
        assert_eq!(alias.from, JackId::SampleHoldOut1);
        assert_eq!(alias.to, JackId::ExtFreqControl(2));
        assert!(alias.acknowledged_by_user);
    }

    /// A cord list names the panel by the word on its badge, the only name the window shows for it.
    #[test]
    fn a_panel_jack_is_named_by_its_panels_badge() {
        assert_eq!(JackId::Mg1Out(1).label(), "LEFT MG1 OUT");
        for jack in JackId::all() {
            let label = jack.label();
            let badge = jack.panel().map(|p| ["LEFT", "CENTER", "RIGHT"][usize::from(p) - 1]);
            let first = label.split(' ').next().unwrap();
            assert_eq!(["LEFT", "CENTER", "RIGHT"].into_iter().find(|b| *b == first), badge, "{label}");
        }
    }

    #[test]
    fn every_jack_has_a_unique_clean_wire_name() {
        let all = JackId::all();
        assert_eq!(all.len(), 72);
        let mut names = std::collections::HashSet::new();
        for j in &all {
            let v = serde_json::to_value(j).unwrap();
            let name = match &v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Object(m) => m.keys().next().unwrap().clone(),
                _ => unreachable!(),
            };
            assert!(!name.contains("x_y_"), "{name}");
            names.insert((name, v.to_string()));
            assert!(j.is_input() || j.is_output(), "{j:?}");
        }
        assert_eq!(names.len(), all.len());
        assert_eq!(all.iter().filter(|j| j.panel() == Some(2)).count(), 11);
    }

    fn some(v: &[f64]) -> Vec<Option<f64>> {
        v.iter().copied().map(Some).collect()
    }

    const WOBBLE: Signature = Signature { feature: Feature::PitchWobbleCents, change: Change::Up, threshold: 10.0 };
    const SHIFT: Signature = Signature { feature: Feature::PitchCents, change: Change::Either, threshold: 25.0 };

    #[test]
    fn the_rule_calls_plugged_and_unplugged_on_clear_takes() {
        // A cord in: the probe wobbles 40 cents against the control's 2, takes within a cent of each other.
        let f = call_feature(&WOBBLE, &some(&[2.0, 2.5]), &some(&[40.0, 41.0]));
        assert_eq!(f.verdict, CordVerdict::Plugged, "{f:?}");
        assert!((f.effect.unwrap() - 38.25).abs() < 1e-9);
        // No cord: both sides at the tracker's jitter.
        let f = call_feature(&WOBBLE, &some(&[2.0, 2.5]), &some(&[2.2, 1.9]));
        assert_eq!(f.verdict, CordVerdict::Unplugged, "{f:?}");
        // A shift either way counts for a feature that may move either way.
        assert_eq!(call_feature(&SHIFT, &some(&[-3.0, -2.0]), &some(&[-80.0, -78.0])).verdict, CordVerdict::Plugged);
        // A spread that narrows is not a cord: the feature only counts upward.
        assert_eq!(call_feature(&WOBBLE, &some(&[40.0, 41.0]), &some(&[2.0, 2.5])).verdict, CordVerdict::Unplugged);
    }

    #[test]
    fn the_rule_is_unclear_inside_the_margin() {
        // An effect at the threshold: plugged on neither side of the margin.
        let f = call_feature(&WOBBLE, &some(&[2.0, 3.0]), &some(&[12.0, 13.0]));
        assert_eq!(f.verdict, CordVerdict::Unclear, "{f:?}");
        assert!(f.why.contains("within"), "{}", f.why);
        // A clear effect drowned by noisy takes.
        let f = call_feature(&WOBBLE, &some(&[0.0, 20.0]), &some(&[10.0, 50.0]));
        assert_eq!(f.verdict, CordVerdict::Unclear, "{f:?}");
        let (sd, margin) = (f.noise_sd.unwrap(), f.margin.unwrap());
        // Squares about each side's mean: 100 + 100 and 400 + 400, over 2 degrees of freedom.
        assert!((sd - 500.0f64.sqrt()).abs() < 1e-9 && (margin - 2.0 * sd).abs() < 1e-9, "{f:?}");
        // The noise floor: two takes that agree exactly still leave a margin of a tenth of the threshold, times 2.
        let f = call_feature(&WOBBLE, &some(&[2.0, 2.0]), &some(&[12.5, 12.5]));
        assert_eq!((f.noise_sd, f.margin), (Some(1.0), Some(2.0)));
        assert_eq!(f.verdict, CordVerdict::Unclear, "0.5 over the threshold is inside a 2.0 margin: {f:?}");
    }

    #[test]
    fn too_few_readings_are_unclear_and_a_lost_note_is_plugged() {
        let f = call_feature(&WOBBLE, &[Some(2.0), None], &some(&[40.0, 41.0]));
        assert_eq!(f.verdict, CordVerdict::Unclear, "{f:?}");
        let f = call_feature(&SHIFT, &some(&[1.0, 2.0]), &[None, None]);
        assert_eq!(f.verdict, CordVerdict::Plugged, "{f:?}");
        assert!(f.why.contains("lost the note"));
        // A control that lost a reading too is not a lost note.
        assert_eq!(call_feature(&SHIFT, &[Some(1.0), Some(2.0), None], &[None, None]).verdict, CordVerdict::Unclear);
    }

    #[test]
    fn a_null_proves_nothing_from_a_source_that_may_rest() {
        let null = call_feature(&WOBBLE, &some(&[2.0, 2.5]), &some(&[2.2, 1.9]));
        let moved = call_feature(&WOBBLE, &some(&[2.0, 2.5]), &some(&[40.0, 41.0]));
        let unsure = call_feature(&WOBBLE, &some(&[2.0, 3.0]), &some(&[12.0, 13.0]));
        assert_eq!(call_cord(&[null.clone(), null.clone()], SourceKind::FreeRunning).0, CordVerdict::Unplugged);
        assert_eq!(call_cord(std::slice::from_ref(&null), SourceKind::MayRest).0, CordVerdict::Unclear);
        assert_eq!(call_cord(&[null.clone(), moved.clone()], SourceKind::MayRest).0, CordVerdict::Plugged);
        assert_eq!(call_cord(&[null, unsure], SourceKind::FreeRunning).0, CordVerdict::Unclear);
        assert_eq!(call_cord(&[], SourceKind::FreeRunning).0, CordVerdict::Unclear);
    }

    #[test]
    fn every_panel_input_has_a_capability_and_the_depth_knobs_match_the_cc_table() {
        for p in 1..=3 {
            for j in JackId::panel_jacks(p) {
                assert_eq!(j.capability().is_some(), j.is_input(), "{j:?}");
                if let Some(c) = j.capability() {
                    assert_eq!(c.probe.is_some(), c.no_probe.is_none(), "{j:?}");
                    assert_eq!(c.probe.is_some(), !c.signature.is_empty(), "{j:?}");
                    for s in c.signature {
                        assert_eq!(serde_json::to_value(s.feature).unwrap(), s.feature.name(), "the message names it as the JSON does");
                    }
                }
            }
        }
        assert!(JackId::SampleHoldIn.capability().is_none());
        let knob = |j: JackId| match j.capability().unwrap().depth {
            Depth::Knob { field, cc } => Some((field, cc)),
            Depth::AlwaysLive => None,
        };
        assert_eq!(knob(JackId::ExtFreqControl(1)), Some(("sg_mod_ext", 37)));
        assert_eq!(knob(JackId::ExtCutoffControl(2)), Some(("cutoff_mod_ext", 44)));
        for j in [JackId::ExtPeakFreqControl(1), JackId::ExtAttackControl(1), JackId::ExtReleaseControl(1)] {
            assert_eq!(knob(j), None, "{j:?} is always live");
        }
        // The field names are the semantic patch's own.
        let fields: Vec<&str> = crate::semantic::PANEL_FIELDS.iter().map(|f| f.name).collect();
        for j in JackId::panel_jacks(1) {
            if let Some((field, cc)) = j.capability().and_then(|_| knob(j)) {
                let info = crate::semantic::PANEL_FIELDS.iter().find(|f| f.name == field).unwrap_or_else(|| panic!("{field}: {fields:?}"));
                assert_eq!(info.cc, &[cc], "{field}");
            }
        }
    }

    #[test]
    fn a_probe_switches_only_its_own_path() {
        let base = PanelParams { sg_mod_mg1: 0.2, reso_mg2_mod_on: true, ..Default::default() };
        for j in JackId::panel_jacks(2) {
            let Some(probe) = j.capability().and_then(|c| c.probe) else { continue };
            let mut control = base;
            probe_voice(&mut control, j);
            assert!(control.sg_mod_mg1 == 0.0 && !control.reso_mg2_mod_on && !control.amp_mod_on, "{j:?}");
            let mut on = control;
            probe.set(&mut control, false, 0.6);
            probe.set(&mut on, true, 0.6);
            let differ: Vec<&str> = crate::semantic::PANEL_FIELDS
                .iter()
                .filter(|f| {
                    let (mut a, mut b) = ([0u8; 128], [0u8; 128]);
                    control.write_row(&mut a);
                    on.write_row(&mut b);
                    f.cc.iter().any(|&cc| a[cc as usize] != b[cc as usize])
                })
                .map(|f| f.name)
                .collect();
            let want: &[&str] = match probe {
                Probe::Depth(DepthKnob::SgModExt) => &["sg_mod_ext"],
                Probe::Depth(DepthKnob::CutoffModExt) => &["cutoff_mod_ext"],
                Probe::ResonatorGate => &["reso_intensity"],
                Probe::Twin => &[],
            };
            assert_eq!(differ, want, "{j:?}");
        }
    }

    #[test]
    fn a_junction_cord_is_fed_by_what_is_plugged_into_its_multiple() {
        let feed = VirtualCable::new(JackId::Mg2Out(1), JackId::Junction(2), "");
        let other = VirtualCable::new(JackId::GegOut(1), JackId::Junction(6), "");
        let out = VirtualCable::new(JackId::Junction(4), JackId::ExtCutoffControl(3), "");
        let all = [feed.clone(), other, out.clone()];
        assert_eq!(source_of(&out, &all), Some(JackId::Mg2Out(1)));
        assert_eq!(source_of(&feed, &all), Some(JackId::Mg2Out(1)));
        let lone = VirtualCable::new(JackId::Junction(7), JackId::ExtFreqControl(1), "");
        assert_eq!(source_of(&lone, std::slice::from_ref(&lone)), None);
        assert_eq!(JackId::Mg1Out(3).source_kind(), SourceKind::FreeRunning);
        assert_eq!(JackId::XyManipulatorX.source_kind(), SourceKind::MayRest);
    }
}
