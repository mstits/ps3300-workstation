//! The synth's own tuning, taken out of a phrase.
//!
//! A panel has twelve tone generators, one to a note name, and each is off by an amount of its own. A
//! phrase tunes its panels by COARSE and FINE as it plays, so a calibration is put to use there: every
//! tone gets the cents its key lacks on the panel that plays it.
//!
//! What the TEMPERAMENT pots are there for stays ([`Meant`]).

use super::*;
use crate::codec::{TEN_BIT_ZERO, cc_to_ten_bit, ten_bit_to_cc};
use crate::pot_law::InUse;
use crate::scala::{TuningCorrection, pot_sounds};

/// What the TEMPERAMENT pots are there to add, cents, C to B, as far as the app knows.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Meant {
    /// On all three panels: a scale. It moves the whole sound with the key that is played, so the tones of
    /// the sound keep their distances.
    pub scale: [f64; 12],
    /// On one panel and not on the others, which then beat. Each goes by the key its own panel plays.
    pub apart: [[f64; 12]; 3],
}

/// Where each key of the three panels is, cents from equal temperament, C to B.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitTuning {
    /// What it sounds with FINE at 0 and its pot as it stands.
    pub sounds: [[f64; 12]; 3],
    pub meant: Meant,
}

impl UnitTuning {
    /// By each panel's calibration, with the pots at `pots`, cents sent.
    pub fn new(laws: InUse, pots: &[[f32; 12]; 3], by: &[TuningCorrection; 3], meant: Meant) -> Self {
        // A calibration says what a key sounds with FINE where it proposed it.
        let sounds = |p: usize| std::array::from_fn(|k| pot_sounds(laws.for_panel(p), pots[p][k], k, Some(&by[p])) - f64::from(by[p].fine_cents));
        Self { sounds: std::array::from_fn(sounds), meant }
    }

    /// Cents each panel lacks while the three play `keys`.
    fn missing(&self, keys: [u8; 3]) -> [f64; 3] {
        let class = keys.map(|key| usize::from(key % 12));
        let scale = self.meant.scale[class[LEFT]];
        std::array::from_fn(|p| scale + self.meant.apart[p][class[p]] - self.sounds[p][class[p]])
    }
}

/// How a run tunes a phrase on the synth it plays on. By default each key sounds as it stands there.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PhraseTuning {
    /// Where the synth's keys are, for every tone to be put right by.
    pub keys: Option<UnitTuning>,
    /// Cents more on each panel, for a FINE that the phrase would leave out: it sets that knob itself.
    pub fine_cents: [f64; 3],
}

impl PhraseTuning {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn on(&self, keys: [u8; 3]) -> Trim {
        let missing = self.keys.map(|unit| unit.missing(keys));
        let cents = |p: usize| self.fine_cents[p] + missing.map_or(0.0, |cents| cents[p]);
        Trim { cents: std::array::from_fn(|p| cents(p).clamp(-MOST_CENTS, MOST_CENTS)), measured: missing.is_some() }
    }
}

/// More than any calibration asks for. A performance keeps its tuning in a file, and a damaged one may hold
/// any number: with half of COARSE's travel left there is still room for a character's interval.
const MOST_CENTS: f64 = 400.0;

/// What a tuning comes to on the keys of one moment.
#[derive(Debug, Clone, Copy)]
pub(super) struct Trim {
    /// Added to each panel.
    pub cents: [f64; 3],
    /// COARSE and FINE go by what they were measured to do.
    pub measured: bool,
}

/// COARSE and FINE for a panel to sound `st` semitones from its key. The synth holds a knob at ten bits
/// and goes in a straight line from the value of its middle, so COARSE ends 6 cents short of 7 semitones up
/// and 6 past them down. A phrase without a calibration takes the 7 semitones for real, as it was planned.
pub(super) fn knobs_that_sound(st: f64) -> [u8; 2] {
    const HALF_A_TRAVEL: f64 = 511.5;
    let zero = f64::from(TEN_BIT_ZERO);
    let sounds = |v: u8, range: f32| f64::from(range) * (f64::from(cc_to_ten_bit(v)) - zero) / HALF_A_TRAVEL;
    let nearest = |x: f64, range: f32| ten_bit_to_cc((zero + x / f64::from(range) * HALF_A_TRAVEL).round().clamp(0.0, 1023.0) as u16);
    let coarse = nearest(st, COARSE_ST);
    [coarse, nearest((st - sounds(coarse, COARSE_ST)) * 100.0, FINE_CENTS)]
}
