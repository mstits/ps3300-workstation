//! Closed-loop patch search: set a candidate patch, play and record it, score the take against a
//! reference the way measure with reference_wav or compare_gesture does, keep the best, try again.
//!
//! - [`Space`] holds at most [`MAX_PARAMS`] continuous knobs, each with a range and the 7-bit
//!   grid the synth receives. Switches, selectors and the pitch knobs (FINE, COARSE, the
//!   temperament pots) stay out: they are set before a search, not by it.
//! - An [`Objective`] makes one take of a candidate and scores it; lower is better.
//! - A [`Strategy`] proposes candidates. [`CoordinateDescent`] moves one knob at a time from a
//!   seed (the live patch, or a physical value turned into a knob through `curves.rs`), halving
//!   its step down to one 7-bit step. [`Screen`] moves every knob at once over a two-level design
//!   and steps along the effects it reads, going on one knob at a time when the takes left cannot
//!   hold a design. [`AgentStrategy`] measures the batches an agent sends through search_propose.
//! - [`Search`] measures the seed [`SEED_TAKES`] times before the first candidate, measures the
//!   incumbent again every `remeasure_every` takes, and once a candidate has replaced the seed
//!   measures the seed again at each of those re-measures too, so the seed's takes span the run
//!   and their spread carries the drift the run sees. It keeps a noise estimate: [`NOISE_SDS`]
//!   times the pooled standard deviation of the repeated takes of one patch, never less than the
//!   floor the objective sets ([`Objective::resolution`]), nor known before [`MIN_NOISE_DOF`]
//!   degrees of freedom. A candidate replaces the
//!   incumbent only when its own take beats the incumbent's mean by more than the margin (the
//!   noise, widened for the error of that mean), the incumbent is measured once more, and a
//!   confirming take beats it by the margin too; the confirming take decides, so the luck that
//!   picked the candidate does not. The new incumbent's mean starts from a fresh take. The report
//!   calls the search improved only when the best's mean beats the seed's by more than the noise,
//!   and warns when the seed started within [`START_NOISE_WIDTHS`] noise widths of a perfect score.
//! - An objective whose score is a mean over parts (harmonic cells) gives them with each take.
//!   The parts the seed's takes score fix the set every take of the search is scored on, so a
//!   candidate cannot score better by losing a part to the floor.
//! - It stops at the take limit, at the time limit, when the objective cannot go on (a panic, a
//!   lost lease, the governor), or when the strategy is done. A candidate starts only when the
//!   takes left, under the limit and the governor, cover its confirmation and two takes of a new
//!   best, so a stop at either still ends on a best with its own takes.
//!
//! Every take is one JSON line in the trial log.

use std::collections::BTreeMap;
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_core::codec::{Codec, bipolar_to_cc, cc_to_bipolar, cc_to_unit, unit_to_cc};
use ps3300_core::curves::{self, Curve};
use ps3300_core::semantic::{MIXER_FIELDS, PANEL_FIELDS, PartialSemanticPatch, SemanticPatch};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, oneshot};

/// Most knobs one search moves.
pub const MAX_PARAMS: usize = 8;
/// Most takes one search makes, seed and confirming takes included.
pub const MAX_TAKES: usize = 120;
/// Longest a search runs, waiting for an agent included.
pub const MAX_TIME: Duration = Duration::from_secs(600);
/// Takes allowed between two measurements of the incumbent.
pub const REMEASURE_EVERY: (usize, usize) = (10, 20);
pub const DEFAULT_REMEASURE_EVERY: usize = 12;
/// Default take limit: the governor's default budget is 60 takes in any 10 minutes, so a search
/// asking for more under the default budget is stopped near 60 anyway: before the first candidate
/// the governor's room cannot cover to a settled best.
pub const DEFAULT_MAX_TAKES: usize = 60;
/// Scored takes of the seed before any candidate, so the noise estimate starts from 3 degrees of
/// freedom. These are back to back, so they see the take-to-take noise and not the drift over
/// minutes; the seed's later takes, one at each scheduled re-measure once a candidate has replaced
/// it, add the drift.
pub const SEED_TAKES: usize = 4;
/// Takes of the seed that may be made again when one could not be scored on the fixed set.
pub const SEED_RETAKES: usize = 2;
/// The noise is unknown, and no candidate can win, until the repeats give this many degrees of
/// freedom: four equal takes say little about the spread, two say nothing.
pub const MIN_NOISE_DOF: usize = SEED_TAKES - 1;
/// The noise is this many pooled standard deviations of repeated takes of one patch.
pub const NOISE_SDS: f64 = 2.0;
/// The least the noise is ever taken for, in the score's unit: the last decimal a report gives a
/// score to. Equal repeats under an objective that sets no floor would else make it 0, and any
/// gain, down to a rounding error, a win.
pub const LEAST_NOISE: f64 = 0.001;
/// A seed closer than this many noise widths to a perfect score (0) leaves no room for a win the
/// noise rule can see. The value rests on one run, the 2026-12-10 search tasks in
/// reference/measured-response.md, scored before 83028f9 read takes from unrounded levels over a
/// fixed set of parts: there the two tasks that found no win started 3.9 and 1.9 widths out and
/// the two that found one 34 and 64. Their noise and widths were measured under that scoring and
/// do not carry over to a start_check now; no run since has placed the line again. The check also
/// counts from 0, not from the best score the task allows, so it cannot tell an unfair task (a
/// reference no patch in the ranges can match) from a fair one: only the reference's own patch,
/// scored with measure and reference_wav, gives that floor.
pub const START_NOISE_WIDTHS: f64 = 4.0;
/// Most takes one candidate can need from its first take on: its take, the incumbent before the
/// confirming take, the confirming take, the fresh take of a new best and the second take that
/// settles it. A scheduled re-measure adds one, and two once a candidate has replaced the seed
/// (the incumbent and the seed).
pub const TAKES_TO_SETTLE: usize = 5;
/// Unusable takes in a row that end a search.
pub const MAX_FAILED_IN_A_ROW: usize = 3;
/// Most candidates in one agent batch.
pub const MAX_BATCH: usize = 8;

/// Fields that move the pitch the comparison expects, so a search would read its own moves as
/// wrong notes.
const PITCH_FIELDS: [&str; 3] = ["fine_cents", "coarse_semitones", "temperament_cents"];

// ---------------------------------------------------------------------------
// The knobs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    AllPanels,
    /// 0-based panel.
    Panel(usize),
    Mixer,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Scope::AllPanels => "all_panels",
            Scope::Panel(0) => "panel_1",
            Scope::Panel(1) => "panel_2",
            Scope::Panel(_) => "panel_3",
            Scope::Mixer => "mixer",
        }
    }

    fn parse(s: &str) -> Option<Scope> {
        Some(match s {
            "all_panels" => Scope::AllPanels,
            "panel_1" => Scope::Panel(0),
            "panel_2" => Scope::Panel(1),
            "panel_3" => Scope::Panel(2),
            "mixer" => Scope::Mixer,
            _ => return None,
        })
    }
}

/// One continuous knob of the search.
#[derive(Debug, Clone)]
pub struct Param {
    /// "panel_1.cutoff", "all_panels.reso_1", "mixer.ch2_volume".
    pub name: String,
    pub scope: Scope,
    pub field: &'static str,
    codec: Codec,
    /// The range, both ends on the 7-bit grid.
    pub low: f64,
    pub high: f64,
}

impl Param {
    /// A knob by name, with a range in knob units (default the knob's whole travel).
    pub fn parse(name: &str, range: Option<[f64; 2]>) -> Result<Param, String> {
        let name = name.trim();
        let (scope, field) = name
            .split_once('.')
            .and_then(|(s, f)| Scope::parse(s).map(|s| (s, f)))
            .ok_or_else(|| format!("{name:?} is not scope.field with scope all_panels, panel_1, panel_2, panel_3 or mixer"))?;
        let table = if scope == Scope::Mixer { MIXER_FIELDS } else { PANEL_FIELDS };
        let info = table.iter().find(|f| f.name == field).ok_or_else(|| {
            let names: Vec<&str> = table.iter().filter(|f| continuous(f.codec) && !PITCH_FIELDS.contains(&f.name)).map(|f| f.name).collect();
            format!("{name}: no field {field:?} in {}; the continuous ones are {}", scope.key(), names.join(", "))
        })?;
        if PITCH_FIELDS.contains(&info.name) {
            return Err(format!(
                "{name} moves the pitch the comparison expects, so the search would read its own moves as wrong notes. \
                 Tune first (calibrate_tuning, set_microtuning), then search"
            ));
        }
        if !continuous(info.codec) {
            return Err(format!(
                "{name} is a switch or a selector; discrete settings stay out of the continuous search. Set it with \
                 apply_semantic_patch first, or run one search per setting"
            ));
        }
        let travel = match info.codec {
            Codec::Bipolar(r) => (-f64::from(r), f64::from(r)),
            _ => (0.0, 1.0),
        };
        let mut p = Param { name: name.to_string(), scope, field: info.name, codec: info.codec, low: travel.0, high: travel.1 };
        if let Some([lo, hi]) = range {
            if !(lo.is_finite() && hi.is_finite() && lo < hi && lo >= travel.0 - 1e-9 && hi <= travel.1 + 1e-9) {
                return Err(format!("{name}: range [{lo}, {hi}] is not inside the knob's travel {} to {}, low below high", travel.0, travel.1));
            }
            // Both ends inward onto the grid.
            let (mut a, mut b) = (p.cc(lo), p.cc(hi));
            if p.value_of_cc(a) < lo - 1e-9 {
                a = a.saturating_add(1);
            }
            if p.value_of_cc(b) > hi + 1e-9 {
                b = b.saturating_sub(1);
            }
            if a >= b {
                return Err(format!("{name}: range [{lo}, {hi}] holds fewer than two 7-bit steps"));
            }
            p.low = p.value_of_cc(a);
            p.high = p.value_of_cc(b);
        }
        Ok(p)
    }

    fn cc(&self, v: f64) -> u8 {
        match self.codec {
            Codec::Bipolar(r) => bipolar_to_cc(v as f32, r),
            _ => unit_to_cc(v as f32),
        }
    }

    fn value_of_cc(&self, cc: u8) -> f64 {
        match self.codec {
            Codec::Bipolar(r) => f64::from(cc_to_bipolar(cc, r)),
            _ => f64::from(cc_to_unit(cc)),
        }
    }

    /// `v` held to the range and moved onto the 7-bit grid, the value the synth will get.
    pub fn quantize(&self, v: f64) -> f64 {
        let v = if v.is_finite() { v.clamp(self.low, self.high) } else { self.low };
        let mut cc = self.cc(v);
        while self.value_of_cc(cc) < self.low - 1e-9 && cc < 127 {
            cc += 1;
        }
        while self.value_of_cc(cc) > self.high + 1e-9 && cc > 0 {
            cc -= 1;
        }
        self.value_of_cc(cc)
    }

    /// One 7-bit step of the knob.
    pub fn step(&self) -> f64 {
        match self.codec {
            Codec::Bipolar(r) => f64::from(r) / 63.0,
            _ => 1.0 / 127.0,
        }
    }

    /// The measured curve of this knob on `key`, if `curves.rs` has one. The cutoff follows the
    /// key, so its curve is the one read on that key (`curves::cutoff_on_key`); every other law is
    /// the same on every key.
    pub fn curve(&self, key: u8) -> Option<&'static Curve> {
        if self.scope == Scope::Mixer {
            return None;
        }
        match self.field {
            "sg_mod_mg1" => {
                let panel = match self.scope {
                    Scope::Panel(i) => i.min(2),
                    _ => 0,
                };
                Some(&curves::SG_MG1_DEPTH[panel])
            }
            "cutoff" => Some(curves::cutoff_on_key(key)),
            field => curves::all().into_iter().find(|c| c.field == field),
        }
    }

    /// The law follows the key the takes play.
    pub fn keyed(&self) -> bool {
        self.scope != Scope::Mixer && self.field == "cutoff"
    }

    /// The knob for a physical value through the measured curve on `key`, on the grid and in the range.
    pub fn knob_for_physical(&self, value: f64, key: u8) -> Result<(f64, curves::Range), String> {
        let curve = self.curve(key).ok_or_else(|| format!("{} has no measured curve in curves.rs; give start as a knob value", self.name))?;
        let s = curve.inverse_on_grid(value);
        Ok((self.quantize(s.knob), s.range))
    }

    /// What the measured curve on `key` says a knob value gives. A law that follows the key names
    /// it, and reads extrapolated where `balance_unmeasured` (a KBD FILTER BALANCE other than 0,
    /// where no cutoff table was measured).
    pub fn physical(&self, knob: f64, key: u8, balance_unmeasured: bool) -> Option<Value> {
        let c = self.curve(key)?;
        let r = c.forward(knob);
        let range = if self.keyed() && balance_unmeasured { curves::Range::Extrapolated } else { r.range };
        let mut v = json!({ "value": round(r.value, 3), "unit": c.unit, "range": range });
        if self.keyed() {
            v["key"] = json!(key);
        }
        Some(v)
    }
}

fn continuous(codec: Codec) -> bool {
    matches!(codec, Codec::Unit | Codec::Bipolar(_))
}

fn round(x: f64, places: i32) -> f64 {
    let m = 10f64.powi(places);
    (x * m).round() / m
}

/// The knobs of one search, and what their physical readings depend on beyond the knobs: the key
/// the takes play, which the cutoff follows, and the patch each point is set on.
#[derive(Debug, Clone)]
pub struct Space {
    pub params: Vec<Param>,
    /// The key the takes play, as the synth gets it (folded into 48 to 96): a cutoff in Hz is read
    /// on it.
    pub key: u8,
    /// The patch the points are set on: each point is it with the knobs moved.
    base: SemanticPatch,
}

impl Space {
    /// The knobs `params`, played on `key` over `base`.
    pub fn new(params: Vec<Param>, key: u8, base: &SemanticPatch) -> Result<Space, String> {
        if params.is_empty() {
            return Err("params is empty: name 1 to 8 knobs to search".into());
        }
        if params.len() > MAX_PARAMS {
            return Err(format!("{} params; a search moves at most {MAX_PARAMS} knobs", params.len()));
        }
        for (i, p) in params.iter().enumerate() {
            for q in &params[..i] {
                if q.name == p.name {
                    return Err(format!("{} is named twice", p.name));
                }
                let all_and_one = matches!((p.scope, q.scope), (Scope::AllPanels, Scope::Panel(_)) | (Scope::Panel(_), Scope::AllPanels));
                if all_and_one && p.field == q.field {
                    return Err(format!("{} and {} both set {}: all_panels would be overridden on that panel; name one", q.name, p.name, p.field));
                }
            }
        }
        Ok(Space { params, key, base: *base })
    }

    pub fn quantize(&self, x: &[f64]) -> Vec<f64> {
        self.params.iter().zip(x).map(|(p, v)| p.quantize(*v)).collect()
    }

    /// Two points are the same patch when every knob sends the same CC value.
    pub fn same(&self, a: &[f64], b: &[f64]) -> bool {
        self.params.iter().zip(a.iter().zip(b)).all(|(p, (x, y))| p.cc(*x) == p.cc(*y))
    }

    /// The point as a sparse patch.
    pub fn patch(&self, x: &[f64]) -> PartialSemanticPatch {
        let mut root = Map::new();
        for (p, v) in self.params.iter().zip(x) {
            if let Value::Object(m) = root.entry(p.scope.key()).or_insert_with(|| json!({})) {
                m.insert(p.field.to_string(), json!(*v as f32));
            }
        }
        serde_json::from_value(Value::Object(root)).unwrap_or_default()
    }

    /// The knobs as `patch` has them, on the grid. An all_panels knob reads LEFT's value, so
    /// search_patch refuses one whose panels differ ([`Space::panels_differ`]) unless start is given.
    pub fn read(&self, patch: &SemanticPatch) -> Vec<f64> {
        let v = serde_json::to_value(patch).unwrap_or_default();
        self.params
            .iter()
            .map(|p| {
                let at = match p.scope {
                    Scope::AllPanels => &v["panels"][0][p.field],
                    Scope::Panel(i) => &v["panels"][i][p.field],
                    Scope::Mixer => &v["mixer"][p.field],
                };
                p.quantize(at.as_f64().unwrap_or(p.low))
            })
            .collect()
    }

    /// The CC value each knob sends.
    pub fn ccs(&self, x: &[f64]) -> Vec<u8> {
        self.params.iter().zip(x).map(|(p, v)| p.cc(*v)).collect()
    }

    /// The all_panels knobs whose field differs between the three panels of `patch`, each with
    /// the panels' values: a search would set all three to one value.
    pub fn panels_differ(&self, patch: &SemanticPatch) -> Vec<(String, [f64; 3])> {
        let v = serde_json::to_value(patch).unwrap_or_default();
        self.params
            .iter()
            .filter(|p| p.scope == Scope::AllPanels)
            .filter_map(|p| {
                let at = |i: usize| v["panels"][i][p.field].as_f64().unwrap_or(p.low);
                let values = [at(0), at(1), at(2)];
                let ccs = values.map(|x| p.cc(x));
                (ccs[0] != ccs[1] || ccs[0] != ccs[2]).then(|| (p.name.clone(), values))
            })
            .collect()
    }

    /// name -> knob value.
    pub fn named(&self, x: &[f64]) -> Value {
        Value::Object(self.params.iter().zip(x).map(|(p, v)| (p.name.clone(), json!(round(*v, 4)))).collect())
    }

    /// name -> what the measured curve says, for the knobs that have one, read as point `x`
    /// sounds: on the space's key, and at the KBD FILTER BALANCE the point leaves each panel the
    /// knob sets (any of the three for an all_panels knob).
    pub fn physical(&self, x: &[f64]) -> Value {
        self.physical_on(x, &self.base.applied(&self.patch(x)))
    }

    /// [`Space::physical`], with the balance read from `played`, the patch the point's take
    /// played as the synth held it.
    pub fn physical_on(&self, x: &[f64], played: &SemanticPatch) -> Value {
        let off = |i: usize| curves::balance_unmeasured(played.panels[i].kbd_filter_balance);
        Value::Object(
            self.params
                .iter()
                .zip(x)
                .filter_map(|(p, v)| {
                    let balance_off = match p.scope {
                        Scope::Panel(i) => off(i.min(2)),
                        Scope::AllPanels => (0..3).any(off),
                        Scope::Mixer => false,
                    };
                    p.physical(*v, self.key, balance_off).map(|ph| (p.name.clone(), ph))
                })
                .collect(),
        )
    }

    /// A candidate from name -> knob value; knobs left out keep `base`. A name that is not a
    /// knob of this search, or a value outside its range, is refused rather than clamped.
    pub fn from_named(&self, values: &BTreeMap<String, f64>, base: &[f64]) -> Result<Vec<f64>, String> {
        let mut x = base.to_vec();
        for (name, v) in values {
            let i = self.params.iter().position(|p| &p.name == name).ok_or_else(|| {
                format!("{name} is not a knob of this search; its knobs are {}", self.params.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", "))
            })?;
            let p = &self.params[i];
            if !(v.is_finite() && *v >= p.low - 1e-9 && *v <= p.high + 1e-9) {
                return Err(format!("{name} = {v} is outside its range [{}, {}]", round(p.low, 4), round(p.high, 4)));
            }
            x[i] = p.quantize(*v);
        }
        Ok(x)
    }
}

// ---------------------------------------------------------------------------
// Objective, clock and limits
// ---------------------------------------------------------------------------

/// Audio of one take, kept for the incumbent so its spectrogram can be drawn at the end.
#[derive(Debug, Clone)]
pub struct Audio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// One part of a take's score, such as one harmonic of one note. A score that is a mean over
/// parts gives them, in the same order every take, so the search can hold the set fixed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    /// The objective's own rule counts this part in this take.
    pub scored: bool,
    /// What the part adds to a score that counts it, whether or not this take's rule does.
    /// `None` when this take cannot read it at all.
    pub value: Option<f64>,
}

/// One take, scored.
#[derive(Debug, Clone, Default)]
pub struct Measurement {
    /// Lower is better, 0 at a perfect match. `None`: the take could not be scored (no usable
    /// note, no onset).
    pub score: Option<f64>,
    /// What the objective read, for the log.
    pub detail: Value,
    pub audio: Option<Audio>,
    /// The parts `score` is the mean of, when it is one. Empty: the score stands as given.
    pub parts: Vec<Part>,
}

pub type Measuring<'a> = Pin<Box<dyn Future<Output = Result<Measurement, String>> + Send + 'a>>;

/// What a search minimises.
pub trait Objective: Send {
    /// What is scored and in what unit, for the report.
    fn describe(&self) -> Value;
    /// Wall time one take is planned to use.
    fn take_time(&self) -> Duration;
    /// The floor under the noise, in the score's unit: the noise is never less, so repeats that
    /// happen to agree cannot make any small gain a win. Read again at every judgement, so it may
    /// grow with the takes. search_patch's reference objective (its compare_to_reference field) gives `NoiseFloor`'s
    /// value, twice the root mean square of the spread from take to take that each take's own
    /// noise predicts for its score (each take's floor_db); its compare_gesture objective gives
    /// the step that tool reports (0.1 dB, or 1 cent for pitch).
    fn resolution(&self) -> f64;
    /// Takes the governor's budget has room for now; `None` when no budget applies.
    fn takes_left(&self) -> Option<usize> {
        None
    }
    /// Set `patch` (the point `knobs`), make one take and score it. An error ends the search:
    /// it is for a panic, a lost lease or the governor, not for a take that scored badly.
    fn measure<'a>(&'a mut self, patch: &'a PartialSemanticPatch, knobs: &'a [f64]) -> Measuring<'a>;
}

pub trait Clock: Send + Sync {
    fn elapsed(&self) -> Duration;
}

/// Real time since the search started.
pub struct WallClock(Instant);

impl WallClock {
    pub fn start() -> Arc<dyn Clock> {
        Arc::new(WallClock(Instant::now()))
    }
}

impl Clock for WallClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_takes: usize,
    pub max_time: Duration,
    pub remeasure_every: usize,
}

impl Limits {
    pub fn new(max_takes: Option<u32>, max_minutes: Option<f64>, remeasure_every: Option<u32>) -> Result<Limits, String> {
        let max_takes = max_takes.map_or(DEFAULT_MAX_TAKES, |n| n as usize);
        // Fewer than the seed's takes and one candidate's leave a search that measures the seed
        // and stops before trying anything.
        let lowest = SEED_TAKES + TAKES_TO_SETTLE;
        if !(lowest..=MAX_TAKES).contains(&max_takes) {
            return Err(format!(
                "max_takes {max_takes} is outside {lowest} to {MAX_TAKES}: the seed takes {SEED_TAKES} and a candidate needs up to \
                 {TAKES_TO_SETTLE} to be confirmed and settled"
            ));
        }
        let minutes = max_minutes.unwrap_or(MAX_TIME.as_secs_f64() / 60.0);
        if !(minutes.is_finite() && minutes > 0.0 && minutes <= MAX_TIME.as_secs_f64() / 60.0) {
            return Err(format!("max_minutes {minutes} is outside 0 to {}", MAX_TIME.as_secs() / 60));
        }
        let every = remeasure_every.map_or(DEFAULT_REMEASURE_EVERY, |n| n as usize);
        if !(REMEASURE_EVERY.0..=REMEASURE_EVERY.1).contains(&every) {
            return Err(format!("remeasure_every {every} is outside {} to {}", REMEASURE_EVERY.0, REMEASURE_EVERY.1));
        }
        Ok(Limits { max_takes, max_time: Duration::from_secs_f64(minutes * 60.0), remeasure_every: every })
    }
}

// ---------------------------------------------------------------------------
// Trials
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Seed,
    Candidate,
    Confirm,
    Remeasure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// A take of the seed.
    Seed,
    /// A take of the incumbent, added to its mean and to the noise estimate.
    Remeasure,
    /// Did not beat the incumbent's mean by more than the noise.
    NotBetter,
    /// Its own take beat the incumbent by more than the noise; a confirming take follows.
    Contender,
    /// The confirming take beat the incumbent by more than the noise too: the new incumbent.
    Accepted,
    /// The confirming take did not: the first take's lead was noise.
    RejectedOnConfirm,
    /// The take could not be scored.
    Unusable,
    /// The same 7-bit patch as the incumbent: nothing played.
    Duplicate,
    /// The search stopped before this candidate was played.
    NotMeasured,
}

/// What happened to one candidate.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub knobs: Vec<f64>,
    pub score: Option<f64>,
    pub confirm_score: Option<f64>,
    pub verdict: Verdict,
}

/// The search as a strategy sees it between batches.
#[derive(Debug, Clone)]
pub struct View {
    pub incumbent: Vec<f64>,
    pub summary: Value,
    pub time_left: Duration,
    pub stopped: bool,
    /// Takes left under the take limit, the governor and the time limit: the fewest of the three.
    pub takes_left: usize,
    /// The noise a win must clear, unrounded; `None` before it is known.
    pub noise: Option<f64>,
    /// The incumbent's mean, unrounded; `None` while it has no scored take.
    pub incumbent_mean: Option<f64>,
}

fn mean(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// A measured point and its scored takes.
#[derive(Debug, Clone)]
struct Point {
    knobs: Vec<f64>,
    scores: Vec<f64>,
    /// The last verdict it got as a candidate: not_better, rejected_on_confirm or accepted.
    verdict: Option<Verdict>,
}

pub struct Search<O: Objective> {
    space: Space,
    objective: O,
    limits: Limits,
    clock: Arc<dyn Clock>,
    log: Option<Box<dyn Write + Send>>,
    log_error: Option<String>,
    live: Option<Arc<Mutex<Value>>>,
    takes: usize,
    since_remeasure: usize,
    failed_in_a_row: usize,
    seed: Vec<f64>,
    incumbent: Vec<f64>,
    /// Scored takes of the seed, then of each incumbent since, the current one last. The noise
    /// is their pooled spread. An accepted candidate's group starts with a fresh take after its
    /// confirming take: the takes that picked it are left out, since they were picked for being low.
    groups: Vec<Vec<f64>>,
    /// Every candidate measured, with all its scored takes.
    tried: Vec<Point>,
    /// The incumbent's best scored take, with its score: the lowest of the takes that count for
    /// it. A new incumbent starts with its confirming take, at an endless score so that its first
    /// take of its own replaces it, and never with a take of the patch before it.
    best_take: Option<(f64, Audio)>,
    accepted: usize,
    stop: Option<String>,
    /// The stop came from the takes left (the limit or the governor) before a candidate, which
    /// keeps room for the settling take.
    stopped_for_budget: bool,
    planned_limit: bool,
    /// The strategy ended the search (descent found no better step, or the agent finished),
    /// not a limit or a stop from outside.
    ended_by_strategy: bool,
    /// The parts every take is scored on, fixed from the seed's takes.
    fixed: Option<Vec<usize>>,
    /// Minutes since the synth was powered on when the clock started, as the caller gave it.
    minutes_on: Option<f64>,
}

/// The mean of `parts` at `set`; `None` when a part of the set cannot be read.
fn fixed_score(parts: &[Part], set: &[usize]) -> Option<f64> {
    let values: Option<Vec<f64>> = set.iter().map(|&i| parts.get(i).and_then(|p| p.value)).collect();
    values.and_then(|v| mean(&v))
}

impl<O: Objective> Search<O> {
    pub fn new(space: Space, objective: O, limits: Limits, clock: Arc<dyn Clock>, seed: &[f64]) -> Self {
        let seed = space.quantize(seed);
        Search {
            space,
            objective,
            limits,
            clock,
            log: None,
            log_error: None,
            live: None,
            takes: 0,
            since_remeasure: 0,
            failed_in_a_row: 0,
            incumbent: seed.clone(),
            seed,
            groups: vec![Vec::new()],
            tried: Vec::new(),
            best_take: None,
            accepted: 0,
            stop: None,
            stopped_for_budget: false,
            planned_limit: false,
            ended_by_strategy: false,
            fixed: None,
            minutes_on: None,
        }
    }

    /// Keep on every take's log line the minutes since power-on: `minutes` when the clock
    /// started, advanced by the clock to the take.
    pub fn with_minutes_on(mut self, minutes: Option<f64>) -> Self {
        self.minutes_on = minutes;
        self
    }

    /// Write every take as a JSON line to `w`.
    pub fn with_log(mut self, w: Box<dyn Write + Send>) -> Self {
        self.log = Some(w);
        self
    }

    /// Keep a summary of the search in `cell` after every take, for get_job.
    pub fn with_live(mut self, cell: Arc<Mutex<Value>>) -> Self {
        self.live = Some(cell);
        self
    }

    pub fn space(&self) -> &Space {
        &self.space
    }

    pub fn takes(&self) -> usize {
        self.takes
    }

    pub fn incumbent(&self) -> &[f64] {
        &self.incumbent
    }

    pub fn accepted(&self) -> usize {
        self.accepted
    }

    pub fn stop_reason(&self) -> Option<&str> {
        self.stop.as_deref()
    }

    /// The incumbent's best scored take.
    pub fn best_audio(&self) -> Option<&Audio> {
        self.best_take.as_ref().map(|(_, a)| a)
    }

    /// Keep a scored take of the incumbent when it is the best one so far.
    fn keep_best(&mut self, score: f64, audio: Option<Audio>) {
        if let Some(a) = audio
            && self.best_take.as_ref().is_none_or(|(best, _)| score < *best)
        {
            self.best_take = Some((score, a));
        }
    }

    /// End the search; the first reason given stands.
    pub fn stop(&mut self, why: impl Into<String>) {
        if self.stop.is_none() {
            self.stop = Some(why.into());
        }
    }

    /// Pooled standard deviation of the repeated takes of each patch.
    pub fn noise_sd(&self) -> Option<f64> {
        let (mut ss, mut dof) = (0.0, 0usize);
        for g in self.groups.iter().filter(|g| g.len() >= 2) {
            let m = mean(g).unwrap_or(0.0);
            ss += g.iter().map(|s| (s - m).powi(2)).sum::<f64>();
            dof += g.len() - 1;
        }
        (dof > 0).then(|| (ss / dof as f64).sqrt())
    }

    /// The noise a win must clear: [`NOISE_SDS`] pooled standard deviations, at least the floor the
    /// objective sets now ([`Self::floor`]), and unknown before [`MIN_NOISE_DOF`] degrees of
    /// freedom.
    pub fn noise(&self) -> Option<f64> {
        if self.noise_dof() < MIN_NOISE_DOF {
            return None;
        }
        self.noise_sd().map(|sd| (sd * NOISE_SDS).max(self.floor()))
    }

    /// The objective's [`Objective::resolution`], at least [`LEAST_NOISE`].
    fn floor(&self) -> f64 {
        self.objective.resolution().max(LEAST_NOISE)
    }

    /// The seed's mean against the noise, and a warning when it started too close to a perfect
    /// score (0) for a win the noise rule can see.
    pub fn start_check(&self) -> Option<Value> {
        let (seed, noise) = (self.seed_mean()?, self.noise()?);
        let widths = if noise > 0.0 { seed / noise } else { f64::INFINITY };
        let mut v = json!({
            "seed_score": round(seed, 3),
            "noise": round(noise, 3),
            "noise_widths_from_perfect": if widths.is_finite() { json!(round(widths, 2)) } else { Value::Null },
            "warn_under": START_NOISE_WIDTHS,
            "counts_from": "a perfect 0, not the best score this reference allows. A start far out can still be an \
                unfair task, a reference no patch in the ranges can match; when the patch that made the reference is \
                known, score it first (measure with reference_wav): that score is the floor a search can reach.",
        });
        if widths < START_NOISE_WIDTHS {
            v["warning"] = json!(format!(
                "the start scores {seed:.3}, {widths:.1} noise widths from a perfect 0. A candidate's own take and a \
                 confirming take must each beat the incumbent by more than the noise ({noise:.3}), so a win is unlikely to \
                 show. Start further from the reference, or lower the noise (longer holds, one panel at a time, fewer \
                 detuned panels)"
            ));
        }
        Some(v)
    }

    fn noise_dof(&self) -> usize {
        self.groups.iter().filter(|g| g.len() >= 2).map(|g| g.len() - 1).sum()
    }

    pub fn incumbent_mean(&self) -> Option<f64> {
        self.groups.last().and_then(|g| mean(g))
    }

    pub fn seed_mean(&self) -> Option<f64> {
        mean(&self.groups[0])
    }

    /// How far one take must beat the incumbent's mean: the noise, widened by the error of a mean
    /// of n takes (sqrt(1 + 1/n)), since one take is compared to that mean and not to the truth.
    pub fn margin(&self) -> Option<f64> {
        let n = self.groups.last().map_or(0, Vec::len);
        (n > 0).then_some(())?;
        self.noise().map(|noise| noise * (1.0 + 1.0 / n as f64).sqrt())
    }

    /// The noise rule: `score` beats the incumbent's mean by more than the margin.
    fn beats(&self, score: f64) -> bool {
        match (self.incumbent_mean(), self.margin()) {
            (Some(m), Some(margin)) => score < m - margin,
            _ => false,
        }
    }

    pub fn view(&self) -> View {
        let time_left = self.limits.max_time.saturating_sub(self.clock.elapsed());
        // take_inside_limits starts a take only when it ends inside the time limit.
        let take = self.objective.take_time();
        let by_time = if take.is_zero() { usize::MAX } else { (time_left.as_secs_f64() / take.as_secs_f64()).floor() as usize };
        View {
            incumbent: self.incumbent.clone(),
            summary: self.summary(),
            time_left,
            stopped: self.stop.is_some(),
            takes_left: self.room().min(by_time),
            noise: self.noise(),
            incumbent_mean: self.incumbent_mean(),
        }
    }

    /// The search so far, as get_job shows it while it runs and search_propose returns it.
    pub fn summary(&self) -> Value {
        json!({
            "takes_used": self.takes,
            "takes_left": self.limits.max_takes.saturating_sub(self.takes),
            "time_left_s": round(self.limits.max_time.saturating_sub(self.clock.elapsed()).as_secs_f64(), 1),
            "incumbent": self.space.named(&self.incumbent),
            "incumbent_score": self.incumbent_mean().map(|m| round(m, 3)),
            "incumbent_takes": self.groups.last().map_or(0, Vec::len),
            "seed_score": self.seed_mean().map(|m| round(m, 3)),
            "noise": self.noise().map(|n| round(n, 3)),
            "start_check": self.start_check(),
            "fixed_parts": self.fixed.as_ref().map(Vec::len),
            "accepted": self.accepted,
            "stopped": self.stop,
        })
    }

    /// One line in the trial log, such as the report at the end. A failed write stops the log
    /// and is named in the report.
    pub fn write_log(&mut self, v: &Value) {
        if let Some(w) = self.log.as_mut()
            && let Err(e) = writeln!(w, "{v}").and_then(|()| w.flush())
        {
            self.log_error.get_or_insert_with(|| format!("the trial log stopped: {e}"));
            self.log = None;
        }
    }

    fn record(&mut self, kind: Kind, x: &[f64], m: Option<&Measurement>, verdict: Verdict) {
        self.record_at(self.takes, self.clock.elapsed().as_secs_f64(), kind, x, m, verdict);
    }

    fn record_at(&mut self, take: usize, t_s: f64, kind: Kind, x: &[f64], m: Option<&Measurement>, verdict: Verdict) {
        let mut line = json!({
            "take": take,
            "t_s": round(t_s, 2),
            "kind": kind,
            "knobs": self.space.named(x),
            "score": m.and_then(|m| m.score).map(|s| round(s, 4)),
            "verdict": verdict,
            "incumbent_score": self.incumbent_mean().map(|s| round(s, 4)),
            "noise": self.noise().map(|n| round(n, 4)),
            "detail": m.map_or(Value::Null, |m| m.detail.clone()),
        });
        if let Some(on) = self.minutes_on {
            line["minutes_since_power_on"] = json!(round(on + t_s / 60.0, 2));
        }
        self.write_log(&line);
        if let Some(cell) = &self.live {
            let summary = self.summary();
            *crate::poison::lock(cell, "search live summary") = summary;
        }
    }

    /// One take of `x`, inside the limits. `None` when the search has stopped or stops here.
    async fn take(&mut self, x: &[f64]) -> Option<Measurement> {
        if self.stop.is_some() {
            return None;
        }
        self.take_inside_limits(x).await
    }

    /// The takes left under the take limit and the governor.
    fn room(&self) -> usize {
        let left = self.limits.max_takes.saturating_sub(self.takes);
        self.objective.takes_left().map_or(left, |g| left.min(g))
    }

    /// `m`'s score on the fixed set, once there is one, with the take's own score kept in the detail.
    fn rescore(&self, m: &mut Measurement) {
        let Some(set) = &self.fixed else { return };
        if m.parts.is_empty() {
            return;
        }
        let own = m.score;
        m.score = fixed_score(&m.parts, set);
        if !m.detail.is_object() {
            m.detail = json!({});
        }
        m.detail["score_on_own_parts"] = json!(own.map(|s| round(s, 4)));
        m.detail["own_parts"] = json!(m.parts.iter().filter(|p| p.scored).count());
        m.detail["fixed_parts"] = json!(set.len());
        if m.score.is_none() && own.is_some() {
            let unread = set.iter().filter(|&&i| m.parts.get(i).is_none_or(|p| p.value.is_none())).count();
            m.detail["error"] = json!(format!("{unread} of the {} parts the seed fixed could not be read in this take", set.len()));
        }
    }

    async fn take_inside_limits(&mut self, x: &[f64]) -> Option<Measurement> {
        if self.takes >= self.limits.max_takes {
            self.planned_limit = self.stop.is_none();
            self.stop(format!("take limit: {} takes used", self.takes));
            return None;
        }
        let elapsed = self.clock.elapsed();
        if elapsed + self.objective.take_time() > self.limits.max_time {
            self.planned_limit = self.stop.is_none();
            self.stop(format!(
                "time limit: {:.0} s used of {:.0} s, too little left for a take of {:.1} s",
                elapsed.as_secs_f64(),
                self.limits.max_time.as_secs_f64(),
                self.objective.take_time().as_secs_f64()
            ));
            return None;
        }
        let patch = self.space.patch(x);
        match self.objective.measure(&patch, x).await {
            // Refused before it played, or stopped by a panic: not a take, and the search ends.
            Err(e) => {
                self.planned_limit = false;
                self.stop(e);
                None
            }
            Ok(mut m) => {
                self.takes += 1;
                self.rescore(&mut m);
                m.score = m.score.filter(|s| s.is_finite());
                if m.score.is_some() {
                    self.failed_in_a_row = 0;
                } else {
                    self.failed_in_a_row += 1;
                    if self.failed_in_a_row >= MAX_FAILED_IN_A_ROW {
                        self.stop(format!("{MAX_FAILED_IN_A_ROW} takes in a row could not be scored; the last: {}", m.detail));
                    }
                }
                Some(m)
            }
        }
    }

    /// Measure the seed until it has [`SEED_TAKES`] takes scored on the fixed set, making up to
    /// [`SEED_RETAKES`] more for takes that could not be. The fixed set is the parts any scored
    /// seed take scored, so it is found again after every take, and a take counts only while it
    /// reads every part of the set as it stands: one that lost a note another take scored scores
    /// on its own parts, not on the set. False when the search cannot go on.
    pub async fn measure_seed(&mut self) -> bool {
        let seed = self.seed.clone();
        // Each take with its number and time, logged once the set is fixed.
        let mut takes: Vec<(Measurement, usize, f64)> = Vec::new();
        while Self::scored_on_set(&takes) < SEED_TAKES && takes.len() < SEED_TAKES + SEED_RETAKES {
            let Some(m) = self.take(&seed).await else { break };
            takes.push((m, self.takes, self.clock.elapsed().as_secs_f64()));
        }
        self.fixed = Self::seed_set(&takes);
        for (mut m, take, t_s) in takes {
            self.rescore(&mut m);
            if let Some(s) = m.score {
                self.groups[0].push(s);
                self.keep_best(s, m.audio.take());
            }
            let verdict = if m.score.is_some() { Verdict::Seed } else { Verdict::Unusable };
            self.record_at(take, t_s, Kind::Seed, &seed, Some(&m), verdict);
        }
        if self.groups[0].len() < MIN_NOISE_DOF + 1 {
            self.stop(format!(
                "the seed gave {} scored takes in {}; {} are needed for a noise estimate with {MIN_NOISE_DOF} degrees of freedom",
                self.groups[0].len(),
                self.takes,
                MIN_NOISE_DOF + 1
            ));
        }
        self.stop.is_none()
    }

    /// The parts any scored seed take scored; None while no scored take has parts.
    fn seed_set(takes: &[(Measurement, usize, f64)]) -> Option<Vec<usize>> {
        let scored: Vec<&Measurement> = takes.iter().map(|(m, ..)| m).filter(|m| m.score.is_some() && !m.parts.is_empty()).collect();
        let width = scored.iter().map(|m| m.parts.len()).max()?;
        Some((0..width).filter(|&i| scored.iter().any(|m| m.parts.get(i).is_some_and(|p| p.scored))).collect())
    }

    /// The seed takes that score on the set `takes` fix (a take with no parts on its own score).
    fn scored_on_set(takes: &[(Measurement, usize, f64)]) -> usize {
        let set = Self::seed_set(takes);
        takes
            .iter()
            .filter(|(m, ..)| match &set {
                Some(set) if !m.parts.is_empty() => fixed_score(&m.parts, set).is_some_and(f64::is_finite),
                _ => m.score.is_some_and(f64::is_finite),
            })
            .count()
    }

    async fn remeasure(&mut self) {
        let x = self.incumbent.clone();
        let Some(m) = self.take(&x).await else { return };
        self.note_remeasure(&x, m);
    }

    fn note_remeasure(&mut self, x: &[f64], mut m: Measurement) {
        self.since_remeasure = 0;
        if let (Some(s), Some(g)) = (m.score, self.groups.last_mut()) {
            g.push(s);
            self.keep_best(s, m.audio.take());
        }
        let verdict = if m.score.is_some() { Verdict::Remeasure } else { Verdict::Unusable };
        self.record(Kind::Remeasure, x, Some(&m), verdict);
    }

    /// A candidate has replaced the seed as the incumbent.
    fn seed_replaced(&self) -> bool {
        !self.space.same(&self.seed, &self.incumbent)
    }

    /// Takes a scheduled re-measure makes: the incumbent, and the seed too once a candidate has
    /// replaced it (while the seed is the incumbent, its re-measure is a take of the seed).
    fn scheduled_takes(&self) -> usize {
        1 + usize::from(self.seed_replaced())
    }

    /// One more take of the seed, added to the seed's own takes, so they span the run and their
    /// spread and mean carry the drift the run sees, as the incumbent's do. Logged as a seed take.
    async fn remeasure_seed(&mut self) {
        let x = self.seed.clone();
        let Some(m) = self.take(&x).await else { return };
        if let Some(s) = m.score {
            self.groups[0].push(s);
        }
        let verdict = if m.score.is_some() { Verdict::Seed } else { Verdict::Unusable };
        self.record(Kind::Seed, &x, Some(&m), verdict);
    }

    fn note_tried(&mut self, x: &[f64], score: Option<f64>) {
        let space = &self.space;
        match self.tried.iter_mut().find(|p| space.same(&p.knobs, x)) {
            Some(p) => p.scores.extend(score),
            None => self.tried.push(Point { knobs: x.to_vec(), scores: score.into_iter().collect(), verdict: None }),
        }
    }

    fn note_verdict(&mut self, x: &[f64], verdict: Verdict) {
        let space = &self.space;
        if let Some(p) = self.tried.iter_mut().find(|p| space.same(&p.knobs, x)) {
            p.verdict = Some(verdict);
        }
    }

    /// Measure one candidate under the noise rule, measuring the incumbent first when it is due.
    pub async fn try_candidate(&mut self, x: &[f64]) -> Outcome {
        let x = self.space.quantize(x);
        let outcome = |verdict, score, confirm_score| Outcome { knobs: x.clone(), score, confirm_score, verdict };
        if self.space.same(&x, &self.incumbent) {
            return outcome(Verdict::Duplicate, None, None);
        }
        // An incumbent with no scored take (its fresh take was unusable) has no mean to beat, and
        // every candidate would be called not better. Measure it until it has one; take() stops
        // the search after MAX_FAILED_IN_A_ROW unusable takes.
        while self.groups.last().is_some_and(Vec::is_empty) && self.stop.is_none() {
            self.remeasure().await;
        }
        if self.groups.last().is_some_and(Vec::is_empty) {
            return outcome(Verdict::NotMeasured, None, None);
        }
        // Start a candidate only when the takes left cover it to a settled best, so a stop at
        // the take limit or the governor never leaves a best with one take or none.
        let due = if self.since_remeasure >= self.limits.remeasure_every { self.scheduled_takes() } else { 0 };
        let (room, needed) = (self.room(), TAKES_TO_SETTLE + due);
        if self.stop.is_none() && room < needed {
            let left = self.limits.max_takes.saturating_sub(self.takes);
            let why = if left < needed {
                format!("take limit: {} takes used of {}, and a candidate needs up to {needed} to be confirmed and settled", self.takes, self.limits.max_takes)
            } else {
                format!("governor: its budget has room for {room} now, and a candidate needs up to {needed} takes to be confirmed and settled")
            };
            self.planned_limit = left < needed;
            self.stop(why);
            self.stopped_for_budget = true;
        }
        if self.stop.is_some() {
            return outcome(Verdict::NotMeasured, None, None);
        }
        if self.since_remeasure >= self.limits.remeasure_every {
            self.remeasure().await;
            if self.seed_replaced() {
                self.remeasure_seed().await;
            }
        }
        let Some(m) = self.take(&x).await else { return outcome(Verdict::NotMeasured, None, None) };
        self.since_remeasure += 1;
        self.note_tried(&x, m.score);
        let Some(s) = m.score else {
            self.record(Kind::Candidate, &x, Some(&m), Verdict::Unusable);
            return outcome(Verdict::Unusable, None, None);
        };
        if !self.beats(s) {
            self.note_verdict(&x, Verdict::NotBetter);
            self.record(Kind::Candidate, &x, Some(&m), Verdict::NotBetter);
            return outcome(Verdict::NotBetter, Some(s), None);
        }
        self.record(Kind::Candidate, &x, Some(&m), Verdict::Contender);
        // The incumbent's mean may itself be high by chance, and every contender is judged
        // against it: measure it once more before the confirming take decides.
        self.remeasure().await;
        let Some(mut c) = self.take(&x).await else { return outcome(Verdict::NotMeasured, Some(s), None) };
        self.since_remeasure += 1;
        self.note_tried(&x, c.score);
        match c.score {
            Some(cs) if self.beats(cs) => {
                // The confirming take was picked for being low too, so the new incumbent's mean
                // starts from a fresh take.
                self.groups.push(Vec::new());
                self.incumbent = x.clone();
                self.best_take = c.audio.take().map(|a| (f64::INFINITY, a));
                self.accepted += 1;
                self.note_verdict(&x, Verdict::Accepted);
                self.record(Kind::Confirm, &x, Some(&c), Verdict::Accepted);
                self.remeasure().await;
                outcome(Verdict::Accepted, Some(s), Some(cs))
            }
            cs => {
                self.note_verdict(&x, Verdict::RejectedOnConfirm);
                self.record(Kind::Confirm, &x, Some(&c), Verdict::RejectedOnConfirm);
                outcome(Verdict::RejectedOnConfirm, Some(s), cs)
            }
        }
    }

    /// Only natural completion or an intentional per-leg limit permits another leg.
    pub fn may_advance(&self) -> bool {
        (self.ended_by_strategy || self.planned_limit) && self.groups[0].len() > MIN_NOISE_DOF
    }

    /// Before the report: an incumbent with a single take gets a second one, budget allowing.
    /// A stop for the takes left still allows it: the room was kept for this take.
    pub async fn settle(&mut self) {
        let open = self.stop.is_none() || self.stopped_for_budget;
        if open && self.accepted > 0 && self.groups.last().is_some_and(|g| g.len() < 2) {
            let x = self.incumbent.clone();
            if let Some(m) = self.take_inside_limits(&x).await {
                self.note_remeasure(&x, m);
            }
        }
    }

    /// Why the search did not measure a near miss again: it ran out of takes or time, it was
    /// stopped, or its strategy ended (neither strategy goes back to a refused candidate).
    fn why_not_again(&self) -> String {
        let Some(why) = self.stop.as_deref() else { return "the search had not ended when this report was made".into() };
        if self.ended_by_strategy {
            format!("the search ended on its own ({why}), and it does not go back to a candidate it refused")
        } else if self.stopped_for_budget || why.starts_with("take limit") || why.starts_with("time limit") {
            format!("the search ran out of takes or time ({why})")
        } else {
            format!("the search was stopped ({why})")
        }
    }

    /// Best patch, two near misses, the noise and whether the search beat the seed by more than it.
    pub fn report(&self) -> Value {
        let best_mean = self.incumbent_mean();
        let seed_mean = self.seed_mean();
        let noise = self.noise();
        let moved = !self.space.same(&self.seed, &self.incumbent);
        // Unknown (None) when the search moved but the best has no scored take of its own: the
        // take or time limit came right after an accept, or the fresh take was unusable.
        let improvement = match (seed_mean, best_mean) {
            _ if !moved => seed_mean.map(|_| 0.0),
            (Some(s), Some(b)) => Some(s - b),
            _ => None,
        };
        let unscored = moved && best_mean.is_none();
        let improved = moved && matches!((improvement, noise), (Some(i), Some(n)) if i > n);
        let point = |knobs: &[f64], scores: &[f64]| {
            json!({
                "knobs": self.space.named(knobs),
                "physical": self.space.physical(knobs),
                "patch": self.space.patch(knobs),
                "score": mean(scores).map(|m| round(m, 3)),
                "takes": scores.len(),
            })
        };
        let mut others: Vec<(&[f64], &[f64], Option<Verdict>)> = self
            .tried
            .iter()
            .filter(|p| !p.scores.is_empty() && !self.space.same(&p.knobs, &self.incumbent) && !self.space.same(&p.knobs, &self.seed))
            .map(|p| (p.knobs.as_slice(), p.scores.as_slice(), p.verdict))
            .collect();
        if moved && !self.groups[0].is_empty() {
            others.push((&self.seed, &self.groups[0], Some(Verdict::Seed)));
        }
        others.sort_by(|a, b| mean(a.1).unwrap_or(f64::MAX).total_cmp(&mean(b.1).unwrap_or(f64::MAX)));
        let near_misses: Vec<Value> = others
            .iter()
            .take(2)
            .map(|(k, s, verdict)| {
                let mut v = point(k, s);
                v["not_kept"] = json!(not_kept(*verdict));
                let behind = match (mean(s), best_mean) {
                    (Some(m), Some(b)) => Some(m - b),
                    _ => None,
                };
                v["behind_best"] = json!(behind.map(|d| round(d, 3)));
                // Either side of the best: a near miss ahead by more than the noise is not as good
                // as the best, it is better on its own takes.
                v["within_noise"] = json!(matches!((behind, noise), (Some(d), Some(n)) if d.abs() <= n));
                v["ahead_of_best"] = json!(matches!((behind, noise), (Some(d), Some(n)) if d < -n));
                v
            })
            .collect();
        let ahead = near_misses.iter().any(|m| m["ahead_of_best"] == true);
        let mut best = point(&self.incumbent, self.groups.last().map_or(&[][..], Vec::as_slice));
        best["is_seed"] = json!(!moved);
        let mut v = json!({
            "objective": self.objective.describe(),
            "stop_reason": self.stop,
            "takes_used": self.takes,
            "elapsed_s": round(self.clock.elapsed().as_secs_f64(), 1),
            "limits": {
                "max_takes": self.limits.max_takes,
                "max_s": self.limits.max_time.as_secs_f64(),
                "remeasure_every": self.limits.remeasure_every,
            },
            "seed": point(&self.seed, &self.groups[0]),
            "best": best,
            "near_misses": near_misses,
            "noise": {
                "value": noise.map(|n| round(n, 3)),
                "pooled_sd": self.noise_sd().map(|n| round(n, 3)),
                "degrees_of_freedom": self.noise_dof(),
                "floor": self.floor(),
                "at_floor": matches!((noise, self.noise_sd()), (Some(n), Some(sd)) if sd * NOISE_SDS < n),
                "rule": format!(
                    "The noise is {NOISE_SDS} times the pooled standard deviation of repeated takes of one patch (the seed \
                     {SEED_TAKES} times before the first candidate, then the incumbent every {} takes and before each \
                     confirming take, and the seed again at each of those scheduled takes once a candidate has replaced it, \
                     so the seed's takes span the run), at least the floor, and unknown (no candidate wins) before \
                     {MIN_NOISE_DOF} degrees of freedom. The floor is the objective's: for the compare_to_reference field {NOISE_SDS} \
                     times the root mean square of the spread from take to take that each take's own noise predicts for its \
                     score (each take's floor_db in the trial log), for compare_gesture the step it reports (0.1 dB; 1 cent \
                     for pitch_rms_cents). A candidate was kept only when its own take and a confirming take \
                     each beat the incumbent's mean by more than the noise times sqrt(1 + 1/n), n the takes in that mean. \
                     A kept candidate's mean starts from a fresh take. improved is true only when the best's mean beats \
                     the seed's by more than the noise.",
                    self.limits.remeasure_every
                ),
            },
            "start_check": self.start_check(),
            "scoring": match &self.fixed {
                Some(set) => json!({
                    "fixed_parts": set.len(),
                    "rule": "Every take is scored on the same parts: those any scored take of the seed scored. A part a \
                             take's own rule leaves out (a harmonic at the take's floor) still counts with its measured \
                             value, and a take that cannot read a part of the set is unusable.",
                }),
                None => json!({ "fixed_parts": null, "rule": "The score is one figure per take, not a mean over parts." }),
            },
            "accepted": self.accepted,
            "improvement": improvement.map(|i| round(i, 3)),
            "improved": improved,
            "reading": if improved {
                "The best beats the seed by more than the noise. Read the near misses: one within the noise is as good \
                 as the best on this evidence."
            } else if unscored {
                "The best was accepted on its confirming take but has no scored take of its own, so its improvement \
                 over the seed is unknown. Measure it again on the live patch (measure with reference_wav, or \
                 compare_gesture for a gesture) or rerun with more takes."
            } else {
                "No improvement beyond the noise: the best patch is not shown to be better than the seed. Widen the \
                 ranges, add takes, or lower the noise (longer holds, one panel at a time)."
            },
        });
        if ahead {
            let why: Vec<String> = near_misses
                .iter()
                .filter(|m| m["ahead_of_best"] == true)
                .filter_map(|m| m["not_kept"].as_str().map(str::to_string))
                .collect();
            v["near_miss_ahead"] = json!(format!(
                "A near miss's mean beats the best's by more than the noise (ahead_of_best). It was not kept: {}. It was \
                 not measured again because {}. Before trusting the best, measure both again, alternating \
                 (measure with reference_wav, or compare_gesture for a gesture, on each patch, at least 3 takes each), \
                 or rerun search_patch with start at the \
                 near miss's knobs.",
                why.join("; "),
                self.why_not_again()
            ));        }
        if let Some(e) = &self.log_error {
            v["log_error"] = json!(e);
        }
        v
    }
}

// ---------------------------------------------------------------------------
// Strategies
// ---------------------------------------------------------------------------

pub enum Next {
    /// Measure these candidates, in order.
    Batch(Vec<Vec<f64>>),
    /// The strategy has nothing more to try, and why.
    Done(String),
}

pub type Proposing<'a> = Pin<Box<dyn Future<Output = Next> + Send + 'a>>;

pub trait Strategy: Send {
    fn name(&self) -> &'static str;
    fn next<'a>(&'a mut self, view: &'a View) -> Proposing<'a>;
    /// The outcomes of the last batch, in order, and the search after it.
    fn told(&mut self, outcomes: &[Outcome], view: &View);
    /// The search has ended.
    fn closed(&mut self, _view: &View) {}
}

/// One knob at a time: a step either way from the incumbent; a step that wins is taken again,
/// and when neither way wins the step halves, down to one 7-bit step. Converged when no knob
/// wins one 7-bit step either way. A step that lands on a patch already tried against this
/// incumbent (a range end clamps several step sizes onto one value) is not played again.
pub struct CoordinateDescent {
    space: Space,
    steps: Vec<f64>,
    preferred: Vec<f64>,
    converged: Vec<bool>,
    coord: usize,
    /// Directions still to try on the current knob, the next one last.
    dirs: Vec<f64>,
    last: Option<(usize, f64)>,
    /// The incumbent's CC values, and the candidates proposed against it.
    against: Vec<u8>,
    tried: Vec<Vec<u8>>,
}

impl CoordinateDescent {
    pub fn new(space: &Space) -> Self {
        let n = space.params.len();
        CoordinateDescent {
            space: space.clone(),
            steps: space.params.iter().map(|p| (0.25 * (p.high - p.low)).max(p.step())).collect(),
            preferred: vec![1.0; n],
            converged: vec![false; n],
            coord: 0,
            dirs: vec![-1.0, 1.0],
            last: None,
            against: Vec::new(),
            tried: Vec::new(),
        }
    }

    fn advance(&mut self) {
        self.coord = (self.coord + 1) % self.steps.len();
        let d = self.preferred[self.coord];
        self.dirs = vec![-d, d];
    }
}

impl Strategy for CoordinateDescent {
    fn name(&self) -> &'static str {
        "coordinate_descent"
    }

    fn next<'a>(&'a mut self, view: &'a View) -> Proposing<'a> {
        Box::pin(async move {
            let incumbent = self.space.ccs(&view.incumbent);
            if incumbent != self.against {
                self.against = incumbent;
                self.tried.clear();
            }
            loop {
                if self.converged.iter().all(|c| *c) {
                    return Next::Done(
                        "converged: no knob beat the incumbent by more than the noise one 7-bit step either way".into(),
                    );
                }
                let i = self.coord;
                if self.converged[i] {
                    self.advance();
                    continue;
                }
                let Some(d) = self.dirs.pop() else {
                    let p = &self.space.params[i];
                    if self.steps[i] <= p.step() * 1.001 {
                        self.converged[i] = true;
                    } else {
                        self.steps[i] = (self.steps[i] / 2.0).max(p.step());
                    }
                    self.advance();
                    continue;
                };
                let p = &self.space.params[i];
                let mut x = view.incumbent.clone();
                x[i] = p.quantize(x[i] + d * self.steps[i]);
                let ccs = self.space.ccs(&x);
                if ccs == self.against || self.tried.contains(&ccs) {
                    continue;
                }
                self.tried.push(ccs);
                self.last = Some((i, d));
                return Next::Batch(vec![x]);
            }
        })
    }

    fn told(&mut self, outcomes: &[Outcome], _view: &View) {
        let (Some((i, d)), Some(o)) = (self.last.take(), outcomes.first()) else { return };
        if o.verdict == Verdict::Accepted {
            self.preferred[i] = d;
            // The way back is the old incumbent; go on the same way.
            self.dirs = vec![d];
            self.converged.iter_mut().for_each(|c| *c = false);
        }
    }
}

/// The runs of a two-level design for `k` knobs (1 to [`MAX_PARAMS`]), each a level per knob
/// (true: the high one), in the order they are played. 1 to 4 knobs: the full 2^k. 5 to 8: the 16
/// runs of a 2^(k-p) fraction, the first four knobs a full 2^4 and each further knob a product of
/// their signs: ABCD at 5 knobs (resolution V), and ABC, BCD, ACD and ABD at 6 to 8 (resolution IV:
/// no knob's effect is aliased with another knob's or with a two-knob interaction). The 16 runs
/// are ordered as two batches of [`MAX_BATCH`], split on a product no knob uses (ABC at 5 knobs,
/// ABCD otherwise), so every knob sits at each level four times in each batch and a drift between
/// the batches does not fall on a knob's effect.
pub fn two_level_runs(k: usize) -> Vec<Vec<bool>> {
    let base = k.min(4);
    let high = |run: usize, knob: usize| run >> knob & 1 == 1;
    // A product of signs is high when an even number of its factors are low.
    let product = |run: usize, word: &[usize]| word.iter().filter(|&&f| !high(run, f)).count().is_multiple_of(2);
    let words: &[&[usize]] = if k == 5 { &[&[0, 1, 2, 3]] } else { &[&[0, 1, 2], &[1, 2, 3], &[0, 2, 3], &[0, 1, 3]] };
    let block: &[usize] = if k == 5 { &[0, 1, 2] } else { &[0, 1, 2, 3] };
    let mut runs: Vec<(bool, Vec<bool>)> = (0..1usize << base)
        .map(|r| {
            let mut x: Vec<bool> = (0..base).map(|f| high(r, f)).collect();
            x.extend(words.iter().take(k - base).map(|w| product(r, w)));
            (product(r, block), x)
        })
        .collect();
    if runs.len() > MAX_BATCH {
        runs.sort_by_key(|(b, _)| *b);
    }
    runs.into_iter().map(|(_, x)| x).collect()
}

/// Each knob's effect over the runs with a score: the mean at its high level minus the mean at its
/// low level, `None` when a level has none; and whether it clears `noise` for a difference of two
/// means, noise times sqrt(1/n_high + 1/n_low), as a candidate's take must clear it for one take
/// against a mean. Nothing clears an unknown noise.
fn effects(runs: &[Vec<bool>], values: &[Option<f64>], noise: Option<f64>) -> Vec<Option<(f64, bool)>> {
    let k = runs.first().map_or(0, Vec::len);
    (0..k)
        .map(|j| {
            let at = |level: bool| -> Vec<f64> { runs.iter().zip(values).filter(|(r, _)| r[j] == level).filter_map(|(_, v)| *v).collect() };
            let (hi, lo) = (at(true), at(false));
            let effect = mean(&hi)? - mean(&lo)?;
            let clears = noise.is_some_and(|n| effect.abs() > n * (1.0 / hi.len() as f64 + 1.0 / lo.len() as f64).sqrt());
            Some((effect, clears))
        })
        .collect()
}

/// One round's design: its centre, each knob's two levels, and the runs as they are played.
struct Design {
    center: Vec<f64>,
    /// The incumbent's mean when the round began, at `center`.
    center_score: Option<f64>,
    low: Vec<f64>,
    high: Vec<f64>,
    runs: Vec<Vec<bool>>,
    /// Per run, what the effects read: its confirming take when it had one (the take the noise rule
    /// trusts, so a lucky first take does not tilt an effect), else its own take.
    values: Vec<Option<f64>>,
    /// Runs proposed so far; the last batch is `sent..played`.
    sent: usize,
    played: usize,
}

impl Design {
    fn point(&self, run: usize) -> Vec<f64> {
        self.runs[run].iter().enumerate().map(|(j, &h)| if h { self.high[j] } else { self.low[j] }).collect()
    }

    /// The step along the effects that clear the noise: each such knob moves against its effect, in
    /// proportion to it per half width, the largest by one half width. With it, how far along that
    /// step a quadratic puts the lowest point, from the curvature the design shows against its
    /// centre (`center_score`, the incumbent's mean as the round began): the mean of a two-level
    /// design over its centre is the sum of the knobs' curvatures, here shared evenly. `None` when
    /// no effect clears; 1 when the curvature is unknown or not upward.
    fn step(&self, effects: &[Option<(f64, bool)>], half: &[f64], center_score: Option<f64>) -> Option<(Vec<f64>, f64)> {
        let per_half: Vec<f64> = effects
            .iter()
            .enumerate()
            .map(|(j, e)| match e {
                Some((e, true)) if self.high[j] > self.low[j] => e * half[j] / (self.high[j] - self.low[j]),
                _ => 0.0,
            })
            .collect();
        let top = per_half.iter().fold(0.0f64, |a, g| a.max(g.abs()));
        if top <= 0.0 {
            return None;
        }
        // A level a range end moved in leaves a slope in the design's mean over its centre, so the
        // curvature is read only when each knob's levels sit evenly about the centre (a step apart
        // at most, from the 7-bit grid). Runs with no score leave the mean unbalanced too.
        let even = (0..per_half.len()).all(|j| ((self.high[j] - self.center[j]) - (self.center[j] - self.low[j])).abs() <= 1.001 / 127.0);
        let scored: Vec<f64> = self.values.iter().flatten().copied().collect();
        let curvature = match (mean(&scored), center_score) {
            (Some(d), Some(c)) if even && scored.len() == self.values.len() => (d - c) / per_half.len() as f64,
            _ => 0.0,
        };
        let along = if curvature > 0.0 { top / (2.0 * curvature) } else { 1.0 };
        Some((per_half.iter().zip(half).map(|(g, h)| -h * g / top).collect(), along))
    }
}

/// Where a screen's round stands.
enum Round {
    /// The next call builds a design around the incumbent.
    Start,
    Design(Design),
    /// Steps from the design's centre: centre + m * step, m doubling while each is accepted, and
    /// half the first m once when the first is not (`halved`). A step on the incumbent or on a run
    /// already played (`seen`, by CC values) is passed over to the next m; a step that the range
    /// ends clamp onto the last one (`prev`) ends the path. `best`: the largest m accepted, 0 for
    /// none. `cleared`: which knobs' effects cleared the noise in the design.
    Path { center: Vec<f64>, step: Vec<f64>, m: f64, best: f64, halved: bool, seen: Vec<Vec<u8>>, prev: Option<Vec<u8>>, cleared: Vec<bool> },
}

/// A screen: every knob moves at once to one of two levels either side of the incumbent, over a
/// two-level design ([`two_level_runs`]), and the knobs' effects, read from all the runs together,
/// set the next step. Where one knob at a time judges each knob on single takes, the screen judges
/// each on half the design's runs against the other half, and it moves knobs that only pay off
/// together (a diagonal valley) together. Its take count on the synth is not yet measured.
///
/// - A round plays the design around the incumbent in batches of at most [`MAX_BATCH`]. Every run
///   is a candidate under the noise rule, so a run that wins is kept only on its confirming take.
/// - A run accepted before the design ends makes it the incumbent, and the rest of the design is
///   still played where it was built, around the old one, each run judged against the new one:
///   the effects need the runs where the design placed them.
/// - Once the design is played, the knobs whose effect clears the noise ([`effects`]) step against
///   their effects from the design's centre, the largest by one half width ([`Design::step`]). The
///   path tries m times that step, m doubling while each is accepted, and half the first m once
///   when the first is not. m starts at 1, or further, up to 4, where a quadratic through the
///   design and its centre puts the lowest point.
/// - At the round's end the half widths follow the path: when the round kept a candidate, a knob
///   whose effect cleared the noise takes m/2 times its half width, m the largest multiple of the
///   step accepted on the path (1/2 when none was), never over its first half width. Every other
///   knob, and every knob when the round kept none, halves, down to one 7-bit step. A round at one
///   7-bit step that kept none ends the search.
/// - A round starts only when the takes left (the limit, the governor and the time) hold its runs
///   and one of them settled ([`TAKES_TO_SETTLE`]). When they cannot, the search goes on one knob
///   at a time ([`CoordinateDescent`]) from the incumbent at the screen's half widths, and the
///   strategy's name says so. The reason is logged and kept ([`Screen::fell_back`]); it joins the
///   stop reason when one knob at a time ends the search itself, not when a limit does.
pub struct Screen {
    space: Space,
    /// Half the distance between each knob's two levels, never under one 7-bit step nor over the
    /// first (`widest`).
    half: Vec<f64>,
    widest: Vec<f64>,
    round: Round,
    /// A candidate was accepted in this round.
    gained: bool,
    converged: bool,
    /// One knob at a time once the takes left could not hold a round, and why.
    fallback: Option<(CoordinateDescent, String)>,
}

impl Screen {
    pub fn new(space: &Space) -> Self {
        let half: Vec<f64> = space.params.iter().map(|p| (0.25 * (p.high - p.low)).max(p.step())).collect();
        Screen { space: space.clone(), widest: half.clone(), half, round: Round::Start, gained: false, converged: false, fallback: None }
    }

    /// Set the half widths for the next round: a knob whose effect cleared the noise (`cleared`)
    /// takes `best` / 2 times its own when the round kept a candidate, `best` being the largest
    /// path step accepted (a half when none was); every other knob halves. With none kept at one
    /// 7-bit step, converged.
    fn end_round(&mut self, cleared: &[bool], best: f64) {
        let floor = |(h, p): (&f64, &Param)| *h <= p.step() * 1.001;
        if !self.gained && self.half.iter().zip(&self.space.params).all(floor) {
            self.converged = true;
        }
        let along = if best > 0.0 { best / 2.0 } else { 0.5 };
        for (((h, p), widest), c) in self.half.iter_mut().zip(&self.space.params).zip(&self.widest).zip(cleared) {
            let scale = if self.gained && *c { along } else { 0.5 };
            // `widest` is at least one step by construction, so the range is never empty.
            *h = (*h * scale).clamp(p.step(), *widest);
        }
        self.gained = false;
        self.round = Round::Start;
    }

    /// Why the search went on one knob at a time, once it has.
    pub fn fell_back(&self) -> Option<&str> {
        self.fallback.as_ref().map(|(_, why)| why.as_str())
    }

    /// The takes a round needs: its runs, and one of them confirmed and settled.
    fn round_takes(&self) -> usize {
        two_level_runs(self.space.params.len()).len() + TAKES_TO_SETTLE
    }
}

impl Strategy for Screen {
    fn name(&self) -> &'static str {
        if self.fallback.is_some() { "screen, then coordinate_descent" } else { "screen" }
    }

    fn next<'a>(&'a mut self, view: &'a View) -> Proposing<'a> {
        Box::pin(async move {
            loop {
                if let Some((cd, why)) = &mut self.fallback {
                    return match cd.next(view).await {
                        Next::Done(done) => Next::Done(format!("{done}; one knob at a time after the screen, since {why}")),
                        batch => batch,
                    };
                }
                if self.converged {
                    return Next::Done(
                        "converged: no run of a screen at one 7-bit step, nor a step along its effects, beat the incumbent by \
                         more than the noise"
                            .into(),
                    );
                }
                match &mut self.round {
                    Round::Start => {
                        let need = self.round_takes();
                        if view.takes_left < need {
                            let why = format!(
                                "the takes left ({}) could not hold a screen's {} runs and one of them settled ({need})",
                                view.takes_left,
                                need - TAKES_TO_SETTLE
                            );
                            tracing::info!("search: {why}; going on one knob at a time");
                            let mut cd = CoordinateDescent::new(&self.space);
                            cd.steps.clone_from(&self.half);
                            self.fallback = Some((cd, why));
                            continue;
                        }
                        let runs = two_level_runs(self.space.params.len());
                        let (low, high) = self
                            .space
                            .params
                            .iter()
                            .zip(&view.incumbent)
                            .zip(&self.half)
                            .map(|((p, c), h)| (p.quantize(c - h), p.quantize(c + h)))
                            .unzip();
                        let n = runs.len();
                        self.round = Round::Design(Design {
                            center: view.incumbent.clone(),
                            center_score: view.incumbent_mean,
                            low,
                            high,
                            runs,
                            values: vec![None; n],
                            sent: 0,
                            played: 0,
                        });
                    }
                    Round::Design(d) if d.played < d.runs.len() => {
                        d.sent = d.played;
                        d.played = (d.played + MAX_BATCH).min(d.runs.len());
                        return Next::Batch((d.sent..d.played).map(|i| d.point(i)).collect());
                    }
                    // Every run was proposed and told: told() has moved the round on.
                    Round::Design(d) => {
                        let none = vec![false; d.runs.first().map_or(0, Vec::len)];
                        self.end_round(&none, 0.0);
                    }
                    Round::Path { center, step, m, best, halved, seen, prev, cleared } => {
                        let x: Vec<f64> = center.iter().zip(step.iter()).map(|(c, s)| c + *m * s).collect();
                        let x = self.space.quantize(&x);
                        let ccs = self.space.ccs(&x);
                        let played = ccs == self.space.ccs(&view.incumbent) || seen.contains(&ccs);
                        if prev.as_ref() == Some(&ccs) || (played && *halved) {
                            let (cleared, best) = (cleared.clone(), *best);
                            self.end_round(&cleared, best);
                            continue;
                        }
                        *prev = Some(ccs.clone());
                        if played {
                            *m *= 2.0;
                            continue;
                        }
                        seen.push(ccs);
                        return Next::Batch(vec![x]);
                    }
                }
            }
        })
    }

    fn told(&mut self, outcomes: &[Outcome], view: &View) {
        if let Some((cd, _)) = &mut self.fallback {
            cd.told(outcomes, view);
            return;
        }
        let accepted = outcomes.iter().any(|o| o.verdict == Verdict::Accepted);
        self.gained |= accepted;
        match &mut self.round {
            Round::Design(d) => {
                for (i, o) in (d.sent..d.played).zip(outcomes) {
                    d.values[i] = o.confirm_score.or(o.score);
                }
                if d.played < d.runs.len() {
                    return;
                }
                let fx = effects(&d.runs, &d.values, view.noise);
                let cleared: Vec<bool> = fx.iter().map(|e| e.is_some_and(|(_, c)| c)).collect();
                match d.step(&fx, &self.half, d.center_score) {
                    Some((step, along)) => {
                        let seen = (0..d.runs.len()).map(|i| self.space.ccs(&d.point(i))).collect();
                        // The curvature lengthens the first step, never shortens it: a diagonal
                        // valley's steep walls share out a curvature far too high for the way along it.
                        let m = along.clamp(1.0, 4.0);
                        self.round = Round::Path { center: d.center.clone(), step, m, best: 0.0, halved: false, seen, prev: None, cleared };
                    }
                    None => self.end_round(&cleared, 0.0),
                }
            }
            Round::Path { m, best, halved, cleared, .. } => {
                if accepted {
                    *best = *m;
                }
                if accepted && !*halved {
                    *m *= 2.0;
                } else if !accepted && *best == 0.0 && !*halved {
                    // The first step overshot or found nothing: try half of it once.
                    *halved = true;
                    *m *= 0.5;
                } else {
                    let (cleared, best) = (cleared.clone(), *best);
                    self.end_round(&cleared, best);
                }
            }
            Round::Start => {}
        }
    }
}

/// A batch an agent sent through search_propose: name -> knob value per candidate.
pub struct Proposal {
    pub candidates: Vec<BTreeMap<String, f64>>,
    /// End the search after this batch.
    pub finish: bool,
    pub reply: oneshot::Sender<Result<Value, String>>,
}

/// Candidates come from an agent, in batches of at most [`MAX_BATCH`]. The search ends when
/// the agent says finish, when no batch comes for `idle`, or at a limit.
pub struct AgentStrategy {
    space: Space,
    rx: mpsc::Receiver<Proposal>,
    idle: Duration,
    pending: Option<oneshot::Sender<Result<Value, String>>>,
    finish_after: bool,
}

impl AgentStrategy {
    pub fn new(space: &Space, rx: mpsc::Receiver<Proposal>, idle: Duration) -> Self {
        AgentStrategy { space: space.clone(), rx, idle, pending: None, finish_after: false }
    }
}

impl Strategy for AgentStrategy {
    fn name(&self) -> &'static str {
        "agent"
    }

    fn next<'a>(&'a mut self, view: &'a View) -> Proposing<'a> {
        Box::pin(async move {
            if self.finish_after {
                return Next::Done("the agent finished the search".into());
            }
            loop {
                let wait = self.idle.min(view.time_left);
                let p = match tokio::time::timeout(wait, self.rx.recv()).await {
                    Err(_) if wait < self.idle => return Next::Done("time limit while waiting for the agent's next batch".into()),
                    Err(_) => return Next::Done(format!("no batch from the agent for {} s", self.idle.as_secs())),
                    Ok(None) => return Next::Done("the proposal channel closed".into()),
                    Ok(Some(p)) => p,
                };
                if p.candidates.len() > MAX_BATCH {
                    let _ = p.reply.send(Err(format!("{} candidates; at most {MAX_BATCH} a batch. Nothing was played.", p.candidates.len())));
                    continue;
                }
                if p.candidates.is_empty() {
                    if p.finish {
                        let _ = p.reply.send(Ok(json!({ "results": [], "search": view.summary, "finished": true })));
                        return Next::Done("the agent finished the search".into());
                    }
                    let _ = p.reply.send(Err("candidates is empty; send 1 to 8, or finish true to end the search".into()));
                    continue;
                }
                let points: Result<Vec<Vec<f64>>, String> =
                    p.candidates.iter().enumerate().map(|(i, c)| self.space.from_named(c, &view.incumbent).map_err(|e| format!("candidate {}: {e}", i + 1))).collect();
                match points {
                    Err(e) => {
                        let _ = p.reply.send(Err(format!("{e}. Nothing was played.")));
                    }
                    Ok(points) => {
                        self.pending = Some(p.reply);
                        self.finish_after = p.finish;
                        return Next::Batch(points);
                    }
                }
            }
        })
    }

    fn told(&mut self, outcomes: &[Outcome], view: &View) {
        let results: Vec<Value> = outcomes
            .iter()
            .map(|o| {
                json!({
                    "knobs": self.space.named(&o.knobs),
                    "physical": self.space.physical(&o.knobs),
                    "score": o.score.map(|s| round(s, 3)),
                    "confirm_score": o.confirm_score.map(|s| round(s, 3)),
                    "verdict": o.verdict,
                })
            })
            .collect();
        if let Some(reply) = self.pending.take() {
            let _ = reply.send(Ok(json!({ "results": results, "search": view.summary, "finished": view.stopped || self.finish_after })));
        }
    }

    fn closed(&mut self, view: &View) {
        if let Some(reply) = self.pending.take() {
            let _ = reply.send(Ok(json!({ "results": [], "search": view.summary, "finished": true })));
        }
        self.rx.close();
    }
}

/// Why a near miss is not the best, from the last verdict it got.
fn not_kept(verdict: Option<Verdict>) -> &'static str {
    match verdict {
        Some(Verdict::Seed) => "it is the seed, which an accepted candidate beat on its own take and a confirming take",
        Some(Verdict::Accepted) => "it was accepted, then a later candidate beat it on its own take and a confirming take",
        Some(Verdict::RejectedOnConfirm) => "its own take beat the incumbent of its time, and its confirming take did not",
        Some(Verdict::NotBetter) => "its take did not beat the incumbent of its time by more than the noise",
        _ => "it has scored takes but no verdict",
    }
}

/// Run `strategy` on `search` until either stops. Returns the stop reason.
pub async fn run<O: Objective, S: Strategy + ?Sized>(search: &mut Search<O>, strategy: &mut S) -> String {
    if search.measure_seed().await {
        loop {
            let view = search.view();
            match strategy.next(&view).await {
                Next::Done(why) => {
                    search.settle().await;
                    search.ended_by_strategy = search.stop.is_none();
                    search.stop(why);
                    break;
                }
                Next::Batch(batch) => {
                    let mut outcomes = Vec::with_capacity(batch.len());
                    for x in &batch {
                        outcomes.push(search.try_candidate(x).await);
                    }
                    strategy.told(&outcomes, &search.view());
                    if search.stop_reason().is_some() {
                        search.settle().await;
                        break;
                    }
                }
            }
        }
    }
    strategy.closed(&search.view());
    search.stop_reason().unwrap_or("stopped").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    /// Time that moves only when a fake take says so.
    #[derive(Default)]
    struct FakeClock(AtomicU64);

    impl Clock for FakeClock {
        fn elapsed(&self) -> Duration {
            Duration::from_millis(self.0.load(Ordering::SeqCst))
        }
    }

    /// xorshift64, so every run draws the same noise.
    struct Rng(u64);

    impl Rng {
        fn uniform(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            ((self.0 >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }

        /// Box-Muller.
        fn gauss(&mut self) -> f64 {
            let (u, v) = (self.uniform(), self.uniform());
            (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
        }
    }

    /// A smooth bowl around `target` plus Gaussian noise, read at the 7-bit value of each knob,
    /// as the synth would hear it. A point in `lucky` scores -100 on its first take only. The
    /// takes numbered in `unusable` (from 0, counting every call) cannot be scored. `resolution`
    /// is the noise floor it declares; `governor` is a budget of takes that every call spends.
    /// `drift` is added to every score once per call before it, as a unit warming up drifts.
    /// `valley` (across, along) replaces the first two knobs' terms with a diagonal valley:
    /// across * (d0 - d1)^2 + along * (d0 + d1)^2, d being a knob's distance from its target, so
    /// the two pay off only when they move together.
    struct Fake {
        target: Vec<f64>,
        sd: f64,
        rng: Rng,
        clock: Arc<FakeClock>,
        take_ms: u64,
        calls: Arc<AtomicUsize>,
        lucky: Option<(Vec<u8>, bool)>,
        unusable: Vec<usize>,
        resolution: f64,
        governor: Option<usize>,
        drift: f64,
        valley: Option<(f64, f64)>,
    }

    fn fake(target: &[f64], sd: f64, seed: u64) -> Fake {
        Fake {
            target: target.to_vec(),
            sd,
            rng: Rng(seed),
            clock: Arc::new(FakeClock::default()),
            take_ms: 2000,
            calls: Arc::new(AtomicUsize::new(0)),
            lucky: None,
            unusable: Vec::new(),
            resolution: 0.0,
            governor: None,
            drift: 0.0,
            valley: None,
        }
    }

    impl Fake {
        /// The score with no noise, read at the 7-bit value of each knob.
        fn truth(&self, knobs: &[f64]) -> f64 {
            let seven_bit = |v: f64| f64::from(unit_to_cc(v as f32)) / 127.0;
            let d: Vec<f64> = knobs.iter().zip(&self.target).map(|(x, t)| seven_bit(*x) - t).collect();
            match (self.valley, d.as_slice()) {
                (Some((across, along)), [d0, d1, rest @ ..]) => {
                    across * (d0 - d1).powi(2) + along * (d0 + d1).powi(2) + rest.iter().map(|d| 10.0 * d.powi(2)).sum::<f64>()
                }
                _ => d.iter().map(|d| 10.0 * d.powi(2)).sum(),
            }
        }
    }

    fn ccs(x: &[f64]) -> Vec<u8> {
        x.iter().map(|v| unit_to_cc(*v as f32)).collect()
    }

    impl Objective for Fake {
        fn describe(&self) -> Value {
            json!({"fake": "bowl"})
        }

        fn take_time(&self) -> Duration {
            Duration::from_millis(self.take_ms)
        }

        fn resolution(&self) -> f64 {
            self.resolution
        }

        fn takes_left(&self) -> Option<usize> {
            self.governor
        }

        fn measure<'a>(&'a mut self, _patch: &'a PartialSemanticPatch, knobs: &'a [f64]) -> Measuring<'a> {
            Box::pin(async move {
                if let Some(g) = &mut self.governor {
                    if *g == 0 {
                        return Err("the governor allows no more takes".into());
                    }
                    *g -= 1;
                }
                let call = self.calls.fetch_add(1, Ordering::SeqCst);
                self.clock.0.fetch_add(self.take_ms, Ordering::SeqCst);
                if self.unusable.contains(&call) {
                    return Ok(Measurement { score: None, detail: json!({"unusable": true}), ..Default::default() });
                }
                if let Some((at, used)) = &mut self.lucky
                    && !*used
                    && *at == ccs(knobs)
                {
                    *used = true;
                    return Ok(Measurement { score: Some(-100.0), detail: json!({"lucky": true}), ..Default::default() });
                }
                let bowl = self.truth(knobs);
                let drift = self.drift * call as f64;
                Ok(Measurement { score: Some(bowl + drift + self.sd * self.rng.gauss()), detail: json!({}), ..Default::default() })
            })
        }
    }

    fn space(names: &[&str]) -> Space {
        Space::new(names.iter().map(|n| Param::parse(n, None).unwrap()).collect(), curves::CUTOFF_KEY, &SemanticPatch::default()).unwrap()
    }

    fn limits(takes: u32) -> Limits {
        Limits::new(Some(takes), Some(10.0), None).unwrap()
    }

    /// A shared buffer the trial log writes into.
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);

    impl Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buf {
        fn lines(&self) -> Vec<Value> {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        }
    }

    const KNOBS: [&str; 3] = ["panel_1.cutoff", "panel_1.reso_1", "mixer.ch1_volume"];

    #[tokio::test]
    async fn coordinate_descent_improves_a_noisy_seven_bit_objective() {
        let target = [0.62, 0.35, 0.8];
        let f = fake(&target, 0.05, 0x5eed);
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let log = Buf::default();
        let mut search = Search::new(sp.clone(), f, limits(120), clock, &[0.2, 0.7, 0.4]).with_log(Box::new(log.clone()));
        let mut cd = CoordinateDescent::new(&sp);
        let why = run(&mut search, &mut cd).await;
        let r = search.report();
        assert!(r["improved"] == true, "{why}: {r:#}");
        let (seed, best, noise) = (r["seed"]["score"].as_f64().unwrap(), r["best"]["score"].as_f64().unwrap(), r["noise"]["value"].as_f64().unwrap());
        assert!(seed - best > noise, "{seed} -> {best}, noise {noise}");
        assert!(best < 0.3, "the bowl's floor is 0: {r:#}");
        for (i, t) in target.iter().enumerate() {
            let got = search.incumbent()[i];
            assert!((got - t).abs() < 0.12, "{} at {got}, target {t}: {r:#}", KNOBS[i]);
        }
        assert!(search.takes() <= 120);
        assert_eq!(r["near_misses"].as_array().unwrap().len(), 2, "{r:#}");
        let lines = log.lines();
        assert_eq!(lines.len(), search.takes(), "one JSON line per take");
        assert!(lines.iter().take(SEED_TAKES).all(|l| l["kind"] == "seed"));
        assert!(lines.iter().any(|l| l["kind"] == "remeasure"), "the incumbent is measured again");
    }

    /// The incumbent is measured again before more than `remeasure_every` other takes pass.
    #[tokio::test]
    async fn the_incumbent_is_remeasured_within_the_interval() {
        let f = fake(&[0.62, 0.35, 0.8], 0.05, 7);
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let log = Buf::default();
        let lim = Limits::new(Some(100), None, Some(10)).unwrap();
        let mut search = Search::new(sp.clone(), f, lim, clock, &[0.2, 0.7, 0.4]).with_log(Box::new(log.clone()));
        run(&mut search, &mut CoordinateDescent::new(&sp)).await;
        let mut since = 0;
        for l in log.lines().iter().skip(SEED_TAKES) {
            if l["kind"] == "remeasure" {
                since = 0;
            } else {
                since += 1;
                // A candidate and its confirming take may run one past the interval.
                assert!(since <= 11, "{since} takes without a remeasure");
            }
        }
    }

    /// Once a candidate has replaced the seed, the seed is taken again at each scheduled
    /// re-measure, right after the incumbent, so its takes span the run. The objective drifts
    /// 0.004 a take over take-to-take noise of 0.02: the seed's four first takes, back to back,
    /// see the noise and little drift, and its takes across the run see the drift too, in the
    /// seed's spread (the noise) and its mean (the improvement).
    #[tokio::test]
    async fn the_seed_is_taken_across_the_run_so_its_spread_carries_the_drift() {
        let mut f = fake(&[0.62, 0.35, 0.8], 0.02, 11);
        f.drift = 0.004;
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let log = Buf::default();
        let lim = Limits::new(Some(60), None, Some(10)).unwrap();
        let mut search = Search::new(sp.clone(), f, lim, clock, &[0.2, 0.7, 0.4]).with_log(Box::new(log.clone()));
        run(&mut search, &mut CoordinateDescent::new(&sp)).await;
        let r = search.report();
        assert!(search.accepted() > 0, "{r:#}");
        let lines = log.lines();
        let first_accept = lines.iter().position(|l| l["verdict"] == "accepted").expect("an accepted candidate");
        let later: Vec<usize> = (SEED_TAKES..lines.len()).filter(|&i| lines[i]["kind"] == "seed").collect();
        assert!(!later.is_empty() && later.iter().all(|&i| i > first_accept), "seed takes after the first {SEED_TAKES}: {later:?}");
        for &i in &later {
            assert_eq!(lines[i - 1]["kind"], "remeasure", "each later seed take follows a scheduled re-measure: line {i}");
            assert_eq!(lines[i]["knobs"], lines[0]["knobs"], "the seed's own knobs: line {i}");
        }
        // The seed's takes: its own, and its re-measures while it was the incumbent.
        let of_seed = |l: &&Value| l["knobs"] == lines[0]["knobs"] && (l["kind"] == "seed" || l["kind"] == "remeasure");
        let seed: Vec<f64> = lines.iter().filter(of_seed).filter_map(|l| l["score"].as_f64()).collect();
        assert_eq!(r["seed"]["takes"].as_u64(), Some(seed.len() as u64), "{r:#}");
        let sd = |v: &[f64]| {
            let m = v.iter().sum::<f64>() / v.len() as f64;
            (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
        };
        let (first, all) = (sd(&seed[..SEED_TAKES]), sd(&seed));
        assert!(all > 2.0 * first && all > 0.04, "the seed's spread over the run {all} against its first four's {first}: {seed:?}");
    }

    /// The report's noise rule says what the code does: the floor is the objective's (a reference
    /// search's from its takes' own noise, a gesture search's the step compare_gesture reports),
    /// not the comparison's display step, and the seed is taken across the run.
    #[tokio::test]
    async fn the_noise_rule_names_the_floor_each_objective_sets_and_the_seed_schedule() {
        let f = fake(&[0.5, 0.5, 0.5], 0.05, 3);
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        let r = search.report();
        let rule = r["noise"]["rule"].as_str().unwrap();
        for said in ["the seed again at each of those scheduled takes", "for the compare_to_reference field", "floor_db", "for compare_gesture the step it reports"] {
            assert!(rule.contains(said), "the rule does not say {said:?}: {rule}");
        }
        assert!(!rule.contains("smallest step the matching comparison tool reports"), "{rule}");
    }

    /// On a flat objective every apparent win is noise: none may be reported as an improvement.
    #[tokio::test]
    async fn the_noise_rule_keeps_the_seed_on_a_flat_objective() {
        let mut moved = 0;
        let mut takes = 0;
        let mut claimed = 0;
        for seed in 1u64..=200 {
            let mut f = fake(&[0.5, 0.5, 0.5], 0.5, seed);
            f.target = vec![];
            let clock = f.clock.clone();
            let sp = space(&KNOBS);
            let mut search = Search::new(sp.clone(), f, limits(120), clock, &[0.2, 0.7, 0.4]);
            run(&mut search, &mut CoordinateDescent::new(&sp)).await;
            let r = search.report();
            moved += search.accepted();
            takes += search.takes();
            if r["improved"] == true {
                claimed += 1;
            }
        }
        // Measured on these 200 runs (8509 takes since the seed is taken across the run, 8504
        // before): no claim, and 2 runs moved the incumbent to a patch no worse than the seed. A
        // move is allowed; a claimed improvement is not.
        assert_eq!(claimed, 0, "a flat objective was reported as improved");
        assert!(moved <= 4, "{moved} moves in 200 runs of {takes} takes");
    }

    /// One lucky take puts a candidate far ahead. The confirming take does not, so it is refused.
    #[tokio::test]
    async fn a_single_lucky_take_is_refused_on_its_confirming_take() {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        // Worse than the seed on the bowl: 1.63 against 1.40.
        let candidate = [0.2, 0.75, 0.4];
        f.lucky = Some((ccs(&candidate), false));
        let calls = f.calls.clone();
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let mut search = Search::new(sp.clone(), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        let before = search.incumbent_mean().unwrap();
        let o = search.try_candidate(&candidate).await;
        assert_eq!((o.verdict, o.score), (Verdict::RejectedOnConfirm, Some(-100.0)), "{o:?}");
        assert!(o.confirm_score.unwrap() > before - search.noise().unwrap());
        assert!(sp.same(search.incumbent(), &[0.2, 0.7, 0.4]), "the seed stays");
        assert_eq!(calls.load(Ordering::SeqCst), SEED_TAKES + 3, "its take, the incumbent again, its confirming take");
        // A real win is confirmed: the bowl's centre.
        let o = search.try_candidate(&[0.5, 0.5, 0.5]).await;
        assert_eq!(o.verdict, Verdict::Accepted, "{o:?}");
    }

    /// A refused candidate whose mean still beats the best by more than the noise is reported
    /// ahead of the best, not within the noise of it, and the report says to measure both again.
    /// The 2026-12-10 pwm search on the synth reported such a near miss (mean 1.296 against the
    /// best's 1.419, noise 0.1) as within_noise, and the reading called it as good as the best.
    #[tokio::test]
    async fn a_near_miss_ahead_of_the_best_is_flagged_not_within_the_noise() {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        let candidate = [0.2, 0.75, 0.4];
        f.lucky = Some((ccs(&candidate), false));
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        assert_eq!(search.try_candidate(&candidate).await.verdict, Verdict::RejectedOnConfirm);
        let r = search.report();
        let miss = &r["near_misses"][0];
        let (behind, noise) = (miss["behind_best"].as_f64().unwrap(), r["noise"]["value"].as_f64().unwrap());
        assert!(behind < -noise, "the lucky take puts its mean ahead: {r:#}");
        assert_eq!((miss["within_noise"].clone(), miss["ahead_of_best"].clone()), (json!(false), json!(true)), "{r:#}");
        assert!(r["near_miss_ahead"].as_str().unwrap().contains("measure both again"), "{r:#}");
        // The text names why it was not kept and why it was not measured again, not a fixed guess.
        let text = r["near_miss_ahead"].as_str().unwrap().to_string();
        assert!(text.contains("its confirming take did not"), "{text}");
        assert!(text.contains("had not ended"), "{text}");
        search.stop("stopped by PANIC");
        let text = search.report()["near_miss_ahead"].as_str().unwrap().to_string();
        assert!(text.contains("was stopped (stopped by PANIC)") && !text.contains("used its takes"), "{text}");
    }

    /// The same near miss when the take limit ends the search: the text says it ran out of takes.
    #[tokio::test]
    async fn a_near_miss_ahead_names_the_take_limit_when_that_ended_the_search() {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        let candidate = [0.2, 0.75, 0.4];
        f.lucky = Some((ccs(&candidate), false));
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(11), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        assert_eq!(search.try_candidate(&candidate).await.verdict, Verdict::RejectedOnConfirm);
        assert_eq!(search.try_candidate(&[0.5, 0.5, 0.5]).await.verdict, Verdict::NotMeasured);
        let r = search.report();
        let text = r["near_miss_ahead"].as_str().unwrap_or_default();
        assert!(text.contains("ran out of takes or time (take limit"), "{r:#}");
    }

    /// A search whose new incumbent's fresh take could not be scored: takes 0 to 3 are the seed,
    /// 4 the candidate, 5 the seed again, 6 the confirming take and 7 the fresh take.
    async fn accepted_with_an_unusable_fresh_take(unusable: Vec<usize>) -> (Search<Fake>, Buf) {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        f.unusable = unusable;
        let clock = f.clock.clone();
        let log = Buf::default();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.0, 1.0, 0.0]).with_log(Box::new(log.clone()));
        assert!(search.measure_seed().await);
        // Halfway to the bowl's centre, far ahead of the seed and far behind the centre.
        let o = search.try_candidate(&[0.25, 0.75, 0.25]).await;
        assert_eq!(o.verdict, Verdict::Accepted, "{o:?}");
        assert_eq!(search.incumbent_mean(), None, "the fresh take was unusable");
        (search, log)
    }

    /// No candidate is judged against an incumbent with no scored take: it is measured first.
    #[tokio::test]
    async fn an_incumbent_with_no_scored_take_is_measured_before_the_next_candidate() {
        let (mut search, log) = accepted_with_an_unusable_fresh_take(vec![7]).await;
        let o = search.try_candidate(&[0.5, 0.5, 0.5]).await;
        assert_eq!(o.verdict, Verdict::Accepted, "the bowl's centre beats the halfway point: {o:?}");
        let next = &log.lines()[SEED_TAKES + 4];
        assert_eq!((&next["kind"], &next["verdict"]), (&json!("remeasure"), &json!("remeasure")), "{next}");

        // When the incumbent cannot be scored at all, the search stops on unusable takes and the
        // candidate is not measured, rather than called not better.
        let (mut search, _) = accepted_with_an_unusable_fresh_take(vec![7, 8, 9]).await;
        let o = search.try_candidate(&[0.5, 0.5, 0.5]).await;
        assert_eq!(o.verdict, Verdict::NotMeasured, "{o:?}");
        assert!(search.stop_reason().unwrap().contains("could not be scored"), "{:?}", search.stop_reason());
    }

    /// A best with no scored take of its own has no known improvement over the seed.
    #[tokio::test]
    async fn the_report_gives_no_improvement_for_a_best_with_no_scored_take() {
        let (search, _) = accepted_with_an_unusable_fresh_take(vec![7]).await;
        let r = search.report();
        assert_eq!(r["best"]["score"], Value::Null, "{r:#}");
        assert_eq!(r["improvement"], Value::Null, "unknown, not 0: {r:#}");
        assert_eq!(r["improved"], false);
        assert!(r["reading"].as_str().unwrap().contains("no scored take"), "{r:#}");
    }

    #[tokio::test]
    async fn the_take_limit_stops_the_search_at_the_limit() {
        let f = fake(&[0.62, 0.35, 0.8], 0.05, 11);
        let calls = f.calls.clone();
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let mut search = Search::new(sp.clone(), f, limits(20), clock, &[0.2, 0.7, 0.4]);
        let why = run(&mut search, &mut CoordinateDescent::new(&sp)).await;
        assert!(why.starts_with("take limit"), "{why}");
        // It stops before a candidate the takes left cannot confirm and settle, never past 20.
        let used = calls.load(Ordering::SeqCst);
        assert!((20 - TAKES_TO_SETTLE..=20).contains(&used), "{used} takes");
        assert_eq!(search.report()["takes_used"], used);
    }

    /// A take limit right after an accept: the best still gets its second take, and the report
    /// counts both. Takes 0 to 3 are the seed, 4 the candidate, 5 the seed again, 6 the
    /// confirming take and 7 the fresh take; at 9 takes the old search played one more candidate
    /// and stopped with the best on one take.
    #[tokio::test]
    async fn a_take_limit_stop_still_settles_the_best() {
        let f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        let calls = f.calls.clone();
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let mut search = Search::new(sp.clone(), f, limits(9), clock, &[0.0, 1.0, 0.0]);
        let mut agent_like = Fixed(vec![vec![0.25, 0.75, 0.25], vec![0.5, 0.5, 0.5]]);
        let why = run(&mut search, &mut agent_like).await;
        let r = search.report();
        assert!(why.starts_with("take limit"), "{why}: {r:#}");
        assert_eq!(r["accepted"], 1, "{r:#}");
        assert_eq!(r["best"]["takes"], 2, "the best is settled on two takes of its own: {r:#}");
        assert_eq!(calls.load(Ordering::SeqCst), 9);
        assert_eq!(r["improved"], true, "{r:#}");
    }

    /// The lowest max_takes accepted leaves room after the seed for one candidate settled, and a
    /// search at it tries one. The range once started at 6, where the seed's 4 takes left too
    /// few for any candidate and the search stopped on the take limit having tried none.
    #[tokio::test]
    async fn the_lowest_take_limit_leaves_room_for_a_candidate() {
        let lowest = (1..=MAX_TAKES as u32).find(|&n| Limits::new(Some(n), None, None).is_ok()).unwrap();
        assert_eq!(lowest as usize, SEED_TAKES + TAKES_TO_SETTLE);
        assert!(Limits::new(Some(lowest - 1), None, None).unwrap_err().contains("a candidate needs"));
        let f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        let calls = f.calls.clone();
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(lowest), clock, &[0.0, 1.0, 0.0]);
        let mut agent_like = Fixed(vec![vec![0.25, 0.75, 0.25]]);
        run(&mut search, &mut agent_like).await;
        assert!(calls.load(Ordering::SeqCst) > SEED_TAKES, "a candidate was tried: {:#}", search.report());
    }

    /// The governor's room stops a search the same way, before a candidate it cannot finish.
    #[tokio::test]
    async fn the_governor_room_stops_before_a_candidate_and_still_settles_the_best() {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 9);
        f.governor = Some(9);
        let calls = f.calls.clone();
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let mut search = Search::new(sp.clone(), f, limits(60), clock, &[0.0, 1.0, 0.0]);
        let mut agent_like = Fixed(vec![vec![0.25, 0.75, 0.25], vec![0.5, 0.5, 0.5]]);
        let why = run(&mut search, &mut agent_like).await;
        let r = search.report();
        assert!(why.starts_with("governor: its budget has room for 1"), "{why}: {r:#}");
        assert_eq!(r["best"]["takes"], 2, "{r:#}");
        assert_eq!(calls.load(Ordering::SeqCst), 9);
    }

    /// Plays its candidates one batch each, in order, then is done.
    struct Fixed(Vec<Vec<f64>>);

    impl Strategy for Fixed {
        fn name(&self) -> &'static str {
            "fixed"
        }
        fn next<'a>(&'a mut self, _view: &'a View) -> Proposing<'a> {
            Box::pin(async move {
                if self.0.is_empty() {
                    Next::Done("no more candidates".into())
                } else {
                    Next::Batch(vec![self.0.remove(0)])
                }
            })
        }
        fn told(&mut self, _outcomes: &[Outcome], _view: &View) {}
    }

    #[tokio::test]
    async fn the_time_limit_starts_no_take_it_cannot_finish() {
        let mut f = fake(&[0.62, 0.35, 0.8], 0.05, 12);
        f.take_ms = 45_000;
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let mut search = Search::new(sp.clone(), f, limits(120), clock.clone(), &[0.2, 0.7, 0.4]);
        let why = run(&mut search, &mut CoordinateDescent::new(&sp)).await;
        assert!(why.starts_with("time limit"), "{why}");
        // 13 takes of 45 s fit in 600 s; a 14th would end at 630 s.
        assert_eq!(search.takes(), 13);
        assert!(clock.elapsed() <= MAX_TIME, "{:?}", clock.elapsed());
    }

    #[test]
    fn the_space_refuses_what_a_continuous_search_cannot_move() {
        let nine: Vec<Param> = ["cutoff", "peak", "expand", "em_attack", "em_decay", "em_release", "reso_1", "reso_2", "reso_3"]
            .iter()
            .map(|f| Param::parse(&format!("panel_1.{f}"), None).unwrap())
            .collect();
        let new = |params: Vec<Param>| Space::new(params, curves::CUTOFF_KEY, &SemanticPatch::default());
        assert!(new(nine.clone()).unwrap_err().contains("at most 8"));
        assert!(new(nine[..8].to_vec()).is_ok());
        for (name, why) in [
            ("panel_1.sg_mod_on", "switch or a selector"),
            ("panel_2.sg_waveform", "switch or a selector"),
            ("mixer.ch1_on", "switch or a selector"),
            ("panel_1.coarse_semitones", "moves the pitch"),
            ("all_panels.temperament_cents", "moves the pitch"),
            ("panel_1.fine_cents", "moves the pitch"),
            ("panel_4.cutoff", "scope.field"),
            ("cutoff", "scope.field"),
            ("panel_1.nope", "the continuous ones are"),
            ("mixer.cutoff", "no field"),
        ] {
            let e = Param::parse(name, None).unwrap_err();
            assert!(e.contains(why), "{name}: {e}");
        }
        assert!(Param::parse("panel_1.cutoff", Some([0.5, 0.4])).is_err());
        assert!(Param::parse("panel_1.cutoff", Some([0.5, 0.504])).unwrap_err().contains("fewer than two"));
        assert!(Param::parse("panel_1.kbd_filter_balance", Some([-1.0, 1.0])).is_ok());
        assert!(Param::parse("panel_1.cutoff", Some([0.0, 1.5])).is_err());
        let dup = vec![Param::parse("all_panels.cutoff", None).unwrap(), Param::parse("panel_2.cutoff", None).unwrap()];
        assert!(new(dup).unwrap_err().contains("both set cutoff"));
        assert!(new(vec![]).is_err());
    }

    #[test]
    fn the_limits_refuse_more_than_the_caps() {
        assert!(Limits::new(Some(121), None, None).unwrap_err().contains("120"));
        assert!(Limits::new(Some(120), Some(10.0), Some(20)).is_ok());
        assert!(Limits::new(None, Some(10.5), None).unwrap_err().contains("max_minutes"));
        assert!(Limits::new(None, Some(0.0), None).is_err());
        assert!(Limits::new(None, None, Some(9)).unwrap_err().contains("remeasure_every"));
        assert!(Limits::new(None, None, Some(21)).is_err());
        let d = Limits::new(None, None, None).unwrap();
        assert_eq!((d.max_takes, d.max_time, d.remeasure_every), (DEFAULT_MAX_TAKES, MAX_TIME, DEFAULT_REMEASURE_EVERY));
    }

    #[test]
    fn knobs_sit_on_the_grid_and_physical_seeds_go_through_the_curves() {
        let p = Param::parse("panel_1.cutoff", Some([0.2, 0.6])).unwrap();
        // 0.2 rounds to CC 25, which is 0.197, under the range: the low end is CC 26.
        assert_eq!((p.cc(p.low), p.cc(p.high)), (26, 76));
        assert_eq!(p.quantize(0.0), p.low);
        assert_eq!(p.quantize(0.9), p.high);
        assert!(p.high <= 0.6 && p.low >= 0.2);
        // The cutoff curve's measured point (0.3, 1083 Hz).
        let (knob, range) = p.knob_for_physical(1083.0, curves::CUTOFF_KEY).unwrap();
        assert_eq!(unit_to_cc(knob as f32), unit_to_cc(0.3), "{knob}");
        assert_eq!(range, curves::Range::Measured);
        assert!(Param::parse("panel_1.peak", None).unwrap().knob_for_physical(100.0, curves::CUTOFF_KEY).unwrap_err().contains("no measured curve"));
        let sp = space(&["all_panels.cutoff", "panel_3.sg_mod_mg1", "mixer.ch2_volume"]);
        let patch = sp.patch(&[0.5, 0.02, 0.7]);
        assert_eq!(patch.all_panels.as_ref().unwrap().cutoff, Some(0.5));
        assert_eq!(patch.panel_3.as_ref().unwrap().sg_mod_mg1, Some(0.02));
        assert_eq!(patch.mixer.as_ref().unwrap().ch2_volume, Some(0.7));
        let mut full = SemanticPatch::default();
        full.apply(&patch);
        assert!(sp.same(&sp.read(&full), &[0.5, 0.02, 0.7]));
        assert_eq!(sp.params[1].curve(curves::CUTOFF_KEY).unwrap().what, curves::SG_MG1_DEPTH[2].what, "RIGHT's own vibrato law");
        let named: BTreeMap<String, f64> = [("mixer.ch2_volume".to_string(), 1.5)].into();
        assert!(sp.from_named(&named, &[0.5, 0.02, 0.7]).unwrap_err().contains("outside its range"));
        let named: BTreeMap<String, f64> = [("panel_1.cutoff".to_string(), 0.5)].into();
        assert!(sp.from_named(&named, &[0.5, 0.02, 0.7]).unwrap_err().contains("not a knob of this search"));
    }

    /// The cutoff's law follows the key the takes play: 3890 Hz is knob 0.3 on B5 (83), where the
    /// A3 table puts it past 0.5. A point that leaves a panel's KBD FILTER BALANCE off 0, where no
    /// table was measured, reads extrapolated there. The case here is a key other than 57, and a
    /// balance other than 0.
    #[test]
    fn a_cutoff_is_read_on_the_key_the_takes_play_at_the_balance_they_play() {
        let p = Param::parse("panel_1.cutoff", None).unwrap();
        let (b5, range) = p.knob_for_physical(3890.0, 83).unwrap();
        assert_eq!((unit_to_cc(b5 as f32), range), (unit_to_cc(0.3), curves::Range::Measured));
        let (a3, _) = p.knob_for_physical(3890.0, curves::CUTOFF_KEY).unwrap();
        assert!(a3 > 0.5, "on A3 3890 Hz needs about 0.51: {a3}");
        let mut base = SemanticPatch::default();
        base.panels[1].kbd_filter_balance = 0.5;
        let three = vec![p, Param::parse("panel_2.cutoff", None).unwrap(), Param::parse("panel_1.reso_1", None).unwrap()];
        let sp = Space::new(three, 83, &base).unwrap();
        let v = sp.physical(&[0.3, 0.3, 0.5]);
        let left = &v["panel_1.cutoff"];
        assert_eq!((left["value"].as_f64(), left["key"].as_u64(), left["range"].as_str()), (Some(3890.0), Some(83), Some("measured")), "{v:#}");
        assert_eq!(v["panel_2.cutoff"]["range"], "extrapolated", "CENTER's balance is 0.5: {v:#}");
        assert!(v["panel_1.reso_1"].get("key").is_none(), "a law the key does not move names no key: {v:#}");
        // A point that moves the balance itself is read at the balance it plays.
        let both = vec![Param::parse("panel_1.cutoff", None).unwrap(), Param::parse("panel_1.kbd_filter_balance", None).unwrap()];
        let bal = Space::new(both, 83, &SemanticPatch::default()).unwrap();
        assert_eq!(bal.physical(&[0.3, 0.0])["panel_1.cutoff"]["range"], "measured");
        assert_eq!(bal.physical(&[0.3, 0.5])["panel_1.cutoff"]["range"], "extrapolated");
        let all = Space::new(vec![Param::parse("all_panels.cutoff", None).unwrap()], 83, &base).unwrap();
        assert_eq!(all.physical(&[0.3])["all_panels.cutoff"]["range"], "extrapolated", "one of the three is off 0");
    }

    /// Each take's log line keeps the minutes since power-on: the caller's figure when the clock
    /// started, advanced by the clock to the take.
    #[tokio::test]
    async fn each_take_in_the_log_keeps_the_minutes_since_power_on() {
        let f = fake(&[0.62, 0.35, 0.8], 0.05, 21);
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let log = Buf::default();
        let mut search = Search::new(sp.clone(), f, limits(12), clock, &[0.5, 0.5, 0.5]).with_log(Box::new(log.clone())).with_minutes_on(Some(40.0));
        let mut cd = CoordinateDescent::new(&sp);
        run(&mut search, &mut cd).await;
        let takes: Vec<Value> = log.lines().into_iter().filter(|v| v["take"].is_u64()).collect();
        assert!(takes.len() >= SEED_TAKES, "{takes:#?}");
        for t in &takes {
            let (t_s, on) = (t["t_s"].as_f64().unwrap(), t["minutes_since_power_on"].as_f64());
            assert!(on.is_some_and(|m| (m - (40.0 + t_s / 60.0)).abs() < 0.01), "{t}");
        }
        let minutes = |t: &Value| t["minutes_since_power_on"].as_f64().unwrap_or_default();
        assert!(minutes(&takes[takes.len() - 1]) > minutes(&takes[0]), "{takes:#?}");
    }

    #[tokio::test]
    async fn an_agent_batch_is_measured_and_scored_and_a_bad_one_plays_nothing() {
        let f = fake(&[0.62, 0.35, 0.8], 0.05, 21);
        let calls = f.calls.clone();
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let (tx, rx) = mpsc::channel(4);
        let task = tokio::spawn({
            let sp = sp.clone();
            async move {
                let mut search = Search::new(sp.clone(), f, limits(60), clock, &[0.2, 0.7, 0.4]);
                let mut agent = AgentStrategy::new(&sp, rx, Duration::from_secs(5));
                let why = run(&mut search, &mut agent).await;
                (why, search.report())
            }
        });
        let send = |candidates: Vec<BTreeMap<String, f64>>, finish: bool| {
            let tx = tx.clone();
            async move {
                let (reply, got) = oneshot::channel();
                tx.send(Proposal { candidates, finish, reply }).await.unwrap();
                got.await.unwrap()
            }
        };
        let c = |pairs: &[(&str, f64)]| pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect::<BTreeMap<String, f64>>();
        let e = send(vec![c(&[("panel_1.cutoff", 2.0)])], false).await.unwrap_err();
        assert!(e.contains("outside its range") && e.contains("Nothing was played"), "{e}");
        let e = send(vec![c(&[]); 9], false).await.unwrap_err();
        assert!(e.contains("at most 8"), "{e}");
        let seeded = calls.load(Ordering::SeqCst);
        assert_eq!(seeded, SEED_TAKES, "the refused batches played nothing");
        let v = send(vec![c(&[("panel_1.cutoff", 0.62), ("panel_1.reso_1", 0.35)]), c(&[("panel_1.cutoff", 0.0)])], false).await.unwrap();
        let results = v["results"].as_array().unwrap();
        assert_eq!(results.len(), 2, "{v:#}");
        assert_eq!(results[0]["verdict"], "accepted", "{v:#}");
        assert_eq!(results[1]["verdict"], "not_better", "{v:#}");
        assert_eq!(v["search"]["incumbent"]["panel_1.cutoff"].as_f64().map(|x| unit_to_cc(x as f32)), Some(unit_to_cc(0.62)));
        let v = send(vec![], true).await.unwrap();
        assert_eq!(v["finished"], true);
        let (why, r) = task.await.unwrap();
        assert!(why.contains("agent finished"), "{why}");
        assert_eq!(r["improved"], true, "{r:#}");
        assert_eq!(r["accepted"], 1);
    }

    #[tokio::test]
    async fn an_idle_agent_ends_the_search() {
        let f = fake(&[0.5, 0.5, 0.5], 0.05, 22);
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let (_tx, rx) = mpsc::channel(1);
        let mut search = Search::new(sp.clone(), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        let mut agent = AgentStrategy::new(&sp, rx, Duration::from_millis(50));
        let why = run(&mut search, &mut agent).await;
        assert!(why.contains("no batch from the agent"), "{why}");
        assert_eq!(search.takes(), SEED_TAKES);
    }

    #[tokio::test]
    async fn an_objective_error_ends_the_search_at_once() {
        struct Refusing(usize);
        impl Objective for Refusing {
            fn describe(&self) -> Value {
                json!({})
            }
            fn take_time(&self) -> Duration {
                Duration::from_secs(1)
            }
            fn resolution(&self) -> f64 {
                0.0
            }
            fn measure<'a>(&'a mut self, _p: &'a PartialSemanticPatch, _k: &'a [f64]) -> Measuring<'a> {
                Box::pin(async move {
                    self.0 += 1;
                    if self.0 > SEED_TAKES + 1 {
                        Err("stopped by PANIC".to_string())
                    } else {
                        Ok(Measurement { score: Some(self.0 as f64), detail: json!({}), ..Default::default() })
                    }
                })
            }
        }
        let sp = space(&KNOBS);
        let mut search = Search::new(sp.clone(), Refusing(0), limits(60), WallClock::start(), &[0.2, 0.7, 0.4]);
        let why = run(&mut search, &mut CoordinateDescent::new(&sp)).await;
        assert_eq!(why, "stopped by PANIC");
        assert_eq!(search.takes(), SEED_TAKES + 1, "the refused call is not a take");
    }

    /// Repeats that read the same, as rounded figures do, give a pooled spread of 0. The noise
    /// stays at the objective's resolution, so a one-step gain far under it is not a win.
    #[tokio::test]
    async fn equal_repeat_takes_cannot_make_a_small_gain_a_win() {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.0, 3);
        f.resolution = 0.1;
        let clock = f.clock.clone();
        let sp = space(&KNOBS);
        let two_off = f64::from(unit_to_cc(0.5) + 2) / 127.0;
        let mut search = Search::new(sp.clone(), f, limits(60), clock, &[two_off, 0.5, 0.5]);
        assert!(search.measure_seed().await);
        assert_eq!(search.noise_sd(), Some(0.0), "the seed's four takes read the same");
        assert_eq!(search.noise(), Some(0.1), "the noise is held at the resolution");
        // One 7-bit step nearer the bowl's floor gains well under 0.01.
        let o = search.try_candidate(&[f64::from(unit_to_cc(0.5) + 1) / 127.0, 0.5, 0.5]).await;
        assert_eq!(o.verdict, Verdict::NotBetter, "{o:?}");
        assert!(sp.same(search.incumbent(), &[two_off, 0.5, 0.5]));
        assert_eq!(search.report()["noise"]["at_floor"], true);
    }

    /// An objective that sets no floor, and repeats that read the same: a gain too small for the
    /// report to show is still no win, and one it shows is. Seen failing with the floor left at 0:
    /// the first candidate was accepted.
    #[tokio::test]
    async fn a_gain_too_small_to_report_is_never_a_win() {
        for (gain, verdict) in [(LEAST_NOISE / 10.0, Verdict::NotBetter), (LEAST_NOISE * 10.0, Verdict::Accepted)] {
            let two_off = f64::from(unit_to_cc(0.5) + 2) / 127.0;
            let seed = ccs(&[two_off, 0.5, 0.5]);
            let scores = move |knobs: &[f64], _: usize| if ccs(knobs) == seed { 1.0 } else { 1.0 - gain };
            let mut search = Search::new(space(&KNOBS), Scored { calls: 0, scores }, limits(60), Arc::new(FakeClock::default()), &[two_off, 0.5, 0.5]);
            assert!(search.measure_seed().await);
            assert_eq!(search.noise_sd(), Some(0.0));
            assert_eq!(search.try_candidate(&[0.2, 0.5, 0.5]).await.verdict, verdict, "a gain of {gain}");
            assert_eq!(search.report()["noise"]["floor"], LEAST_NOISE);
        }
    }

    /// Takes scored by a function of the knobs and the take's number (from 0). A take's audio is
    /// its number.
    struct Scored<F> {
        calls: usize,
        scores: F,
    }

    impl<F: Fn(&[f64], usize) -> f64 + Send + Sync> Objective for Scored<F> {
        fn describe(&self) -> Value {
            json!({"fake": "scored"})
        }
        fn take_time(&self) -> Duration {
            Duration::from_secs(1)
        }
        fn resolution(&self) -> f64 {
            0.0
        }
        fn measure<'a>(&'a mut self, _p: &'a PartialSemanticPatch, knobs: &'a [f64]) -> Measuring<'a> {
            Box::pin(async move {
                let n = self.calls;
                self.calls += 1;
                let score = Some((self.scores)(knobs, n)).filter(|s| s.is_finite());
                let audio = Some(Audio { samples: vec![n as f32], sample_rate: 48_000 });
                Ok(Measurement { score, detail: json!({}), audio, parts: Vec::new() })
            })
        }
    }

    /// The take kept for the report's picture is the incumbent's best: a worse take after it does
    /// not replace it, and once a candidate is accepted no take of the patch before it is left,
    /// even when no take of its own could be scored. Seen failing with the last scored take kept:
    /// take 3 for take 1.
    #[tokio::test]
    async fn the_take_kept_is_the_incumbents_best() {
        let seed = ccs(&[0.2, 0.7, 0.4]);
        // The seed's takes 0 to 3, the candidate 4, the seed again 5, the confirming take 6, then
        // the new incumbent's own.
        let of = |own: [f64; 2]| {
            let seed = seed.clone();
            move |knobs: &[f64], n: usize| match n {
                _ if ccs(knobs) == seed => [5.2, 5.0, 5.3, 5.1, 5.1, 5.4][n],
                4 | 6 => 1.0,
                _ => own[(n - 7) % 2],
            }
        };
        let kept = |s: &Search<_>| s.best_audio().map(|a: &Audio| a.samples[0]);
        let mut search = Search::new(space(&KNOBS), Scored { calls: 0, scores: of([1.2, 1.1]) }, limits(60), Arc::new(FakeClock::default()), &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        assert_eq!(kept(&search), Some(1.0));
        assert_eq!(search.try_candidate(&[0.5, 0.7, 0.4]).await.verdict, Verdict::Accepted);
        assert_eq!(kept(&search), Some(7.0), "its first take of its own, not the one that confirmed it");
        search.remeasure().await;
        assert_eq!(kept(&search), Some(8.0), "a better one");
        search.remeasure().await;
        assert_eq!(kept(&search), Some(8.0), "a worse one");

        let mut search = Search::new(space(&KNOBS), Scored { calls: 0, scores: of([f64::NAN; 2]) }, limits(60), Arc::new(FakeClock::default()), &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        assert_eq!(search.try_candidate(&[0.5, 0.7, 0.4]).await.verdict, Verdict::Accepted);
        assert_eq!(kept(&search), Some(6.0), "a take of the new patch, not of the seed");
    }

    /// A seed left with two scored takes knows nothing of the spread: the search takes the seed
    /// again for takes it could not score, and stops when it still has fewer than four.
    #[tokio::test]
    async fn the_noise_needs_four_scored_seed_takes() {
        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 4);
        f.unusable = vec![1];
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        assert_eq!((search.takes(), search.summary()["incumbent_takes"].clone()), (SEED_TAKES + 1, json!(SEED_TAKES)), "one take made again");
        assert_eq!(search.noise_dof(), MIN_NOISE_DOF);

        let mut f = fake(&[0.5, 0.5, 0.5], 0.05, 4);
        f.unusable = vec![1, 2, 4, 5];
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(!search.measure_seed().await, "two scored takes of six");
        assert!(search.stop_reason().unwrap().contains("4 are needed"), "{:?}", search.stop_reason());
        assert_eq!(search.noise(), None);
    }

    /// Two notes of three cells each. In the takes numbered in `lost` the second note is unusable
    /// (an is_ok failure: its cells read nothing), so the take scores on the first note alone.
    struct OneNoteLost {
        rng: Rng,
        calls: usize,
        lost: Vec<usize>,
    }

    impl Objective for OneNoteLost {
        fn describe(&self) -> Value {
            json!({"fake": "one note lost"})
        }
        fn take_time(&self) -> Duration {
            Duration::from_secs(1)
        }
        fn resolution(&self) -> f64 {
            0.1
        }
        fn measure<'a>(&'a mut self, _p: &'a PartialSemanticPatch, _knobs: &'a [f64]) -> Measuring<'a> {
            Box::pin(async move {
                let lost = self.lost.contains(&self.calls);
                self.calls += 1;
                let mut parts = Vec::new();
                for note in 0..2 {
                    for t in [0.5, 1.0, 2.0] {
                        let value = (note == 0 || !lost).then(|| t + 0.05 * self.rng.gauss());
                        parts.push(Part { scored: value.is_some(), value });
                    }
                }
                let own: Vec<f64> = parts.iter().filter(|p| p.scored).filter_map(|p| p.value).collect();
                Ok(Measurement { score: mean(&own), detail: json!({}), audio: None, parts })
            })
        }
    }

    /// A seed take with one note unusable scores on its own cells, but not on the set the other
    /// seed takes fix, so it is not one of the four: the seed is taken again for it. The search
    /// once counted it during the seed and dropped it after, then stopped with three scored takes
    /// and both retakes unused.
    #[tokio::test]
    async fn a_seed_take_that_loses_a_fixed_part_is_taken_again() {
        let clock = Arc::new(FakeClock::default());
        let objective = OneNoteLost { rng: Rng(7), calls: 0, lost: vec![0] };
        let mut search = Search::new(space(&KNOBS), objective, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await, "{:?}", search.stop_reason());
        assert_eq!(search.summary()["fixed_parts"], 6);
        assert_eq!((search.takes(), search.summary()["incumbent_takes"].clone()), (SEED_TAKES + 1, json!(SEED_TAKES)), "one take made again");
        assert_eq!(search.noise_dof(), MIN_NOISE_DOF);
    }

    /// Two notes of seven harmonic cells each, shaped like the funk bass takes: the error grows up
    /// the tilted spectrum, and the top cells sit near the take's floor, so the seed's own rule
    /// scores 10 to 12 of the 14 from take to take. The candidate matches the low cells a little
    /// better and loses its top three cells per note to the floor, where they read worse. Scored on
    /// its own cells it looks far better; on the seed's cells it is worse.
    struct Parted {
        seed_cc: u8,
        rng: Rng,
        calls: usize,
    }

    impl Objective for Parted {
        fn describe(&self) -> Value {
            json!({"fake": "parted"})
        }
        fn take_time(&self) -> Duration {
            Duration::from_secs(1)
        }
        fn resolution(&self) -> f64 {
            0.1
        }
        fn measure<'a>(&'a mut self, _p: &'a PartialSemanticPatch, knobs: &'a [f64]) -> Measuring<'a> {
            Box::pin(async move {
                self.calls += 1;
                let tilt = [0.4, 0.7, 1.1, 1.8, 3.2, 5.5, 8.5];
                let seed = unit_to_cc(knobs[0] as f32) == self.seed_cc;
                let mut parts = Vec::new();
                for _note in 0..2 {
                    for (k, t) in tilt.iter().enumerate() {
                        let jitter = 0.03 * self.rng.gauss();
                        let part = match (seed, k) {
                            // The top cells flip in and out of the seed's own set.
                            (true, 5) => Part { scored: self.calls.is_multiple_of(2), value: Some(t + jitter) },
                            (true, 6) => Part { scored: self.calls.is_multiple_of(3), value: Some(t + jitter) },
                            (true, _) => Part { scored: true, value: Some(t + jitter) },
                            (false, 0..=3) => Part { scored: true, value: Some(t - 0.3 + jitter) },
                            (false, _) => Part { scored: false, value: Some(t + 1.5 + jitter) },
                        };
                        parts.push(part);
                    }
                }
                let own: Vec<f64> = parts.iter().filter(|p| p.scored).filter_map(|p| p.value).collect();
                Ok(Measurement { score: mean(&own), detail: json!({}), audio: None, parts })
            })
        }
    }

    #[tokio::test]
    async fn a_candidate_cannot_win_by_losing_a_part_to_the_floor() {
        let clock = Arc::new(FakeClock::default());
        let sp = space(&KNOBS);
        let objective = Parted { seed_cc: unit_to_cc(0.2), rng: Rng(17), calls: 0 };
        let log = Buf::default();
        let mut search = Search::new(sp.clone(), objective, limits(60), clock, &[0.2, 0.7, 0.4]).with_log(Box::new(log.clone()));
        assert!(search.measure_seed().await);
        assert_eq!(search.summary()["fixed_parts"], 14, "every cell some seed take scored");
        let o = search.try_candidate(&[0.3, 0.7, 0.4]).await;
        assert_eq!(o.verdict, Verdict::NotBetter, "{o:?}");
        let line = log.lines().last().unwrap().clone();
        assert_eq!(line["detail"]["own_parts"], 8, "{line}");
        let own = line["detail"]["score_on_own_parts"].as_f64().unwrap();
        assert!(own < search.incumbent_mean().unwrap() - 1.0, "on its own cells it looked better: {line}");
        assert!(o.score.unwrap() > search.incumbent_mean().unwrap(), "{o:?}");
        assert_eq!(search.report()["scoring"]["fixed_parts"], 14);
    }

    /// Near a range end several step sizes clamp onto one value. Each patch is played once
    /// against one incumbent; the step halves past the repeats.
    #[tokio::test]
    async fn coordinate_descent_plays_no_patch_twice_against_one_incumbent() {
        let sp = space(&["panel_1.cutoff", "panel_1.peak"]);
        let incumbent = vec![2.0 / 127.0, 125.0 / 127.0];
        let mut cd = CoordinateDescent::new(&sp);
        let view = View { incumbent: incumbent.clone(), summary: json!({}), time_left: MAX_TIME, stopped: false, takes_left: MAX_TAKES, noise: None, incumbent_mean: None };
        let mut played: Vec<Vec<u8>> = Vec::new();
        for _ in 0..200 {
            match cd.next(&view).await {
                Next::Done(_) => break,
                Next::Batch(b) => {
                    let o: Vec<Outcome> =
                        b.iter().map(|x| Outcome { knobs: x.clone(), score: Some(1.0), confirm_score: None, verdict: Verdict::NotBetter }).collect();
                    played.extend(b.iter().map(|x| sp.ccs(x)));
                    cd.told(&o, &view);
                }
            }
        }
        let mut unique = played.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), played.len(), "a patch was played twice: {played:?}");
        assert!(played.contains(&vec![0, 125]) && played.contains(&vec![2, 127]), "the range ends are tried: {played:?}");
    }

    /// A seed already near a perfect score leaves no room for a win beyond the noise; the report
    /// says so, with the widths.
    #[tokio::test]
    async fn the_start_check_warns_when_the_seed_is_near_perfect_for_the_noise() {
        let f = fake(&[0.2, 0.7, 0.4], 0.5, 31);
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.2, 0.7, 0.4]);
        assert!(search.measure_seed().await);
        let check = search.report()["start_check"].clone();
        assert!(check["warning"].as_str().is_some_and(|w| w.contains("noise widths")), "{check:#}");
        assert!(check["noise_widths_from_perfect"].as_f64().unwrap() < START_NOISE_WIDTHS, "{check:#}");
        assert_eq!(search.summary()["start_check"], check, "get_job shows it too");

        let f = fake(&[0.62, 0.35, 0.8], 0.05, 31);
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.0, 1.0, 0.0]);
        assert!(search.measure_seed().await);
        let check = search.report()["start_check"].clone();
        assert!(check.get("warning").is_none() && check["noise_widths_from_perfect"].as_f64().unwrap() > START_NOISE_WIDTHS, "{check:#}");
        // Far out is not fair: the check says it counts from 0 and how to find the task's floor.
        assert!(check["counts_from"].as_str().is_some_and(|c| c.contains("unfair task") && c.contains("measure with reference_wav")), "{check:#}");
    }

    #[test]
    fn an_all_panels_knob_names_panels_that_differ() {
        let sp = space(&["all_panels.cutoff", "all_panels.peak", "panel_2.reso_1"]);
        let mut patch = SemanticPatch::default();
        assert!(sp.panels_differ(&patch).is_empty());
        patch.panels[1].cutoff = 0.42;
        patch.panels[2].cutoff = 0.61;
        let d = sp.panels_differ(&patch);
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].0, "all_panels.cutoff");
        assert!((d[0].1[1] - 0.42).abs() < 1e-6 && (d[0].1[2] - 0.61).abs() < 1e-6, "{d:?}");
        // A difference under one 7-bit step sends the same CC: not a difference.
        patch.panels[1].cutoff = patch.panels[0].cutoff + 0.001;
        patch.panels[2].cutoff = patch.panels[0].cutoff;
        assert!(sp.panels_differ(&patch).is_empty());
    }

    /// Every knob sits at each level in half the runs, no two knobs' columns agree more than they
    /// differ, and from 5 knobs no knob's column matches a product of two others (a two-knob
    /// interaction). A 16-run design's two batches of 8 each hold every knob at each level 4 times.
    /// Seen failing with the batch sort in `two_level_runs` taken out: at 4 knobs the first batch
    /// held the fourth knob low in all 8 runs.
    #[test]
    fn two_level_designs_are_balanced_and_keep_knob_effects_clear() {
        let sign = |b: bool| if b { 1i32 } else { -1 };
        for k in 1..=MAX_PARAMS {
            let runs = two_level_runs(k);
            assert_eq!(runs.len(), if k <= 4 { 1 << k } else { 16 }, "{k} knobs");
            let mut distinct = runs.clone();
            distinct.sort();
            distinct.dedup();
            assert_eq!(distinct.len(), runs.len(), "{k} knobs: a run repeats");
            let col = |j: usize| -> Vec<i32> { runs.iter().map(|r| sign(r[j])).collect() };
            let dot = |a: &[i32], b: &[i32]| -> i32 { a.iter().zip(b).map(|(x, y)| x * y).sum() };
            for j in 0..k {
                assert_eq!(col(j).iter().sum::<i32>(), 0, "{k} knobs: knob {j} is not balanced");
                for i in 0..j {
                    assert_eq!(dot(&col(i), &col(j)), 0, "{k} knobs: knobs {i} and {j} are aliased");
                }
                if k >= 5 {
                    for a in 0..k {
                        for b in 0..a {
                            if a != j && b != j {
                                let ab: Vec<i32> = col(a).iter().zip(col(b)).map(|(x, y)| x * y).collect();
                                assert_eq!(dot(&col(j), &ab), 0, "{k} knobs: knob {j} is aliased with knobs {a} x {b}");
                            }
                        }
                    }
                }
            }
            for batch in runs.chunks(MAX_BATCH).filter(|_| runs.len() > MAX_BATCH) {
                for j in 0..k {
                    assert_eq!(batch.iter().filter(|r| r[j]).count(), MAX_BATCH / 2, "{k} knobs: knob {j} unbalanced in a batch: {batch:?}");
                }
            }
        }
    }

    /// The take at which the incumbent first scores within `within` of `truth`'s floor with no
    /// noise: the take of the first accepted line there, or 0 when the seed already is; `None`
    /// when it never does.
    fn reached(lines: &[Value], truth: &Fake, names: &[&str], seed: &[f64], within: f64) -> Option<usize> {
        if truth.truth(seed) <= within {
            return Some(0);
        }
        lines.iter().filter(|l| l["verdict"] == "accepted").find_map(|l| {
            let x: Vec<f64> = names.iter().map(|n| l["knobs"][*n].as_f64().unwrap()).collect();
            (truth.truth(&x) <= within).then(|| l["take"].as_u64().unwrap() as usize)
        })
    }

    /// Run `strategy` on `f` from `seed` with a log; the search and its log lines.
    async fn logged(f: Fake, names: &[&str], seed: &[f64], takes: u32, strategy: &mut dyn Strategy) -> (Search<Fake>, Vec<Value>) {
        let clock = f.clock.clone();
        let log = Buf::default();
        let mut search = Search::new(space(names), f, limits(takes), clock, seed).with_log(Box::new(log.clone()));
        run(&mut search, strategy).await;
        (search, log.lines())
    }

    /// A gain is kept only on its confirming take: every accepted line is a confirming take, right
    /// after a contender's take of the same knobs and the incumbent's take between them.
    fn every_gain_was_confirmed(lines: &[Value]) {
        for (i, l) in lines.iter().enumerate().filter(|(_, l)| l["verdict"] == "accepted") {
            assert_eq!(l["kind"], "confirm", "line {i}: {l}");
            let (cand, between) = (&lines[i - 2], &lines[i - 1]);
            assert_eq!((&cand["kind"], &cand["verdict"], &cand["knobs"]), (&json!("candidate"), &json!("contender"), &l["knobs"]), "line {i}");
            assert_eq!(between["kind"], "remeasure", "line {i}");
        }
    }

    /// A diagonal valley: knobs 1 and 2 pay off only when they move together (across 125, along
    /// 2.5), and the seed sits on the valley's floor 0.3 short of the target on both. Any one-knob
    /// step either climbs the steep wall or gains under the noise, so one knob at a time ends where
    /// it began. The screen's corners move both at once. Measured over seeds 1 to 40 at this
    /// head: the screen came within 0.1 of the floor (noise-free) by take 15 to 20, one knob at a
    /// time never. Seen failing with the screen switched off (Screen::next falling back at once):
    /// seed 1 never came within 0.1.
    #[tokio::test]
    async fn the_screen_walks_a_diagonal_valley_that_one_knob_at_a_time_cannot() {
        let valley = |seed: u64| {
            let mut f = fake(&[0.6, 0.6, 0.5], 0.05, seed);
            f.valley = Some((125.0, 2.5));
            f
        };
        let start = [0.3, 0.3, 0.5];
        for seed in 1..=10u64 {
            let (_, lines) = logged(valley(seed), &KNOBS, &start, 60, &mut Screen::new(&space(&KNOBS))).await;
            let at = reached(&lines, &valley(seed), &KNOBS, &start, 0.1);
            assert!(at.is_some_and(|t| t <= 24), "seed {seed}: within 0.1 of the floor at take {at:?}");
            every_gain_was_confirmed(&lines);
            let (search, _) = logged(valley(seed), &KNOBS, &start, 60, &mut CoordinateDescent::new(&space(&KNOBS))).await;
            assert!(valley(seed).truth(search.incumbent()) > 0.8, "seed {seed}: one knob at a time left the seed's 0.9");
        }
    }

    /// The mean, the sample standard deviation and the 95% interval of the mean of 40 values, from
    /// t[0.975; 39] = 2.023.
    fn interval_of_40(d: &[f64]) -> (f64, f64, f64, f64) {
        assert_eq!(d.len(), 40);
        let m = d.iter().sum::<f64>() / 40.0;
        let sd = (d.iter().map(|x| (x - m).powi(2)).sum::<f64>() / 39.0).sqrt();
        let half = 2.023 * sd / 40f64.sqrt();
        (m, sd, m - half, m + half)
    }

    /// The separable bowl, where one knob at a time does not stall: over 40 seeds paired by the
    /// noise's seed, at the default 60 takes, the takes until the incumbent first scores within 0.1
    /// of the floor (noise-free), a run that never does counted at 60. The screen must cost fewer:
    /// the interval of the paired difference lies under 0. Measured at this head: one knob at a
    /// time 58.98 (sd 4.64, 38 of 40 never within 0.1), the screen 27.70 (sd 0.91, all within),
    /// difference -31.27 (sd 4.79, interval -32.81 to -29.74). Seen failing with the screen
    /// switched off: every difference 0, interval 0 to 0.
    #[tokio::test]
    async fn the_screen_costs_fewer_takes_than_one_knob_at_a_time_on_a_separable_bowl() {
        let (target, start) = ([0.62, 0.35, 0.8], [0.2, 0.7, 0.4]);
        let mut diffs = Vec::new();
        let mut screen_misses = 0;
        for seed in 1..=40u64 {
            let (_, cd) = logged(fake(&target, 0.05, seed), &KNOBS, &start, 60, &mut CoordinateDescent::new(&space(&KNOBS))).await;
            let (_, sc) = logged(fake(&target, 0.05, seed), &KNOBS, &start, 60, &mut Screen::new(&space(&KNOBS))).await;
            every_gain_was_confirmed(&sc);
            let truth = fake(&target, 0.05, seed);
            let (a, b) = (reached(&cd, &truth, &KNOBS, &start, 0.1), reached(&sc, &truth, &KNOBS, &start, 0.1));
            screen_misses += usize::from(b.is_none());
            diffs.push(b.unwrap_or(60) as f64 - a.unwrap_or(60) as f64);
        }
        let (m, sd, lo, hi) = interval_of_40(&diffs);
        assert!(hi < 0.0, "screen minus one knob at a time: mean {m:.2}, sd {sd:.2}, interval {lo:.2} to {hi:.2}: {diffs:?}");
        assert_eq!(screen_misses, 0, "{diffs:?}");
    }

    /// The 200 flat runs of the_noise_rule_keeps_the_seed_on_a_flat_objective, searched by the
    /// screen: every apparent win is noise, and none may be reported as an improvement. Measured on
    /// these runs at this head: no claim, 11224 takes, and 4 moves to a patch no worse than the
    /// seed. Seen failing two ways: with the report calling any gain over 0 improved, not only one
    /// over the noise, 3 flat runs were reported improved; with any confirming take accepted in
    /// try_candidate, 53 moves.
    #[tokio::test]
    async fn the_noise_rule_keeps_the_seed_on_a_flat_objective_under_the_screen() {
        let (mut moved, mut takes, mut claimed, mut fell_back) = (0, 0, 0, 0);
        for seed in 1u64..=200 {
            let mut f = fake(&[0.5, 0.5, 0.5], 0.5, seed);
            f.target = vec![];
            let clock = f.clock.clone();
            let sp = space(&KNOBS);
            let mut search = Search::new(sp.clone(), f, limits(120), clock, &[0.2, 0.7, 0.4]);
            let mut screen = Screen::new(&sp);
            run(&mut search, &mut screen).await;
            fell_back += usize::from(screen.fell_back().is_some());
            moved += search.accepted();
            takes += search.takes();
            claimed += usize::from(search.report()["improved"] == true);
        }
        assert_eq!(claimed, 0, "a flat objective was reported as improved");
        assert!(moved <= 4, "{moved} moves in 200 runs of {takes} takes");
        assert_eq!(fell_back, 0, "a run went on one knob at a time, so these are not the screen's counts alone");
    }

    /// A run accepted before its batch ends: the seed (0.5, 0.5, 0.5) is 0.25 from the target
    /// (0.25, 0.25, 0.5) on the first two knobs, and the design's levels are 0.25 either side. Run 0,
    /// (0.25, 0.25, 0.25), is accepted. The other seven runs are still played where the design put
    /// them, around the seed, and each is judged against the new incumbent: run 4, (0.25, 0.25,
    /// 0.75), scores as well as run 0, which beats the seed far past the noise, and is not better.
    /// The path then steps from the design's centre, where the effects were read, not from run 0:
    /// knob 3, whose effect is nil, stays at the centre's 0.5 and the step lands on the target.
    /// Seen failing with the path started from the incumbent instead: its first step went to
    /// (0, 0, 0.252), knob 3 at run 0's level and the first two past the target.
    #[tokio::test]
    async fn a_run_accepted_mid_batch_leaves_the_rest_of_the_design_where_it_was_built() {
        let sp = space(&KNOBS);
        let start = [0.5, 0.5, 0.5];
        let (search, lines) = logged(fake(&[0.25, 0.25, 0.5], 0.02, 5), &KNOBS, &start, 60, &mut Screen::new(&sp)).await;
        every_gain_was_confirmed(&lines);
        let knobs = |l: &Value| -> Vec<f64> { KNOBS.iter().map(|n| l["knobs"][*n].as_f64().unwrap()).collect() };
        let candidates: Vec<&Value> = lines.iter().filter(|l| l["kind"] == "candidate").collect();
        // The levels sit 0.25 either side of the seed as the synth gets it, CC 64.
        let centre = sp.params[0].quantize(0.5);
        let (low, high) = (sp.params[0].quantize(centre - 0.25), sp.params[0].quantize(centre + 0.25));
        for (r, run) in two_level_runs(3).iter().enumerate() {
            let at: Vec<f64> = run.iter().map(|&h| if h { high } else { low }).collect();
            assert!(sp.same(&knobs(candidates[r]), &at), "run {r} played at {:?}, designed at {at:?}", knobs(candidates[r]));
        }
        assert_eq!(candidates[0]["verdict"], "contender", "run 0 beats the seed");
        let accepted = lines.iter().position(|l| l["verdict"] == "accepted").unwrap();
        assert!(sp.same(&knobs(&lines[accepted]), &knobs(candidates[0])), "run 0 is the one kept: {}", lines[accepted]);
        let seed_mean = search.report()["seed"]["score"].as_f64().unwrap();
        let run4 = candidates[4];
        let (score, against) = (run4["score"].as_f64().unwrap(), run4["incumbent_score"].as_f64().unwrap());
        assert_eq!(run4["verdict"], "not_better", "{run4}");
        assert!(score < seed_mean - 0.5, "run 4 beats the seed's {seed_mean} by far: {run4}");
        assert!((against - 0.625).abs() < 0.1, "judged against run 0's mean, not the seed's {seed_mean}: {run4}");
        let path = knobs(candidates[8]);
        assert!(sp.same(&path, &[0.25, 0.25, 0.5]), "the path's first step from the design's centre: {path:?}");
    }

    /// A lucky first take on a design run: the run is refused on its confirming take, the glitch is
    /// never kept, and the effects read the confirming take, so the path still heads for the target
    /// (knob 1 up from 0.2, knob 2 down from 0.7) and not for the lucky corner (0, 0.95, 0.15). Seen
    /// failing with the effects reading each run's first take: the path's first step went to
    /// (0, 0.92, 0.18).
    #[tokio::test]
    async fn a_lucky_run_in_a_screen_is_refused_and_does_not_tilt_its_effects() {
        let sp = space(&KNOBS);
        let start = [0.2, 0.7, 0.4];
        let lucky = [sp.params[0].quantize(0.2 - 0.25), sp.params[1].quantize(0.7 + 0.25), sp.params[2].quantize(0.4 - 0.25)];
        let mut f = fake(&[0.62, 0.35, 0.8], 0.05, 9);
        f.lucky = Some((ccs(&lucky), false));
        let (search, lines) = logged(f, &KNOBS, &start, 60, &mut Screen::new(&sp)).await;
        every_gain_was_confirmed(&lines);
        let knobs = |l: &Value| -> Vec<f64> { KNOBS.iter().map(|n| l["knobs"][*n].as_f64().unwrap()).collect() };
        let candidates: Vec<&Value> = lines.iter().filter(|l| l["kind"] == "candidate").collect();
        assert!(sp.same(&knobs(candidates[2]), &lucky), "run 2 is the lucky corner");
        assert_eq!(candidates[2]["score"].as_f64(), Some(-100.0));
        let verdict = lines.iter().find(|l| l["kind"] == "confirm" && sp.same(&knobs(l), &lucky)).map(|l| l["verdict"].clone());
        assert_eq!(verdict, Some(json!("rejected_on_confirm")));
        assert!(!lines.iter().any(|l| l["verdict"] == "accepted" && sp.same(&knobs(l), &lucky)), "the glitch was kept");
        assert!(!sp.same(search.incumbent(), &lucky));
        let path = knobs(candidates[8]);
        assert!(path[0] > 0.3 && path[1] < 0.6, "the path's first step: {path:?}");
    }

    /// At the lowest take limit the takes left after the seed (5) cannot hold a screen's 8 runs and
    /// one settled (13): the search goes on one knob at a time, says why and says so in its name,
    /// and the one candidate it plays moves one knob. Seen failing with the fallback taken out:
    /// the strategy kept its name "screen".
    #[tokio::test]
    async fn the_screen_goes_on_one_knob_at_a_time_when_the_takes_left_cannot_hold_it() {
        let lowest = SEED_TAKES + TAKES_TO_SETTLE;
        assert!(Limits::new(Some(lowest as u32 - 1), None, None).is_err(), "{lowest} is the lowest take limit");
        let sp = space(&KNOBS);
        let start = [0.2, 0.7, 0.4];
        let mut screen = Screen::new(&sp);
        let (search, log) = logged(fake(&[0.62, 0.35, 0.8], 0.05, 9), &KNOBS, &start, lowest as u32, &mut screen).await;
        assert_eq!(screen.name(), "screen, then coordinate_descent");
        let why = screen.fell_back().unwrap_or_default();
        assert!(why.contains("the takes left (5) could not hold a screen's 8 runs and one of them settled (13)"), "{why}");
        let candidates: Vec<&Value> = log.iter().filter(|l| l["kind"] == "candidate").collect();
        assert_eq!(candidates.len(), 1, "{log:#?}");
        let moved = KNOBS.iter().zip(start).filter(|(n, s)| unit_to_cc(candidates[0]["knobs"][**n].as_f64().unwrap() as f32) != unit_to_cc(*s as f32)).count();
        assert_eq!(moved, 1, "{}", candidates[0]);
        assert!(search.takes() <= lowest, "{} takes", search.takes());
        assert!(search.stop_reason().is_some_and(|s| s.starts_with("take limit")), "{:?}", search.stop_reason());
        every_gain_was_confirmed(&log);
    }

    /// The live summary get_job reads is replaced after every take. A reader that panicked holding
    /// it leaves it poisoned; the search goes on with it and says so once, naming it. Seen failing
    /// with the silent recovery the lock had before: no line named the lock.
    #[tokio::test]
    async fn a_poisoned_live_summary_is_recovered_with_a_warning() {
        let live = Arc::new(Mutex::new(json!({})));
        let held = live.clone();
        let _ = std::thread::spawn(move || {
            let _summary = held.lock().unwrap();
            panic!("a reader panicked holding the live summary");
        })
        .join();
        assert!(live.is_poisoned());
        let (lines, _guard) = crate::test_log::capture();
        let f = fake(&[0.5, 0.5, 0.5], 0.05, 3);
        let clock = f.clock.clone();
        let mut search = Search::new(space(&KNOBS), f, limits(60), clock, &[0.2, 0.7, 0.4]).with_live(live.clone());
        assert!(search.measure_seed().await);
        assert_eq!(lines.with(&["WARN", "search live summary", "poisoned"]).len(), 1, "{:?}", lines.all());
        let summary = live.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(summary["takes_used"], SEED_TAKES, "the summary is still written: {summary}");
    }

    /// Eight knobs, each 0.25 to 0.32 from its target on a separable bowl: the screen's 16-run
    /// fraction in two batches against one knob at a time, over 40 seeds paired by the noise's
    /// seed at the default 60 takes, in takes until the incumbent first scores within 0.2 of the
    /// floor. Measured at this head: one knob at a time 46.0 every seed, the screen 29.8 (sd 1.54),
    /// difference -16.2 (interval -16.69 to -15.71). Seen failing with the screen switched off:
    /// every difference 0.
    #[tokio::test]
    async fn the_screen_reaches_an_eight_knob_bowl_in_fewer_takes() {
        let eight = ["panel_1.cutoff", "panel_1.peak", "panel_1.expand", "panel_1.em_attack", "panel_1.em_decay", "panel_1.em_release", "panel_1.reso_1", "panel_1.reso_2"];
        let target = [0.62, 0.35, 0.8, 0.3, 0.55, 0.7, 0.45, 0.25];
        let start = [0.3, 0.6, 0.5, 0.6, 0.3, 0.4, 0.7, 0.5];
        let mut diffs = Vec::new();
        for seed in 1..=40u64 {
            let (_, cd) = logged(fake(&target, 0.05, seed), &eight, &start, 60, &mut CoordinateDescent::new(&space(&eight))).await;
            let (_, sc) = logged(fake(&target, 0.05, seed), &eight, &start, 60, &mut Screen::new(&space(&eight))).await;
            every_gain_was_confirmed(&sc);
            let truth = fake(&target, 0.05, seed);
            let (a, b) = (reached(&cd, &truth, &eight, &start, 0.2), reached(&sc, &truth, &eight, &start, 0.2));
            diffs.push(b.unwrap_or(60) as f64 - a.unwrap_or(60) as f64);
        }
        let (m, sd, lo, hi) = interval_of_40(&diffs);
        assert!(hi < 0.0, "screen minus one knob at a time: mean {m:.2}, sd {sd:.2}, interval {lo:.2} to {hi:.2}: {diffs:?}");
    }
}
