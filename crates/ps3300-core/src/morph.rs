//! Morphing: one sound out of several, each with a weight, halfway where the ear puts halfway.
//!
//! [`blend_n`] averages every continuous field on its [`Axis`]: through the field's measured law
//! to Hz, ms, dB or cents, the weighted mean there, and back through the law to a knob.
//! [`axis_of`] says which axis a field uses, and [`Axis::Knob`] means no law is measured and the
//! knob itself is averaged. The design is docs/hyper-modulation.md, section 2.2.
//!
//! # What holds for every blend
//!
//! - A patch with zero weight is left out before anything is computed.
//! - A field on which every remaining patch agrees keeps that value, bit for bit. So a patch with
//!   all the weight comes through as it is, 10-bit values included: a [`SemanticPatch`] holds
//!   musical units as `f32`, finer than a 10-bit step, and nothing here rounds to a CC.
//! - A blended knob stays between the lowest and highest of the patches' knobs, also where a law
//!   is flat and has no single way back (DECAY under 0.4, volume at CC 4 and under, the first
//!   vibrato step on CENTER).
//! - Silence on the two level laws is [`SILENCE_DB`], not minus infinity, and goes back to knob 0.
//! - The result has been through the speaker saver. [`Blended`] is only made here and cannot be
//!   made or changed outside, so no caller gets a blend the saver has not seen.
//!
//! The saver's caps are steps, so a morph can step in level where one sets in. It counts a hot
//! panel whose channel is on, whatever its volume. A third hot panel whose channel comes on at
//! silence, at the first weight above 0, takes the other two from the cap of CC 100 to CC 88 at
//! once, and they go back when that weight reaches 0.
//!
//! # Switches and selectors
//!
//! None of them can be blended. [`rule_of`] gives each its [`Rule`]:
//!
//! - A switch that lets a depth or a volume through ([`Rule::Gate`]) is folded into it: a patch
//!   with the switch off counts as depth 0 or silence, and the switch is on while any patch with
//!   weight has it on. It therefore flips where the depth is at zero. When none has it on, the
//!   depths behind it blend as they are stored.
//! - Every other one ([`Rule::Switch`]) keeps its value until the heaviest other value outweighs
//!   it by more than [`FLIP_LEAD`], or until no patch with weight has it. It then takes the
//!   heaviest other value and keeps that for at least [`FLIP_HOLD_MS`]. Between two values that
//!   is over 0.6 and back under 0.4. Among three or more a value under 0.4 can stay, 0.3 against
//!   0.4 and 0.3, so that a cursor near the middle of the pad does not flicker. While a flip waits
//!   for the hold ([`Switches::waiting`]) a value can stand that no patch with weight has.
//!   [`blend_n`] has no last value to keep and takes the heaviest.
//! - REVERSE is heard only through the pitch modulation. While any patch modulates (switch on and a
//!   depth above 0), only those patches decide REVERSE, by their weights scaled to come to 1. While
//!   none does, and at the first blend where one does again, it takes the heaviest value with no
//!   lead and no hold: nothing was sounding to be turned over.
//!
//! Whoever sends a blend has one order to keep. A patch with a gate off may store a depth or a
//! volume above 0, and it comes back the moment the gate shuts. The gate's CC has to leave before
//! that value when it shuts, and after it when it opens, or the stored level sounds for a moment.

use std::collections::BTreeMap;

use crate::codec::Codec;
use crate::curves::{self, Curve, Interp, SILENCE_DB};
use crate::pot_law::{InUse, PotLaw};
use crate::safety::SafetyLimiter;
use crate::semantic::{Combine, FieldInfo, MIXER_FIELDS, MixerParams, PANEL_FIELDS, PanelParams, SemanticPatch};

/// A switch or selector takes a value that outweighs its own by more than this. A starting value,
/// from docs/hyper-modulation.md section 2.2 (0.6 against 0.4); not tried by ear.
pub const FLIP_LEAD: f64 = 0.2;
/// How long it then keeps it, ms. A starting value from the same place.
pub const FLIP_HOLD_MS: f64 = 50.0;
/// Time constant of the cursor's smoothing, ms. A starting value, from docs/hyper-modulation.md
/// Package 5.
pub const CURSOR_MS: f64 = 20.0;
/// The cursor jumps the rest of the way once it is this near its target, in pad widths. From the
/// same place.
pub const CURSOR_SNAP: f64 = 0.001;

/// What a continuous field is averaged in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    /// Log of the frequency: two cutoffs meet at their geometric mean.
    LogHz,
    /// Log of the time.
    LogMs,
    /// Level, with silence at [`SILENCE_DB`].
    Db,
    /// Pitch or pitch depth.
    Cents,
    /// The knob's own travel: this field has no measured law.
    Knob,
}

/// How a field is decided in a blend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// Averaged on an axis.
    Blend(Axis),
    /// Switched by weight, with [`FLIP_LEAD`] and [`FLIP_HOLD_MS`].
    Switch,
    /// A switch folded into the fields it lets through.
    Gate(&'static [&'static str]),
}

/// How `field` is decided, by its name in [`PANEL_FIELDS`] or [`MIXER_FIELDS`]; `None` for a name
/// that is in neither.
pub fn rule_of(field: &str) -> Option<Rule> {
    Some(match field {
        "cutoff" | "reso_1" | "reso_2" | "reso_3" | "mg1_freq" | "mg2_freq" => Rule::Blend(Axis::LogHz),
        "em_attack" | "em_decay" | "em_release" => Rule::Blend(Axis::LogMs),
        "em_sustain" | "ch1_volume" | "ch2_volume" | "ch3_volume" => Rule::Blend(Axis::Db),
        "fine_cents" | "coarse_semitones" | "temperament_cents" | "sg_mod_mg1" => Rule::Blend(Axis::Cents),
        "sg_pwm_intensity" | "sg_mod_ext" | "peak" | "kbd_filter_balance" | "expand" | "cutoff_mod_mg1" | "cutoff_mod_ext"
        | "kbd_volume_balance" | "reso_intensity" | "amp_mod" | "sh_clock" | "geg_delay" | "geg_attack" | "geg_release" => {
            Rule::Blend(Axis::Knob)
        }
        "sg_mod_on" => Rule::Gate(&["sg_mod_mg1", "sg_mod_ext"]),
        "cutoff_mod_on" => Rule::Gate(&["cutoff_mod_mg1", "cutoff_mod_ext"]),
        "amp_mod_on" => Rule::Gate(&["amp_mod"]),
        "ch1_on" => Rule::Gate(&["ch1_volume"]),
        "ch2_on" => Rule::Gate(&["ch2_volume"]),
        "ch3_on" => Rule::Gate(&["ch3_volume"]),
        // REVERSE turns two depths over at once, and a blend can want one each way, so it is not
        // folded; the patches that modulate decide it (`Section::choice`). The resonator sweep's
        // switch has no depth of its own to fold into.
        "sg_waveform" | "scale" | "sg_mod_reverse" | "reso_mg2_mod_on" | "mg1_waveform" | "sh_synchro" | "geg_trigger_auto" => {
            Rule::Switch
        }
        _ => return None,
    })
}

/// The axis `field` is averaged on; `None` for a switch, a selector or an unknown name.
pub fn axis_of(field: &str) -> Option<Axis> {
    match rule_of(field)? {
        Rule::Blend(axis) => Some(axis),
        _ => None,
    }
}

/// The fields averaged in knob units because nothing measured says how they sound, panel fields
/// first: what a dry run has to name.
pub fn fields_without_a_law() -> Vec<&'static str> {
    PANEL_FIELDS.iter().chain(MIXER_FIELDS).map(|f| f.name).filter(|n| axis_of(n) == Some(Axis::Knob)).collect()
}

/// What the laws need to know beside the knob.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axes {
    /// The MIDI key the cutoff is read on: the filter follows the key, and the shape of its law
    /// with it. Read at KBD FILTER BALANCE 0, the only setting measured.
    pub key: u8,
    /// The TEMPERAMENT pots' law. Under a measured table a blended pot lands on the middle of a
    /// level, one 0.95 cents from the next (the mean level in `pot_law`'s module doc).
    pub pots: InUse,
}

impl Default for Axes {
    /// Key 57, which the longest cutoff table was measured on, and the pot law the process
    /// started with.
    fn default() -> Self {
        Self { key: curves::CUTOFF_KEY, pots: InUse::default() }
    }
}

/// One knob's way to its axis and back.
enum Law {
    Curve(&'static Curve),
    Pot(PotLaw, usize),
    /// The knob in equal steps. FINE and COARSE are here: both read true to their marking
    /// (`semantic`), so the mean of the knob is the mean of the cents.
    Straight,
}

impl Law {
    /// The law of `field` on panel `section` (0 to 2, or 3 for the mixer); `cc` is the pot.
    fn of(field: &FieldInfo, section: usize, cc: usize, axes: &Axes) -> Self {
        let panel = section.min(2);
        match field.name {
            "cutoff" => Law::Curve(curves::cutoff_on_key(axes.key)),
            "reso_1" => Law::Curve(&curves::RESO[0]),
            "reso_2" => Law::Curve(&curves::RESO[1]),
            "reso_3" => Law::Curve(&curves::RESO[2]),
            "mg1_freq" => Law::Curve(&curves::MG1_RATE),
            "mg2_freq" => Law::Curve(&curves::MG2_RATE),
            "em_attack" => Law::Curve(&curves::EM_ATTACK),
            "em_decay" => Law::Curve(&curves::EM_DECAY),
            "em_release" => Law::Curve(&curves::EM_RELEASE),
            "em_sustain" => Law::Curve(&curves::EM_SUSTAIN),
            "ch1_volume" | "ch2_volume" | "ch3_volume" => Law::Curve(&curves::CH_VOLUME),
            "sg_mod_mg1" => Law::Curve(&curves::SG_MG1_DEPTH[panel]),
            "temperament_cents" => Law::Pot(axes.pots.for_panel(panel), cc),
            _ => Law::Straight,
        }
    }

    /// A curve in Hz or ms is averaged in its log, also where the curve itself is read straight
    /// (MG2's rate).
    fn in_log(curve: &Curve) -> bool {
        curve.interp == Interp::Log || curve.unit == "Hz"
    }

    fn to_axis(&self, knob: f64) -> f64 {
        match self {
            Law::Curve(c) if Self::in_log(c) => c.forward(knob).value.log10(),
            Law::Curve(c) => c.forward(knob).value,
            Law::Pot(law, k) => law.sounds(*k, knob).value,
            Law::Straight => knob,
        }
    }

    fn to_knob(&self, at: f64) -> f64 {
        match self {
            Law::Curve(c) if Self::in_log(c) => c.inverse(10f64.powf(at)).knob,
            // The sum of weights that come to 1 can miss the floor by a rounding error.
            Law::Curve(c) if c.unit == "dB" && at <= SILENCE_DB + 1e-9 => 0.0,
            Law::Curve(c) => c.inverse(at).knob,
            Law::Pot(law, k) => law.sent_for(*k, at).knob,
            Law::Straight => at,
        }
    }
}

/// The weighted mean of `knobs` on the field's axis, held between the least and the greatest of
/// them: knobs that agree so come back exactly, whatever the way there and back rounds to.
/// `weights` come to 1.
fn mean(law: &Law, codec: Codec, weights: &[f64], knobs: &[f32]) -> f32 {
    let (low, high) = match codec {
        Codec::Bipolar(r) => (-r, r),
        _ => (0.0, 1.0),
    };
    // A value past the travel, or not a number, counts as the one the codec would send.
    let sent = |k: f32| if k.is_finite() { k.clamp(low, high) } else { 0.0 };
    let at: f64 = weights.iter().zip(knobs).map(|(w, k)| w * law.to_axis(f64::from(sent(*k)))).sum();
    let (least, most) = knobs.iter().map(|k| sent(*k)).fold((f32::MAX, f32::MIN), |(a, b), k| (a.min(k), b.max(k)));
    (law.to_knob(at) as f32).clamp(least, most)
}

/// What one switch or selector stands at.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    cc: u8,
    /// Time since it last flipped, ms.
    since_ms: f64,
}

/// What every switch and selector of a morph stands at, kept from one blend to the next.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Switches {
    /// By section (0 to 2 the panels, 3 the mixer) and CC.
    held: BTreeMap<(usize, u8), Held>,
    waiting: bool,
    /// By panel, whether the last blend had a patch that modulated the pitch.
    modulated: [bool; 3],
}

impl Switches {
    /// [`blend_n`], with each switch and selector held by the rules above from the last call,
    /// `dt_ms` ago. The first call takes the heaviest value of each.
    pub fn blend_n(&mut self, dt_ms: f64, parts: &[(f64, &SemanticPatch)], axes: &Axes, limiter: &SafetyLimiter) -> Option<Blended> {
        let total: f64 = parts.iter().map(|p| p.0).filter(|w| counts(*w)).sum();
        if total <= 0.0 || !total.is_finite() {
            return None;
        }
        let (weights, patches): (Vec<f64>, Vec<SemanticPatch>) =
            parts.iter().filter(|p| counts(p.0)).map(|(w, patch)| (w / total, **patch)).unzip();
        Some(self.blend(dt_ms, &weights, patches, axes, limiter))
    }

    /// The blend of `patches`, at least one, whose `weights` are over 0 and come to 1.
    fn blend(&mut self, dt_ms: f64, weights: &[f64], mut patches: Vec<SemanticPatch>, axes: &Axes, limiter: &SafetyLimiter) -> Blended {
        self.waiting = false;
        let modulating = fold_gates(&mut patches);
        let now = [0, 1, 2].map(|p| modulating[p].contains(&true));
        let before = std::mem::replace(&mut self.modulated, now);
        let in_silence = [0, 1, 2].map(|p| !(now[p] && before[p]));
        let reverse = modulating.map(|m| only(weights, &m));
        let dt_ms = if dt_ms.is_finite() { dt_ms.max(0.0) } else { 0.0 };
        let mut by = Section { section: 0, weights, reverse, in_silence, axes, dt_ms, switches: self };
        let panels = std::array::from_fn(|p| {
            by.section = p;
            PanelParams::combine(&patches.iter().map(|x| &x.panels[p]).collect::<Vec<_>>(), &mut by)
        });
        by.section = 3;
        let mixer = MixerParams::combine(&patches.iter().map(|x| &x.mixer).collect::<Vec<_>>(), &mut by);
        let mut patch = SemanticPatch { panels, mixer };
        let warnings = limiter.enforce_sound(&mut patch);
        Blended { patch, warnings }
    }

    /// Whether a flip the weights already ask for is waiting for its hold to end, as of the last
    /// blend. The same weights then give another sound within [`FLIP_HOLD_MS`].
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// Forget what a switch stood at: the next [`Self::choose`] takes the heaviest value at once.
    fn release(&mut self, at: (usize, u8)) {
        self.held.remove(&at);
    }

    fn choose(&mut self, at: (usize, u8), dt_ms: f64, weights: &[f64], ccs: &[u8]) -> u8 {
        let weight = |cc: u8| weights.iter().zip(ccs).filter(|(_, c)| **c == cc).map(|(w, _)| w).sum::<f64>();
        let Some(held) = self.held.get_mut(&at) else {
            // The first of the heaviest, so that a tie does not depend on the order of the CCs.
            let cc = ccs.iter().copied().fold(ccs[0], |best, cc| if weight(cc) > weight(best) { cc } else { best });
            self.held.insert(at, Held { cc, since_ms: FLIP_HOLD_MS });
            return cc;
        };
        held.since_ms += dt_ms;
        let own = weight(held.cc);
        let heavier = |best: u8, cc: u8| if weight(cc) > weight(best) { cc } else { best };
        let other = ccs.iter().copied().filter(|cc| *cc != held.cc).reduce(heavier);
        if let Some(cc) = other.filter(|cc| own <= 0.0 || weight(*cc) - own > FLIP_LEAD) {
            // Ticks that add up to the hold can miss it by a rounding error.
            if held.since_ms >= FLIP_HOLD_MS - 1e-6 {
                *held = Held { cc, since_ms: 0.0 };
            } else {
                self.waiting = true;
            }
        }
        held.cc
    }
}

/// Whether a patch with this weight takes part.
fn counts(weight: f64) -> bool {
    weight.is_finite() && weight > 0.0
}

/// `weights` with 0 for every patch not marked in `on`, scaled to come to 1; as they are when
/// none is marked.
fn only(weights: &[f64], on: &[bool]) -> Vec<f64> {
    let total: f64 = weights.iter().zip(on).filter(|(_, on)| **on).map(|(w, _)| w).sum();
    if total <= 0.0 {
        return weights.to_vec();
    }
    weights.iter().zip(on).map(|(w, on)| if *on { w / total } else { 0.0 }).collect()
}

/// Fold each gate into what it lets through: where some patch has it on, the others get depth 0
/// or volume 0 and the gate on. Gives, by panel, which patches modulate the pitch: `sg_mod_on`
/// before the fold, and a depth above 0.
fn fold_gates(patches: &mut [SemanticPatch]) -> [Vec<bool>; 3] {
    let modulates = |x: &PanelParams| x.sg_mod_on && (x.sg_mod_mg1 > 0.0 || x.sg_mod_ext > 0.0);
    let modulating = std::array::from_fn(|p| patches.iter().map(|x| modulates(&x.panels[p])).collect());
    for p in 0..3 {
        let any = |on: fn(&PanelParams) -> bool| patches.iter().any(|x| on(&x.panels[p]));
        let (pitch, cutoff, amp) = (any(|x| x.sg_mod_on), any(|x| x.cutoff_mod_on), any(|x| x.amp_mod_on));
        let channel = patches.iter().any(|x| x.mixer.channel_on(p));
        for x in patches.iter_mut() {
            let panel = &mut x.panels[p];
            if pitch && !panel.sg_mod_on {
                (panel.sg_mod_on, panel.sg_mod_mg1, panel.sg_mod_ext) = (true, 0.0, 0.0);
            }
            if cutoff && !panel.cutoff_mod_on {
                (panel.cutoff_mod_on, panel.cutoff_mod_mg1, panel.cutoff_mod_ext) = (true, 0.0, 0.0);
            }
            if amp && !panel.amp_mod_on {
                (panel.amp_mod_on, panel.amp_mod) = (true, 0.0);
            }
            let (on, volume) = x.mixer.channel_mut(p);
            if channel && !*on {
                (*on, *volume) = (true, 0.0);
            }
        }
    }
    modulating
}

/// One panel, or the mixer, of a blend.
struct Section<'a> {
    /// 0 to 2 the panels, 3 the mixer.
    section: usize,
    weights: &'a [f64],
    /// By panel, the weights REVERSE is decided by: those of the patches that modulate the pitch.
    reverse: [Vec<f64>; 3],
    /// By panel, whether REVERSE is free to turn: no patch modulates now, or none did last time.
    in_silence: [bool; 3],
    axes: &'a Axes,
    dt_ms: f64,
    switches: &'a mut Switches,
}

impl Combine for Section<'_> {
    fn number(&mut self, field: &FieldInfo, cc: usize, knobs: &[f32]) -> f32 {
        mean(&Law::of(field, self.section, cc, self.axes), field.codec, self.weights, knobs)
    }

    fn choice(&mut self, field: &FieldInfo, ccs: &[u8]) -> u8 {
        if let Some(Rule::Gate(_)) = rule_of(field.name) {
            // `fold_gates` left every patch with the same one.
            return ccs[0];
        }
        let at = (self.section, field.cc[0]);
        let weights = match (field.name, self.reverse.get(self.section)) {
            ("sg_mod_reverse", Some(w)) => {
                if self.in_silence[self.section] {
                    self.switches.release(at);
                }
                w.as_slice()
            }
            _ => self.weights,
        };
        self.switches.choose(at, self.dt_ms, weights, ccs)
    }
}

/// A blend that has been through the speaker saver.
#[derive(Debug, Clone, PartialEq)]
#[must_use]
pub struct Blended {
    patch: SemanticPatch,
    warnings: Vec<String>,
}

impl Blended {
    pub fn patch(&self) -> &SemanticPatch {
        &self.patch
    }

    /// One notice per channel the speaker saver turned down.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }
}

/// The blend of `parts`, each a weight and a patch, on the axes the module doc lists. The weights
/// need not come to 1. A weight of 0, under 0 or not a number leaves its patch out; `None` when
/// that leaves nothing. Each switch and selector takes its heaviest value, the first of a tie.
pub fn blend_n(parts: &[(f64, &SemanticPatch)], axes: &Axes, limiter: &SafetyLimiter) -> Option<Blended> {
    Switches::default().blend_n(0.0, parts, axes, limiter)
}

/// The weights of the corners A (top left), B (top right), C (bottom left) and D (bottom right)
/// at `x` from left to right and `y` from top to bottom, both held to 0 to 1. They come to 1.
pub fn corner_weights(x: f64, y: f64) -> [f64; 4] {
    let (x, y) = (on_pad(x), on_pad(y));
    [(1.0 - x) * (1.0 - y), x * (1.0 - y), (1.0 - x) * y, x * y]
}

fn on_pad(v: f64) -> f64 {
    if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
}

/// The pad's cursor, which follows its target with a [`CURSOR_MS`] lag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    at: [f64; 2],
    target: [f64; 2],
}

impl Cursor {
    /// A cursor at rest.
    pub fn new(x: f64, y: f64) -> Self {
        let at = [on_pad(x), on_pad(y)];
        Self { at, target: at }
    }

    /// Set where it goes.
    pub fn aim(&mut self, x: f64, y: f64) {
        self.target = [on_pad(x), on_pad(y)];
    }

    /// Move for `dt_ms` and give the new place. Each axis lands on its target exactly once it is
    /// within [`CURSOR_SNAP`], so a corner is reached and not only approached.
    pub fn step(&mut self, dt_ms: f64) -> [f64; 2] {
        let part = if dt_ms > 0.0 { 1.0 - (-dt_ms / CURSOR_MS).exp() } else { 0.0 };
        for (at, target) in self.at.iter_mut().zip(self.target) {
            *at += (target - *at) * part;
            if (target - *at).abs() <= CURSOR_SNAP {
                *at = target;
            }
        }
        self.at
    }

    pub fn at(&self) -> [f64; 2] {
        self.at
    }

    /// Whether it stands on its target.
    pub fn at_rest(&self) -> bool {
        self.at == self.target
    }
}

/// A four-corner pad in motion: the cursor and what the switches stand at.
#[derive(Debug, Clone, PartialEq)]
pub struct Morph {
    pub cursor: Cursor,
    switches: Switches,
    /// Where the last blend was made.
    blended_at: Option<[f64; 2]>,
}

impl Morph {
    pub fn new(cursor: Cursor) -> Self {
        Self { cursor, switches: Switches::default(), blended_at: None }
    }

    /// Move the cursor for `dt_ms` and blend the corners A, B, C and D ([`corner_weights`]) there.
    pub fn step(&mut self, dt_ms: f64, corners: [&SemanticPatch; 4], axes: &Axes, limiter: &SafetyLimiter) -> Blended {
        let [x, y] = self.cursor.step(dt_ms);
        self.blended_at = Some([x, y]);
        // Four weights that come to 1: at least one patch takes part.
        let (weights, patches): (Vec<f64>, Vec<SemanticPatch>) =
            corner_weights(x, y).into_iter().zip(corners).filter(|(w, _)| counts(*w)).map(|(w, c)| (w, *c)).unzip();
        self.switches.blend(dt_ms, &weights, patches, axes, limiter)
    }

    /// Whether another step with the same corners, axes and limiter would give the same sound: a
    /// step has been made at this place, the cursor is on its target and no switch is waiting for
    /// its hold to end. Until then a caller goes on stepping, or a corner is left with a switch the
    /// wrong way.
    ///
    /// It does not see the corners, the axes or the limiter change. A caller that replaces one of
    /// them makes one step before it asks.
    pub fn settled(&self) -> bool {
        self.blended_at == Some(self.cursor.at()) && self.cursor.at_rest() && !self.switches.waiting()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Mg1Waveform, OctaveFootage, SgWaveform, ten_bit_to_bipolar};
    use crate::pot_law::{FORMAT, PANEL_NAMES, POT_NAMES, PotLawTables};
    use crate::safety::{CAP_SINGLE, CAP_STACKED};
    use serde_json::{Value, json};

    const TICK_MS: f64 = 10.0;

    /// Each part of a patch's JSON, with its fields: the panels, then the mixer.
    const SECTIONS: [(&str, &[FieldInfo]); 4] =
        [("/panels/0", PANEL_FIELDS), ("/panels/1", PANEL_FIELDS), ("/panels/2", PANEL_FIELDS), ("/mixer", MIXER_FIELDS)];

    /// Axes no default stands in for: a key other than 57, and 36 pots that each bend their own
    /// way, by -0.4 to 0.4 of the travel at its ends.
    fn axes_apart() -> Axes {
        let levels = |i: usize| {
            let bend = 0.8 * i as f64 / 35.0 - 0.4;
            let cents = |x: u16| {
                let u = (f64::from(x) - 512.0) / 512.0;
                100.0 * (u + bend * u * u)
            };
            json!((0..=1023u16).map(|x| (x, x, cents(x))).collect::<Vec<_>>())
        };
        let panels: serde_json::Map<String, Value> = (0..3)
            .map(|p| {
                let pots: serde_json::Map<String, Value> =
                    (0..12).map(|k| (POT_NAMES[k].to_string(), json!({ "levels": levels(12 * p + k) }))).collect();
                (PANEL_NAMES[p].to_string(), json!({ "levels": levels(0), "pots": pots }))
            })
            .collect();
        let tables = PotLawTables::parse(&json!({ "format": FORMAT, "panels": panels }).to_string()).unwrap();
        Axes { key: 83, pots: InUse::of(tables, "a table of this test") }
    }

    /// The curve a field has to be read through on panel `section`, written out a second time so
    /// that [`Law::of`] is not checked against itself.
    fn named_curve(field: &str, section: usize, key: u8) -> Option<&'static Curve> {
        Some(match (field, section) {
            ("cutoff", _) => curves::cutoff_on_key(key),
            ("reso_1", _) => &curves::RESO[0],
            ("reso_2", _) => &curves::RESO[1],
            ("reso_3", _) => &curves::RESO[2],
            ("mg1_freq", _) => &curves::MG1_RATE,
            ("mg2_freq", _) => &curves::MG2_RATE,
            ("em_attack", _) => &curves::EM_ATTACK,
            ("em_decay", _) => &curves::EM_DECAY,
            ("em_sustain", _) => &curves::EM_SUSTAIN,
            ("em_release", _) => &curves::EM_RELEASE,
            ("sg_mod_mg1", 0) => &curves::SG_MG1_DEPTH[0],
            ("sg_mod_mg1", 1) => &curves::SG_MG1_DEPTH[1],
            ("sg_mod_mg1", 2) => &curves::SG_MG1_DEPTH[2],
            ("ch1_volume" | "ch2_volume" | "ch3_volume", 3) => &curves::CH_VOLUME,
            _ => return None,
        })
    }

    fn saver() -> SafetyLimiter {
        SafetyLimiter::default()
    }

    /// `f` applied to all three panels of the default patch.
    fn patch(f: impl Fn(&mut PanelParams)) -> SemanticPatch {
        let mut p = SemanticPatch::default();
        p.panels.iter_mut().for_each(f);
        p
    }

    fn blend(parts: &[(f64, &SemanticPatch)]) -> SemanticPatch {
        *blend_n(parts, &Axes::default(), &saver()).unwrap().patch()
    }

    /// Four corners that differ in every field, with values between CCs, and no panel hot.
    fn corners() -> [SemanticPatch; 4] {
        std::array::from_fn(|i| {
            let t = i as f32 / 3.0;
            let mut p = patch(|x| {
                for f in [
                    &mut x.cutoff, &mut x.reso_1, &mut x.reso_2, &mut x.reso_3, &mut x.em_attack, &mut x.em_decay, &mut x.em_sustain,
                    &mut x.em_release, &mut x.mg1_freq, &mut x.mg2_freq, &mut x.sg_mod_mg1, &mut x.sg_mod_ext, &mut x.cutoff_mod_mg1,
                    &mut x.cutoff_mod_ext, &mut x.amp_mod, &mut x.expand, &mut x.sg_pwm_intensity, &mut x.reso_intensity,
                ] {
                    *f = (100.0 + 777.0 * t).round() / 1023.0;
                }
                x.peak = 0.7 * t;
                x.fine_cents = ten_bit_to_bipolar(400 + 71 * i as u16, 100.0);
                x.temperament_cents = std::array::from_fn(|k| ten_bit_to_bipolar(420 + 40 * i as u16 + k as u16, 100.0));
                x.coarse_semitones = t - 0.4;
                x.kbd_filter_balance = 0.3 - t;
                x.kbd_volume_balance = t - 0.2;
                x.sg_waveform = [SgWaveform::Triangle, SgWaveform::Sawtooth, SgWaveform::Pulse, SgWaveform::Pwm][i];
                x.mg1_waveform = [Mg1Waveform::Triangle, Mg1Waveform::Saw1, Mg1Waveform::Saw2, Mg1Waveform::Triangle][i];
                x.scale = [OctaveFootage::Ft16, OctaveFootage::Ft8, OctaveFootage::Ft4, OctaveFootage::Ft2][i];
                (x.sg_mod_on, x.cutoff_mod_on, x.amp_mod_on) = (i % 2 == 0, i > 1, i == 3);
                (x.sg_mod_reverse, x.reso_mg2_mod_on) = (i > 1, i % 2 == 1);
            });
            p.mixer = MixerParams {
                ch1_on: i != 1,
                ch2_on: i != 2,
                ch3_on: true,
                ch1_volume: 0.301 + 0.2 * t,
                ch2_volume: 0.777 * t,
                ch3_volume: 0.99 - 0.5 * t,
                sh_synchro: i > 1,
                sh_clock: 0.123 + 0.5 * t,
                geg_trigger_auto: i == 2,
                geg_delay: 0.7 * t,
                geg_attack: 0.9 - 0.8 * t,
                geg_release: 0.111 + t / 2.0,
            };
            p
        })
    }

    /// Every field of the synth has a rule, and the ones with no law are the ones listed. The 29
    /// discrete fields are the count in docs/hyper-modulation.md, section 2.2.
    #[test]
    fn every_field_has_a_rule() {
        let mut discrete = 0;
        for (f, copies) in PANEL_FIELDS.iter().map(|f| (f, 3)).chain(MIXER_FIELDS.iter().map(|f| (f, 1))) {
            let rule = rule_of(f.name).unwrap_or_else(|| panic!("{} has no rule", f.name));
            let continuous = matches!(f.codec, Codec::Unit | Codec::Bipolar(_));
            assert_eq!(continuous, matches!(rule, Rule::Blend(_)), "{}: {rule:?}", f.name);
            discrete += if continuous { 0 } else { copies };
            // The axis named is the one the law is read on.
            let law = Law::of(f, 0, 0, &Axes::default());
            let read = match (&law, axis_of(f.name)) {
                (Law::Curve(c), Some(Axis::LogHz)) => c.unit == "Hz" && Law::in_log(c),
                (Law::Curve(c), Some(Axis::LogMs)) => c.unit == "ms" && Law::in_log(c),
                (Law::Curve(c), Some(Axis::Db)) => c.unit == "dB" && !Law::in_log(c),
                (Law::Curve(c), Some(Axis::Cents)) => c.unit == "cents" && !Law::in_log(c),
                (Law::Pot(..), Some(Axis::Cents)) => true,
                (Law::Straight, Some(Axis::Cents)) => ["fine_cents", "coarse_semitones"].contains(&f.name),
                (Law::Straight, Some(Axis::Knob) | None) => true,
                _ => false,
            };
            assert!(read, "{}: axis {:?} is not its law's", f.name, axis_of(f.name));
        }
        assert_eq!(discrete, 29);
        assert_eq!(axis_of("cutoff"), Some(Axis::LogHz));
        assert_eq!((axis_of("scale"), axis_of("no_such_field")), (None, None));
        assert_eq!(
            fields_without_a_law(),
            [
                "sg_pwm_intensity", "sg_mod_ext", "peak", "kbd_filter_balance", "expand", "cutoff_mod_mg1", "cutoff_mod_ext",
                "kbd_volume_balance", "reso_intensity", "amp_mod", "sh_clock", "geg_delay", "geg_attack", "geg_release"
            ]
        );
    }

    /// Every field is read through its own curve, on every panel, and every pot through its own
    /// levels. The three resonator laws are straight lines in log Hz, so a blend comes out the same
    /// through any of them or through the bare knob: this test sees a swap there, the next cannot.
    #[test]
    fn every_field_has_its_own_law_on_every_panel_and_pot() {
        let axes = axes_apart();
        for (section, (_, fields)) in SECTIONS.iter().enumerate() {
            for f in fields.iter() {
                for cc in 0..f.cc.len() {
                    let right = match (Law::of(f, section, cc, &axes), named_curve(f.name, section, axes.key)) {
                        (Law::Curve(got), Some(want)) => std::ptr::eq(got, want),
                        (Law::Pot(law, k), None) => f.name == "temperament_cents" && law == axes.pots.for_panel(section) && k == cc,
                        (Law::Straight, None) => f.name != "temperament_cents",
                        _ => false,
                    };
                    assert!(right, "{} {cc} of section {section} is not read through its law", f.name);
                }
            }
        }
    }

    /// Two knobs blended 0.3 to 0.7 on every continuous field at once, on each panel and pot: each
    /// comes out at the mean worked out here from the field's curve or the pot's levels. The first
    /// pair lies in the first vibrato steps, where the panels differ.
    #[test]
    fn a_blend_is_the_mean_on_every_fields_law() {
        let axes = axes_apart();
        let open = SafetyLimiter { speaker_saver: false };
        let (wa, wb) = (0.3, 0.7);
        for (ka, kb) in [(0.0, 0.05), (0.05, 0.9), (0.95, 0.25), (0.45, 0.65)] {
            let knob = |f: &FieldInfo, u: f32| match f.codec {
                Codec::Bipolar(r) => (2.0 * u - 1.0) * r,
                _ => u,
            };
            let at = |u: f32| -> SemanticPatch {
                let mut v = json!(patch(|p| (p.sg_mod_on, p.cutoff_mod_on, p.amp_mod_on) = (true, true, true)));
                for (section, fields) in SECTIONS {
                    for f in fields.iter().filter(|f| axis_of(f.name).is_some()) {
                        let to = if f.cc.len() == 1 { json!(knob(f, u)) } else { json!(vec![knob(f, u); 12]) };
                        *v.pointer_mut(&format!("{section}/{}", f.name)).unwrap() = to;
                    }
                }
                serde_json::from_value(v).unwrap()
            };
            let got = json!(blend_n(&[(wa, &at(ka)), (wb, &at(kb))], &axes, &open).unwrap().patch());
            for (section, (path, fields)) in SECTIONS.iter().enumerate() {
                for f in fields.iter().filter(|f| axis_of(f.name).is_some()) {
                    let (a, b) = (f64::from(knob(f, ka)), f64::from(knob(f, kb)));
                    for cc in 0..f.cc.len() {
                        let want = match named_curve(f.name, section, axes.key) {
                            Some(c) if c.unit == "Hz" || c.unit == "ms" => {
                                c.inverse((wa * c.forward(a).value.ln() + wb * c.forward(b).value.ln()).exp()).knob
                            }
                            Some(c) => c.inverse(wa * c.forward(a).value + wb * c.forward(b).value).knob,
                            None if f.name == "temperament_cents" => {
                                let law = axes.pots.for_panel(section);
                                law.sent_for(cc, wa * law.sounds(cc, a).value + wb * law.sounds(cc, b).value).knob
                            }
                            None => wa * a + wb * b,
                        };
                        // Where a law is flat (DECAY under 0.4) the way back can leave the pair.
                        let want = want.clamp(a.min(b), a.max(b));
                        let value = &got.pointer(&format!("{path}/{}", f.name)).unwrap();
                        let value = value.get(cc).unwrap_or(value).as_f64().unwrap();
                        let near = 1e-5 * f64::from(knob(f, 1.0));
                        assert!((value - want).abs() < near, "{path}/{} {cc}, {a} and {b}: {value}, not {want}", f.name);
                    }
                }
            }
        }
    }

    /// Dragged from corner to corner, the pad settles on each one bit for bit, 10-bit values,
    /// switches and the volume behind a shut channel included.
    #[test]
    fn a_corner_comes_through_exactly() {
        let c = corners();
        let mut m = Morph::new(Cursor::new(0.5, 0.5));
        for (i, (x, y)) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.0, 0.0)].into_iter().enumerate() {
            m.cursor.aim(x, y);
            let mut last = m.step(TICK_MS, c.each_ref(), &Axes::default(), &saver());
            let mut ticks = 1;
            while !m.settled() {
                last = m.step(TICK_MS, c.each_ref(), &Axes::default(), &saver());
                ticks += 1;
                assert!(ticks < 30, "still not settled after {ticks} ticks");
            }
            assert_eq!(*last.patch(), c[i % 4], "corner {}", i % 4);
            assert!(last.warnings().is_empty());
        }
    }

    /// Patches that agree on a field keep its value whatever they weigh.
    #[test]
    fn a_blend_of_equals_is_the_same_patch() {
        for c in corners() {
            assert_eq!(blend(&[(0.3, &c), (0.45, &c), (0.1, &c)]), c);
        }
    }

    /// Two cutoffs meet at the geometric mean of their frequencies, on the key that plays.
    #[test]
    fn two_cutoffs_meet_at_their_geometric_mean() {
        for key in [57, 60, 72, 83] {
            let hz = |knob: f32| curves::cutoff_on_key(key).forward(f64::from(knob)).value;
            let (a, b) = (patch(|p| p.cutoff = 0.05), patch(|p| p.cutoff = 0.7));
            let axes = Axes { key, ..Default::default() };
            let mid = blend_n(&[(1.0, &a), (1.0, &b)], &axes, &saver()).unwrap().patch().panels[1].cutoff;
            let off = 1200.0 * (hz(mid) / (hz(0.05) * hz(0.7)).sqrt()).log2();
            assert!(off.abs() < 0.01, "key {key}: knob {mid} is {off:.1} cents from the geometric mean");
        }
    }

    /// The other axes, each at its own middle: a fade between two levels at the mean of their dB,
    /// MG2's rate and the attack at geometric means, vibrato at the mean depth.
    #[test]
    fn the_other_axes_meet_in_their_own_middle() {
        let mut a = patch(|p| (p.mg2_freq, p.em_attack, p.sg_mod_mg1, p.sg_mod_on) = (0.0, 0.2, 2.0 / 127.0, true));
        let mut b = patch(|p| (p.mg2_freq, p.em_attack, p.sg_mod_mg1, p.sg_mod_on) = (0.5, 0.6, 0.06, true));
        (a.mixer.ch1_volume, b.mixer.ch1_volume) = (100.0 / 127.0, 28.0 / 127.0);
        let m = blend(&[(0.5, &a), (0.5, &b)]);
        let near = |got: f64, want: f64| assert!((got / want - 1.0).abs() < 1e-4, "{got} for {want}");
        let p = &m.panels[0];
        near(curves::MG2_RATE.forward(f64::from(p.mg2_freq)).value, (0.12f64 * 9.8).sqrt());
        near(curves::EM_ATTACK.forward(f64::from(p.em_attack)).value, 50.0);
        near(curves::SG_MG1_DEPTH[0].forward(f64::from(p.sg_mod_mg1)).value, (28.0 + 313.0) / 2.0);
        near(curves::CH_VOLUME.forward(f64::from(m.mixer.ch1_volume)).value, -25.7 / 2.0);
    }

    /// Volume 0, SUSTAIN 0 and the shortest attack in one corner: every value on the pad is a
    /// number, and where that corner weighs nothing the blend is the one without it, bit for bit.
    #[test]
    fn a_silent_corner_breaks_nothing() {
        let mut silent = patch(|p| (p.em_sustain, p.em_attack, p.em_decay, p.em_release) = (0.0, 0.0, 0.0, 0.0));
        (silent.mixer.ch1_volume, silent.mixer.ch2_volume, silent.mixer.ch3_volume) = (0.0, 0.0, 0.0);
        let [a, b, c, _] = corners();
        let finite = |p: &SemanticPatch| {
            fn all(v: &serde_json::Value) -> bool {
                match v {
                    // serde_json writes a number that is not finite as null.
                    serde_json::Value::Null => false,
                    serde_json::Value::Array(x) => x.iter().all(all),
                    serde_json::Value::Object(x) => x.values().all(all),
                    _ => true,
                }
            }
            all(&serde_json::to_value(p).unwrap())
        };
        for i in 0..=20 {
            for j in 0..=20 {
                let w = corner_weights(f64::from(i) / 20.0, f64::from(j) / 20.0);
                let m = blend(&[(w[0], &a), (w[1], &b), (w[2], &c), (w[3], &silent)]);
                assert!(finite(&m), "at {i}, {j}: {m:?}");
                if w[3] == 0.0 {
                    assert_eq!(m, blend(&[(w[0], &a), (w[1], &b), (w[2], &c)]), "at {i}, {j}");
                }
            }
        }
        let m = blend(&[(0.5, &silent), (0.5, &silent), (0.0, &a)]);
        assert_eq!((m.mixer.ch1_volume, m.panels[0].em_sustain), (0.0, 0.0));
        // Two knobs in the silent end of the mixer's travel, one of them 0, come back as 0.
        let mut low = silent;
        low.mixer.ch1_volume = 3.0 / 127.0;
        assert_eq!(blend(&[(0.7, &low), (0.3, &silent)]).mixer.ch1_volume, 0.0);
    }

    /// Weights that leave nothing give nothing, and a weight that is no number leaves its patch out.
    #[test]
    fn nothing_to_blend_is_none() {
        let [a, b, ..] = corners();
        let none = |parts: &[(f64, &SemanticPatch)]| blend_n(parts, &Axes::default(), &saver()).is_none();
        assert!(none(&[]) && none(&[(0.0, &a), (-1.0, &b), (f64::NAN, &a)]) && none(&[(f64::MAX, &a), (f64::MAX, &b)]));
        assert_eq!(blend(&[(f64::NAN, &a), (2.0, &b), (-3.0, &a)]), b);
    }

    /// A hand shaking by 0.03 either side of the middle, for 5 s, flips nothing; over 0.6 the
    /// switch goes, and back under 0.4 it returns.
    #[test]
    fn a_cursor_dithering_in_the_middle_flips_no_switch() {
        let c = corners();
        // Two values each, left against right, so the weight of either is the cursor's place.
        let c = [c[0], c[3], c[0], c[3]];
        let mut s = Switches::default();
        let mut at = |x: f64| {
            let w = corner_weights(x, 0.5);
            let parts: Vec<(f64, &SemanticPatch)> = w.into_iter().zip(&c).collect();
            let m = *s.blend_n(TICK_MS, &parts, &Axes::default(), &saver()).unwrap().patch();
            (m.panels.map(|p| (p.sg_waveform, p.scale, p.sg_mod_reverse, p.sg_mod_on, p.cutoff_mod_on, p.amp_mod_on)), m.mixer.sh_synchro)
        };
        let first = at(0.48);
        for i in 0..500 {
            // Slow enough that the hold alone would let flips through.
            let x = 0.5 + 0.03 * (f64::from(i) * 0.05).sin();
            assert_eq!(at(x), first, "tick {i} at {x:.3}");
        }
        assert_eq!((first.0[0].1, first.1), (OctaveFootage::Ft16, false));
        assert_eq!(at(0.59), first);
        let over = at(0.61);
        assert_eq!((over.0[0].1, over.1), (OctaveFootage::Ft2, true));
        (0..10).for_each(|_| assert_eq!(at(0.41), over));
        assert_eq!(at(0.39), first);
    }

    /// After a flip a switch stands for 50 ms, says that it is waiting, and then goes.
    #[test]
    fn a_flip_is_held_for_50_ms() {
        let (a, b) = (patch(|p| p.scale = OctaveFootage::Ft16), patch(|p| p.scale = OctaveFootage::Ft4));
        let mut s = Switches::default();
        let mut at = |w: f64| {
            let m = s.blend_n(TICK_MS, &[(1.0 - w, &a), (w, &b)], &Axes::default(), &saver()).unwrap();
            (m.patch().panels[2].scale == OctaveFootage::Ft4, s.waiting())
        };
        assert_eq!(at(0.0), (false, false));
        assert_eq!(at(1.0), (true, false));
        for tick in 1..5 {
            assert_eq!(at(0.0), (true, true), "{} ms after the flip", tick * 10);
        }
        assert_eq!(at(0.0), (false, false), "50 ms after the flip");
    }

    /// Four corners that differ in SCALE. From corner A (16') the cursor comes to rest on the edge
    /// between B and D, where A weighs nothing, and just inside it, where A weighs 0.05: each time
    /// SCALE ends on B's or D's.
    #[test]
    fn a_held_switch_lets_go_among_four_corners() {
        use OctaveFootage::{Ft2, Ft4, Ft8, Ft16};
        let c = [Ft16, Ft8, Ft4, Ft2].map(|scale| patch(|p| p.scale = scale));
        for x in [1.0, 0.9] {
            let mut m = Morph::new(Cursor::new(0.0, 0.0));
            let start = m.step(TICK_MS, c.each_ref(), &Axes::default(), &saver());
            assert_eq!(start.patch().panels[1].scale, Ft16);
            m.cursor.aim(x, 0.5);
            let mut scale = Ft16;
            let mut ticks = 0;
            while !m.settled() {
                scale = m.step(TICK_MS, c.each_ref(), &Axes::default(), &saver()).patch().panels[1].scale;
                ticks += 1;
                assert!(ticks < 40, "still not settled after {ticks} ticks");
            }
            assert!([Ft8, Ft2].contains(&scale), "at {x}, 0.5 SCALE rests on {scale:?}");
        }
    }

    /// Three values near a third each, their order changing every tick for 5 s: the first one
    /// stays, although it weighs under 0.4 all the time and is often not the heaviest.
    #[test]
    fn three_values_near_a_third_do_not_flicker() {
        let c = [OctaveFootage::Ft16, OctaveFootage::Ft8, OctaveFootage::Ft4].map(|scale| patch(|p| p.scale = scale));
        let mut s = Switches::default();
        let mut scale = |w: [f64; 3]| {
            let parts: Vec<(f64, &SemanticPatch)> = w.into_iter().zip(&c).collect();
            s.blend_n(TICK_MS, &parts, &Axes::default(), &saver()).unwrap().patch().panels[0].scale
        };
        assert_eq!(scale([0.36, 0.32, 0.32]), OctaveFootage::Ft16);
        for i in 0..500 {
            let w = [[0.30, 0.38, 0.32], [0.30, 0.32, 0.38], [0.36, 0.32, 0.32]][i % 3];
            assert_eq!(scale(w), OctaveFootage::Ft16, "tick {i}, weights {w:?}");
        }
        assert_eq!(scale([0.25, 0.27, 0.48]), OctaveFootage::Ft4);
    }

    /// A value that no patch with weight has goes, also when no other leads by [`FLIP_LEAD`]: five
    /// wave forms at 0.2 each after a sixth.
    #[test]
    fn a_value_without_weight_never_stays() {
        use SgWaveform::{Pulse, Pwm, Rectangle1, Rectangle2, Sawtooth, Triangle};
        let c = [Triangle, Sawtooth, Rectangle1, Rectangle2, Pulse, Pwm].map(|wave| patch(|p| p.sg_waveform = wave));
        let mut s = Switches::default();
        let mut wave = |parts: &[(f64, &SemanticPatch)]| {
            s.blend_n(TICK_MS, parts, &Axes::default(), &saver()).unwrap().patch().panels[2].sg_waveform
        };
        assert_eq!(wave(&[(1.0, &c[0])]), Triangle);
        let others: Vec<(f64, &SemanticPatch)> = c[1..].iter().map(|p| (1.0, p)).collect();
        assert_eq!(wave(&others), Sawtooth);
    }

    /// REVERSE follows the patches whose pitch modulation is on, on each panel by itself. A patch
    /// with it off has no say however much it weighs, and among those with it on the rule is the
    /// one for every switch, on their weights alone.
    #[test]
    fn reverse_is_decided_by_the_patches_that_modulate() {
        for p in 0..3 {
            // On the other two panels the pair is the other way round.
            let set = |(on, reverse): (bool, bool), other: (bool, bool)| {
                let mut x = SemanticPatch::default();
                for (i, panel) in x.panels.iter_mut().enumerate() {
                    (panel.sg_mod_on, panel.sg_mod_reverse) = if i == p { (on, reverse) } else { other };
                    panel.sg_mod_mg1 = 0.5;
                }
                x
            };
            let plain = set((true, false), (false, false));
            let silent = set((false, true), (true, true));
            for i in 0..100 {
                let w = f64::from(i) / 100.0;
                let m = blend(&[(1.0 - w, &plain), (w, &silent)]);
                assert!(m.panels[p].sg_mod_on && !m.panels[p].sg_mod_reverse, "panel {p}: turned over at {w}");
                if w > 0.0 {
                    assert!((0..3).all(|q| q == p || m.panels[q].sg_mod_reverse), "beside panel {p} at {w}");
                }
            }
            // With the modulation off everywhere the stored setting blends like any other.
            assert!(blend(&[(1.0, &silent)]).panels[p].sg_mod_reverse);

            let turned = set((true, true), (false, false));
            let mut s = Switches::default();
            let mut reverse = |w: [f64; 3]| {
                let parts = [(w[0], &plain), (w[1], &turned), (w[2], &silent)];
                s.blend_n(FLIP_HOLD_MS, &parts, &Axes::default(), &saver()).unwrap().patch().panels[p].sg_mod_reverse
            };
            assert!(!reverse([0.30, 0.20, 0.50]));
            assert!(!reverse([0.24, 0.26, 0.50]), "panel {p}: 0.52 of the modulating weight is no lead");
            assert!(reverse([0.19, 0.31, 0.50]), "panel {p}: 0.62 of the modulating weight is one");
            assert!(reverse([0.26, 0.24, 0.50]), "panel {p}: and back it needs the same");
            assert!(!reverse([0.31, 0.19, 0.50]));
        }
    }

    /// The switch on with both depths at 0 is as silent as the switch off: it has no say either.
    #[test]
    fn a_patch_at_no_depth_does_not_decide_reverse() {
        let plain = patch(|p| (p.sg_mod_on, p.sg_mod_mg1) = (true, 0.5));
        let ext = patch(|p| (p.sg_mod_on, p.sg_mod_ext) = (true, 0.5));
        let silent = patch(|p| (p.sg_mod_on, p.sg_mod_reverse) = (true, true));
        for sounding in [&plain, &ext] {
            for w in [0.41, 0.59, 0.61, 0.99] {
                let m = blend(&[(1.0 - w, sounding), (w, &silent)]);
                assert!(m.panels.iter().all(|p| p.sg_mod_on && !p.sg_mod_reverse), "turned over at {w}");
            }
        }
        assert!(blend(&[(1.0, &silent)]).panels[0].sg_mod_reverse, "alone it comes through as stored");
    }

    /// From a corner with plain vibrato to one with none and REVERSE stored, and straight back. The
    /// flip at the silent corner is not heard, so it must not hold the vibrato reversed on the way.
    #[test]
    fn reverse_set_in_silence_is_not_heard_on_the_way_back() {
        let plain = patch(|p| (p.sg_mod_on, p.sg_mod_mg1) = (true, 0.5));
        for silent in [patch(|p| p.sg_mod_reverse = true), patch(|p| (p.sg_mod_on, p.sg_mod_reverse) = (true, true))] {
            let mut m = Morph::new(Cursor::new(0.0, 0.0));
            let step = |m: &mut Morph| *m.step(TICK_MS, [&plain, &silent, &plain, &silent], &Axes::default(), &saver()).patch();
            step(&mut m);
            m.cursor.aim(1.0, 0.0);
            while !m.settled() {
                step(&mut m);
            }
            assert!(step(&mut m).panels[0].sg_mod_reverse, "the corner comes through as stored");
            m.cursor.aim(0.0, 0.0);
            for tick in 0..30 {
                let p = step(&mut m).panels[0];
                assert!(p.sg_mod_mg1 == 0.0 || !p.sg_mod_reverse, "tick {tick}: reversed at depth {}", p.sg_mod_mg1);
            }
        }
    }

    /// The speaker saver counts a channel that is on, silent or not. The third hot panel coming on
    /// at silence takes the other two from CC 100 to CC 88 at the first weight above 0, and at
    /// weight 0 they are back. A step the morph has by the saver's rule, pinned here so that it
    /// does not change unseen.
    #[test]
    fn a_silent_third_hot_panel_lowers_the_cap_at_once() {
        let mut b = patch(|p| (p.peak, p.reso_intensity) = (1.0, 1.0));
        (b.mixer.ch1_volume, b.mixer.ch2_volume, b.mixer.ch3_volume) = (1.0, 1.0, 1.0);
        let mut a = b;
        a.mixer.ch3_on = false;
        let mixer = |w: f64| blend(&[(1.0 - w, &a), (w, &b)]).mixer;
        let (single, stacked) = (f32::from(CAP_SINGLE) / 127.0, f32::from(CAP_STACKED) / 127.0);
        for _ in 0..2 {
            let m = mixer(0.0);
            assert_eq!((m.ch1_volume, m.ch2_volume, m.ch3_on), (single, single, false));
            let m = mixer(1e-9);
            assert_eq!((m.ch1_volume, m.ch2_volume, m.ch3_on), (stacked, stacked, true));
            assert!(m.ch3_volume < 4.5 / 127.0, "{} is not silence", m.ch3_volume);
        }
    }

    /// A morph that has made no blend is not settled, so a caller that steps until it is sends one.
    #[test]
    fn a_new_morph_is_not_settled() {
        let mut m = Morph::new(Cursor::new(0.0, 0.0));
        assert!(!m.settled());
        let _ = m.step(TICK_MS, corners().each_ref(), &Axes::default(), &saver());
        assert!(m.settled());
        // A cursor put somewhere else is at rest there, with no blend made.
        m.cursor = Cursor::new(1.0, 0.0);
        assert!(!m.settled(), "settled at a place it never blended");
        let _ = m.step(TICK_MS, corners().each_ref(), &Axes::default(), &saver());
        assert!(m.settled());
    }

    /// A corner captured again and again under a cursor at rest: the pad is not settled while a
    /// flip waits, and ends on the last capture.
    #[test]
    fn a_waiting_switch_is_not_settled() {
        let (a, b) = (patch(|p| p.scale = OctaveFootage::Ft16), patch(|p| p.scale = OctaveFootage::Ft4));
        let mut m = Morph::new(Cursor::new(0.0, 0.0));
        let mut step = |now: &SemanticPatch| {
            let out = m.step(TICK_MS, [now; 4], &Axes::default(), &saver());
            (out.patch().panels[0].scale, m.settled())
        };
        assert_eq!(step(&a), (OctaveFootage::Ft16, true));
        assert_eq!(step(&b), (OctaveFootage::Ft4, true));
        for _ in 1..5 {
            assert_eq!(step(&a), (OctaveFootage::Ft4, false));
        }
        assert_eq!(step(&a), (OctaveFootage::Ft16, true));
    }

    /// A modulation switch flips where its depth is zero, and a channel switch where its volume
    /// is silence: no step in depth or level as the weight of the patch that has it on comes up.
    ///
    /// Every gate on every panel, with each depth behind it, 18 in all, and the patch that has them
    /// on listed first and last.
    #[test]
    fn gates_flip_at_zero() {
        let mut gates: Vec<(String, String)> = Vec::new();
        for (section, fields) in SECTIONS {
            for f in fields {
                if let Some(Rule::Gate(behind)) = rule_of(f.name) {
                    gates.extend(behind.iter().map(|depth| (format!("{section}/{}", f.name), format!("{section}/{depth}"))));
                }
            }
        }
        assert_eq!(gates.len(), 3 * (2 + 2 + 1) + 3);
        // MG1's pitch depth is steep: 0.2 is already about 960 cents.
        let full = |behind: &str| if behind.ends_with("sg_mod_mg1") { 0.2f32 } else { 0.7 };
        let with = |on: bool| -> SemanticPatch {
            let mut v = json!(SemanticPatch::default());
            for (gate, behind) in &gates {
                *v.pointer_mut(gate).unwrap() = json!(on);
                *v.pointer_mut(behind).unwrap() = json!(if on { full(behind) } else { 0.9 });
            }
            serde_json::from_value(v).unwrap()
        };
        let (on, off) = (with(true), with(false));
        for on_first in [true, false] {
            let sounding = |w: f64| -> Vec<f32> {
                let mut parts = [(w, &on), (1.0 - w, &off)];
                if !on_first {
                    parts.reverse();
                }
                let m = json!(blend(&parts));
                let depth = |(gate, behind): &(String, String)| {
                    if m.pointer(gate) == Some(&json!(true)) { m.pointer(behind).unwrap().as_f64().unwrap() as f32 } else { 0.0 }
                };
                gates.iter().map(depth).collect()
            };
            let mut last = sounding(0.0);
            assert!(last.iter().all(|d| *d == 0.0), "{last:?}");
            // Near zero weight each is under a CC, a volume in the range taken as silence (CC 4),
            // and MG1's pitch depth at the first step, which sounds 0 to 4 cents by panel.
            for (d, (_, behind)) in sounding(0.001).into_iter().zip(&gates) {
                let most = match behind.rsplit('/').next() {
                    Some("ch1_volume" | "ch2_volume" | "ch3_volume") => 4.5,
                    Some("sg_mod_mg1") => 1.5,
                    _ => 0.5,
                };
                assert!(d < most / 127.0, "{behind} starts at {d}");
            }
            for i in 1..=200 {
                let now = sounding(f64::from(i) / 200.0);
                for ((a, b), (_, behind)) in last.iter().zip(&now).zip(&gates) {
                    assert!(b >= a && b - a < 0.05, "{behind} goes from {a} to {b} at {i} of 200");
                }
                last = now;
            }
            assert!(last.iter().zip(&gates).all(|(d, (_, behind))| *d == full(behind)), "{last:?}");
        }
        // With the switch off everywhere the stored depths blend as they are.
        assert_eq!(blend(&[(0.5, &off), (0.5, &off)]), off);
    }

    /// Two patches the speaker saver leaves alone, one with the filter's peak up and one with the
    /// resonators', are hot halfway: all three volumes come back at the stacked cap.
    #[test]
    fn a_blend_hot_between_two_calm_corners_is_held() {
        let full = |mut p: SemanticPatch| {
            (p.mixer.ch1_volume, p.mixer.ch2_volume, p.mixer.ch3_volume) = (1.0, 1.0, 1.0);
            p
        };
        let a = full(patch(|p| (p.peak, p.reso_intensity) = (1.0, 0.6)));
        let b = full(patch(|p| (p.peak, p.reso_intensity) = (0.6, 1.0)));
        for calm in [&a, &b] {
            let m = blend_n(&[(1.0, calm)], &Axes::default(), &saver()).unwrap();
            assert!(m.warnings().is_empty() && m.patch() == calm);
        }
        let m = blend_n(&[(0.5, &a), (0.5, &b)], &Axes::default(), &saver()).unwrap();
        let cap = f32::from(CAP_STACKED) / 127.0;
        let v = m.patch().mixer;
        assert_eq!([v.ch1_volume, v.ch2_volume, v.ch3_volume], [cap; 3]);
        assert_eq!(m.warnings().len(), 3);
        let open = blend_n(&[(0.5, &a), (0.5, &b)], &Axes::default(), &SafetyLimiter { speaker_saver: false }).unwrap();
        assert_eq!(open.patch().mixer.ch1_volume, 1.0, "the person turned the saver off");
    }

    /// 20 ms after a jump the cursor has gone 1 - 1/e of the way; after 140 ms it stands on its
    /// target exactly, and it was still short of it at 130.
    #[test]
    fn the_cursor_lags_20_ms_and_lands() {
        let mut c = Cursor::new(0.0, 1.0);
        c.aim(1.0, 1.0);
        c.step(TICK_MS);
        let [x, y] = c.step(TICK_MS);
        assert!((x - (1.0 - (-1.0f64).exp())).abs() < 1e-12 && y == 1.0, "{x}, {y}");
        (2..13).for_each(|_| _ = c.step(TICK_MS));
        assert!(!c.at_rest(), "130 ms: {:?}", c.at());
        assert_eq!(c.step(TICK_MS), [1.0, 1.0]);
        assert!(c.at_rest());
        c.aim(f64::NAN, 7.0);
        c.step(f64::NAN);
        assert_eq!(c.at(), [1.0, 1.0]);
    }

    /// The pad's corners in the order [`crate::SynthEngineState`] keeps them.
    #[test]
    fn corner_weights_are_bilinear() {
        assert_eq!(corner_weights(0.0, 0.0), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(corner_weights(1.0, 0.0), [0.0, 1.0, 0.0, 0.0]);
        assert_eq!(corner_weights(0.0, 1.0), [0.0, 0.0, 1.0, 0.0]);
        assert_eq!(corner_weights(1.0, 1.0), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(corner_weights(0.25, 0.5), [0.375, 0.125, 0.375, 0.125]);
        assert_eq!(corner_weights(-3.0, 9.0), [0.0, 0.0, 1.0, 0.0]);
    }
}
