//! Musical-unit view of a patch, with partial updates for agents.
//!
//! One field table per unit drives the full struct, the partial struct, CC
//! encode and decode, and trajectory blending, so the representations cannot
//! drift apart. Field-level doc comments become the JSON Schema descriptions
//! MCP clients read.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cc::{mixer as mx, panel as pn};
use crate::codec::{Codec, Mg1Waveform, OctaveFootage, ParamValue, SgWaveform};
use crate::hardware::{CcTarget, HardwarePatch, PatchMetadata};

/// Metadata about one parameter, for GUIs and diagnostics.
#[derive(Debug, Clone, Copy)]
pub struct FieldInfo {
    pub name: &'static str,
    pub label: &'static str,
    pub cc: &'static [u8],
    pub codec: Codec,
}

/// How one field's values from several patches become one value ([`PanelParams::combine`]).
pub(crate) trait Combine {
    /// A continuous field. `cc` is the field's place in `field.cc`: which pot of the twelve, else 0.
    fn number(&mut self, field: &FieldInfo, cc: usize, knobs: &[f32]) -> f32;
    /// A switch or a selector, its values as the CCs they are sent as.
    fn choice(&mut self, field: &FieldInfo, ccs: &[u8]) -> u8;
}

/// A parameter type that occupies one or more CCs in a row.
pub(crate) trait RowParam: Copy + PartialEq {
    fn write(self, row: &mut [u8; 128], ccs: &[u8], codec: Codec);
    fn read(row: &[u8; 128], ccs: &[u8], codec: Codec) -> Self;
    fn blend_row(self, to: Self, t: f32) -> Self;
    fn mix_row(self, to: Self, t: f32) -> Self;
    /// One value out of `values`, which holds at least one.
    fn combine(values: &[Self], field: &FieldInfo, by: &mut dyn Combine) -> Self;
}

impl<T: ParamValue> RowParam for T {
    fn write(self, row: &mut [u8; 128], ccs: &[u8], codec: Codec) {
        row[usize::from(ccs[0])] = self.encode(codec);
    }
    fn read(row: &[u8; 128], ccs: &[u8], codec: Codec) -> Self {
        T::decode(row[usize::from(ccs[0])], codec)
    }
    fn blend_row(self, to: Self, t: f32) -> Self {
        self.blend(to, t)
    }
    fn mix_row(self, to: Self, t: f32) -> Self {
        self.mix(to, t)
    }
    fn combine(values: &[Self], field: &FieldInfo, by: &mut dyn Combine) -> Self {
        let knobs: Vec<f32> = values.iter().filter_map(|v| v.knob()).collect();
        if knobs.len() == values.len() {
            return values[0].at_knob(by.number(field, 0, &knobs));
        }
        let ccs: Vec<u8> = values.iter().map(|v| v.encode(field.codec)).collect();
        T::decode(by.choice(field, &ccs), field.codec)
    }
}

impl RowParam for [f32; 12] {
    fn write(self, row: &mut [u8; 128], ccs: &[u8], codec: Codec) {
        for (v, &cc) in self.iter().zip(ccs) {
            row[usize::from(cc)] = v.encode(codec);
        }
    }
    fn read(row: &[u8; 128], ccs: &[u8], codec: Codec) -> Self {
        let mut out = [0.0; 12];
        for (o, &cc) in out.iter_mut().zip(ccs) {
            *o = f32::decode(row[usize::from(cc)], codec);
        }
        out
    }
    fn blend_row(self, to: Self, t: f32) -> Self {
        let mut out = self;
        for (o, b) in out.iter_mut().zip(to) {
            *o += (b - *o) * t;
        }
        out
    }
    fn mix_row(self, to: Self, t: f32) -> Self {
        self.blend_row(to, t)
    }
    fn combine(values: &[Self], field: &FieldInfo, by: &mut dyn Combine) -> Self {
        std::array::from_fn(|k| {
            let knobs: Vec<f32> = values.iter().map(|v| v[k]).collect();
            by.number(field, k, &knobs)
        })
    }
}

macro_rules! param_table {
    (
        $(#[$smeta:meta])*
        struct $full:ident, partial $partial:ident, fields $fields:ident {
            $(
                $(#[$fmeta:meta])*
                $field:ident : $ty:ty = [$($cc:expr),+], $codec:expr, $default:expr, $label:literal;
            )*
        }
    ) => {
        $(#[$smeta])*
        #[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
        pub struct $full {
            $( $(#[$fmeta])* pub $field: $ty, )*
        }

        impl Default for $full {
            fn default() -> Self {
                Self { $( $field: $default, )* }
            }
        }

        /// Partial update: every field is optional and only present fields change.
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(default, deny_unknown_fields)]
        pub struct $partial {
            $(
                $(#[$fmeta])*
                #[serde(skip_serializing_if = "Option::is_none")]
                pub $field: Option<$ty>,
            )*
        }

        /// Parameter metadata in declaration order.
        pub const $fields: &[FieldInfo] = &[
            $( FieldInfo { name: stringify!($field), label: $label, cc: &[$($cc),+], codec: $codec }, )*
        ];

        impl $full {
            pub fn write_row(&self, row: &mut [u8; 128]) {
                $( RowParam::write(self.$field, row, &[$($cc),+], $codec); )*
            }

            /// Write just the fields named by a partial, preserving other CCs verbatim.
            pub(crate) fn write_fields(&self, row: &mut [u8; 128], mask: u128) {
                $( if mask & (1u128 << [$($cc),+][0]) != 0 {
                    RowParam::write(self.$field, row, &[$($cc),+], $codec);
                } )*
            }

            pub fn read_row(row: &[u8; 128]) -> Self {
                Self { $( $field: <$ty as RowParam>::read(row, &[$($cc),+], $codec), )* }
            }

            pub fn apply(&mut self, p: &$partial) {
                $( if let Some(v) = p.$field { self.$field = v; } )*
            }

            pub fn blend(&self, to: &Self, t: f32) -> Self {
                Self { $( $field: RowParam::blend_row(self.$field, to.$field, t), )* }
            }

            pub fn mix(&self, to: &Self, t: f32) -> Self {
                Self { $( $field: RowParam::mix_row(self.$field, to.$field, t), )* }
            }

            /// One patch out of `parts`, which holds at least one, each field by `by`.
            pub(crate) fn combine(parts: &[&Self], by: &mut dyn Combine) -> Self {
                Self { $( $field: {
                    let values: Vec<$ty> = parts.iter().map(|p| p.$field).collect();
                    let field = FieldInfo { name: stringify!($field), label: $label, cc: &[$($cc),+], codec: $codec };
                    <$ty as RowParam>::combine(&values, &field, by)
                }, )* }
            }

            /// Express `self` as a partial that sets every field.
            pub fn to_partial(&self) -> $partial {
                $partial { $( $field: Some(self.$field), )* }
            }
        }

        impl $partial {
            pub fn is_empty(&self) -> bool {
                true $( && self.$field.is_none() )*
            }

            /// One bit per field, indexed by its first CC. The twelve temperament
            /// pots are a single field in a partial and always travel together.
            pub(crate) fn field_mask(&self) -> u128 {
                let mut mask = 0;
                $( if self.$field.is_some() { mask |= 1u128 << [$($cc),+][0]; } )*
                mask
            }

            /// Overlay `other` on top of `self`; fields set in `other` win.
            pub fn merge(&mut self, other: &$partial) {
                $( if other.$field.is_some() { self.$field = other.$field; } )*
            }
        }
    };
}

param_table! {
    /// Every front-panel control of one PSU-3301 synthesizer unit, in musical units.
    struct PanelParams, partial PartialPanelParams, fields PANEL_FIELDS {
        /// [SG] WAVE FORM: triangle, sawtooth, rectangle_1, rectangle_2, pulse or pwm. There is NO sine:
        /// for a pure sine use triangle at ft4 with kbd_filter_balance -0.5, cutoff 0.13, peak 0.0,
        /// expand 0.0 (measured: 3rd harmonic 33 to 50 dB down from C3 to C7).
        sg_waveform: SgWaveform = [pn::SG_WAVEFORM], Codec::Selector(6), SgWaveform::Sawtooth, "WAVE FORM";
        /// [SG] PWM INTENSITY, 0.0-1.0. PWM depth when sg_waveform is pwm. The modulator is MG2 unless
        /// a cord is plugged into EXTERNAL PWM CONTROL.
        sg_pwm_intensity: f32 = [pn::SG_PWM], Codec::Unit, 0.5, "PWM INT";
        /// [SG] FREQUENCY FINE in cents, -100.0 to +100.0 (measured accurate). Use +/-4 to +/-8 for chorus detune between panels.
        fine_cents: f32 = [pn::SG_FINE], Codec::Bipolar(100.0), 0.0, "FINE";
        /// [SG] FREQUENCY COARSE in semitones, -7.0 to +7.0 (measured accurate, continuous). +7 is a fifth; use scale for octaves.
        coarse_semitones: f32 = [pn::SG_COARSE], Codec::Bipolar(7.0), 0.0, "COARSE";
        /// [SG] SCALE octave footage, measured: ft4 sounds at the MIDI note, ft8 one octave below, ft16 two below, ft2 one above.
        scale: OctaveFootage = [pn::SG_SCALE], Codec::Selector(4), OctaveFootage::Ft8, "SCALE";
        /// [SG FREQ MOD] REVERSE. true flips modulation polarity.
        sg_mod_reverse: bool = [pn::SG_MOD_REVERSE], Codec::Switch, false, "REV";
        /// [SG FREQ MOD] ON. Must be true for sg_mod_mg1 or sg_mod_ext to bend pitch.
        sg_mod_on: bool = [pn::SG_MOD_ON], Codec::Switch, false, "MOD";
        /// [SG FREQ MOD] MG1 INTENSITY CONTROL, 0.0-1.0. Pitch depth from MG1, very steep: measured 0.01 = +/-3 cents,
        /// 0.03 = +/-130, 0.06 = +/-310, 0.12 = +/-580 cents. Keep it under 0.04 unless you want a siren.
        sg_mod_mg1: f32 = [pn::SG_MOD_MG1], Codec::Unit, 0.0, "MG1";
        /// [SG FREQ MOD] EXT INTENSITY CONTROL, 0.0-1.0. Depth of the EXTERNAL FREQUENCY CONTROL jack (patch S&H, GEG or MG here).
        sg_mod_ext: f32 = [pn::SG_MOD_EXT], Codec::Unit, 0.0, "EXT";
        /// [DLPF] CUTOFF, 0.0-1.0. Per-key low-pass; tracks the key about 85% at kbd_filter_balance 0. Measured -6 dB
        /// point on a 54 Hz note: 0.1 = 160 Hz, 0.2 = 490, 0.3 = 1.1k, 0.4 = 2.1k, 0.5 = 3.7k, 0.6 = 5.6k, 0.8+ open.
        /// With expand above 0, this is where the filter sits at the envelope peak.
        cutoff: f32 = [pn::DLPF_CUTOFF], Codec::Unit, 96.0 / 127.0, "CUTOFF";
        /// [DLPF] PEAK (resonance), 0.0-1.0. Above 0.75 combined with reso_intensity above 0.75 triggers speaker-saver gain clamping.
        peak: f32 = [pn::DLPF_PEAK], Codec::Unit, 0.12, "PEAK";
        /// [DLPF] KBD FILTER BALANCE, -1.0 to +1.0. Tilts cutoff across the keyboard: positive darkens low keys and
        /// brightens high ones, negative the reverse. -0.5 evens out a low cutoff from C3 to C7.
        kbd_filter_balance: f32 = [pn::DLPF_KBD_BALANCE], Codec::Bipolar(1.0), 0.0, "KBD BAL";
        /// [DLPF] EXPAND, 0.0-1.0. How far the filter closes below cutoff as the EM envelope falls. Inaudible below
        /// about 0.5; at a low cutoff it silences the note. For brass bite use cutoff 0.9+ with expand 0.7.
        expand: f32 = [pn::DLPF_EXPAND], Codec::Unit, 0.3, "EXPAND";
        /// [DLPF CUTOFF MOD] ON. Must be true for cutoff_mod_mg1 or cutoff_mod_ext to sweep the filter.
        cutoff_mod_on: bool = [pn::DLPF_MOD_ON], Codec::Switch, false, "MOD";
        /// [DLPF CUTOFF MOD] MG1, 0.0-1.0. LFO 1 filter sweep depth (wah, wobble).
        cutoff_mod_mg1: f32 = [pn::DLPF_MOD_MG1], Codec::Unit, 0.0, "MG1";
        /// [DLPF CUTOFF MOD] EXT, 0.0-1.0. Depth of the EXTERNAL CUT OFF FREQUENCY CONTROL jack.
        cutoff_mod_ext: f32 = [pn::DLPF_MOD_EXT], Codec::Unit, 0.0, "EXT";
        /// [EM] ATTACK, 0.0-1.0. Measured 10-90% rise: 0.2 = 10 ms, 0.4 = 35 ms, 0.6 = 250 ms, 0.66 = 1 s, 0.8 = 1.3 s.
        em_attack: f32 = [pn::EM_ATTACK], Codec::Unit, 0.02, "ATTACK";
        /// [EM] DECAY, 0.0-1.0. Time to -20 dB at sustain 0: 0.6 about 0.5 s, 0.7 1 s, 0.8 2.5 s, 0.9 5.5 s, 1.0 over 9 s.
        em_decay: f32 = [pn::EM_DECAY], Codec::Unit, 0.4, "DECAY";
        /// [EM] SUSTAIN level, 0.0-1.0. Measured 0.7 = -2.3 dB, 0.5 = -6 dB, 0.3 = -13 dB.
        em_sustain: f32 = [pn::EM_SUSTAIN], Codec::Unit, 110.0 / 127.0, "SUSTAIN";
        /// [EM] RELEASE, 0.0-1.0. 0.0-0.2 stops in 20-40 ms, 0.3 about 50 ms, 0.35 about 80 ms; 0.6 about 0.5 s, 0.7 about 0.7 s.
        em_release: f32 = [pn::EM_RELEASE], Codec::Unit, 35.0 / 127.0, "RELEASE";
        /// KBD VOLUME BALANCE, -1.0 to +1.0. 0.0 is even level across the keyboard.
        kbd_volume_balance: f32 = [pn::KBD_VOLUME_BALANCE], Codec::Bipolar(1.0), 0.0, "KBD VOL";
        /// [RESO] RESONANCE INT, 0.0-1.0. Formant boost, very non-linear: measured 0.5 = +2 dB, 0.75 = +9 dB,
        /// 0.9 = +13 dB, 1.0 = +15 dB. Use 0.8-0.9 for vowels.
        reso_intensity: f32 = [pn::RESO_INT], Codec::Unit, 0.0, "INT";
        /// [RESO] RESONATOR 1 centre frequency, 0.0-1.0. Measured f = 10^(1.74 + 2.25 x) Hz: 0.4 = 440, 0.5 = 730,
        /// 0.6 = 1.2k, 0.8 = 3.5k, 1.0 = 9.8k. Low formant, roughly F1 of a vowel.
        reso_1: f32 = [pn::RESO_1], Codec::Unit, 0.3, "RESO 1";
        /// [RESO] RESONATOR 2 centre frequency, 0.0-1.0 (mid formant, roughly F2).
        reso_2: f32 = [pn::RESO_2], Codec::Unit, 0.5, "RESO 2";
        /// [RESO] RESONATOR 3 centre frequency, 0.0-1.0 (high formant, roughly F3).
        reso_3: f32 = [pn::RESO_3], Codec::Unit, 0.7, "RESO 3";
        /// [RESO] PEAK FREQ MOD BY MG2. true sweeps all three resonator bands with MG2 (phasing, hover). Keep mg2_freq
        /// under 0.05 for a slow morph; 0.1 is already a 2 Hz wah.
        reso_mg2_mod_on: bool = [pn::RESO_MG2_MOD], Codec::Switch, false, "MG2";
        /// AMPLITUDE MODULATION depth, 0.0-1.0 (tremolo or EXT AM).
        amp_mod: f32 = [pn::AMP_MOD], Codec::Unit, 0.0, "AM";
        /// AMP MOD ON. Must be true for amp_mod to act.
        amp_mod_on: bool = [pn::AMP_MOD_ON], Codec::Switch, false, "AM ON";
        /// [MG] MG1 WAVEFORM: triangle, saw_1, saw_2, rectangle, pink_noise, white_noise.
        mg1_waveform: Mg1Waveform = [pn::MG1_WAVEFORM], Codec::Selector(6), Mg1Waveform::Triangle, "MG1 WAVE";
        /// [MG] MG1 FREQUENCY, 0.0-1.0. Measured: 0.1 = 0.34 Hz, 0.2 = 0.55, 0.3 = 1.6, 0.45 = 7, 0.6 = 32.5, 0.7 = 93,
        /// 0.8 = 262, 0.9 = 687, 1.0 = 1922 Hz (audio rate from about 0.72). physical.mg1_rate_hz sets it in Hz.
        mg1_freq: f32 = [pn::MG1_FREQ], Codec::Unit, 0.4, "MG1 FREQ";
        /// [MG] MG2 FREQUENCY, 0.0-1.0, close to linear. Measured: 0 = 0.12 Hz, 0.03 = 0.8, 0.1 = 2.1, 0.3 = 5.8,
        /// 0.5 = 9.8, 0.7 = 13.5 Hz. Triangle LFO 2, wired to PWM and the resonator sweep.
        mg2_freq: f32 = [pn::MG2_FREQ], Codec::Unit, 0.3, "MG2 FREQ";
        /// [TEMPERAMENT ADJUST] 12 knobs in cents, -100.0 to +100.0, ordered C, C#, D, D#, E, F, F#, G, G#, A, A#, B. All 0.0 is
        /// equal temperament. Measured +50 = +52 cents, -100 = -86 cents.
        temperament_cents: [f32; 12] = [pn::TEMPERAMENT[0], pn::TEMPERAMENT[1], pn::TEMPERAMENT[2], pn::TEMPERAMENT[3], pn::TEMPERAMENT[4], pn::TEMPERAMENT[5], pn::TEMPERAMENT[6], pn::TEMPERAMENT[7], pn::TEMPERAMENT[8], pn::TEMPERAMENT[9], pn::TEMPERAMENT[10], pn::TEMPERAMENT[11]], Codec::Bipolar(100.0), [0.0; 12], "TEMPERAMENT";
    }
}

param_table! {
    /// PSU-3302 mixer and utility unit controls (transmitted on MIDI channel 1).
    struct MixerParams, partial PartialMixerParams, fields MIXER_FIELDS {
        /// [SIGNAL MIXER] CH 1 (LEFT panel) switch. false mutes the panel.
        ch1_on: bool = [mx::CH1_ON], Codec::Switch, true, "CH1";
        /// [SIGNAL MIXER] CH 2 (CENTER panel) switch. false mutes the panel.
        ch2_on: bool = [mx::CH2_ON], Codec::Switch, true, "CH2";
        /// [SIGNAL MIXER] CH 3 (RIGHT panel) switch. false mutes the panel.
        ch3_on: bool = [mx::CH3_ON], Codec::Switch, true, "CH3";
        /// [SIGNAL MIXER] CH 1 VOLUME, 0.0-1.0. May be clamped by the speaker saver.
        ch1_volume: f32 = [mx::CH1_VOLUME], Codec::Unit, 100.0 / 127.0, "VOL 1";
        /// [SIGNAL MIXER] CH 2 VOLUME, 0.0-1.0. May be clamped by the speaker saver.
        ch2_volume: f32 = [mx::CH2_VOLUME], Codec::Unit, 100.0 / 127.0, "VOL 2";
        /// [SIGNAL MIXER] CH 3 VOLUME, 0.0-1.0. May be clamped by the speaker saver.
        ch3_volume: f32 = [mx::CH3_VOLUME], Codec::Unit, 100.0 / 127.0, "VOL 3";
        /// [SAMPLE & HOLD] SYNCHRO. true syncs the S&H clock to the keyboard.
        sh_synchro: bool = [mx::SH_SYNCHRO], Codec::Switch, false, "SYNCHRO";
        /// [SAMPLE & HOLD] CLOCK FREQ, 0.0-1.0 (slow to fast).
        sh_clock: f32 = [mx::SH_CLOCK], Codec::Unit, 0.4, "CLOCK";
        /// [GENERAL EG] TRIGGER AUTO. false is manual/keyboard trigger, true self-retriggers.
        geg_trigger_auto: bool = [mx::GEG_TRIGGER_AUTO], Codec::Switch, false, "AUTO";
        /// [GENERAL EG] DELAY, 0.0-1.0.
        geg_delay: f32 = [mx::GEG_DELAY], Codec::Unit, 0.0, "DELAY";
        /// [GENERAL EG] ATTACK, 0.0-1.0.
        geg_attack: f32 = [mx::GEG_ATTACK], Codec::Unit, 0.1, "ATTACK";
        /// [GENERAL EG] RELEASE, 0.0-1.0.
        geg_release: f32 = [mx::GEG_RELEASE], Codec::Unit, 0.3, "RELEASE";
    }
}

impl MixerParams {
    pub fn channel_on(&self, panel: usize) -> bool {
        [self.ch1_on, self.ch2_on, self.ch3_on][panel.min(2)]
    }
    pub fn channel_volume(&self, panel: usize) -> f32 {
        [self.ch1_volume, self.ch2_volume, self.ch3_volume][panel.min(2)]
    }
    pub(crate) fn channel_mut(&mut self, panel: usize) -> (&mut bool, &mut f32) {
        match panel {
            0 => (&mut self.ch1_on, &mut self.ch1_volume),
            1 => (&mut self.ch2_on, &mut self.ch2_volume),
            _ => (&mut self.ch3_on, &mut self.ch3_volume),
        }
    }
}

impl PartialMixerParams {
    pub fn set_volume(&mut self, panel: usize, v: f32) {
        match panel {
            0 => self.ch1_volume = Some(v),
            1 => self.ch2_volume = Some(v),
            _ => self.ch3_volume = Some(v),
        }
    }
}

/// The whole instrument in musical units.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct SemanticPatch {
    /// PSU-3301 LEFT (MIDI ch 1), CENTER (ch 2), RIGHT (ch 3), in that order.
    pub panels: [PanelParams; 3],
    /// PSU-3302 mixer and utility unit.
    pub mixer: MixerParams,
}

/// A partial patch: only the fields you set are changed.
///
/// `all_panels` is applied first, then `panel_1`, `panel_2`, `panel_3`
/// override it per panel, so "all saws, but panel 3 an octave down" is one call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PartialSemanticPatch {
    /// Changes applied to all three PSU-3301 panels before the per-panel overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_panels: Option<PartialPanelParams>,
    /// Changes for PSU-3301 LEFT (MIDI channel 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_1: Option<PartialPanelParams>,
    /// Changes for PSU-3301 CENTER (MIDI channel 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_2: Option<PartialPanelParams>,
    /// Changes for PSU-3301 RIGHT (MIDI channel 3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_3: Option<PartialPanelParams>,
    /// Changes for the PSU-3302 mixer and utility unit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mixer: Option<PartialMixerParams>,
}

impl PartialSemanticPatch {
    pub fn panel(&self, i: usize) -> Option<&PartialPanelParams> {
        match i {
            0 => self.panel_1.as_ref(),
            1 => self.panel_2.as_ref(),
            _ => self.panel_3.as_ref(),
        }
    }

    pub fn panel_mut(&mut self, i: usize) -> &mut PartialPanelParams {
        let slot = match i {
            0 => &mut self.panel_1,
            1 => &mut self.panel_2,
            _ => &mut self.panel_3,
        };
        slot.get_or_insert_with(Default::default)
    }

    pub fn mixer_mut(&mut self) -> &mut PartialMixerParams {
        self.mixer.get_or_insert_with(Default::default)
    }

    /// Which panels the patch changes, LEFT to RIGHT. `all_panels` or the mixer (a mixer channel
    /// can mute or level a panel) counts for all three; an empty part counts for none.
    pub fn panels_changed(&self) -> [bool; 3] {
        let filled = |x: Option<&PartialPanelParams>| x.is_some_and(|x| !x.is_empty());
        if filled(self.all_panels.as_ref()) || self.mixer.as_ref().is_some_and(|m| !m.is_empty()) {
            return [true; 3];
        }
        std::array::from_fn(|i| filled(self.panel(i)))
    }

    /// Every control the patch names, as (row, CC): one of `all_panels` on each panel, and a
    /// temperament's twelve pots each.
    pub fn controls(&self) -> Vec<(CcTarget, u8)> {
        let named = |fields: &'static [FieldInfo], mask: u128| {
            fields.iter().filter(move |f| mask & (1u128 << f.cc[0]) != 0).flat_map(|f| f.cc.iter().copied())
        };
        let mask = |p: Option<&PartialPanelParams>| p.map_or(0, |p| p.field_mask());
        let mut controls = Vec::new();
        for p in 0..3 {
            let on_panel = named(PANEL_FIELDS, mask(self.all_panels.as_ref()) | mask(self.panel(p)));
            controls.extend(on_panel.map(|cc| (CcTarget::Panel(p as u8), cc)));
        }
        controls.extend(named(MIXER_FIELDS, self.mixer.as_ref().map_or(0, |m| m.field_mask())).map(|cc| (CcTarget::Mixer, cc)));
        controls
    }

    /// Lay `over` on top: applying the result does what applying this one and then `over` does.
    pub fn merge(&mut self, over: &Self) {
        for i in 0..3 {
            for part in [over.all_panels.as_ref(), over.panel(i)].into_iter().flatten() {
                self.panel_mut(i).merge(part);
            }
        }
        if let Some(m) = &over.mixer {
            self.mixer_mut().merge(m);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all_panels.as_ref().is_none_or(|p| p.is_empty())
            && self.panel_1.as_ref().is_none_or(|p| p.is_empty())
            && self.panel_2.as_ref().is_none_or(|p| p.is_empty())
            && self.panel_3.as_ref().is_none_or(|p| p.is_empty())
            && self.mixer.as_ref().is_none_or(|p| p.is_empty())
    }

    /// Count of individual parameter writes this partial performs.
    pub fn touched_fields(&self) -> usize {
        let count = |v: serde_json::Value| v.as_object().map_or(0, |m| m.len());
        let all = self.all_panels.as_ref().map_or(0, |p| count(serde_json::to_value(p).unwrap_or_default()) * 3);
        let per: usize = (0..3)
            .filter_map(|i| self.panel(i))
            .map(|p| count(serde_json::to_value(p).unwrap_or_default()))
            .sum();
        let mixer = self.mixer.as_ref().map_or(0, |p| count(serde_json::to_value(p).unwrap_or_default()));
        all + per + mixer
    }
}

impl SemanticPatch {
    pub fn apply(&mut self, p: &PartialSemanticPatch) {
        if let Some(all) = &p.all_panels {
            for panel in &mut self.panels {
                panel.apply(all);
            }
        }
        for i in 0..3 {
            if let Some(pp) = p.panel(i) {
                self.panels[i].apply(pp);
            }
        }
        if let Some(m) = &p.mixer {
            self.mixer.apply(m);
        }
    }

    pub fn applied(mut self, p: &PartialSemanticPatch) -> Self {
        self.apply(p);
        self
    }

    /// A partial patch of the fields with a control change `pick` takes, at the values here. A
    /// panel's twelve temperament pots are one field.
    pub fn only(&self, pick: impl Fn(CcTarget, u8) -> bool) -> PartialSemanticPatch {
        let picked = |all: serde_json::Value, target: CcTarget, fields: &[FieldInfo]| {
            let serde_json::Value::Object(mut all) = all else { return None };
            all.retain(|name, _| fields.iter().any(|f| f.name == name && f.cc.iter().any(|&cc| pick(target, cc))));
            (!all.is_empty()).then_some(serde_json::Value::Object(all))
        };
        let of = |i: usize| {
            let all = serde_json::to_value(self.panels[i].to_partial()).unwrap_or_default();
            serde_json::from_value(picked(all, CcTarget::Panel(i as u8), PANEL_FIELDS)?).ok()
        };
        let mixer = picked(serde_json::to_value(self.mixer.to_partial()).unwrap_or_default(), CcTarget::Mixer, MIXER_FIELDS);
        PartialSemanticPatch {
            all_panels: None,
            panel_1: of(0),
            panel_2: of(1),
            panel_3: of(2),
            mixer: mixer.and_then(|m| serde_json::from_value(m).ok()),
        }
    }

    pub fn blend(&self, to: &Self, t: f32) -> Self {
        Self {
            panels: [
                self.panels[0].blend(&to.panels[0], t),
                self.panels[1].blend(&to.panels[1], t),
                self.panels[2].blend(&to.panels[2], t),
            ],
            mixer: self.mixer.blend(&to.mixer, t),
        }
    }

    /// Weighted mix used by the XY morph pad.
    pub fn mix(&self, to: &Self, t: f32) -> Self {
        Self {
            panels: [
                self.panels[0].mix(&to.panels[0], t),
                self.panels[1].mix(&to.panels[1], t),
                self.panels[2].mix(&to.panels[2], t),
            ],
            mixer: self.mixer.mix(&to.mixer, t),
        }
    }

    /// Write these values into an existing hardware patch, keeping its
    /// cables and any CCs outside the implementation chart.
    pub fn write_into(&self, hw: &mut HardwarePatch) {
        for (row, panel) in hw.panels.iter_mut().zip(&self.panels) {
            panel.write_row(row);
        }
        self.mixer.write_row(&mut hw.mixer);
    }

    pub fn to_hardware(&self, metadata: PatchMetadata) -> HardwarePatch {
        let mut hw = HardwarePatch {
            panels: [[0; 128]; 3],
            mixer: [0; 128],
            virtual_cables: Vec::new(),
            metadata,
        };
        self.write_into(&mut hw);
        hw
    }

    pub fn from_hardware(hw: &HardwarePatch) -> Self {
        Self {
            panels: [
                PanelParams::read_row(&hw.panels[0]),
                PanelParams::read_row(&hw.panels[1]),
                PanelParams::read_row(&hw.panels[2]),
            ],
            mixer: MixerParams::read_row(&hw.mixer),
        }
    }

    /// Snap every value onto the 7-bit grid the hardware can represent.
    pub fn quantized(&self) -> Self {
        Self::from_hardware(&self.to_hardware(PatchMetadata::default()))
    }

    /// Snap the fields a 41h dump carries at 10 bits for a fine stream (cutoff, reso_1 to reso_3,
    /// fine_cents and temperament_cents on each panel) onto the 10-bit grid: a unit value to
    /// `x / 1023`, cents to `codec::ten_bit_to_bipolar` of `codec::bipolar_to_ten_bit`. Every other
    /// field goes onto the 7-bit grid as [`Self::quantized`] puts it.
    pub fn quantized_ten_bit(&self) -> Self {
        let unit = |v: f32| {
            let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
            (v * 1023.0).round() / 1023.0
        };
        let cents = |c: f32| crate::codec::ten_bit_to_bipolar(crate::codec::bipolar_to_ten_bit(c, 100.0), 100.0);
        let mut out = self.quantized();
        for (o, p) in out.panels.iter_mut().zip(&self.panels) {
            o.cutoff = unit(p.cutoff);
            o.reso_1 = unit(p.reso_1);
            o.reso_2 = unit(p.reso_2);
            o.reso_3 = unit(p.reso_3);
            o.fine_cents = cents(p.fine_cents);
            o.temperament_cents = p.temperament_cents.map(cents);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A partial names the controls of the fields it holds and no other: one of `all_panels` three
    /// times, and a temperament as its twelve pots.
    #[test]
    fn a_partial_names_its_own_controls() {
        assert_eq!(PartialSemanticPatch::default().controls(), []);
        let partial: PartialSemanticPatch = serde_json::from_value(serde_json::json!({
            "all_panels": { "cutoff": 0.5 },
            "panel_3": { "temperament_cents": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
            "mixer": { "ch2_volume": 0.5 },
        }))
        .unwrap();
        let mut named = partial.controls();
        named.sort_unstable_by_key(|&(t, cc)| (format!("{t:?}"), cc));
        let mut want: Vec<(CcTarget, u8)> = (0..3).map(|p| (CcTarget::Panel(p), pn::DLPF_CUTOFF)).collect();
        want.extend(pn::TEMPERAMENT.map(|cc| (CcTarget::Panel(2), cc)));
        want.push((CcTarget::Mixer, mx::CH2_VOLUME));
        want.sort_unstable_by_key(|&(t, cc)| (format!("{t:?}"), cc));
        assert_eq!(named, want);
    }

    #[test]
    fn semantic_hardware_round_trip_is_lossless_on_the_cc_grid() {
        let mut hw = HardwarePatch::default();
        for (i, (ch, cc, _)) in HardwarePatch::default().implemented_ccs().collect::<Vec<_>>().into_iter().enumerate() {
            let target = HardwarePatch::route_incoming(ch, cc).unwrap();
            hw.set(target, cc, ((i * 37) % 128) as u8);
        }
        let sem = SemanticPatch::from_hardware(&hw);
        let back = sem.to_hardware(PatchMetadata::default());
        // Selectors and switches canonicalise to band centres, so compare
        // through a second decode.
        assert_eq!(SemanticPatch::from_hardware(&back), sem);
        // Continuous and bipolar CCs must match byte for byte.
        for p in 0..3 {
            for f in PANEL_FIELDS {
                if matches!(f.codec, Codec::Unit | Codec::Bipolar(_)) {
                    for &cc in f.cc {
                        assert_eq!(back.panels[p][usize::from(cc)], hw.panels[p][usize::from(cc)], "{}", f.name);
                    }
                }
            }
        }
    }

    #[test]
    fn bipolar_zero_fields_encode_to_64() {
        let hw = SemanticPatch::default().to_hardware(PatchMetadata::default());
        assert_eq!(hw.panels[0][usize::from(pn::SG_FINE)], 64);
        assert_eq!(hw.panels[1][usize::from(pn::SG_COARSE)], 64);
        assert_eq!(hw.panels[2][usize::from(pn::DLPF_KBD_BALANCE)], 64);
        for cc in pn::TEMPERAMENT {
            assert_eq!(hw.panels[0][usize::from(cc)], 64);
        }
    }

    #[test]
    fn partial_updates_touch_only_named_fields() {
        let base = SemanticPatch::default();
        let mut p = PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { sg_waveform: Some(SgWaveform::Triangle), ..Default::default() }),
            ..Default::default()
        };
        p.panel_mut(1).reso_intensity = Some(0.8);
        p.panel_mut(1).reso_mg2_mod_on = Some(true);
        let out = base.applied(&p);
        assert!(out.panels.iter().all(|x| x.sg_waveform == SgWaveform::Triangle));
        assert_eq!(out.panels[1].reso_intensity, 0.8);
        assert_eq!(out.panels[0].reso_intensity, base.panels[0].reso_intensity);
        assert_eq!(out.panels[0].cutoff, base.panels[0].cutoff);
        assert_eq!(out.mixer, base.mixer);
        assert_eq!(p.touched_fields(), 5);
    }

    #[test]
    fn per_panel_overrides_beat_all_panels() {
        let mut p = PartialSemanticPatch {
            all_panels: Some(PartialPanelParams { cutoff: Some(0.2), ..Default::default() }),
            ..Default::default()
        };
        p.panel_mut(2).cutoff = Some(0.9);
        let out = SemanticPatch::default().applied(&p);
        assert_eq!(out.panels[0].cutoff, 0.2);
        assert_eq!(out.panels[2].cutoff, 0.9);
    }

    #[test]
    fn partial_json_accepts_sparse_input() {
        let p: PartialSemanticPatch =
            serde_json::from_str(r#"{"panel_2":{"cutoff":0.5,"scale":"ft16"},"mixer":{"ch3_on":false}}"#).unwrap();
        assert_eq!(p.panel_2.as_ref().unwrap().scale, Some(OctaveFootage::Ft16));
        assert_eq!(p.mixer.as_ref().unwrap().ch3_on, Some(false));
        assert!(p.panel_1.is_none());
        assert!(PartialSemanticPatch::default().is_empty());
    }

    #[test]
    fn schema_carries_field_docs() {
        let schema = schemars::schema_for!(PartialSemanticPatch);
        let s = serde_json::to_string(&schema).unwrap();
        assert!(s.contains("There is NO sine"));
        assert!(s.contains("speaker-saver"));
    }
}
