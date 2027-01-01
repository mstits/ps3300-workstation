//! A gesture in a policy: the movement of one sound played on another. The movement itself is a
//! [`crate::expression::Expression`]. No recording plays.
//!
//! The sound stays the player's. The run moves CUTOFF, the channel volumes, COARSE and FINE around
//! where the sound has each ([`under`]), by the lanes asked for times one depth: dB on the measured
//! volume law, octaves on the cutoff law of the key held, and semitones. The keys give the pitch and
//! the gesture only bends it. At depth 0 it asks for the sound as it is.
//!
//! - It moves around the sound there is now: one loaded, a volume set or undone, or a control
//!   somebody edits while it runs counts from that tick. A knob turned on the synth within 40 ms of
//!   the run's own write to that control is taken for its echo and is not heard
//!   (`Scheduler::accept_incoming`), so while a control moves most turns of it are lost. A volume
//!   set by hand and the speaker saver stay the most a panel reaches.
//! - The panels bend together: as far as the one that comes to the end of its tuning first, so that
//!   panels tuned apart stay as far apart. A panel that is silent holds none of the others back.
//! - Started by a key, it goes from its top with the first key down. A key pressed over a held one
//!   keeps the place, and one pressed after its end starts it again. LEFT sounds a key before the
//!   app hears of it, so with no key down every control stands ready at the top of the shape.
//! - After the last key it goes on for as long as the sound's own release rings, and only then goes
//!   back to the top, or the tail would jump in level and pitch.
//! - Turned round, it goes back from where it stands: at its end too, while the key is down.
//! - Its onsets strike the keys held again on CENTER and RIGHT, which the run plays. LEFT is the
//!   keyboard's own, so there an onset is heard in the volume alone (accent or decay).
//! - A swap to a policy that moves less, or has no gesture, puts back what it no longer moves. The
//!   end of the run puts back the rest, as it does for every policy. One that only takes other parts
//!   of the same movement goes on where it stands.
//!
//! Beside a phrase it writes nothing itself: a phrase has those controls, and moves all of itself by
//! what the gesture gives it ([`Carried`]). It goes on for as long as the phrase sounds after the
//! last key, and its onsets start the phrase again under the key held. A phrase that outlasts it goes
//! on as it was made.

use super::*;
use crate::expression::{self, Expression, Lane, in_words};
use crate::phrase::{Carried, TUNE_ST};

/// How far COARSE turns, semitones, and FINE, cents, either way.
const COARSE_ST: f32 = 7.0;
const FINE_CENTS: f32 = 100.0;
/// A bend that fits in this many semitones either way of COARSE's place is FINE's alone: one
/// control moves cleaner than two that land one after the other.
const FINE_REACH_ST: f64 = 0.99;
/// The depth moves over its whole range in this long, so that a jump in it is no click, s.
const DEPTH_S: f64 = 0.15;
/// The tail after the last key, s: at least and at most, whatever EM RELEASE says.
const TAIL_S: [f64; 2] = [0.05, 4.0];
const DEPTH: [f64; 2] = [0.0, 1.0];
const SPEED: [f64; 2] = [0.25, 4.0];
/// The key a plan's cutoff is worked out on, before one is played.
const PLAN_KEY: u8 = 60;

/// How a sound moved, played on the sound there is: no recording plays. It moves CUTOFF, the volumes,
/// COARSE and FINE around where they stand, and all go back. No rule may write what it moves. Beside a
/// phrase it moves the whole phrase, and rhythm starts it again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyGesture {
    /// Rising hum, Breathe, a name kept by voice_to_gesture's save_expression, or written out: {frame_s (s from one
    /// value to the next), lanes: {level_db (0 loudest, -60 silent), brightness_oct, pitch_st (semitones from the
    /// key), strikes (s, rising), decay_s (to fall 60 dB)}}, with the lanes it has.
    #[schemars(with = "NamedOrWritten")]
    pub expression: GestureShape,
    /// The parts to take. Left out: all it has. rhythm strikes the held keys again on CENTER and RIGHT.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lanes: Vec<Lane>,
    /// Panels it moves, 1 to 3. Left out: all. CENTER and RIGHT play the held keys too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<u8>,
    /// 0 leaves the sound as it is, 1 (default) moves it as far as the take moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<f64>,
    /// 0.25 to 4, default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// true: the shape backwards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reverse: bool,
    /// key (default): from the top with the first key down. free: with the run, keys or not.
    #[serde(default)]
    pub start: GestureStart,
    /// true: over and over. Left out: so for a free start, else as the expression says.
    #[serde(default, rename = "loop", skip_serializing_if = "Option::is_none")]
    pub again: Option<bool>,
}

/// An expression by name, or written out.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum GestureShape {
    Named(String),
    Written(Expression),
}

impl GestureShape {
    /// The name it is looked up by; none for one written out.
    pub fn name(&self) -> Option<&str> {
        if let Self::Named(name) = self { Some(name.trim()) } else { None }
    }
}

/// The schema of a [`GestureShape`]: its field's text says what a written one holds, in a tenth of
/// the room that [`Expression`]'s own schema takes in the tool list.
#[derive(JsonSchema)]
#[serde(untagged)]
#[expect(dead_code, reason = "only its schema is used")]
enum NamedOrWritten {
    Named(String),
    Written(serde_json::Map<String, Value>),
}

impl<'de> Deserialize<'de> for GestureShape {
    /// By hand, so that a slip in a written one is named and not "no variant matched".
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(name) => Ok(Self::Named(name)),
            written => serde_json::from_value(written).map(Self::Written).map_err(|e| serde::de::Error::custom(format!("expression: {e}"))),
        }
    }
}

/// What starts a gesture: the first key down, or the run itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GestureStart {
    #[default]
    Key,
    Free,
}

/// What is left out stays where it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GestureMove {
    /// 0 (the sound as it is) to 1 (as far as the take moved).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<f64>,
    /// 0.25 to 4 times as fast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// true: backwards from where it stands. false: forwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse: Option<bool>,
}

impl GestureMove {
    /// Every value outside its range, in words.
    pub fn check(&self) -> Result<(), String> {
        let wrong: Vec<String> = [("depth", self.depth, DEPTH), ("speed", self.speed, SPEED)]
            .into_iter()
            .filter_map(|(name, v, range)| Some((name, v?, range)))
            .filter(|(_, v, [lo, hi])| !(v.is_finite() && (*lo..=*hi).contains(v)))
            .map(|(name, v, [lo, hi])| format!("{name} {v} is outside {lo} to {hi}"))
            .collect();
        if wrong.is_empty() { Ok(()) } else { Err(wrong.join("; ")) }
    }

    /// This move with `next` made after it.
    pub fn then(&self, next: &Self) -> Self {
        Self { depth: next.depth.or(self.depth), speed: next.speed.or(self.speed), reverse: next.reverse.or(self.reverse) }
    }
}

impl PolicyGesture {
    /// Where its controls start.
    pub(super) fn set(&self) -> GestureMove {
        GestureMove { depth: Some(self.depth.unwrap_or(1.0)), speed: Some(self.speed.unwrap_or(1.0)), reverse: Some(self.reverse) }
    }

    /// Start its controls where `moved` left them.
    pub fn begin_at(&mut self, moved: &GestureMove) {
        (self.depth, self.speed) = (moved.depth.or(self.depth), moved.speed.or(self.speed));
        self.reverse = moved.reverse.unwrap_or(self.reverse);
    }
}

/// A gesture that passed its checks.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Gesture {
    shape: std::sync::Arc<Expression>,
    lanes: Vec<Lane>,
    /// 0 LEFT to 2 RIGHT.
    panels: Vec<usize>,
    /// The panels were named, and not left to be all three.
    named: bool,
    /// It stands beside a phrase, which does the writing.
    carries: bool,
    start: GestureStart,
    again: bool,
    /// The lowest and highest semitones of its bend.
    bend: [f64; 2],
}

/// One control at one moment.
struct Asked {
    target: CcTarget,
    cc: u8,
    value: u8,
    /// The movement asked for more than the control can give.
    short: bool,
}

/// How many semitones COARSE and FINE at these values are from the key.
fn tuned_st(coarse: u8, fine: u8) -> f64 {
    f64::from(cc_to_bipolar(coarse, COARSE_ST)) + f64::from(cc_to_bipolar(fine, FINE_CENTS)) / 100.0
}

impl Gesture {
    /// `carries`: the policy has a phrase, which the gesture then moves as one.
    pub(super) fn compile(spec: &PolicyGesture, carries: bool, files: Files, errors: &mut Vec<String>) -> Option<Self> {
        errors.extend(spec.set().check().err().map(|e| format!("gesture: {e}")));
        if carries && !spec.panels.is_empty() {
            errors.push("gesture: a phrase is one voice on three panels, so leave out panels beside it".into());
        }
        let mut panels: Vec<usize> = Vec::new();
        for &p in &spec.panels {
            if !(1..=3).contains(&p) || panels.contains(&usize::from(p - 1)) {
                errors.push(format!("gesture: panel {p} is not 1, 2 or 3, or is there twice"));
            } else {
                panels.push(usize::from(p - 1));
            }
        }
        let named = !panels.is_empty();
        if !named {
            panels = vec![0, 1, 2];
        }
        let shape = match &spec.expression {
            GestureShape::Named(name) => {
                let name = name.trim();
                files.carried.and_then(|c| c.expression(name)).unwrap_or_else(|| expression::find(name, files.expressions))
            }
            GestureShape::Written(e) => {
                let mut e = e.clone();
                if e.name.is_empty() {
                    e.name = "written here".into();
                }
                e.check().map(|()| std::sync::Arc::new(e))
            }
        };
        let shape = shape.map_err(|e| errors.push(format!("gesture: {e}"))).ok()?;
        let has = shape.has();
        let mut lanes = if spec.lanes.is_empty() { has.clone() } else { spec.lanes.clone() };
        lanes.dedup();
        let lacks: Vec<Lane> = lanes.iter().copied().filter(|l| !has.contains(l)).collect();
        if !lacks.is_empty() {
            errors.push(format!("gesture: {} has no {}. It has {}", shape.name, in_words(&lacks), in_words(&has)));
        }
        if lanes == [Lane::Rhythm] && panels == [0] {
            errors.push("gesture: rhythm alone strikes CENTER and RIGHT, and the synth's own keyboard plays LEFT. Add accent or decay, or another panel".into());
        }
        let bend = bend_of(&shape);
        // Started free and played once, a take that ends in silence would leave the synth silent.
        let again = spec.again.unwrap_or(shape.repeats || spec.start == GestureStart::Free);
        Some(Self { again, shape, lanes, panels, named, carries, start: spec.start, bend })
    }

    /// The movement it plays.
    pub(super) fn shape(&self) -> &Expression {
        &self.shape
    }

    /// Whether a phrase does the writing for it.
    pub(super) fn carries(&self) -> bool {
        self.carries
    }

    fn takes(&self, lane: Lane) -> bool {
        self.lanes.contains(&lane)
    }

    /// The whole movement at `at_s`, `depth` of the way.
    fn carried(&self, at_s: f64, depth: f64) -> Carried {
        let of = |lane, v: &dyn Fn() -> f64| if self.takes(lane) { v() * depth } else { 0.0 };
        Carried {
            semitones: of(Lane::Pitch, &|| self.shape.pitch_at(at_s)),
            db: self.level().map_or(0.0, |decays| self.shape.level_at(at_s, decays) * depth),
            octaves: of(Lane::Brightness, &|| self.shape.brightness_at(at_s)),
        }
    }

    /// Whether `next` is this one with other parts of it taken, so that a run may go on where it stands.
    /// Beside a phrase it may not: there one gesture is faded out as the next comes in.
    pub(super) fn goes_on_as(&self, next: &Self) -> bool {
        !self.carries && Self { lanes: next.lanes.clone(), ..self.clone() } == *next
    }

    /// Whether it moves the volumes, and by the fall after each strike.
    fn level(&self) -> Option<bool> {
        level_of(&self.lanes)
    }

    /// The panels it plays: CENTER and RIGHT, which sound only what the app sends. None beside a
    /// phrase, which plays them itself.
    pub(super) fn played(&self) -> impl Iterator<Item = usize> + '_ {
        self.panels.iter().copied().filter(|&p| p > 0 && !self.carries)
    }

    /// The panels an onset sounds on, 1 to 3. A phrase starts again on all of them.
    fn struck_panels(&self) -> Vec<usize> {
        if self.carries { vec![1, 2, 3] } else { self.played().map(|p| p + 1).collect() }
    }

    /// Whether its onsets need a channel of their own for each panel.
    pub(super) fn strikes(&self) -> bool {
        self.takes(Lane::Rhythm) && self.played().next().is_some()
    }

    /// Whether the policy named panel `p`.
    pub(super) fn names(&self, p: usize) -> bool {
        self.named && self.panels.contains(&p)
    }

    /// Every control it may move itself.
    pub(super) fn fields(&self) -> impl Iterator<Item = (CcTarget, u8)> + '_ {
        let (level, bright, bent) = (self.level().is_some(), self.takes(Lane::Brightness), self.takes(Lane::Pitch));
        self.panels.iter().filter(|_| !self.carries).flat_map(move |&p| {
            let on = CcTarget::Panel(p as u8);
            [
                level.then_some((CcTarget::Mixer, mixer::CH_VOLUME[p])),
                bright.then_some((on, panel::DLPF_CUTOFF)),
                bent.then_some((on, panel::SG_COARSE)),
                bent.then_some((on, panel::SG_FINE)),
            ]
            .into_iter()
            .flatten()
        })
    }

    /// What stands in its way: another player of the same controls, or a rule or switch that writes
    /// one of them.
    pub(super) fn not_beside(&self, spec: &PolicySpec, rules: &[Compiled], switches: &[CompiledSwitch]) -> Vec<String> {
        let mut errors = Vec::new();
        if spec.character.is_some() {
            errors.push("gesture: a character moves the same controls, so leave one of them out".into());
        }
        let by_rules = rules.iter().flat_map(|r| &r.outputs).map(|o| (o.target, o.cc));
        let by_switches = switches.iter().flat_map(|s| &s.ccs).map(|&(target, cc, _)| (target, cc));
        let mut taken: Vec<String> = by_rules.chain(by_switches).filter(|f| self.fields().any(|own| own == *f)).map(|(t, cc)| field_name(t, cc)).collect();
        taken.sort_unstable();
        taken.dedup();
        if !taken.is_empty() {
            errors.push(format!("gesture: it moves {} itself, so no rule or switch may. Leave out the lane or the panel", taken.join(", ")));
        }
        errors
    }

    /// How far each panel it moves is tuned from the key by `base`, but for one that is silent: off
    /// at the mixer, or at volume 0 as the sound has it.
    fn tunings(&self, base: impl Fn(CcTarget, u8) -> u8) -> impl Iterator<Item = (usize, f64)> {
        self.panels.iter().copied().filter_map(move |p| {
            let on = CcTarget::Panel(p as u8);
            let sounds = base(CcTarget::Mixer, mixer::CH_ON[p]) >= 64 && base(CcTarget::Mixer, mixer::CH_VOLUME[p]) > 0;
            sounds.then(|| (p, tuned_st(base(on, panel::SG_COARSE), base(on, panel::SG_FINE))))
        })
    }

    /// The bend all of the panels can follow when `asked` semitones are asked for, and whether that is
    /// less.
    fn together(&self, asked: f64, base: impl Fn(CcTarget, u8) -> u8) -> (f64, bool) {
        let given = self.tunings(base).fold(asked, |st, (_, tuned)| st.clamp((-TUNE_ST - tuned).min(0.0), (TUNE_ST - tuned).max(0.0)));
        (given, given != asked)
    }

    /// The bend at `at_s`, `depth` of the way, as [`Self::together`] has it.
    fn bend_at(&self, at_s: f64, depth: f64, base: impl Fn(CcTarget, u8) -> u8) -> (f64, bool) {
        if self.takes(Lane::Pitch) { self.together(self.shape.pitch_at(at_s) * depth, base) } else { (0.0, false) }
    }

    /// In words, that the pitch goes less far than `set` asks for on the sound `live`, and which panel
    /// holds it back; none when it goes all the way.
    pub(super) fn held_back(&self, set: GestureMove, live: &HardwarePatch) -> Option<String> {
        if !self.fields().any(|(_, cc)| cc == panel::SG_COARSE) {
            return None;
        }
        let base = |target, cc| live.get(target, cc);
        let short: Vec<String> = [("down", 0, -1.0), ("up", 1, 1.0)]
            .into_iter()
            .filter_map(|(way, side, sign)| {
                let asked = self.bend[side] * set.depth.unwrap_or(1.0);
                let (given, true) = self.together(asked, base) else { return None };
                let (p, tuned) = self.tunings(base).max_by(|a, b| (a.1 * sign).total_cmp(&(b.1 * sign)))?;
                Some(format!("{:.1} of the {:.1} semitones it asks for {way}, because {} is tuned {tuned:+.1} from the key", given.abs(), asked.abs(), crate::cc::PANEL_NAMES[p]))
            })
            .collect();
        (!short.is_empty()).then(|| {
            format!("The pitch goes {}. COARSE and FINE reach {TUNE_ST} semitones either way, and the panels bend together so that they stay in tune with each other", short.join(", and "))
        })
    }

    /// Panel `p`'s controls with the shape at `at_s` and moved `depth` of the way, around `base`, with
    /// the pitch at `bend` ([`Self::bend_at`]).
    #[expect(clippy::too_many_arguments, reason = "one moment of the shape on one panel")]
    fn asked(&self, p: usize, at_s: f64, depth: f64, bend: (f64, bool), key: u8, base: impl Fn(CcTarget, u8) -> u8, cap: Option<u8>) -> Vec<Asked> {
        let mut out = Vec::with_capacity(4);
        let on = CcTarget::Panel(p as u8);
        if let Some(decays) = self.level() {
            let (cc, db) = (mixer::CH_VOLUME[p], self.shape.level_at(at_s, decays) * depth);
            let own = base(CcTarget::Mixer, cc);
            let under = if db < 0.0 { (volume_under(f64::from(own) / 127.0, db) * 127.0).round() as u8 } else { own };
            let value = if under == own { own } else { cap.map_or(under, |most| under.min(most)) };
            out.push(Asked { target: CcTarget::Mixer, cc, value, short: value < under });
        }
        if self.takes(Lane::Brightness) {
            let own = base(on, panel::DLPF_CUTOFF);
            let octaves = self.shape.brightness_at(at_s) * depth;
            let law = curves::cutoff_on_key(key);
            let to = law.inverse(law.forward(f64::from(own) / 127.0).value * 2f64.powf(octaves));
            let value = if octaves == 0.0 { own } else { (to.knob * 127.0).round().clamp(0.0, 127.0) as u8 };
            out.push(Asked { target: on, cc: panel::DLPF_CUTOFF, value, short: octaves != 0.0 && to.range == curves::Range::Clamped });
        }
        if self.takes(Lane::Pitch) {
            let (coarse, fine) = (base(on, panel::SG_COARSE), base(on, panel::SG_FINE));
            let (bend, held) = bend;
            let own = f64::from(cc_to_bipolar(fine, FINE_CENTS)) / 100.0;
            let (coarse, fine, short) = if bend == 0.0 {
                (coarse, fine, held)
            } else if self.bend.iter().all(|b| (own + b).abs() <= FINE_REACH_ST) {
                (coarse, bipolar_to_cc(((own + bend) * 100.0) as f32, FINE_CENTS), held)
            } else {
                let want = tuned_st(coarse, fine) + bend;
                // A silent panel is not asked how far it goes, and stops at its own end.
                let st = want.clamp(-TUNE_ST, TUNE_ST);
                let near = bipolar_to_cc(st as f32, COARSE_ST);
                let rest = (st - f64::from(cc_to_bipolar(near, COARSE_ST))) * 100.0;
                (near, bipolar_to_cc(rest.clamp(-99.0, 99.0) as f32, FINE_CENTS), held || want != st)
            };
            out.push(Asked { target: on, cc: panel::SG_COARSE, value: coarse, short });
            out.push(Asked { target: on, cc: panel::SG_FINE, value: fine, short });
        }
        out
    }

    /// Whether an onset it takes lies past `from` and up to `to`, either way.
    fn struck(&self, from: f64, to: f64) -> bool {
        (self.strikes() || (self.carries && self.takes(Lane::Rhythm))) && self.shape.lanes.strikes.iter().any(|&t| if to >= from { from < t && t <= to } else { to <= t && t < from })
    }

    /// What it moves in the shape's own units at `set`'s depth.
    pub(super) fn plan(&self, set: GestureMove) -> Value {
        let (depth, speed) = (set.depth.unwrap_or(1.0), set.speed.unwrap_or(1.0));
        let read = |f: &dyn Fn(f64) -> f64| {
            let v: Vec<f64> = self.moments(speed).map(|t| f(t) * depth).collect();
            spread(&v, 0.01)
        };
        // When each is struck in a run, as its length is that of the run.
        let long = self.shape.seconds();
        let run_s = |&t: &f64| (if set.reverse == Some(true) { long - t } else { t } / speed * 1000.0).round() / 1000.0;
        let mut strikes: Vec<f64> = self.shape.lanes.strikes.iter().map(run_s).collect();
        strikes.sort_by(f64::total_cmp);
        let mut moves = serde_json::Map::new();
        if let Some(decays) = self.level() {
            moves.insert("level_db".into(), read(&|t| self.shape.level_at(t, decays)));
        }
        if self.takes(Lane::Brightness) {
            moves.insert("brightness_octaves".into(), read(&|t| self.shape.brightness_at(t)));
        }
        if self.takes(Lane::Pitch) {
            moves.insert("pitch_semitones".into(), read(&|t| self.shape.pitch_at(t)));
        }
        json!({
            "expression": self.shape.name,
            "made_from": self.shape.made_from,
            "takes": self.lanes,
            "panels": self.panels.iter().map(|p| p + 1).collect::<Vec<_>>(),
            "moves_the_phrase": self.carries,
            "strikes_again": if self.takes(Lane::Rhythm) { json!({ "panels": self.struck_panels(), "at_s": strikes }) } else { Value::Null },
            "depth": depth,
            "speed": speed,
            "reverse": set.reverse,
            "start": self.start,
            "loop": self.again,
            "seconds": (self.shape.seconds() / speed * 100.0).round() / 100.0,
            "moves": moves,
        })
    }

    /// The places in the shape a run at `speed` stands at, one a tick, s.
    fn moments(&self, speed: f64) -> impl Iterator<Item = f64> {
        let (long, step) = (self.shape.seconds(), speed / TICK_HZ);
        // A hair under, or 1.0 s at 100 ticks a second would be 101 steps and its end counted twice.
        (0..=(long / step - 1e-6).ceil() as u32).map(move |i| (f64::from(i) * step).min(long))
    }

    /// The exact values a run sends on the sound `live` at `set`'s depth, for each control: where it
    /// stands, its lowest, highest and mean, and the share of the time the movement asked for more
    /// than it can give. The cutoff's are for key 60, before a key is played.
    pub(super) fn controls(&self, set: GestureMove, live: &HardwarePatch) -> Value {
        let depth = set.depth.unwrap_or(1.0);
        let mut seen: Vec<((CcTarget, u8), Vec<f64>, usize)> = self.fields().map(|f| (f, Vec::new(), 0)).collect();
        let stands = |target, cc| live.get(target, cc);
        for t in self.moments(set.speed.unwrap_or(1.0)) {
            let bend = self.bend_at(t, depth, stands);
            for a in self.panels.iter().flat_map(|&p| self.asked(p, t, depth, bend, PLAN_KEY, stands, saver_cap(live, p))) {
                if let Some(s) = seen.iter_mut().find(|s| s.0 == (a.target, a.cc)) {
                    s.1.push(f64::from(a.value));
                    s.2 += usize::from(a.short);
                }
            }
        }
        let rows = seen.into_iter().map(|((target, cc), v, short)| {
            let mut row = spread(&v, 0.1);
            row["stands_at"] = json!(live.get(target, cc));
            row["out_of_reach"] = json!((short as f64 / v.len().max(1) as f64 * 100.0).round() / 100.0);
            (field_name(target, cc), row)
        });
        Value::Object(rows.collect())
    }
}

/// Where one lane of `shape` asks for more than the controls of the sound `live` can give, `depth` of
/// the way: one flag for each of its values, by the arithmetic a run does. True where a panel that is
/// switched on stops short. The cutoff is worked out on `key`, so the answer for brightness is that
/// key's.
pub fn falls_short(shape: &Expression, lane: Lane, depth: f64, live: &HardwarePatch, key: u8) -> Vec<bool> {
    let Some(line) = shape.line(lane) else { return Vec::new() };
    let on = |p: &usize| live.get(CcTarget::Mixer, mixer::CH_ON[*p]) >= 64;
    let g = Gesture {
        bend: bend_of(shape),
        shape: std::sync::Arc::new(shape.clone()),
        lanes: vec![lane],
        panels: (0..3).filter(on).collect(),
        named: false,
        carries: false,
        start: GestureStart::Key,
        again: false,
    };
    let stands = |target, cc| live.get(target, cc);
    let short = |at_s: f64| {
        let bend = g.bend_at(at_s, depth, stands);
        g.panels.iter().any(|&p| g.asked(p, at_s, depth, bend, key, stands, saver_cap(live, p)).iter().any(|a| a.short))
    };
    (0..line.len()).map(|i| short(i as f64 * shape.frame_s)).collect()
}

/// Whether a run of `lanes` moves the volumes, and by the fall after each strike: a level path holds
/// that fall already.
fn level_of(lanes: &[Lane]) -> Option<bool> {
    match (lanes.contains(&Lane::Accent), lanes.contains(&Lane::Decay)) {
        (true, _) => Some(false),
        (false, true) => Some(true),
        _ => None,
    }
}

/// How long `shape` takes to fall by 60 dB after each strike when `lanes` of it are played, s. None
/// where its level path says how loud each strike is, and where nothing in it dies away.
pub fn falls_after_strikes(shape: &Expression, lanes: &[Lane]) -> Option<f64> {
    shape.lanes.decay_s.filter(|_| level_of(lanes) == Some(true))
}

/// The lowest and highest semitones `shape` bends, with the key's own pitch among them.
fn bend_of(shape: &Expression) -> [f64; 2] {
    shape.lanes.pitch_st.iter().fold([0.0f64; 2], |[lo, hi], &v| [lo.min(v), hi.max(v)])
}

/// The lowest, highest and mean of `v`, rounded to `to`.
fn spread(v: &[f64], to: f64) -> Value {
    let r = |x: f64| ((x / to).round() * to * 1000.0).round() / 1000.0 + 0.0;
    let (lo, hi) = v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &x| (lo.min(x), hi.max(x)));
    json!({ "lowest": r(lo), "highest": r(hi), "mean": r(v.iter().sum::<f64>() / v.len().max(1) as f64) })
}

/// A control the gesture moves.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Moved {
    target: CcTarget,
    cc: u8,
    /// What it moves around.
    base: u8,
    /// Where it was left.
    stands: u8,
}

/// A run's place in its gesture.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct GestureRun {
    set: GestureMove,
    /// The depth that sounds, on its way to the one set.
    depth: Option<f64>,
    /// Where it stands in the shape, s.
    at: f64,
    last: Option<f64>,
    moving: bool,
    /// The keys down at the last tick, and how long none has been.
    down: Vec<u8>,
    quiet_s: f64,
    /// The lowest key each panel last sounded: the tail goes on with it.
    keys: [Option<u8>; 3],
    /// What it moved at the last tick.
    moved: Vec<Moved>,
    /// The sound under the whole run, whichever policy wrote over it.
    pub(super) under: under::Under,
    struck: bool,
    /// Since the last strike, a key's own among them.
    since_strike_s: f64,
    starts: u64,
    strikes: u64,
    sends: u64,
    /// It came to its end and does not go again until a key starts it.
    over: bool,
    /// How much of it is on the phrase beside it: none once it is over.
    share: f64,
    /// A phrase sounded when it was chosen or has begun since. Until then its onsets start none.
    armed: bool,
    /// What the phrase beside it was last moved by, and when.
    gave: Option<(Carried, f64)>,
    /// The same at the moment this one took another's place.
    left: Option<(Carried, f64)>,
}

/// `by`, `share` of the way.
fn part(by: Carried, share: f64) -> Carried {
    Carried { semitones: by.semitones * share, db: by.db * share, octaves: by.octaves * share }
}

/// Where a run's gesture stands, for a report.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveGesture {
    pub name: String,
    pub takes: Vec<Lane>,
    pub panels: Vec<usize>,
    pub moving: bool,
    /// Its place in the shape, 0 at its beginning to 1 at its end.
    pub place: f32,
    pub depth: f64,
    pub speed: f64,
    pub reverse: bool,
    /// Times a key started it, and onsets that struck the keys again.
    pub starts: u64,
    pub strikes: u64,
}

impl GestureRun {
    pub(super) fn starting(set: GestureMove) -> Self {
        Self { set, ..Default::default() }
    }

    pub(super) fn turned(&mut self, by: &GestureMove) {
        let was = self.set;
        self.set = was.then(by);
        if self.over && self.set.reverse != was.reverse && !self.down.is_empty() {
            (self.moving, self.over) = (true, false);
        }
    }

    /// Another shape, or beside a phrase other lanes too: from the top, around the same sound. What it
    /// no longer moves goes back on the next tick.
    pub(super) fn recast(&mut self, set: GestureMove) {
        *self = Self {
            set,
            keys: self.keys,
            moved: std::mem::take(&mut self.moved),
            under: std::mem::take(&mut self.under),
            starts: self.starts,
            strikes: self.strikes,
            sends: self.sends,
            left: self.gave,
            ..Default::default()
        };
    }

    pub(super) fn sends(&self) -> u64 {
        self.sends
    }

    /// Whether an onset falls on this tick.
    pub(super) fn strikes_now(&self) -> bool {
        self.struck
    }

    pub(super) fn live(&self, g: &Gesture) -> LiveGesture {
        LiveGesture {
            name: g.shape.name.clone(),
            takes: g.lanes.clone(),
            panels: g.panels.iter().map(|p| p + 1).collect(),
            moving: self.moving,
            place: (self.at / g.shape.seconds()) as f32,
            depth: self.set.depth.unwrap_or(1.0),
            speed: self.set.speed.unwrap_or(1.0),
            reverse: self.set.reverse.unwrap_or(false),
            starts: self.starts,
            strikes: self.strikes,
        }
    }

    /// One tick at `now_s`: what to send. `live` is the patch with each volume as the run asked for
    /// it, `by_hand` the most each panel's volume may be, 127 where nobody set one, and `heard` the
    /// lowest key each panel sounds, if it sounds one: a hand's or a note the policy holds.
    pub(super) fn step(&mut self, g: &Gesture, now_s: f64, hands: Hands, heard: [Option<u8>; 3], live: &HardwarePatch, by_hand: [u8; 3]) -> Vec<Write> {
        self.look(g, live, by_hand);
        self.keys = std::array::from_fn(|p| heard[p].or(self.keys[p]));
        // Before a panel has sounded a key, its cutoff is worked out on the law's own.
        let keys = self.keys.map(|key| key.unwrap_or(curves::CUTOFF_KEY));
        let depth = self.on(g, now_s, hands, live);
        let base = |target, cc| self.moved.iter().find(|m| (m.target, m.cc) == (target, cc)).map_or_else(|| live.get(target, cc), |m| m.base);
        // By the sound's own volumes: a panel the shape has just shut is no silent one.
        let bend = g.bend_at(self.at, depth, |target, cc| self.under.own(live, by_hand, target, cc));
        let asked: Vec<Asked> = g.panels.iter().flat_map(|&p| g.asked(p, self.at, depth, bend, keys[p], base, saver_cap(live, p))).collect();
        let mut out = Vec::new();
        for a in asked {
            if let Some(m) = self.moved.iter_mut().find(|m| (m.target, m.cc) == (a.target, a.cc) && m.stands != a.value) {
                m.stands = a.value;
                out.push(Write { target: a.target, cc: a.cc, value: a.value });
            }
        }
        self.sends += out.len() as u64;
        out
    }

    /// One tick beside a phrase: what the phrase is to move by. `keys` are the ones the phrase sounds,
    /// `playing` whether it does, and `started` that it has just begun, which starts this too. Brought
    /// in under a phrase that sounds already it comes up from nothing, so that the sound does not jump.
    /// One that is over lets go of a phrase that goes on, or it would hold it where it ended: silent,
    /// for a movement that dies away.
    pub(super) fn carry(&mut self, g: &Gesture, now_s: f64, keys: &[u8], playing: bool, started: bool, live: &HardwarePatch) -> Carried {
        let before = self.last;
        self.armed |= started || (before.is_none() && playing);
        if started {
            self.down.clear();
        } else if before.is_none() && !keys.is_empty() {
            self.depth = Some(0.0);
        }
        let depth = self.on(g, now_s, Hands { keys, restruck: false }, live);
        let to = if self.over { 0.0 } else { 1.0 };
        self.share = match before {
            Some(t) if !started => self.share + (to - self.share).clamp(-(now_s - t).max(0.0) / DEPTH_S, (now_s - t).max(0.0) / DEPTH_S),
            _ => to,
        };
        let (own, rest) = (g.carried(self.at, depth * self.share), self.let_go(now_s, started));
        let by = Carried { semitones: own.semitones + rest.semitones, db: own.db + rest.db, octaves: own.octaves + rest.octaves };
        self.gave = Some((by, now_s));
        by
    }

    /// One tick beside a phrase of what is left of the gesture that was there before. It goes out as
    /// the depth does, so that a swap is no click, and a phrase that begins is rid of it at once.
    pub(super) fn let_go(&mut self, now_s: f64, started: bool) -> Carried {
        self.left = self.left.filter(|_| !started);
        let by = self.left.map_or(Carried::default(), |(by, at)| part(by, (1.0 - (now_s - at) / DEPTH_S).clamp(0.0, 1.0)));
        self.gave = Some((by, now_s));
        by
    }

    /// The lowest and highest semitones it goes at the depth it is set to.
    pub(super) fn reach(&self, g: &Gesture) -> [f64; 2] {
        if g.takes(Lane::Pitch) { g.bend.map(|st| st * self.set.depth.unwrap_or(1.0)) } else { [0.0; 2] }
    }

    /// Move on to `now_s`, and the depth that sounds there.
    fn on(&mut self, g: &Gesture, now_s: f64, hands: Hands, live: &HardwarePatch) -> f64 {
        let first = self.last.is_none();
        let dt = self.last.replace(now_s).map_or(0.0, |t| (now_s - t).max(0.0));
        self.struck = self.go(g, first, dt, hands, live) && self.depth.unwrap_or(0.0) > 0.0 && (self.armed || !g.carries);
        self.strikes += u64::from(self.struck);
        let to = self.set.depth.unwrap_or(1.0);
        let depth = self.depth.map_or(to, |d| d + (to - d).clamp(-dt / DEPTH_S, dt / DEPTH_S));
        self.depth = Some(depth);
        depth
    }

    /// A sentence's patch is laid over all it moved, so there is nothing for it to put back.
    pub(super) fn forget(&mut self) {
        self.moved.clear();
    }

    /// Put back what the policy does not write any more: each control moved at the last tick that `g`,
    /// the gesture there is now, does not move goes back to the sound's own. One that somebody else
    /// moved since is the sound's own where they left it.
    pub(super) fn give_back(&mut self, g: Option<&Gesture>, live: &HardwarePatch, by_hand: [u8; 3]) -> Vec<Write> {
        let moves = |m: &Moved| g.is_some_and(|g| g.fields().any(|f| f == (m.target, m.cc)));
        let (keep, back): (Vec<Moved>, Vec<Moved>) = std::mem::take(&mut self.moved).into_iter().partition(moves);
        self.moved = keep;
        let own = |m: Moved| Write { target: m.target, cc: m.cc, value: self.under.own(live, by_hand, m.target, m.cc) };
        let out: Vec<Write> = back.into_iter().map(own).filter(|w| live.get(w.target, w.cc) != w.value).collect();
        self.sends += out.len() as u64;
        out
    }

    /// Take in where each control it moves stands, and where the sound has it.
    fn look(&mut self, g: &Gesture, live: &HardwarePatch, by_hand: [u8; 3]) {
        let moved = |(target, cc)| Moved { target, cc, base: self.under.own(live, by_hand, target, cc), stands: live.get(target, cc) };
        self.moved = g.fields().map(moved).collect();
    }

    /// Move on by the clock, so a late tick lands where the shape should be. True when an onset was
    /// passed with a key down.
    fn go(&mut self, g: &Gesture, first: bool, dt: f64, hands: Hands, live: &HardwarePatch) -> bool {
        let long = g.shape.seconds();
        let back = self.set.reverse.unwrap_or(false);
        let top = if back { long } else { 0.0 };
        self.since_strike_s += dt;
        if first {
            (self.at, self.moving, self.since_strike_s) = (top, g.start == GestureStart::Free, expression::STRIKES_LEAST_S);
        }
        let held = !self.down.is_empty();
        let pressed = hands.keys.iter().any(|k| !self.down.contains(k));
        self.down = hands.keys.to_vec();
        if g.start == GestureStart::Key {
            if (pressed && !(held && self.moving)) || (hands.restruck && self.down.len() == 1) {
                (self.at, self.moving, self.over, self.quiet_s) = (top, true, false, 0.0);
                self.starts += 1;
                // The key itself is the first strike.
                self.since_strike_s = 0.0;
                return false;
            }
            self.quiet_s = if self.down.is_empty() { self.quiet_s + dt } else { 0.0 };
            if self.quiet_s >= tail_s(g, live) {
                (self.at, self.moving, self.over) = (top, false, false);
            }
        }
        if !self.moving {
            return false;
        }
        let from = self.at;
        let to = from + dt * self.set.speed.unwrap_or(1.0) * if back { -1.0 } else { 1.0 };
        let mut struck = g.struck(from, to);
        self.at = to;
        if !(0.0..=long).contains(&to) {
            if g.again {
                // Its end is its top again, and an onset there counts.
                self.at = to.rem_euclid(long);
                struck |= g.struck(if back { long + 1e-9 } else { -1e-9 }, self.at);
            } else {
                (self.at, self.moving, self.over) = (to.clamp(0.0, long), false, true);
            }
        }
        // Fast, or where its end meets its top, onsets can come closer than a key can be struck.
        let strikes = struck && !self.down.is_empty() && self.since_strike_s >= expression::STRIKES_LEAST_S - RATE_SLACK_S;
        if strikes {
            self.since_strike_s = 0.0;
        }
        strikes
    }
}

/// How long the panels ring after the last key, s, by EM RELEASE's law: to 40 dB down.
fn tail_s(g: &Gesture, live: &HardwarePatch) -> f64 {
    let rings = |&p: &usize| curves::EM_RELEASE.forward(f64::from(live.get(CcTarget::Panel(p as u8), panel::EM_RELEASE)) / 127.0).value / 1000.0;
    g.panels.iter().map(rings).fold(0.0, f64::max).clamp(TAIL_S[0], TAIL_S[1])
}

#[cfg(test)]
mod beside_a_phrase;
#[cfg(test)]
mod tests;
