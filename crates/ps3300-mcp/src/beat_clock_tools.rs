//! hold_beat_clocks: plan rhythm made by tuning alone (reference/frontier.md, section 3). It sits
//! on its own router (`beat_clock_router`), joined to the main one in `server.rs`.
//!
//! The planner is `ps3300_core::beat_clocks`. This module reads the panels as the synth holds
//! them (FINE and the pots at 10 bits from `Engine::sounding_fine_cents` and
//! `Engine::sounding_pot_cents`, footage and COARSE from the patch, each panel's pot law from
//! `Engine::pot_law` and its calibration from `Ps3300McpServer::corrections`, each panel's mixer
//! volume through the measured mixer law), hands the call to the planner and returns the plan.
//! Each calibration's age goes into the plan, and a clock on an uncalibrated panel reports an
//! uncertainty in place of its rate ([`rest_on_calibration`]). While a job, the window's Stage
//! run or a MIDI playback runs, FINE and the pots may be passing values: the plan says so, and
//! base_tuning current is refused.
//!
//! This build plans only. A call must pass dry_run true; any other call is refused, logged, and
//! sends nothing. So nothing here outlives its call, opens an input, holds a note or writes a
//! pot, and none of the events a running job must end on applies yet. The live hold
//! (pots by 41h dump through `write_pitch_by_dump`, the master clock on `beats::BeatServo` over
//! FINE, a pot nudger for the other clocks, `beat_tools::DroneClaims`) starts from
//! hold_beating_drone's list when it is built. No code path here writes a program slot.

use ps3300_core::beat_clocks::{self, BaseTuning, ChordSpec, ClockSpec, HeldKey, PanelModel, Request};
use ps3300_core::beats;
use ps3300_core::scala::parse_root_note;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::beat_tools::Side;
use crate::measure;
use crate::server::{Ps3300McpServer, calibrations_readable, fail, ok};

const TOOL: &str = "hold_beat_clocks";

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClockKey {
    /// Panel: 1 LEFT, 2 CENTER, 3 RIGHT.
    pub panel: u8,
    /// MIDI key, 48 to 96. At 8' key 48 sounds C2 (65.4 Hz).
    pub key: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BaseTuningParam {
    /// Every pot no clock sets, and each set of clocks' anchor, at equal temperament.
    Equal,
    /// 5-limit just intonation on root_note, as set_microtuning tunes it.
    Just,
    /// The pots as the synth holds them, read through the calibration.
    Current,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RatiosBy {
    /// Both panels in just intonation, the trimmed panel offset on FINE alone: every unison beats
    /// in proportion to its frequency, 4:5:6 for a major triad.
    Just,
    /// The chord keeps base_tuning; each chord key's pot gets its own detune for its own rate.
    Pots,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClockParam {
    /// The reference key: the pot the clock is measured against.
    pub reference: ClockKey,
    /// The trimmed key, on another panel or another pitch class. Its pot is set for the rate.
    pub trim: ClockKey,
    /// The partial of the reference key and of the trimmed key that beat, each 1 to 16. Default:
    /// the coincidence at the base tuning (unison 1:1, octave 2:1, fifth 3:2, third 5:4).
    #[serde(default)]
    pub partials: Option<[u32; 2]>,
    /// Beat rate, Hz, 0.2 to 20 (past 8 it is planned unservoed). Give this or throbs_per_beat.
    #[serde(default)]
    pub rate_hz: Option<f64>,
    /// Throbs per beat of tempo_bpm, 0.25 to 16. Give this or rate_hz.
    #[serde(default)]
    pub throbs_per_beat: Option<f64>,
    /// The trimmed partial sharp of the reference partial (default) or flat.
    #[serde(default)]
    pub side: Option<Side>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChordParam {
    /// The panel the chord's unisons are measured against, 1 to 3. Every key it holds is a
    /// chord key and must also be held on trim_panel.
    pub reference_panel: u8,
    /// The panel whose pots (or FINE, under just) are set, 1 to 3.
    pub trim_panel: u8,
    /// just (default) or pots.
    #[serde(default)]
    pub ratios_by: Option<RatiosBy>,
    /// Under pots: each chord key's rate in proportion, lowest key first, for example [4, 5, 6];
    /// the lowest key beats at base_rate_hz.
    #[serde(default)]
    pub ratios: Option<Vec<f64>>,
    /// The lowest key's rate, Hz. Give this or throbs with tempo_bpm.
    #[serde(default)]
    pub base_rate_hz: Option<f64>,
    /// Throbs per beat of tempo_bpm for each chord key, lowest first, for example [3, 2] for
    /// three against two. Under just only the first, the root's, is read.
    #[serde(default)]
    pub throbs: Option<Vec<f64>>,
    /// The trimmed panel sharp (default) or flat.
    #[serde(default)]
    pub side: Option<Side>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldBeatClocksParams {
    /// The keys to hold, each a panel and a MIDI key; a key may be held on several panels and a
    /// panel may hold several keys. Needs multi-channel MIDI mode.
    pub notes: Vec<ClockKey>,
    /// What the pots no clock sets sound, and where each set of clocks is anchored: equal
    /// (default), just (on root_note) or current. A chord with ratios_by just needs just.
    #[serde(default)]
    pub base_tuning: Option<BaseTuningParam>,
    /// Root for base_tuning just: a note name (C, C#, Db ... B) or 0 to 11. Default C.
    #[serde(default)]
    pub root_note: Option<String>,
    /// The clocks: each one pair of partials between a reference key and a trimmed key at a rate.
    #[serde(default)]
    pub clocks: Option<Vec<ClockParam>>,
    /// A chord whose unison beats stand in the chord's ratios, between two panels holding the
    /// same keys. May be given with clocks.
    #[serde(default)]
    pub chord: Option<ChordParam>,
    /// Tempo, BPM, for throbs_per_beat and chord throbs.
    #[serde(default)]
    pub tempo_bpm: Option<f64>,
    /// The clock, numbered from 0 in the plan's order (clocks, then the chord's), that would be its
    /// trimmed panel's FINE servo; default the lowest partial on each trimmed panel.
    #[serde(default)]
    pub master_clock: Option<usize>,
    /// Let a panel's FINE carry what its pots cannot reach (default true); false refuses instead.
    #[serde(default)]
    pub fine_spill: Option<bool>,
    /// Read each panel's pots through its calibration (default true). Under a measured table a
    /// calibration made by CC is refused.
    #[serde(default)]
    pub use_calibration: Option<bool>,
    /// Highest partial searched for coincidences and listed in bands, 1 to 16. Default 8.
    #[serde(default)]
    pub max_partial: Option<u32>,
    /// Must be true in this build: return the plan and send nothing.
    #[serde(default)]
    pub dry_run: Option<bool>,
}

fn panel_index(what: &str, v: u8) -> Result<usize, String> {
    if (1..=3).contains(&v) { Ok(usize::from(v - 1)) } else { Err(format!("{what} {v} is not 1, 2 or 3")) }
}

fn held(k: ClockKey, what: &str) -> Result<HeldKey, String> {
    Ok(HeldKey { panel: panel_index(what, k.panel)?, key: k.key })
}

fn tempo(p: &HoldBeatClocksParams, what: &str) -> Result<f64, String> {
    match p.tempo_bpm {
        Some(b) if b.is_finite() && (10.0..=400.0).contains(&b) => Ok(b),
        Some(b) => Err(format!("tempo_bpm {b}: 10 to 400")),
        None => Err(format!("{what} needs tempo_bpm")),
    }
}

/// The planner's request for a call. Checks only what the call itself says; the planner checks
/// it against the notes and the pots.
pub(crate) fn request(p: &HoldBeatClocksParams) -> Result<Request, String> {
    let notes = p.notes.iter().map(|&k| held(k, "note panel")).collect::<Result<Vec<_>, _>>()?;
    let root = match p.root_note.as_deref() {
        None => 0,
        Some(r) => parse_root_note(r).ok_or_else(|| format!("root_note {r:?} is not a note name (C, C#, Db ... B) or 0 to 11"))?,
    };
    let just_chord = p.chord.as_ref().is_some_and(|c| c.ratios_by.unwrap_or(RatiosBy::Just) == RatiosBy::Just);
    let base = match p.base_tuning.unwrap_or(if just_chord { BaseTuningParam::Just } else { BaseTuningParam::Equal }) {
        BaseTuningParam::Equal => BaseTuning::Equal,
        BaseTuningParam::Just => BaseTuning::Just { root },
        BaseTuningParam::Current => BaseTuning::Current,
    };
    let mut clocks = Vec::new();
    for (i, c) in p.clocks.iter().flatten().enumerate() {
        let (rate, throbs) = match (c.rate_hz, c.throbs_per_beat) {
            (Some(r), None) => (r, None),
            (None, Some(t)) if t.is_finite() && (0.25..=16.0).contains(&t) => (beats::tempo_to_beat_hz(tempo(p, &format!("clock {i}'s throbs_per_beat"))?, t), Some(t)),
            (None, Some(t)) => return Err(format!("clock {i}: throbs_per_beat {t}: 0.25 to 16")),
            _ => return Err(format!("clock {i}: give rate_hz or throbs_per_beat, exactly one")),
        };
        clocks.push(ClockSpec {
            reference: held(c.reference, &format!("clock {i} reference panel"))?,
            trim: held(c.trim, &format!("clock {i} trim panel"))?,
            partials: c.partials.map(|[a, b]| (a, b)),
            rate_hz: rate,
            sharp: c.side.unwrap_or(Side::Sharp) == Side::Sharp,
            throbs_per_beat: throbs,
        });
    }
    let chord = match &p.chord {
        None => None,
        Some(c) => {
            let just = c.ratios_by.unwrap_or(RatiosBy::Just) == RatiosBy::Just;
            let throbs = c.throbs.clone().unwrap_or_default();
            if throbs.iter().any(|t| !(t.is_finite() && (0.25..=16.0).contains(t))) {
                return Err(format!("chord throbs {throbs:?}: each 0.25 to 16"));
            }
            let rates = match (c.base_rate_hz, throbs.is_empty(), &c.ratios) {
                (Some(_), false, _) => return Err("chord: give base_rate_hz or throbs, not both".into()),
                (None, false, Some(_)) => return Err("chord: throbs set the rates; leave ratios out".into()),
                (None, false, None) => {
                    let bpm = tempo(p, "chord throbs")?;
                    throbs.iter().map(|t| beats::tempo_to_beat_hz(bpm, *t)).collect()
                }
                (Some(r), true, None) if just => vec![r],
                (Some(_), true, Some(_)) if just => return Err("chord ratios_by just: the tuning sets the ratios; leave ratios out".into()),
                (Some(r), true, Some(ratios)) => {
                    if ratios.is_empty() || ratios.iter().any(|x| !(x.is_finite() && *x > 0.0)) {
                        return Err(format!("chord ratios {ratios:?}: each above 0"));
                    }
                    ratios.iter().map(|x| r * x / ratios[0]).collect()
                }
                (Some(_), true, None) => return Err("chord ratios_by pots needs ratios with base_rate_hz, or throbs".into()),
                (None, true, _) => return Err("chord: give base_rate_hz, or throbs with tempo_bpm".into()),
            };
            Some(ChordSpec {
                reference_panel: panel_index("chord reference_panel", c.reference_panel)?,
                trim_panel: panel_index("chord trim_panel", c.trim_panel)?,
                just,
                rates_hz: rates,
                throbs_per_beat: throbs,
                sharp: c.side.unwrap_or(Side::Sharp) == Side::Sharp,
            })
        }
    };
    let mut req = Request::new(notes, clocks);
    req.base = base;
    req.chord = chord;
    req.max_partial = p.max_partial.unwrap_or(beat_clocks::DEFAULT_MAX_PARTIAL);
    req.fine_spill = p.fine_spill.unwrap_or(true);
    req.master_clock = p.master_clock;
    Ok(req)
}

/// Every float in `v` to 4 decimals, so a plan reads as numbers, not noise.
fn rounded(v: Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => n.as_f64().map_or(Value::Null, |x| json!((x * 1e4).round() / 1e4)),
        Value::Array(a) => Value::Array(a.into_iter().map(rounded).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, x)| (k, rounded(x))).collect()),
        x => x,
    }
}

/// A calibration older than this, seconds, is warned about: keys drift on their own and the
/// plan's figures rest on each key's offset as it was measured.
pub const CALIBRATION_FRESH_S: u64 = 600;
/// How far a key may sit from its last calibration, cents, at most: the spread an uncalibrated
/// panel showed on this unit (2026-12-08: -1 to -21 cents by key; the overnight RIGHT panel -21
/// to -30). Caps the drift an old calibration is charged, and sizes an uncalibrated clock's
/// uncertainty.
pub const UNCALIBRATED_SPREAD_CENTS: f64 = 30.0;

/// A panel's amplitude in the mix, linear, from its channel volume through the measured mixer
/// law (`voice_map::MIXER`, dB re 0.55; under 0.35 extrapolated).
fn mixer_level(volume: f32) -> f64 {
    10f64.powf(f64::from(crate::voice_map::mixer_db(volume)) / 20.0)
}

/// What each clock's figures rest on, written into the plan's JSON `v`: `ages` holds each
/// panel's calibration age in seconds, `None` where none is in use. A clock with an uncalibrated
/// panel has its rate, errors and hold set to null and an `uncertainty_hz` of
/// [`UNCALIBRATED_SPREAD_CENTS`] of drift instead: the keys sit that far off and a unison clock
/// hears all of it. A calibrated clock gets `calibration_drift_hz`, what the drift since its
/// older panel's calibration could cost it at [`beat_clocks::KEY_DRIFT_CENTS_PER_MINUTE`]. Returns
/// the warnings: an uncalibrated panel, and a calibration past [`CALIBRATION_FRESH_S`].
fn rest_on_calibration(plan: &beat_clocks::Plan, ages: [Option<u64>; 3], v: &mut Value) -> Vec<String> {
    let mut warnings = Vec::new();
    let round = |x: f64| (x * 1e4).round() / 1e4;
    for p in v["panels"].as_array_mut().into_iter().flatten() {
        let i = p["panel"].as_u64().map_or(0, |n| n as usize).saturating_sub(1);
        p["calibration_age_s"] = json!(ages.get(i).copied().flatten());
    }
    let mut stale: [Vec<String>; 3] = Default::default();
    let mut uncalibrated = [false; 3];
    for (ci, c) in plan.clocks.iter().enumerate() {
        let ends = [c.reference.panel, c.trim.panel];
        let clock = &mut v["clocks"][ci];
        if ends.iter().any(|&p| ages[p].is_none()) {
            for f in ["planned_hz", "error_hz", "error_pct", "error_bpm", "rounding_within_tolerance", "hold_cents", "hold_minutes"] {
                clock[f] = Value::Null;
            }
            for rung in clock["ladder"].as_array_mut().into_iter().flatten() {
                rung["planned_hz"] = Value::Null;
            }
            clock["uncertainty_hz"] = json!(round(UNCALIBRATED_SPREAD_CENTS * c.drift_hz_per_cent));
            ends.iter().filter(|&&p| ages[p].is_none()).for_each(|&p| uncalibrated[p] = true);
            continue;
        }
        let oldest = ends.iter().filter_map(|&p| ages[p]).max().unwrap_or(0);
        let cents = (oldest as f64 / 60.0 * beat_clocks::KEY_DRIFT_CENTS_PER_MINUTE).min(UNCALIBRATED_SPREAD_CENTS);
        let cost = cents * c.drift_hz_per_cent;
        clock["calibration_drift_hz"] = json!(round(cost));
        for &p in &ends {
            if ages[p].is_some_and(|a| a > CALIBRATION_FRESH_S) {
                stale[p].push(format!("clock {ci} up to {cost:.3} Hz"));
            }
        }
    }
    for p in 0..3 {
        if uncalibrated[p] {
            warnings.push(format!(
                "{} is uncalibrated: each key sits off by its own drift (up to about {UNCALIBRATED_SPREAD_CENTS} cents on this \
                 unit), which a unison clock hears whole, so its clocks' rates and errors are null and uncertainty_hz says how far \
                 off they may beat. Run calibrate_tuning right before the take.",
                beat_clocks::PANEL_NAMES[p]
            ));
        }
        if let Some(age) = ages[p].filter(|_| !stale[p].is_empty()) {
            let cents = (age as f64 / 60.0 * beat_clocks::KEY_DRIFT_CENTS_PER_MINUTE).min(UNCALIBRATED_SPREAD_CENTS);
            warnings.push(format!(
                "{}'s calibration is {age} s old, past the {CALIBRATION_FRESH_S} s a plan trusts: at the worst drift measured its \
                 keys may have moved {cents:.1} cents since, which costs {}. Run calibrate_tuning right before the take.",
                beat_clocks::PANEL_NAMES[p],
                stale[p].join(", ")
            ));
        }
    }
    warnings
}

impl Ps3300McpServer {
    /// Check a hold_beat_clocks call and plan it. Plays and sends nothing.
    fn plan_clocks(&self, p: &HoldBeatClocksParams) -> Result<Value, Vec<String>> {
        if p.dry_run != Some(true) {
            return Err(vec![format!(
                "{TOOL} plans only in this build: pass dry_run true. The live hold (pots by 41h dump, a FINE servo on one \
                 clock a panel, a pot nudger for the rest) is not built yet; hold_beating_drone holds one clock live. Nothing \
                 was sent."
            )]);
        }
        self.midi_mode().require_per_panel().map_err(|e| vec![e])?;
        let req = request(p).map_err(|e| vec![e])?;
        let laws = self.engine().pot_law();
        let use_calibration = p.use_calibration.unwrap_or(true);
        let mut panels_used: Vec<usize> = req.notes.iter().map(|k| k.panel).collect();
        panels_used.sort_unstable();
        panels_used.dedup();
        if use_calibration {
            calibrations_readable(self, &panels_used, laws, TOOL).map_err(|e| vec![e])?;
        }
        // FINE and the pots are read as they stand. A job (a drone's FINE servo, a policy, a
        // trajectory job), the window's Stage run or a MIDI playback may be moving them and put
        // its own back when it ends, so the plan would rest on a passing value. A held drone
        // claim lives inside its job, so the running job covers it.
        let mut busy: Vec<String> = Vec::new();
        if let Some((id, tool)) = self.jobs().running() {
            busy.push(format!("job {id} ({tool}) is running"));
        }
        if let Some(why) = self.window_run_refusal() {
            busy.push(why.split_once(". ").map_or(why.clone(), |(a, _)| a.to_string()));
        }
        if self.engine().playback_panels().is_some() {
            busy.push("a MIDI playback is running".into());
        }
        if !busy.is_empty() && req.base == BaseTuning::Current {
            return Err(vec![format!(
                "base_tuning current reads the pots as they stand, and {}: they may be passing values that change when it ends. \
                 Plan again once it has ended, or use base_tuning equal or just",
                busy.join(" and ")
            )]);
        }
        let sem = self.engine().read(|s| s.semantic());
        let off: Vec<String> = panels_used
            .iter()
            .filter(|&&q| !sem.mixer.channel_on(q) || sem.mixer.channel_volume(q) <= 0.0)
            .map(|q| format!("{} ({})", q + 1, beat_clocks::PANEL_NAMES[*q]))
            .collect();
        if !off.is_empty() {
            return Err(vec![format!("panel {} is off in the mixer, so its keys would not sound; turn its channel on first", off.join(", "))]);
        }
        let corrections = self.corrections();
        let (fine, pots) = (self.engine().sounding_fine_cents(), self.engine().sounding_pot_cents());
        let models: [PanelModel; 3] = std::array::from_fn(|i| PanelModel {
            law: laws.for_panel(i),
            correction: if use_calibration { corrections[i].map(|c| c.correction) } else { None },
            offset_semitones: f64::from(measure::sounding_offset(&sem, Some(i))),
            fine_now_cents: f64::from(fine[i]),
            pots_now_sent: pots[i],
            level: mixer_level(sem.mixer.channel_volume(i)),
        });
        let plan = beat_clocks::plan(&req, &models)?;
        let ages: [Option<u64>; 3] = std::array::from_fn(|i| if use_calibration { corrections[i].map(|c| c.age_s) } else { None });
        let mut v = rounded(json!(plan));
        let mut warnings = plan.warnings.clone();
        warnings.extend(rest_on_calibration(&plan, ages, &mut v));
        for b in &busy {
            warnings.push(format!(
                "{b}: FINE and the pots were read as they stand now, and the plan's fine_shift_cents and pots rest on them; plan \
                 again once it has ended"
            ));
        }
        v["warnings"] = json!(warnings);
        v["pot_law_in_use"] = laws.describe_all();
        v["base_tuning"] = json!(format!("{:?}", req.base));
        v["dry_run"] = json!(true);
        v["note"] = json!(
            "Nothing was sent. Each pot goes out at its 10-bit value (pots_ten_bit) by 41h dump under a measured table; FINE \
             moves only where fine_shift_cents is not 0. Rates and errors are what the pots as placed give through the pot law \
             and each key's calibrated offset (null where a panel is uncalibrated); keys drift on their own, up to about 1 cent \
             over minutes (drift_hz_per_cent, hold_minutes, calibration_drift_hz)."
        );
        Ok(v)
    }
}

#[tool_router(router = beat_clock_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// hold_beat_clocks's description in full, served under the guide's Tool details.
    pub(crate) const HOLD_BEAT_CLOCKS_DETAILS: &str = "Plan rhythm made by tuning alone: beat clocks between panels (multi-channel mode). Each panel has one \
            TEMPERAMENT pot per pitch class serving every octave, so a detune between one key on two panels beats at r, \
            2r, 4r and 8r on four held octaves. Give the held notes and either clocks (a reference key, a trimmed key on \
            another panel or class, the partials that beat, found at the base tuning if left out, and a rate_hz or \
            throbs_per_beat of tempo_bpm) or a chord (reference_panel and trim_panel holding the same keys; ratios_by just, \
            the default, tunes both panels just on root_note and offsets the trimmed panel on FINE alone so the unisons beat \
            4:5:6 on a major triad; ratios_by pots gives each key its own rate from ratios with base_rate_hz or throbs with \
            tempo_bpm, 3 against 2 at 90 BPM is 4.5 and 3 Hz). The pots are nodes of a graph: clocks LEFT to CENTER and \
            CENTER to RIGHT on one class fix LEFT to RIGHT (reported as derived_clocks), a clock that closes a loop \
            elsewhere is refused naming the loop, and a second clock on the same two pots an octave up must ask twice the \
            rate. Every pot goes through the panel's pot law and its calibration (pots_ten_bit, the middle of a level under \
            the measured table), and each clock reports its planned rate, error in Hz, % and BPM, the worst rounding (half \
            each pot's own level, summed round a loop, its size in Hz set by the coincident partial: about 0.018 Hz at 65 Hz, \
            0.144 at 523), what a cent of drift costs and how long it holds within one BPM, its depth with the mixer levels, \
            the octave ladder (each rung marked pulse or roughness), its band (partials inside, rates, muddy when several \
            rates share it, refused when the nearest other partial leaves no room for the rate) and its servo role (never \
            master with both keys on one panel). An uncalibrated panel's clocks get null rates and an uncertainty_hz; an old \
            calibration is warned about with what its drift could cost. Where a panel's pots cannot reach (8 Hz \
            at C3 is 103 cents, the table about -35 to +37 a pot) FINE carries the common part (fine_spill), or the plan is \
            refused. Incidental beats between held keys from 0.2 to 20 Hz are listed. This build plans only: dry_run must \
            be true, and nothing is sent; hold_beating_drone holds one clock live.";

    #[tool(
        description = "Plan rhythm made by tuning alone: beat clocks between panels (multi-channel mode). Each panel has one \
            TEMPERAMENT pot per pitch class, so a detune between one key on two panels beats at r, 2r, 4r and 8r on four held \
            octaves. Give the held notes and either clocks (a reference key, a trimmed key, and a rate_hz or throbs_per_beat \
            of tempo_bpm) or a chord. Each clock reports its planned rate and error, its rounding, what drift costs and its \
            octave ladder. This build plans only: dry_run must be true and nothing is sent; hold_beating_drone holds one clock \
            live. Full rules: the guide's Tool details.",
        annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn hold_beat_clocks(&self, params: Parameters<HoldBeatClocksParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("hold_beat_clocks");
        match self.plan_clocks(&params.0) {
            Ok(v) => ok(v),
            Err(refusals) => {
                let text = format!("{TOOL} refused, nothing was sent:\n- {}", refusals.join("\n- "));
                tracing::warn!("{text}");
                fail(text)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_audio::analysis::midi_to_hz;
    use ps3300_audio::beat::{self, BeatOptions};
    use ps3300_core::beat_clocks::Plan;
    use ps3300_core::pot_law::InUse;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::scala::TuningCorrection;
    use ps3300_midi::{Engine, EngineConfig};

    const SR: u32 = 16_000;
    /// Footage and COARSE per panel, semitones from the key: LEFT and CENTER at 8' (key 48 sounds
    /// C2), RIGHT at 4' (key 48 sounds C3).
    const FOOT: [f64; 3] = [-12.0, -12.0, 0.0];
    /// The FINE each panel's calibration was made at, cents.
    const CAL_FINE: [f32; 3] = [0.0, 7.0, -4.0];
    /// FINE as the synth holds it now, cents: LEFT 3 and CENTER 5 cents past their calibrations.
    const FINE_NOW: [f64; 3] = [3.0, 12.0, -4.0];
    /// Each key's offset over the table as a calibration would measure it, cents, C to B.
    const OFFSETS: [[f32; 12]; 3] = [
        [-20.0, 17.0, 13.0, 9.0, 5.0, 1.0, -3.0, -7.0, -11.0, -15.0, -19.0, 18.0],
        [-9.0, -13.0, -17.0, 20.0, 16.0, 12.0, 8.0, 4.0, 0.0, -4.0, -8.0, -12.0],
        [2.0, -2.0, -6.0, -10.0, -14.0, -18.0, 19.0, 15.0, 11.0, 7.0, 3.0, -1.0],
    ];

    fn table_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(ps3300_core::pot_law::TABLE_PATH)
    }

    fn shipped() -> InUse {
        let t = InUse::read(&table_path());
        assert!(t.table(), "{}", table_path().display());
        t
    }

    fn models() -> [PanelModel; 3] {
        let law = shipped();
        std::array::from_fn(|pi| PanelModel {
            law: law.for_panel(pi),
            correction: Some(TuningCorrection { table_offset_cents: Some(OFFSETS[pi]), fine_cents: CAL_FINE[pi], ..Default::default() }),
            offset_semitones: FOOT[pi],
            fine_now_cents: FINE_NOW[pi],
            pots_now_sent: [0.0; 12],
            level: 1.0,
        })
    }

    /// The cents the shipped table gives pot `pc` of `panel` at 10-bit `ten_bit`, read from the
    /// table file as plain JSON: the run that holds the value, from the pot's own levels or the
    /// panel's.
    fn table_cents(panel: usize, pc: usize, ten_bit: u16) -> f64 {
        let text = std::fs::read_to_string(table_path()).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        let p = &v["panels"][["LEFT", "CENTER", "RIGHT"][panel]];
        let name = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"][pc];
        let runs = p["pots"][name]["levels"].as_array().or(p["levels"].as_array()).unwrap();
        let run = runs.iter().find(|r| (r[0].as_u64().unwrap()..=r[1].as_u64().unwrap()).contains(&u64::from(ten_bit))).expect("the pot is inside the table");
        run[2].as_f64().unwrap()
    }

    fn params(v: Value) -> HoldBeatClocksParams {
        serde_json::from_value(v).unwrap()
    }

    fn plan_of(v: Value) -> Plan {
        beat_clocks::plan(&request(&params(v)).unwrap(), &models()).unwrap()
    }

    /// The synth input for `plan`: every held key worked out without the planner's model (no
    /// `scala::pot_sounds`, no pot law, no `fine_part`): the 10-bit pot the plan sends looked up
    /// in the table file ([`table_cents`]), plus the key's [`OFFSETS`], plus FINE as sent (its
    /// 10-bit value when the plan moves it, else [`FINE_NOW`]) less [`CAL_FINE`], one cent of
    /// pitch a cent of FINE (measured 0.188 to 0.194 cents a 10-bit step against 0.1955,
    /// `beats::FINE_TEN_BIT_STEP_CENTS`), on the key's own [`FOOT`]. A sawtooth with the measured
    /// partial levels (1/k to h10, reference/measured-response.md), for `seconds`.
    fn render(plan: &Plan, notes: &[(usize, u8)], seconds: f64) -> Vec<f32> {
        let freqs: Vec<f64> = notes
            .iter()
            .map(|&(pi, key)| {
                let pp = plan.panels.iter().find(|p| p.panel == pi + 1).expect("the panel is planned");
                let pc = usize::from(key % 12);
                let fine = pp.fine_ten_bit.map_or(FINE_NOW[pi], |v| f64::from(ps3300_core::codec::ten_bit_to_bipolar(v, 100.0)));
                let cents = table_cents(pi, pc, pp.pots_ten_bit[pc]) + f64::from(OFFSETS[pi][pc]) + fine - f64::from(CAL_FINE[pi]);
                f64::from(midi_to_hz(f32::from(key) + FOOT[pi] as f32)) * (cents / 1200.0).exp2()
            })
            .collect();
        let n = (seconds * f64::from(SR)) as usize;
        let mut x = vec![0.0f32; n];
        for f in freqs {
            for h in (1..=10u32).filter(|&h| f64::from(h) * f < 0.45 * f64::from(SR)) {
                let w = 2.0 * std::f64::consts::PI * f * f64::from(h) / f64::from(SR);
                let a = 0.05 / f64::from(h);
                for (i, s) in x.iter_mut().enumerate() {
                    *s += (a * (w * i as f64).sin()) as f32;
                }
            }
        }
        x
    }

    fn read(x: &[f32], center: f64, band: f64) -> beat::BeatReading {
        beat::estimate(x, SR, center, BeatOptions { band_hz: band, min_hz: 0.2, max_hz: 12.0, ..BeatOptions::default() }).expect("a beat reads")
    }

    /// The planner's widest band and servo range are the estimator's and the servo's own.
    /// Seen failing with MAX_BAND_HZ set to 10: "assertion `left == right` failed, left: 10.0".
    #[test]
    fn the_planners_band_is_the_estimators() {
        assert_eq!(beat_clocks::MAX_BAND_HZ, beat::DEFAULT_BAND_HZ);
        assert_eq!((BeatOptions::default().min_hz, BeatOptions::default().max_hz), (beats::MIN_BEAT_HZ, beats::MAX_BEAT_HZ));
    }

    /// Synthetic audio from the planned pots: the estimator reads each clock at its requested
    /// rate within the plan's worst rounding plus 0.5%, the estimator's own tolerance. Two clocks
    /// on C2 and G2 (1 and 1.5 Hz), one at 3 Hz on E3, and LEFT's D2 against RIGHT's D3 at 4'
    /// (partials 2 and 1) at 1.2 Hz, with LEFT's and CENTER's FINE off their calibrations'.
    /// Seen failing with CENTER's pots rendered one level above what the plan sends
    /// (`pots_ten_bit[pc] + 5`): "clock 0 read 1.0287 Hz for 1.0000 (worst rounding 0.0183)". The
    /// same shift on both panels passed: the two pots move together and the beat does not change.
    /// Seen failing again, with the render worked out apart from the planner: with `fine_part` in
    /// the planner adding the calibration's FINE instead of taking it away, "clock 0 read 0.4522
    /// Hz for 1.0000" (and the ladder and just chord tests with it); with the planner reading
    /// every panel at LEFT's footage, the assertion that clock 3 beats partials 2 and 1.
    #[test]
    fn rendered_clocks_read_at_their_requested_rates() {
        let notes = [(0usize, 48u8), (1, 48), (0, 55), (1, 55), (0, 64), (1, 64), (0, 50), (2, 50)];
        let plan = plan_of(json!({
            "notes": notes.iter().map(|&(p, k)| json!({"panel": p + 1, "key": k})).collect::<Vec<_>>(),
            "clocks": [
                {"reference": {"panel": 1, "key": 48}, "trim": {"panel": 2, "key": 48}, "rate_hz": 1.0},
                {"reference": {"panel": 1, "key": 55}, "trim": {"panel": 2, "key": 55}, "rate_hz": 1.5},
                {"reference": {"panel": 1, "key": 64}, "trim": {"panel": 2, "key": 64}, "rate_hz": 3.0},
                {"reference": {"panel": 1, "key": 50}, "trim": {"panel": 3, "key": 50}, "rate_hz": 1.2}
            ],
            "dry_run": true
        }));
        assert_eq!(plan.clocks[3].partials, [2, 1], "{:#?}", plan.clocks[3]);
        let x = render(&plan, &notes, 6.3);
        for c in &plan.clocks {
            let r = read(&x, c.band.center_hz, c.band.band_hz);
            let allowed = c.worst_rounding_hz + 0.005 * c.target_hz;
            assert!(
                (r.rate_hz - c.target_hz).abs() <= allowed,
                "clock {} read {:.4} Hz for {:.4} (worst rounding {:.4})",
                c.index,
                r.rate_hz,
                c.target_hz,
                c.worst_rounding_hz
            );
            assert!(r.confidence > 0.8, "clock {}: {r:?}", c.index);
        }
    }

    /// The octave ladder by ear: one clock at 1 Hz on C2 with C3, C4 and C5 held on both panels;
    /// each rung's band reads 1, 2, 4 and 8 Hz within the rounding (which doubles with the rung)
    /// plus 0.5%.
    /// Seen failing with the planner's ladder rows read at the clock's own keys instead of each
    /// rung's: "rung 1 read 0.9928 Hz for 2.0000".
    #[test]
    fn a_rendered_ladder_doubles_each_octave() {
        let notes: Vec<(usize, u8)> = [48u8, 60, 72, 84].iter().flat_map(|&k| [(0, k), (1, k)]).collect();
        let plan = plan_of(json!({
            "notes": notes.iter().map(|&(p, k)| json!({"panel": p + 1, "key": k})).collect::<Vec<_>>(),
            "clocks": [{"reference": {"panel": 1, "key": 48}, "trim": {"panel": 2, "key": 48}, "rate_hz": 1.0}],
            "dry_run": true
        }));
        let c = &plan.clocks[0];
        assert_eq!(c.ladder.len(), 4);
        let x = render(&plan, &notes, 6.3);
        for (m, rung) in c.ladder.iter().enumerate() {
            let want = c.target_hz * 2f64.powi(m as i32);
            let r = read(&x, rung.coincident_hz + rung.planned_hz / 2.0, beat_clocks::MAX_BAND_HZ);
            let allowed = c.worst_rounding_hz * 2f64.powi(m as i32) + 0.005 * want;
            assert!((r.rate_hz - want).abs() <= allowed, "rung {m} read {:.4} Hz for {want:.4}", r.rate_hz);
        }
    }

    /// A just C-E-G on LEFT and CENTER with the root at 1 Hz: by ear 1, 1.25 and 1.5 Hz, 4:5:6.
    /// Seen failing with every voice's rate taken from the root's frequency in the planner: "E
    /// read 0.9863 Hz for 0.9921" (the message prints the plan's target; the test wants 1.25).
    #[test]
    fn a_rendered_just_chord_beats_four_five_six() {
        let notes: Vec<(usize, u8)> = [48u8, 52, 55].iter().flat_map(|&k| [(0, k), (1, k)]).collect();
        let plan = plan_of(json!({
            "notes": notes.iter().map(|&(p, k)| json!({"panel": p + 1, "key": k})).collect::<Vec<_>>(),
            "chord": {"reference_panel": 1, "trim_panel": 2, "base_rate_hz": 1.0},
            "dry_run": true
        }));
        let x = render(&plan, &notes, 6.3);
        for (c, (name, want)) in plan.clocks.iter().zip([("C", 1.0), ("E", 1.25), ("G", 1.5)]) {
            let r = read(&x, c.band.center_hz, c.band.band_hz);
            assert!((r.rate_hz - want).abs() <= c.worst_rounding_hz + 0.005 * want, "{name} read {:.4} Hz for {:.4}", r.rate_hz, c.target_hz);
        }
    }

    /// LEFT, CENTER and RIGHT on one C3 (keys 60 at 8', key 48 on RIGHT at 4'): the LEFT to
    /// CENTER band holds three partials beating at 1, 2 and 3 Hz, so it is flagged muddy, and a
    /// reading there is not the clock's 2 Hz alone.
    /// Seen failing with the muddy flag never set: the `c.band.muddy` assertion.
    #[test]
    fn a_muddy_band_is_flagged_and_does_not_read_as_its_clock() {
        let three = [(0usize, 60u8), (1, 60), (2, 48)];
        let plan = plan_of(json!({
            "notes": three.iter().map(|&(p, k)| json!({"panel": p + 1, "key": k})).collect::<Vec<_>>(),
            "clocks": [
                {"reference": {"panel": 1, "key": 60}, "trim": {"panel": 2, "key": 60}, "rate_hz": 2.0},
                {"reference": {"panel": 2, "key": 60}, "trim": {"panel": 3, "key": 48}, "rate_hz": 1.0}
            ],
            "dry_run": true
        }));
        let c = &plan.clocks[0];
        assert!(c.band.muddy, "{:#?}", c.band);
        let x = render(&plan, &three, 6.3);
        let muddy = read(&x, c.band.center_hz, c.band.band_hz);
        assert!((muddy.rate_hz - 2.0).abs() > c.tolerance_hz, "the muddy band read its clock's rate: {muddy:?}");
    }

    fn server(tag: &str) -> Ps3300McpServer {
        let dir = ps3300_core::test_dir::fresh(&format!("clocks-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, pot_law: shipped(), ..Default::default() });
        Ps3300McpServer::new(Some(&dir), engine, PresetLibrary::new(dir.join("presets")))
    }

    fn text(r: &CallToolResult) -> String {
        r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default()
    }

    /// Through the tool: a dry run plans and changes nothing; a call without dry_run is refused
    /// and says so; a refusal from the planner comes back whole.
    /// Seen failing with the dry_run check off: the call without dry_run came back with is_error
    /// Some(false).
    #[tokio::test(flavor = "multi_thread")]
    async fn the_tool_plans_on_a_dry_run_and_refuses_anything_else() {
        let s = server("tool");
        let before = s.engine().live_patch();
        let undo = s.engine().read(|st| st.history.len().0);
        let notes = json!([{"panel": 1, "key": 48}, {"panel": 2, "key": 48}, {"panel": 1, "key": 60}, {"panel": 2, "key": 60}]);
        let clock = json!({"reference": {"panel": 1, "key": 48}, "trim": {"panel": 2, "key": 48}, "throbs_per_beat": 1});
        let r = s.hold_beat_clocks(Parameters(params(json!({"notes": notes, "clocks": [clock], "tempo_bpm": 60, "dry_run": true})))).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text(&r));
        let v: Value = serde_json::from_str(&text(&r)).unwrap();
        assert_eq!(v["clocks"][0]["target_hz"], 1.0, "{v:#}");
        assert_eq!(v["clocks"][0]["ladder"].as_array().unwrap().len(), 2, "{v:#}");
        assert!(v["note"].as_str().unwrap().starts_with("Nothing was sent"));
        assert!(v["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("uncalibrated")), "{v:#}");
        assert!(v["clocks"][0]["planned_hz"].is_null() && v["clocks"][0]["uncertainty_hz"].as_f64().unwrap() > 0.5, "{v:#}");
        assert_eq!(s.engine().live_patch(), before, "a dry run changes nothing");
        assert_eq!(s.engine().read(|st| st.history.len().0), undo);
        let live = s.hold_beat_clocks(Parameters(params(json!({"notes": notes, "clocks": [clock], "tempo_bpm": 60})))).await.unwrap();
        assert_eq!(live.is_error, Some(true));
        assert!(text(&live).contains("plans only in this build"), "{}", text(&live));
        let bad = json!({"reference": {"panel": 1, "key": 60}, "trim": {"panel": 2, "key": 60}, "rate_hz": 3.0});
        let r = s.hold_beat_clocks(Parameters(params(json!({"notes": notes, "clocks": [clock, bad], "tempo_bpm": 60, "dry_run": true})))).await.unwrap();
        assert_eq!(r.is_error, Some(true));
        assert!(text(&r).contains("one pot serves every octave"), "{}", text(&r));
        assert_eq!(s.engine().live_patch(), before);
    }

    /// A plan says what its figures rest on: LEFT calibrated 90 s ago, CENTER an hour ago, RIGHT
    /// not at all. The LEFT to CENTER clock keeps its rate, carries what an hour of drift could
    /// cost it (20.4 cents at the worst rate measured) and CENTER's age is warned about; the LEFT
    /// to RIGHT clock has its rate and errors null and an uncertainty of 30 cents of drift. Each
    /// panel's age is in the plan.
    /// Seen failing with the stale check off (`a > u64::MAX`): the warning assertion, only
    /// "RIGHT is uncalibrated" warned; and with the uncalibrated clock left as planned:
    /// "left: Number(1.0083), right: Null" on its planned_hz.
    #[test]
    fn a_plan_says_what_its_figures_rest_on() {
        let notes = [(0usize, 48u8), (1, 48), (0, 60), (2, 48)];
        let plan = plan_of(json!({
            "notes": notes.iter().map(|&(p, k)| json!({"panel": p + 1, "key": k})).collect::<Vec<_>>(),
            "clocks": [
                {"reference": {"panel": 1, "key": 48}, "trim": {"panel": 2, "key": 48}, "rate_hz": 1.0},
                {"reference": {"panel": 1, "key": 60}, "trim": {"panel": 3, "key": 48}, "rate_hz": 1.0}
            ],
            "dry_run": true
        }));
        let mut v = rounded(json!(plan));
        let w = rest_on_calibration(&plan, [Some(90), Some(3600), None], &mut v);
        let ages: Vec<Value> = v["panels"].as_array().unwrap().iter().map(|p| p["calibration_age_s"].clone()).collect();
        assert_eq!(ages, [json!(90), json!(3600), Value::Null]);
        let c0 = &v["clocks"][0];
        assert!(c0["planned_hz"].is_number(), "{c0:#}");
        let want = 20.4 * plan.clocks[0].drift_hz_per_cent;
        assert!((c0["calibration_drift_hz"].as_f64().unwrap() - want).abs() < 1e-4, "{c0:#}");
        assert!(w.iter().any(|x| x.starts_with("CENTER's calibration is 3600 s old") && x.contains("clock 0 up to")), "{w:?}");
        assert!(!w.iter().any(|x| x.starts_with("LEFT's calibration")), "{w:?}");
        let c1 = &v["clocks"][1];
        assert_eq!(c1["planned_hz"], Value::Null, "{c1:#}");
        assert!(c1["error_hz"].is_null() && c1["rounding_within_tolerance"].is_null() && c1["ladder"][0]["planned_hz"].is_null(), "{c1:#}");
        assert!((c1["uncertainty_hz"].as_f64().unwrap() - 30.0 * plan.clocks[1].drift_hz_per_cent).abs() < 1e-4, "{c1:#}");
        assert!(w.iter().any(|x| x.starts_with("RIGHT is uncalibrated")), "{w:?}");
    }

    /// While a job runs, the plan says FINE and the pots may be passing values, and base_tuning
    /// current, which reads them, is refused until it ends.
    /// Seen failing with the running-job check off (`.filter(|_| false)` on `jobs().running()`):
    /// the warning assertion, the plan's warnings naming no job.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_plan_made_under_a_running_job_says_so() {
        let s = server("busy");
        let id = s
            .jobs()
            .start(
                "hold_beating_drone",
                "test",
                std::time::Duration::from_secs(30),
                Box::pin(async {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    Ok(CallToolResult::success(vec![]))
                }),
            )
            .unwrap();
        let notes = json!([{"panel": 1, "key": 48}, {"panel": 2, "key": 48}]);
        let clock = json!({"reference": {"panel": 1, "key": 48}, "trim": {"panel": 2, "key": 48}, "rate_hz": 1.0});
        let r = s.hold_beat_clocks(Parameters(params(json!({"notes": notes, "clocks": [clock], "dry_run": true})))).await.unwrap();
        assert_ne!(r.is_error, Some(true), "{}", text(&r));
        let v: Value = serde_json::from_str(&text(&r)).unwrap();
        assert!(v["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains(&format!("job {id} (hold_beating_drone) is running"))), "{v:#}");
        let r = s.hold_beat_clocks(Parameters(params(json!({"notes": notes, "clocks": [clock], "base_tuning": "current", "dry_run": true})))).await.unwrap();
        s.jobs().cancel(&id);
        assert_eq!(r.is_error, Some(true), "{}", text(&r));
        assert!(text(&r).contains("base_tuning current reads the pots as they stand"), "{}", text(&r));
    }

    /// No path in this module writes a program slot or sends anything to the synth.
    /// Seen failing with a `"write_program_slot"` string put in plan_clocks: "write_program_slot
    /// in beat_clock_tools.rs".
    #[test]
    fn nothing_here_writes_a_slot_or_sends() {
        let src = include_str!("beat_clock_tools.rs");
        let code: String = src.split_once("\n#[cfg(test)]").map_or(src, |(c, _)| c).lines().filter(|l| !l.trim_start().starts_with("//")).collect();
        for needle in ["write_program_slot", "0x4D", "0x4d", "write_pitch", "write_pots", "sustain(", "trim_fine", "apply_semantic"] {
            assert!(!code.contains(needle), "{needle} in beat_clock_tools.rs");
        }
    }
}
