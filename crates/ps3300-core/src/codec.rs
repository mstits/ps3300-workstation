//! Lossless conversions between 7-bit CC values and musical units.
//!
//! Bipolar controls are asymmetric on purpose: `0..=63` covers the negative
//! half in 64 steps and `64..=127` covers the positive half in 63 steps, so
//! `0.0` lands exactly on `64` and both extremes are reachable.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How a parameter's value travels over a single 7-bit CC.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Codec {
    /// `0.0..=1.0` maps to `0..=127`.
    Unit,
    /// `-range..=range` maps to `0..=127` with `0.0` at `64`.
    Bipolar(f32),
    /// `false` is `0`, `true` is `127`; values `>= 64` read as on.
    Switch,
    /// An `n`-position rotary selector; each position owns an equal CC band.
    Selector(u8),
}

/// The unrounded 7-bit position of a unipolar float: clamped to `0..=1` and scaled to `0..=127`,
/// with a non-finite value at `0.0`, so NaN lands on CC 0 both here and in [`unit_to_cc`]. The
/// policy runner keeps this unrounded for its hysteresis check.
pub fn unit_to_pos(x: f64) -> f64 {
    if x.is_finite() { x.clamp(0.0, 1.0) * 127.0 } else { 0.0 }
}

/// Encode a unipolar float.
pub fn unit_to_cc(x: f32) -> u8 {
    unit_to_pos(f64::from(x)).round() as u8
}

/// Decode a unipolar float.
pub fn cc_to_unit(v: u8) -> f32 {
    f32::from(v.min(127)) / 127.0
}

/// The unrounded 7-bit position of a bipolar float in `-range..=range`: 64 steps below center,
/// 63 above, and a non-finite value at center, so NaN and ±infinity land on CC 64 both here and
/// in [`bipolar_to_cc`]. A range of 0 has no travel and sits at center too. The policy runner
/// keeps this unrounded for its hysteresis check.
pub fn bipolar_to_pos(x: f64, range: f64) -> f64 {
    let n = if x.is_finite() && range > 0.0 { (x / range).clamp(-1.0, 1.0) } else { 0.0 };
    if n >= 0.0 { 64.0 + n * 63.0 } else { 64.0 + n * 64.0 }
}

/// Encode a bipolar float in `-range..=range`.
pub fn bipolar_to_cc(x: f32, range: f32) -> u8 {
    if !x.is_finite() || range.is_nan() || range <= 0.0 {
        return 64;
    }
    // The arithmetic stays in f32, `ten_bit_to_bipolar`'s own width: its value a hair under a
    // CC's 7-bit boundary must round back onto the CC the 10-bit ladder reads it as. Seen
    // failing at ten-bit 528, exactly halfway between CCs 65 and 66: a f64 encode read the
    // decoded cents faithfully and sent 65 where `ten_bit_to_cc` reads 66.
    let x = x.clamp(-range, range);
    let n = x / range;
    let v = if n >= 0.0 { 64.0 + n * 63.0 } else { 64.0 + n * 64.0 };
    v.round().clamp(0.0, 127.0) as u8
}

/// Decode a bipolar float in `-range..=range`.
pub fn cc_to_bipolar(v: u8, range: f32) -> f32 {
    let v = f32::from(v.min(127));
    if v >= 64.0 {
        (v - 64.0) / 63.0 * range
    } else {
        (v - 64.0) / 64.0 * range
    }
}

/// The 10-bit value (0 to 1023) a 7-bit CC `v` sets on the synth: bit replication,
/// `(v << 3) | (v >> 4)`, the CC's 7 bits on top and its top 3 bits again below. One map for
/// every continuous field, bipolar or not.
///
/// Measured on 2026-12-10 (reference/measured-response.md, the FINE ladder): a FINE CC of 40, 64,
/// 68 and 100 sounds where a 41h dump puts 321.7, 516.0, 548.3 and 806.3, against 322, 516, 548
/// and 806 here; temperament pot A at CC 64 sounds near 517. The map used before put CC 64 on 512,
/// 4 values under what the synth stores. Rounding, `v * 1023 / 127`, fits those four readings too
/// and differs from bit replication by one value at 24 CCs (10 to 15, 28 to 31, 46, 47, 80, 81,
/// 96 to 99, 112 to 117). The night's glides at two of them settle it (Night runs (2026-12-10)):
/// FINE CC 12 lands at 96.25 and CC 114 at 919.71, take spread 0.11 to 0.14 values, where bit
/// replication gives 96 and 919 and rounding 97 and 918.
pub fn cc_to_ten_bit(v: u8) -> u16 {
    let v = u16::from(v.min(127));
    (v << 3) | (v >> 4)
}

/// A unipolar field's 10-bit value read as a CC, as [`unit_to_cc`] reads `x / 1023`: the
/// inverse of [`cc_to_ten_bit`] on every CC (bit replication sits at most 0.11 of a CC step off
/// `x * 127 / 1023`, so the rounding finds the CC). No value sits halfway between two CCs.
pub fn unit_ten_bit_to_cc(x: u16) -> u8 {
    ((u32::from(x.min(1023)) * 127 + 511) / 1023).min(127) as u8
}

/// A bipolar field's 10-bit value read as a CC: the CC whose [`cc_to_ten_bit`] value is
/// nearest `x`, the upper one when `x` sits halfway between two, as [`bipolar_to_cc`] rounds the
/// value [`ten_bit_to_bipolar`] reads there. The inverse of [`cc_to_ten_bit`] on every CC.
pub fn ten_bit_to_cc(x: u16) -> u8 {
    let x = u32::from(x.min(1023));
    let at = |v: u32| u32::from(cc_to_ten_bit(v as u8));
    let mut i = ((x * 127) / 1023).min(126);
    while i > 0 && at(i) > x {
        i -= 1;
    }
    while i < 126 && at(i + 1) <= x {
        i += 1;
    }
    let (a, b) = (at(i), at(i + 1));
    (if 2 * (x - a) >= b - a { i + 1 } else { i }) as u8
}

/// Where a bipolar field's 0 sits at 10 bits: the value CC 64 sets, `cc_to_ten_bit(64)`,
/// `512 | 4` under bit replication, the same 516 rounding gave.
pub const TEN_BIT_ZERO: u16 = 516;

/// The 10-bit place of a bipolar value in `-range..=range`, unrounded. Each CC step is split
/// evenly over the 8 or 9 ten-bit values [`cc_to_ten_bit`] puts between two CCs, so a value a CC
/// can send lands on that CC's 10-bit value exactly: 0 on [`TEN_BIT_ZERO`], `-range` on 0,
/// `+range` on 1023.
pub fn ten_bit_place(x: f64, range: f64) -> f64 {
    let c = bipolar_to_pos(x, range);
    let i = (c.floor().max(0.0) as u8).min(126);
    let (a, b) = (f64::from(cc_to_ten_bit(i)), f64::from(cc_to_ten_bit(i + 1)));
    a + (c - f64::from(i)) * (b - a)
}

/// The bipolar value at a 10-bit place, the inverse of [`ten_bit_place`].
pub fn bipolar_at_ten_bit(x: f64, range: f64) -> f64 {
    let x = if x.is_finite() { x.clamp(0.0, 1023.0) } else { f64::from(TEN_BIT_ZERO) };
    let mut i = ten_bit_to_cc(x.floor() as u16).min(126);
    while i > 0 && f64::from(cc_to_ten_bit(i)) > x {
        i -= 1;
    }
    while i < 126 && f64::from(cc_to_ten_bit(i + 1)) <= x {
        i += 1;
    }
    let (a, b) = (f64::from(cc_to_ten_bit(i)), f64::from(cc_to_ten_bit(i + 1)));
    let c = f64::from(i) + (x - a) / (b - a);
    if c >= 64.0 { (c - 64.0) / 63.0 * range } else { (c - 64.0) / 64.0 * range }
}

/// Encode a bipolar float at 10 bits, as a 41h dump stores FINE and the pots: [`ten_bit_place`]
/// rounded. 0 lands on [`TEN_BIT_ZERO`], where CC 64 puts it, and every value a CC can send on
/// that CC's [`cc_to_ten_bit`] value.
pub fn bipolar_to_ten_bit(x: f32, range: f32) -> u16 {
    ten_bit_place(f64::from(x), f64::from(range)).round().clamp(0.0, 1023.0) as u16
}

/// Decode a bipolar float from 10 bits, the inverse of [`bipolar_to_ten_bit`]: a CC's 10-bit
/// value reads exactly as [`cc_to_bipolar`] reads the CC.
pub fn ten_bit_to_bipolar(v: u16, range: f32) -> f32 {
    bipolar_at_ten_bit(f64::from(v.min(1023)), f64::from(range)) as f32
}

/// Encode a switch.
pub fn switch_to_cc(on: bool) -> u8 {
    if on { 127 } else { 0 }
}

/// Decode a switch.
pub fn cc_to_switch(v: u8) -> bool {
    v >= 64
}

/// Encode a selector position. Positions spread evenly over `0..=127`
/// (4 steps: 0, 42, 85, 127; 6 steps: 0, 25, 51, 76, 102, 127), each of
/// which decodes back into its own `128 / steps` band.
pub fn selector_to_cc(index: u8, steps: u8) -> u8 {
    let steps = u32::from(steps.max(1));
    if steps == 1 {
        return 0;
    }
    let index = u32::from(index).min(steps - 1);
    ((index * 127 * 2 + (steps - 1)) / (2 * (steps - 1))) as u8
}

/// Decode a selector position from any CC value in its band.
pub fn cc_to_selector(v: u8, steps: u8) -> u8 {
    let steps = u16::from(steps.max(1));
    ((u16::from(v.min(127)) * steps) / 128) as u8
}

/// A value that can ride on one CC and be interpolated by the trajectory engine.
pub trait ParamValue: Copy + PartialEq {
    fn encode(self, codec: Codec) -> u8;
    fn decode(v: u8, codec: Codec) -> Self;
    /// Interpolate toward `to`. Continuous values blend; discrete values hold
    /// `self` until the destination keyframe is reached (`t >= 1.0`).
    fn blend(self, to: Self, t: f32) -> Self;
    /// Weighted mix for the XY morph pad. Continuous values blend; discrete
    /// values take whichever side carries more weight.
    fn mix(self, to: Self, t: f32) -> Self {
        self.blend(to, if t >= 0.5 { 1.0 } else { 0.0 })
    }
    /// The knob position of a continuous value; `None` for a switch or a selector.
    fn knob(self) -> Option<f32> {
        None
    }
    /// This value moved to `knob`; a switch or a selector stays as it is.
    fn at_knob(self, _knob: f32) -> Self {
        self
    }
}

impl ParamValue for f32 {
    fn encode(self, codec: Codec) -> u8 {
        match codec {
            Codec::Bipolar(r) => bipolar_to_cc(self, r),
            _ => unit_to_cc(self),
        }
    }
    fn decode(v: u8, codec: Codec) -> Self {
        match codec {
            Codec::Bipolar(r) => cc_to_bipolar(v, r),
            _ => cc_to_unit(v),
        }
    }
    fn blend(self, to: Self, t: f32) -> Self {
        self + (to - self) * t
    }
    fn mix(self, to: Self, t: f32) -> Self {
        self.blend(to, t)
    }
    fn knob(self) -> Option<f32> {
        Some(self)
    }
    fn at_knob(self, knob: f32) -> Self {
        knob
    }
}

impl ParamValue for bool {
    fn encode(self, _: Codec) -> u8 {
        switch_to_cc(self)
    }
    fn decode(v: u8, _: Codec) -> Self {
        cc_to_switch(v)
    }
    fn blend(self, to: Self, t: f32) -> Self {
        if t >= 1.0 { to } else { self }
    }
}

/// Rotary selectors backed by a fixed list of positions.
pub trait SelectorEnum: Sized + Copy + 'static {
    const ALL: &'static [Self];
    fn label(self) -> &'static str;
    fn index(self) -> u8 {
        Self::ALL
            .iter()
            .position(|x| std::mem::discriminant(x) == std::mem::discriminant(&self))
            .unwrap_or(0) as u8
    }
    fn from_index(i: u8) -> Self {
        Self::ALL[usize::from(i).min(Self::ALL.len() - 1)]
    }
}

macro_rules! selector_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl SelectorEnum for $name {
            const ALL: &'static [Self] = &[$(Self::$variant),+];
            fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }

        impl ParamValue for $name {
            fn encode(self, _: Codec) -> u8 {
                selector_to_cc(self.index(), Self::ALL.len() as u8)
            }
            fn decode(v: u8, _: Codec) -> Self {
                Self::from_index(cc_to_selector(v, Self::ALL.len() as u8))
            }
            fn blend(self, to: Self, t: f32) -> Self {
                if t >= 1.0 { to } else { self }
            }
        }
    };
}

selector_enum! {
    /// PSU-3301 signal generator WAVE FORM, six positions (CC 88 sends
    /// 0, 25, 51, 76, 102, 127). There is no native sine: filter a triangle
    /// at a low cutoff to approximate one.
    SgWaveform {
        /// The closest wave to a sine, but not odd-harmonic on this unit: on LEFT at 4', key 57,
        /// filter open, it measured h2 -13.4, h3 -32.8, h4 -23.7, h5 -30.2 dB re h1.
        Triangle => "TRI",
        /// All harmonics; the basis of brass and strings.
        Sawtooth => "SAW",
        /// REC 1: fixed-width rectangle; hollow, odd-harmonic tone.
        #[serde(rename = "rectangle_1", alias = "rectangle", alias = "rec1")]
        Rectangle1 => "REC 1",
        /// REC 2: the second fixed-width rectangle.
        #[serde(rename = "rectangle_2", alias = "rec2")]
        Rectangle2 => "REC 2",
        /// PUL: narrow fixed pulse; thin and nasal.
        #[serde(alias = "pul")]
        Pulse => "PUL",
        /// Pulse width modulated by MG2 (or the EXTERNAL PWM CONTROL jack when
        /// patched), depth set by PWM INTENSITY.
        Pwm => "PWM",
    }
}

selector_enum! {
    /// Signal generator SCALE in organ-stop footage: 16', 8', 4', 2'
    /// (CC 90 sends 0, 42, 85, 127). Measured on the FS: 4' sounds at the MIDI
    /// note, 8' one octave below it.
    OctaveFootage {
        /// Two octaves below the MIDI note.
        Ft16 => "16'",
        /// One octave below the MIDI note.
        Ft8 => "8'",
        /// At the MIDI note.
        Ft4 => "4'",
        /// One octave above the MIDI note.
        Ft2 => "2'",
    }
}

selector_enum! {
    /// Modulation generator 1 (LFO, 0.08 Hz to 2 kHz) waveform, six positions
    /// (CC 89 sends 0, 25, 51, 76, 102, 127).
    Mg1Waveform {
        Triangle => "TRI",
        /// SAW 1 on the panel.
        #[serde(rename = "saw_1", alias = "saw_down")]
        Saw1 => "SAW 1",
        /// SAW 2 on the panel (the opposite slope to SAW 1).
        #[serde(rename = "saw_2", alias = "saw_up")]
        Saw2 => "SAW 2",
        Rectangle => "REC",
        /// Slow random drift; good for analog wander and hover effects.
        PinkNoise => "PINK",
        /// Fast random; good for S&H style chaos.
        WhiteNoise => "WHITE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bipolar_zero_maps_to_64() {
        assert_eq!(bipolar_to_cc(0.0, 50.0), 64);
        assert_eq!(bipolar_to_cc(0.0, 12.0), 64);
        assert_eq!(bipolar_to_cc(0.0, 1.0), 64);
        assert_eq!(cc_to_bipolar(64, 50.0), 0.0);
    }

    #[test]
    fn bipolar_extremes_reach_both_ends() {
        assert_eq!(bipolar_to_cc(-50.0, 50.0), 0);
        assert_eq!(bipolar_to_cc(50.0, 50.0), 127);
        assert_eq!(cc_to_bipolar(0, 12.0), -12.0);
        assert_eq!(cc_to_bipolar(127, 12.0), 12.0);
    }

    #[test]
    fn every_cc_value_round_trips_through_every_codec() {
        for v in 0..=127u8 {
            assert_eq!(unit_to_cc(cc_to_unit(v)), v);
            assert_eq!(bipolar_to_cc(cc_to_bipolar(v, 50.0), 50.0), v);
            assert_eq!(bipolar_to_cc(cc_to_bipolar(v, 12.0), 12.0), v);
            assert_eq!(bipolar_to_cc(cc_to_bipolar(v, 1.0), 1.0), v);
        }
    }

    #[test]
    fn selectors_round_trip_and_cover_the_range() {
        for i in 0..4 {
            assert_eq!(cc_to_selector(selector_to_cc(i, 4), 4), i);
        }
        for i in 0..6 {
            assert_eq!(cc_to_selector(selector_to_cc(i, 6), 6), i);
        }
        let four: Vec<u8> = (0..4).map(|i| selector_to_cc(i, 4)).collect();
        assert_eq!(four, [0, 42, 85, 127]);
        let six: Vec<u8> = (0..6).map(|i| selector_to_cc(i, 6)).collect();
        assert_eq!(six, [0, 25, 51, 76, 102, 127]);
        assert_eq!(cc_to_selector(31, 4), 0);
        assert_eq!(cc_to_selector(32, 4), 1);
        assert_eq!(cc_to_selector(127, 4), 3);
        assert_eq!(cc_to_selector(0, 6), 0);
        assert_eq!(SgWaveform::decode(SgWaveform::Pwm.encode(Codec::Selector(6)), Codec::Selector(6)), SgWaveform::Pwm);
        // Korg chart *3-1 and *3-2: transmit values and receive bands.
        let sent: Vec<u8> = SgWaveform::ALL.iter().map(|w| w.encode(Codec::Selector(6))).collect();
        assert_eq!(sent, [0, 25, 51, 76, 102, 127]);
        let scale: Vec<u8> = OctaveFootage::ALL.iter().map(|f| f.encode(Codec::Selector(4))).collect();
        assert_eq!(scale, [0, 42, 85, 127]);
        for (lo, hi, want) in [(0, 21, 0), (22, 42, 1), (43, 63, 2), (64, 85, 3), (86, 106, 4), (107, 127, 5)] {
            assert_eq!(SgWaveform::decode(lo, Codec::Selector(6)).index(), want);
            assert_eq!(SgWaveform::decode(hi, Codec::Selector(6)).index(), want);
        }
        for (lo, hi, want) in [(0, 31, 0), (32, 63, 1), (64, 95, 2), (96, 127, 3)] {
            assert_eq!(OctaveFootage::decode(lo, Codec::Selector(4)).index(), want);
            assert_eq!(OctaveFootage::decode(hi, Codec::Selector(4)).index(), want);
        }
        assert_eq!(Mg1Waveform::WhiteNoise.index(), 5);
    }

    #[test]
    fn non_finite_input_never_panics() {
        assert_eq!(unit_to_cc(f32::NAN), 0);
        assert_eq!(bipolar_to_cc(f32::INFINITY, 50.0), 64);
        assert_eq!(bipolar_to_ten_bit(f32::NAN, 100.0), TEN_BIT_ZERO);
    }

    /// A range of 0 has no travel, so whatever is asked sits at center in each encoder. Seen
    /// failing with the range divided by unchecked, in either: -1 of 0 went to CC 0, the lowest.
    #[test]
    fn a_range_of_nothing_sits_at_center() {
        for x in [-1.0f32, 0.0, 1.0] {
            assert_eq!(bipolar_to_cc(x, 0.0), 64, "{x}");
            assert_eq!(bipolar_to_pos(f64::from(x), 0.0), 64.0, "{x}");
            assert_eq!(bipolar_to_ten_bit(x, 0.0), TEN_BIT_ZERO, "{x}");
        }
    }

    #[test]
    fn the_unrounded_positions_round_to_what_the_encoders_send() {
        // The policy runner reads the unrounded positions for its hysteresis check and rounds
        // them for the wire; a drift between the two mappings would put a knob at one CC on the
        // wire and hold it at another. Seen failing with the runner's own hand copy of the
        // bipolar mapping, which sent a NaN knob to CC 0 where the encoder said CC 64.
        for x in [-100.0f64, -1.0, -0.5, 0.0, 0.5, 1.0, 100.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            for r in [100.0, 1.0] {
                let pos = bipolar_to_pos(x, r);
                assert_eq!(pos.round().clamp(0.0, 127.0) as u8, bipolar_to_cc(x as f32, r as f32), "x={x} r={r}");
            }
            assert_eq!(unit_to_pos(x).round() as u8, unit_to_cc(x as f32), "x={x}");
        }
        assert_eq!(bipolar_to_pos(f64::NAN, 100.0), 64.0, "NaN sits at center");
        assert_eq!(unit_to_pos(f64::NAN), 0.0, "NaN sits at CC 0, as unit_to_cc sends it");
    }

    #[test]
    fn ten_bit_bipolar_round_trips_and_meets_the_cc_scale_at_its_ends() {
        assert_eq!((bipolar_to_ten_bit(-100.0, 100.0), bipolar_to_ten_bit(0.0, 100.0), bipolar_to_ten_bit(100.0, 100.0)), (0, 516, 1023));
        for v in 0..=1023u16 {
            assert_eq!(bipolar_to_ten_bit(ten_bit_to_bipolar(v, 100.0), 100.0), v);
        }
        // One 10-bit step is an eighth or a ninth of a CC step.
        let step = ten_bit_to_bipolar(517, 100.0) - ten_bit_to_bipolar(516, 100.0);
        assert!((step - 100.0 / 63.0 / 8.0).abs() < 1e-4, "{step}");
    }

    /// Every value a CC can send means the same at 10 bits: cents to 10 bits lands on the CC's own
    /// 10-bit value, and that value reads back as the CC does. Seen failing with the 512-centred
    /// map and scale, first at CC 65; on that scale CC 79 (23.810 cents) went to 634 and read
    /// back 23.875.
    #[test]
    fn a_ccs_cents_and_its_ten_bit_value_are_one_point() {
        for v in 0..=127u8 {
            let cents = cc_to_bipolar(v, 100.0);
            assert_eq!(bipolar_to_ten_bit(cents, 100.0), cc_to_ten_bit(v), "CC {v}");
            assert!((ten_bit_to_bipolar(cc_to_ten_bit(v), 100.0) - cents).abs() < 1e-4, "CC {v}");
            assert_eq!(ten_bit_to_cc(cc_to_ten_bit(v)), v);
            assert_eq!(unit_ten_bit_to_cc(cc_to_ten_bit(v)), v);
        }
        assert_eq!(cc_to_ten_bit(64), TEN_BIT_ZERO);
        assert_eq!((cc_to_ten_bit(0), cc_to_ten_bit(127)), (0, 1023));
        // Any 10-bit value reads as one CC whether read directly or through its cents, halfway
        // values included (358, between CC 44 on 354 and CC 45 on 362, reads 45 both ways).
        for x in 0..=1023u16 {
            assert_eq!(ten_bit_to_cc(x), bipolar_to_cc(ten_bit_to_bipolar(x, 100.0), 100.0), "10-bit {x}");
        }
    }

    /// The FINE ladder of 2026-12-10 (reference/measured-response.md; p7check/fine_map, glide
    /// takes, k from a line fit over three repeats): where a FINE CC sounds, read as the 10-bit
    /// value a 41h dump would need to sound the same. Each is within half a 10-bit step of the map.
    /// Temperament pot A at CC 64 (three glides, 517.3) is held to 1.5 values: the pot law fit of
    /// the same evening put it at 515. Seen failing with the map used before (CC v on 512 + the
    /// centred halves): 1.7, 4.0, 4.3 and 2.3 values under the FINE readings, 5.3 under pot A.
    ///
    /// The glides of the night of 2026-12-10 (p8check/cc_map, three takes each, line fit sd 0.11
    /// to 0.14 values) put FINE CC 12 at 96.25 and CC 114 at 919.71, 823.46 apart: bit
    /// replication gives 96, 919 and 823, rounding `v * 1023 / 127` gives 97, 918 and 821. The two
    /// maps miss in opposite directions there, so no constant bias of the method can favour one.
    /// Seen failing with the rounding map: CC 12 0.75 values off, the gap 2.46 off.
    #[test]
    fn the_cc_map_meets_the_measured_fine_ladder_and_pot_a() {
        let fine: [(u8, f64); 4] = [(40, 321.73), (64, 516.03), (68, 548.29), (100, 806.34)];
        for (v, sounds) in fine {
            let x = f64::from(cc_to_ten_bit(v));
            assert!((x - sounds).abs() <= 0.5, "FINE CC {v}: map {x}, sounds at {sounds}");
        }
        let (low, high) = ((12u8, 96.25), (114u8, 919.71));
        for (v, sounds) in [low, high] {
            let x = f64::from(cc_to_ten_bit(v));
            assert!((x - sounds).abs() < 0.75, "FINE CC {v}: map {x}, sounds at {sounds}");
        }
        let gap = f64::from(cc_to_ten_bit(high.0)) - f64::from(cc_to_ten_bit(low.0));
        assert!((gap - (high.1 - low.1)).abs() <= 0.5, "CC 12 to 114: map {gap} values apart, measured {}", high.1 - low.1);
        let pot_a = 512.0 + (5.66 + 4.97 + 5.22) / 3.0;
        assert!((f64::from(cc_to_ten_bit(64)) - pot_a).abs() <= 1.5, "pot A CC 64 sounds at {pot_a}");
        // The same evening's grid steps: a dump at the old map's value sounded under CC v by these
        // cents (12 to 15 readings each, sd 0.06 to 0.08). The values the old map was short by,
        // at 0.195 cents a step (the glides read 0.187 to 0.207), say the same within 0.15.
        let old = |v: u8| -> f64 {
            let v = f64::from(v);
            if v < 64.0 { v * 8.0 } else { 512.0 + ((v - 64.0) * 511.0 / 63.0).round() }
        };
        for (v, below) in [(40u8, -0.274), (64, -0.737), (68, -0.693), (100, -0.380)] {
            let predicted = (old(v) - f64::from(cc_to_ten_bit(v))) * 0.195;
            assert!((predicted - below).abs() <= 0.15, "CC {v}: {predicted} against {below} measured");
        }
    }
}
