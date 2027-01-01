//! Per-unit profiles. Each PS-3300 drifts on its own: this unit read 10 to 12 cents flat on average
//! per panel on 2026-12-09 (`reference/measured-response.md`, tuning calibration), and by key from
//! 1 to 21 cents. So what `calibrate_tuning` measures on each panel, and curve fits per panel, are
//! kept per unit, and a preset that stores its intended pitch gets the unit's correction added
//! when it loads instead of carrying one unit's drift in its FINE values.
//!
//! A profile is keyed by the identity the synth sends back to a Device Inquiry: manufacturer,
//! family and member. That reply carries no serial number, so two PS-3300 FS units share a key.
//! Profiles are JSON files under `<data dir>/ps3300/profiles`, written through a [`SaveJail`].

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::curve_fit::FittedCurve;
use crate::pot_law::InUse;
use crate::preset::{PresetFile, safe_stem};
use crate::save_jail::{SaveJail, write_replacing};
use crate::scala::TuningCorrection;
use crate::semantic::PartialSemanticPatch;

pub const PROFILE_FORMAT: &str = "ps3300-unit-profile";
pub const PROFILE_VERSION: u32 = 1;
/// FINE and the TEMPERAMENT pots reach +/-100 cents.
const TRIM_CENTS: f32 = 100.0;
const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

/// What the synth said it is, and the key its profile is filed under.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitIdentity {
    /// File stem and lookup key, from manufacturer, family and member.
    pub key: String,
    /// The reply as the engine describes it, e.g. "Korg PS-3300, firmware [3, 0, 1, 0]".
    pub description: String,
    pub manufacturer: Vec<u8>,
    pub family: u16,
    pub member: u16,
    /// Software revision bytes from the latest reply. Not part of the key, so a firmware
    /// update keeps the profile.
    pub firmware: [u8; 4],
}

/// The key for a Device Inquiry identity, e.g. "mfr42-family00ee-member0001".
pub fn unit_key(manufacturer: &[u8], family: u16, member: u16) -> String {
    let m: String = manufacturer.iter().map(|b| format!("{b:02x}")).collect();
    format!("mfr{m}-family{family:04x}-member{member:04x}")
}

impl UnitIdentity {
    pub fn new(description: impl Into<String>, manufacturer: &[u8], family: u16, member: u16, firmware: [u8; 4]) -> Self {
        Self {
            key: unit_key(manufacturer, family, member),
            description: description.into(),
            manufacturer: manufacturer.to_vec(),
            family,
            member,
            firmware,
        }
    }
}

/// One panel's tuning as calibrate_tuning measured it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelTuning {
    /// Wall clock when the takes ended, seconds since the Unix epoch.
    pub measured_at_unix_s: u64,
    /// Minutes the synth had been switched on, when the caller knew it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes_since_power_on: Option<f32>,
    /// Measured minus target per pitch class, C to B, cents; null where a key did not measure.
    pub error_cents: [Option<f32>; 12],
    /// The pitch each key was aimed at, C to B, cents from equal temperament.
    pub target_cents: [f32; 12],
    /// FINE that centres the keys, cents.
    pub fine_cents: f32,
    /// Each proposed TEMPERAMENT pot minus its target, C to B, cents.
    pub pot_cents: [f32; 12],
    /// Each pot's own gain, cents sounded per cent sent, C to B, from calibrate_tuning with
    /// `pot_gains`; null where never measured. A later run without `pot_gains` keeps these.
    #[serde(default, skip_serializing_if = "no_gains")]
    pub pot_gain: [Option<f32>; 12],
    /// When the newest of those gains was measured, seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pot_gain_measured_at_unix_s: Option<u64>,
    /// Under a measured pot law table, each key's offset over the table's level, C to B, cents
    /// (`TuningCorrection::table_offset_cents`); absent for a calibration made by CC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_offset_cents: Option<[f32; 12]>,
}

fn no_gains(g: &[Option<f32>; 12]) -> bool {
    g.iter().all(Option::is_none)
}

impl PanelTuning {
    /// The correction to add to a preset's intended FINE and TEMPERAMENT, with the pots' gains.
    pub fn correction(&self) -> TuningCorrection {
        TuningCorrection {
            fine_cents: self.fine_cents,
            pot_cents: self.pot_cents,
            pot_gain: self.pot_gain,
            target_cents: self.target_cents,
            table_offset_cents: self.table_offset_cents,
        }
    }

    /// This tuning with every gain it lacks taken from `older`, which keeps its time when it
    /// supplies them all.
    fn keeping_gains_of(mut self, older: &PanelTuning) -> Self {
        let mut took = false;
        for k in 0..12 {
            if self.pot_gain[k].is_none() && older.pot_gain[k].is_some() {
                self.pot_gain[k] = older.pot_gain[k];
                took = true;
            }
        }
        if took && self.pot_gain_measured_at_unix_s.is_none() {
            self.pot_gain_measured_at_unix_s = older.pot_gain_measured_at_unix_s;
        }
        self
    }
}

fn f32_at(v: &Value) -> Option<f32> {
    v.as_f64().map(|x| x as f32)
}

fn twelve<T: Copy>(v: &Value, read: impl Fn(&Value) -> Option<T>) -> Option<[T; 12]> {
    let a = v.as_array().filter(|a| a.len() == 12)?;
    let items: Vec<T> = a.iter().map(read).collect::<Option<Vec<T>>>()?;
    items.try_into().ok()
}

/// The panels a calibrate_tuning result proposed a correction for, read from the result as the
/// tool returns it (`reference/calibration/2026-12-09-before.json` is one). A panel with no
/// proposal is `None`.
pub fn tunings_from_calibration(result: &Value) -> [Option<PanelTuning>; 3] {
    let target = twelve(&result["target_cents"], f32_at).unwrap_or([0.0; 12]);
    let at = result["measured_at_unix_s"].as_u64().unwrap_or(0);
    let minutes = f32_at(&result["minutes_since_power_on"]);
    let mut out: [Option<PanelTuning>; 3] = [None, None, None];
    for p in result["panels"].as_array().into_iter().flatten() {
        let Some(i) = p["panel"].as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| (1..=3).contains(n)).map(|n| n - 1) else {
            continue;
        };
        let pr = &p["proposal"];
        let (Some(fine), Some(pots), Some(errors)) =
            (f32_at(&pr["fine_cents"]), twelve(&pr["temperament_cents"], f32_at), twelve(&pr["error_cents"], |e| Some(f32_at(e))))
        else {
            continue;
        };
        let pot_gain = twelve(&p["pot_gains"]["gain"], |g| Some(f32_at(g))).unwrap_or([None; 12]);
        out[i] = Some(PanelTuning {
            measured_at_unix_s: at,
            minutes_since_power_on: minutes,
            error_cents: errors,
            target_cents: target,
            fine_cents: fine,
            pot_cents: std::array::from_fn(|k| pots[k] - target[k]),
            pot_gain,
            pot_gain_measured_at_unix_s: (!no_gains(&pot_gain)).then_some(at),
            table_offset_cents: twelve(&pr["table_offset_cents"], f32_at),
        });
    }
    out
}

/// Everything kept for one unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnitProfile {
    /// Always "ps3300-unit-profile".
    pub format: String,
    pub version: u32,
    pub unit: UnitIdentity,
    /// Latest tuning per panel: LEFT, CENTER, RIGHT.
    #[serde(default)]
    pub tuning: [Option<PanelTuning>; 3],
    /// Curve fits per panel, one per field, newest kept.
    #[serde(default)]
    pub curves: [Vec<FittedCurve>; 3],
}

/// Where a correction came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CorrectionSource {
    /// A calibrate_tuning run held in this server's memory.
    Session,
    /// The unit's saved profile.
    Profile,
}

/// A panel's tuning correction as a load uses it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelCorrection {
    pub correction: TuningCorrection,
    pub age_s: u64,
    pub source: CorrectionSource,
    pub minutes_since_power_on: Option<f32>,
}

impl UnitProfile {
    pub fn new(unit: UnitIdentity) -> Self {
        Self { format: PROFILE_FORMAT.into(), version: PROFILE_VERSION, unit, tuning: [None, None, None], curves: Default::default() }
    }

    /// Take the panels `fresh` measured; a panel it left out keeps its earlier tuning, and a pot
    /// whose gain it did not measure keeps its earlier gain. Returns the panels (0-based) that
    /// changed.
    pub fn record_tuning(&mut self, fresh: [Option<PanelTuning>; 3]) -> Vec<usize> {
        let mut changed = Vec::new();
        for (i, t) in fresh.into_iter().enumerate() {
            if let Some(t) = t {
                let t = match &self.tuning[i] {
                    Some(older) => t.keeping_gains_of(older),
                    None => t,
                };
                self.tuning[i] = Some(t);
                changed.push(i);
            }
        }
        changed
    }

    /// Keep `fit`, replacing an earlier fit of the same field on the same panel.
    pub fn record_curve(&mut self, fit: FittedCurve) {
        let i = usize::from(fit.panel.clamp(1, 3) - 1);
        self.curves[i].retain(|c| c.field != fit.field);
        self.curves[i].push(fit);
    }

    /// Each panel's correction and its age at `now_unix_s`.
    pub fn corrections(&self, now_unix_s: u64) -> [Option<PanelCorrection>; 3] {
        std::array::from_fn(|i| {
            self.tuning[i].as_ref().map(|t| PanelCorrection {
                correction: t.correction(),
                age_s: now_unix_s.saturating_sub(t.measured_at_unix_s),
                source: CorrectionSource::Profile,
                minutes_since_power_on: t.minutes_since_power_on,
            })
        })
    }
}

/// One panel's correction from a calibrate_tuning run in this process.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionTuning {
    pub correction: TuningCorrection,
    /// When the run stored it.
    pub at: std::time::Instant,
    /// Minutes the synth had been on when the run measured, as its caller gave them.
    pub minutes_since_power_on: Option<f32>,
}

/// The correction a load uses per panel: this process's latest calibrate_tuning run for a panel
/// it measured (`session`), else the unit profile's. The MCP server and the window both go
/// through this, so one preset loads the same from either. A session run carries the minutes
/// since power-on its caller gave (until 2026-12-10 it carried none, and every recorded manifest
/// said null after a calibrate_tuning that passed 520).
pub fn corrections_in_use(
    session: [Option<SessionTuning>; 3],
    saved: Option<[Option<PanelCorrection>; 3]>,
    now: std::time::Instant,
) -> [Option<PanelCorrection>; 3] {
    std::array::from_fn(|i| {
        let run = session[i].map(|s| PanelCorrection {
            correction: s.correction,
            age_s: now.saturating_duration_since(s.at).as_secs(),
            source: CorrectionSource::Session,
            minutes_since_power_on: s.minutes_since_power_on,
        });
        run.or_else(|| saved.as_ref().and_then(|s| s[i]))
    })
}

/// The calibration in use on each panel. This is the one place that chooses it: the MCP tools, a
/// preset loaded in the window, the rings and the Pulse page all ask here, so what a page predicts
/// is what the tool plans. `session` is this process's runs and `store` the saved profiles, read
/// for the unit filed under `unit`. A profile that does not read is told to `unread` and counts
/// as none.
pub fn choose_corrections(
    session: [Option<SessionTuning>; 3],
    store: Option<&ProfileStore>,
    unit: Option<&str>,
    now: std::time::Instant,
    unread: impl FnOnce(String),
) -> [Option<PanelCorrection>; 3] {
    let saved = store.zip(unit).and_then(|(store, unit)| match store.load(unit) {
        Ok(p) => p.map(|p| p.corrections(now_unix_s())),
        Err(e) => {
            unread(e);
            None
        }
    });
    corrections_in_use(session, saved, now)
}

/// An age in the largest unit that says it, for a line on a page.
pub fn age_in_words(age_s: u64) -> String {
    let of = |n: u64, unit: &str| format!("{n} {unit}{} old", if n == 1 { "" } else { "s" });
    match age_s {
        0..60 => "just made".into(),
        60..3600 => format!("{} min old", age_s / 60),
        3600..172_800 => of(age_s / 3600, "hour"),
        _ => of(age_s / 86_400, "day"),
    }
}

/// Which calibration a pair of panels is read through and how old it is, in words: the older of the
/// two. A pair with a panel that has none is read from the knobs.
pub fn pair_calibration_in_words(pair: [Option<&PanelCorrection>; 2]) -> String {
    let [Some(a), Some(b)] = pair else { return "No calibration, knob positions only".into() };
    let what = if a.source == CorrectionSource::Session && b.source == CorrectionSource::Session { "Calibration from this session" } else { "Saved calibration" };
    format!("{what}, {}", age_in_words(a.age_s.max(b.age_s)))
}

/// For how long a calibration puts a kept sound in tune, seconds. Over 22 readings of one PS-3300 in 11 days
/// a panel's keys had moved by at most 0.7 cents, at the median, 1 to 3 hours after a reading, and by 1.8 to
/// 9.1 after 3 to 8. There are 5 to 8 cents to take out, and with a table 7 hours old two panels on one key
/// stood further apart than with none.
pub const IN_TUNE_FOR_S: u64 = 3 * 3600;

/// The calibration of all three panels and the age of the oldest, seconds, or why there is none to put a
/// kept sound in tune by.
pub type FreshCalibration = Result<([TuningCorrection; 3], u64), NoFreshCalibration>;

/// Why no calibration puts a kept sound in tune. Written out it is the whole reason, as an answer and the log
/// have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoFreshCalibration {
    None,
    /// These panels have none.
    Without(Vec<&'static str>),
    /// Its age, seconds.
    Old(u64),
    /// The pots were measured after it.
    PotsMeasuredSince,
}

impl NoFreshCalibration {
    /// Its age where that is why. Told in whole hours, the first one past the limit would read as the limit.
    fn age(age_s: u64) -> String {
        if age_s < IN_TUNE_FOR_S + 3600 { format!("over {} hours old", IN_TUNE_FOR_S / 3600) } else { age_in_words(age_s) }
    }

    /// The reason in a few words, for a person who does not know what a calibration is.
    pub fn in_short(&self) -> String {
        match self {
            Self::None => "there is no tuning check yet".into(),
            Self::Without(panels) => format!("there is no tuning check of {}", panels.join(" and ")),
            Self::Old(age_s) => format!("the last tuning check is {}", Self::age(*age_s)),
            Self::PotsMeasuredSince => "the last tuning check no longer fits".into(),
        }
    }
}

impl std::fmt::Display for NoFreshCalibration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => write!(f, "there is no calibration"),
            Self::Without(panels) => write!(f, "there is no calibration of {}", panels.join(" and ")),
            Self::Old(age_s) => write!(f, "the calibration is {}, and one is good for {} hours", Self::age(*age_s), IN_TUNE_FOR_S / 3600),
            Self::PotsMeasuredSince => write!(f, "the TEMPERAMENT knobs were measured after the calibration, so it no longer fits"),
        }
    }
}

/// The calibration of all three panels while it still puts a kept sound in tune. One panel put right by itself
/// would be further from the other two.
pub fn fresh_calibration(used: &[Option<PanelCorrection>; 3], laws: InUse) -> FreshCalibration {
    let [Some(left), Some(center), Some(right)] = used else {
        let without: Vec<&str> = (0..3).filter(|&p| used[p].is_none()).map(|p| PANEL_NAMES[p]).collect();
        return Err(if without.len() == 3 { NoFreshCalibration::None } else { NoFreshCalibration::Without(without) });
    };
    let by = [left, center, right];
    let age_s = by.map(|c| c.age_s).into_iter().fold(0, u64::max);
    if age_s > IN_TUNE_FOR_S {
        return Err(NoFreshCalibration::Old(age_s));
    }
    if (0..3).any(|p| !by[p].correction.readable_under(laws.for_panel(p))) {
        return Err(NoFreshCalibration::PotsMeasuredSince);
    }
    Ok((by.map(|c| c.correction), age_s))
}

/// What puts a kept sound in tune, in words for a page and an answer.
pub fn in_tune_in_words(fresh: &FreshCalibration) -> String {
    match fresh {
        Ok((_, age_s)) => format!("In tune by the calibration, {}.", age_in_words(*age_s)),
        Err(why) => format!("Not put in tune: {why}."),
    }
}

/// Seconds since the Unix epoch now.
pub fn now_unix_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Profiles in one directory, written only through a jail rooted there.
#[derive(Debug, Clone)]
pub struct ProfileStore {
    dir: PathBuf,
}

impl ProfileStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file_name(key: &str) -> String {
        format!("{}.json", safe_stem(key))
    }

    /// Where the profile filed under `key` lives.
    pub fn path_for(&self, key: &str) -> PathBuf {
        self.dir.join(Self::file_name(key))
    }

    /// The profile filed under `key`; `Ok(None)` when there is none.
    pub fn load(&self, key: &str) -> Result<Option<UnitProfile>, String> {
        let path = self.dir.join(Self::file_name(key));
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Write `profile` under its key, replacing the file, and return where.
    pub fn save(&self, profile: &UnitProfile) -> Result<PathBuf, String> {
        let jail = SaveJail::new("unit profile", Some(self.dir.clone()), Vec::new()).require_extension("json");
        let path = jail.resolve(&Self::file_name(&profile.unit.key)).map_err(|e| e.0)?;
        let text = serde_json::to_string_pretty(profile).map_err(|e| e.to_string())?;
        write_replacing(&path, (text + "\n").as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }
}

/// How a preset stores pitch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PitchStorage {
    /// FINE and TEMPERAMENT hold the pitch the preset asks for on a unit in tune; the unit's
    /// correction is added to them when the preset loads.
    Intended,
}

/// How a preset stores its tuning. A preset without it stores FINE and TEMPERAMENT as they were
/// set on the unit it was saved from, and loads them unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PresetTuning {
    /// "intended": FINE and TEMPERAMENT are the pitch wanted on a unit in tune, and the unit
    /// profile's correction is added at load.
    pub stored_as: PitchStorage,
}

/// One panel's correction as a load reports it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppliedCorrection {
    pub panel: u8,
    pub name: &'static str,
    pub source: CorrectionSource,
    pub age_s: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minutes_since_power_on: Option<f32>,
    /// Cents added to FINE.
    pub fine_cents: f64,
    /// Cents added to each TEMPERAMENT pot, C to B.
    pub pot_cents: [f64; 12],
}

/// What a load did about tuning.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LoadTuning {
    /// "intended" or "as_saved".
    pub stored_as: &'static str,
    /// True when every panel had a correction to add.
    pub calibrated: bool,
    pub applied: Vec<AppliedCorrection>,
    /// Panels (1 to 3) with no correction, which play the preset's values as stored.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub uncalibrated_panels: Vec<u8>,
    /// Controls that passed +/-100 cents with the correction and stopped there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clamped: Vec<String>,
    pub note: String,
}

/// Hundredths of a cent, widened so the JSON reads 10.8 and not 10.800000190734863.
fn r2(x: f32) -> f64 {
    (f64::from(x) * 100.0).round() / 100.0
}

/// Add each panel's correction to the FINE and TEMPERAMENT values one partial patch sets.
/// `all_panels` values are copied to each corrected panel first, since panels differ.
fn correct_partial(p: &mut PartialSemanticPatch, corrections: &[Option<TuningCorrection>; 3], clamped: &mut Vec<String>) {
    let all = p.all_panels.clone().unwrap_or_default();
    for (i, c) in corrections.iter().enumerate() {
        let Some(c) = c else { continue };
        let own = p.panel(i).cloned().unwrap_or_default();
        let fine = own.fine_cents.or(all.fine_cents);
        let pots = own.temperament_cents.or(all.temperament_cents);
        if fine.is_none() && pots.is_none() {
            continue;
        }
        let mut clamp = |what: String, x: f32| {
            if x.abs() > TRIM_CENTS {
                clamped.push(what);
            }
            x.clamp(-TRIM_CENTS, TRIM_CENTS)
        };
        let pp = p.panel_mut(i);
        if let Some(f) = fine {
            pp.fine_cents = Some(clamp(format!("{} FINE", PANEL_NAMES[i]), f + c.fine_cents));
        }
        if let Some(t) = pots {
            pp.temperament_cents = Some(std::array::from_fn(|k| clamp(format!("{} TEMPERAMENT {}", PANEL_NAMES[i], crate::scala::PITCH_CLASS_NAMES[k]), t[k] + c.pot_cents[k])));
        }
    }
}

/// `preset` as it should load on a unit with these per-panel corrections, and what was done.
/// Only a preset that stores intended pitch is changed: each corrected panel's FINE and pots,
/// and the same controls in its trajectory keyframes, get the correction added.
pub fn tune_for_unit(preset: &PresetFile, corrections: &[Option<PanelCorrection>; 3]) -> (PresetFile, LoadTuning) {
    let have: Vec<usize> = (0..3).filter(|&i| corrections[i].is_some()).collect();
    if preset.tuning.is_none() {
        let note = "This preset stores FINE and TEMPERAMENT as they were set on the unit it was saved from, so they load as \
            stored and no unit correction is added."
            .to_string();
        let tuning = LoadTuning { stored_as: "as_saved", calibrated: have.len() == 3, applied: Vec::new(), uncalibrated_panels: Vec::new(), clamped: Vec::new(), note };
        return (preset.clone(), tuning);
    }
    let mut out = preset.clone();
    let mut clamped = Vec::new();
    let mut applied = Vec::new();
    for &i in &have {
        let Some(pc) = corrections[i] else { continue };
        let c = pc.correction;
        let panel = &mut out.patch.panels[i];
        let fine = panel.fine_cents + c.fine_cents;
        if fine.abs() > TRIM_CENTS {
            clamped.push(format!("{} FINE", PANEL_NAMES[i]));
        }
        panel.fine_cents = fine.clamp(-TRIM_CENTS, TRIM_CENTS);
        for k in 0..12 {
            let t = panel.temperament_cents[k] + c.pot_cents[k];
            if t.abs() > TRIM_CENTS {
                clamped.push(format!("{} TEMPERAMENT {}", PANEL_NAMES[i], crate::scala::PITCH_CLASS_NAMES[k]));
            }
            panel.temperament_cents[k] = t.clamp(-TRIM_CENTS, TRIM_CENTS);
        }
        applied.push(AppliedCorrection {
            panel: i as u8 + 1,
            name: PANEL_NAMES[i],
            source: pc.source,
            age_s: pc.age_s,
            minutes_since_power_on: pc.minutes_since_power_on,
            fine_cents: r2(c.fine_cents),
            pot_cents: c.pot_cents.map(r2),
        });
    }
    if let Some(t) = out.trajectory.as_mut() {
        let plain: [Option<TuningCorrection>; 3] = std::array::from_fn(|i| corrections[i].map(|c| c.correction));
        for kf in &mut t.keyframes {
            correct_partial(&mut kf.patch_target, &plain, &mut clamped);
        }
    }
    let uncalibrated: Vec<u8> = (0..3u8).filter(|&i| corrections[usize::from(i)].is_none()).map(|i| i + 1).collect();
    let note = if have.is_empty() {
        "Uncalibrated: no unit profile or calibration for this synth, so the preset plays its intended pitch with the \
            unit's own drift on top (this unit's panel means read 5.8 to 12 cents flat on 2026-12-09). Run \
            calibrate_tuning to correct it."
            .to_string()
    } else if uncalibrated.is_empty() {
        "The preset stores its intended pitch; each panel's correction from the unit's calibration was added to FINE and \
            the TEMPERAMENT pots. The pots drift over hours, so an old calibration is a reason to run calibrate_tuning again."
            .to_string()
    } else {
        format!(
            "The preset stores its intended pitch; the calibrated panels got their correction added. Panel {} has no \
                calibration and plays the intended pitch with this unit's drift on top.",
            uncalibrated.iter().map(u8::to_string).collect::<Vec<_>>().join(", ")
        )
    };
    let tuning = LoadTuning { stored_as: "intended", calibrated: uncalibrated.is_empty(), applied, uncalibrated_panels: uncalibrated, clamped, note };
    (out, tuning)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve_fit::{Point, fit};

    fn tmp(tag: &str) -> PathBuf {
        let d = crate::test_dir::fresh(&format!("profile-{tag}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn reference_calibration() -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/calibration/2026-12-09-before.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn korg() -> UnitIdentity {
        UnitIdentity::new("Korg PS-3300, firmware [3, 0, 1, 0]", &[0x42], 0xEE, 1, [3, 0, 1, 0])
    }

    #[test]
    fn the_2026_12_09_calibration_reads_into_three_panel_tunings() {
        let t = tunings_from_calibration(&reference_calibration());
        let [Some(left), Some(center), Some(right)] = &t else { panic!("{t:?}") };
        // Proposed FINE per panel, from the result file: +12.0, +9.8, +10.8.
        assert_eq!(left.fine_cents, 12.0);
        assert!((center.fine_cents - 9.8).abs() < 1e-4 && (right.fine_cents - 10.8).abs() < 1e-4);
        assert_eq!(left.error_cents[5], Some(-21.0), "LEFT F read -21 cents");
        assert_eq!(right.pot_cents[0], 9.3, "the target was equal temperament, so the pot is the offset");
        assert_eq!(left.measured_at_unix_s, 1_796_796_861);
        assert_eq!(left.minutes_since_power_on, None, "the 2026-12-09 run did not record it");
        // A target other than zero is taken out of the pots.
        let mut v = reference_calibration();
        v["target_cents"] = serde_json::json!([5.0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        v["minutes_since_power_on"] = serde_json::json!(42.0);
        let t = tunings_from_calibration(&v);
        let right = t[2].as_ref().unwrap();
        assert!((right.pot_cents[0] - 4.3).abs() < 1e-4 && right.minutes_since_power_on == Some(42.0), "{right:?}");
        // A panel without a proposal is left out.
        v["panels"][1]["proposal"] = Value::Null;
        assert!(tunings_from_calibration(&v)[1].is_none());
    }

    #[test]
    fn a_profile_round_trips_through_its_store_and_keeps_unmeasured_panels() {
        let dir = tmp("store");
        let store = ProfileStore::new(&dir);
        let unit = korg();
        assert_eq!(unit.key, "mfr42-family00ee-member0001");
        assert_eq!(store.load(&unit.key).unwrap(), None, "nothing saved yet");
        let mut p = UnitProfile::new(unit.clone());
        let full = tunings_from_calibration(&reference_calibration());
        assert_eq!(p.record_tuning(full.clone()), vec![0, 1, 2]);
        // A later run of RIGHT alone keeps LEFT and CENTER.
        let mut later = full[2].clone().unwrap();
        later.fine_cents = 4.0;
        later.measured_at_unix_s += 3600;
        assert_eq!(p.record_tuning([None, None, Some(later)]), vec![2]);
        assert_eq!(p.tuning[0], full[0]);
        let reso = fit("reso_1", 0, &[0.3, 0.5, 0.7].map(|k| Point { knob: k, value: 10f64.powf(1.8 + 2.2 * k) })).unwrap();
        p.record_curve(reso.clone());
        p.record_curve(reso);
        assert_eq!(p.curves[0].len(), 1, "one fit per field per panel");
        let path = store.save(&p).unwrap();
        assert_eq!(path, dir.canonicalize().unwrap().join("mfr42-family00ee-member0001.json"));
        assert_eq!(store.load(&unit.key).unwrap(), Some(p.clone()));
        let c = p.corrections(1_796_796_861 + 3600 + 90);
        assert_eq!(c[2].unwrap().age_s, 90);
        assert_eq!(c[2].unwrap().correction.fine_cents, 4.0);
        assert_eq!(c[0].unwrap().age_s, 3690);
        // A broken file is an error, not an empty profile.
        std::fs::write(dir.join("mfr42-family00ee-member0001.json"), "{").unwrap();
        assert!(store.load(&unit.key).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A calibrate_tuning result with pot_gains carries a `pot_gains` block per panel; its gains
    /// reach the profile, survive the store, come back in the correction, and stay through a
    /// later run that did not measure them. A profile written before gains existed still reads.
    #[test]
    fn pot_gains_round_trip_and_outlive_a_run_without_them() {
        let dir = tmp("gains");
        let store = ProfileStore::new(&dir);
        let mut v = reference_calibration();
        let gains = serde_json::json!([0.82, 0.85, 1.12, 1.13, null, 1.0, 0.97, 1.04, 0.9, 0.82, 1.1, 0.95]);
        v["panels"][2]["pot_gains"] = serde_json::json!({ "gain": gains });
        let t = tunings_from_calibration(&v);
        let right = t[2].as_ref().unwrap();
        assert_eq!(right.pot_gain[0], Some(0.82));
        assert_eq!(right.pot_gain[4], None, "a pot it could not read stays unmeasured");
        assert_eq!(right.pot_gain_measured_at_unix_s, Some(1_796_796_861));
        assert!(t[0].as_ref().unwrap().pot_gain.iter().all(Option::is_none), "LEFT had no gain take");
        let mut p = UnitProfile::new(korg());
        p.record_tuning(t.clone());
        store.save(&p).unwrap();
        let back = store.load(&p.unit.key).unwrap().unwrap();
        assert_eq!(back, p);
        let c = back.corrections(1_796_796_861)[2].unwrap().correction;
        assert_eq!((c.pot_gain[3], c.pot_gain[9]), (Some(1.13), Some(0.82)));
        // An hour later a run without pot_gains moves the offsets and keeps the gains and their time.
        let mut later = reference_calibration();
        later["measured_at_unix_s"] = serde_json::json!(1_796_796_861 + 3600);
        let fresh = tunings_from_calibration(&later);
        assert!(fresh[2].as_ref().unwrap().pot_gain.iter().all(Option::is_none));
        let mut p = back;
        p.record_tuning(fresh);
        let right = p.tuning[2].as_ref().unwrap();
        assert_eq!(right.measured_at_unix_s, 1_796_796_861 + 3600);
        assert_eq!(right.pot_gain[2], Some(1.12), "the gain outlives a run that did not measure it");
        assert_eq!(right.pot_gain_measured_at_unix_s, Some(1_796_796_861));
        // A profile saved before gains existed has no such fields, and reads with none.
        let mut old = serde_json::to_value(&p).unwrap();
        for i in 0..3 {
            if let Some(t) = old["tuning"][i].as_object_mut() {
                t.remove("pot_gain");
                t.remove("pot_gain_measured_at_unix_s");
            }
        }
        let old: UnitProfile = serde_json::from_value(old).unwrap();
        assert!(old.tuning[2].as_ref().unwrap().pot_gain.iter().all(Option::is_none));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A saved calibration to the harmonic series on C, with gains on RIGHT: the profile's
    /// correction carries the target, so the pot laws plan that target back onto the proposed pots,
    /// gained pot or not. Seen failing with the target left out of `PanelTuning::correction`
    /// (G# came back 4.5 cents sent from its proposal).
    #[test]
    fn a_saved_calibration_to_a_series_plans_its_own_target_back_to_the_proposal() {
        let mut v = reference_calibration();
        let target = crate::scala::overtone_series(0).map(|o| o.cents as f32);
        v["target_cents"] = serde_json::json!(target);
        v["panels"][2]["pot_gains"] = serde_json::json!({ "gain": [0.82, 0.85, 1.12, 1.13, null, 1.0, 0.97, 1.04, 0.9, 0.82, 1.1, 0.95] });
        let proposed = twelve(&v["panels"][2]["proposal"]["temperament_cents"], f32_at).unwrap();
        let mut p = UnitProfile::new(korg());
        p.record_tuning(tunings_from_calibration(&v));
        let c = p.corrections(1_796_796_861)[2].unwrap().correction;
        let plan = crate::scala::plan_pots(crate::pot_law::PotLaw::Curve, &target, true, Some(&c));
        let off: Vec<f32> = (0..12).map(|k| ((plan.temperament_cents[k] - proposed[k]) * 100.0).round() / 100.0).collect();
        assert!(off.iter().all(|o| o.abs() < 0.01), "C to B plan this far from the proposal: {off:?}");
    }

    /// This process's run first, then the saved profile, and a profile that does not read is told
    /// and counts as none. Seen failing with the saved profile left out, as the Pulse page had it.
    #[test]
    fn one_function_chooses_the_calibration_and_says_how_old_it_is() {
        let dir = std::env::temp_dir().join(format!("ps3300-choose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ProfileStore::new(&dir);
        let mut p = UnitProfile::new(korg());
        p.record_tuning(tunings_from_calibration(&reference_calibration()));
        let path = store.save(&p).unwrap();
        let now = std::time::Instant::now();
        let run = SessionTuning { correction: TuningCorrection { fine_cents: 4.0, ..Default::default() }, at: now, minutes_since_power_on: None };
        let later = now + std::time::Duration::from_secs(2100);
        let mut told = None;
        let got = choose_corrections([None, Some(run), None], Some(&store), Some(&korg().key), later, |e| told = Some(e));
        assert_eq!(got.map(|c| c.map(|c| c.source)), [Some(CorrectionSource::Profile), Some(CorrectionSource::Session), Some(CorrectionSource::Profile)]);
        assert!(told.is_none());
        assert_eq!(got[1].map(|c| (c.correction.fine_cents, c.age_s)), Some((4.0, 2100)));
        assert_eq!(pair_calibration_in_words([got[1].as_ref(), got[1].as_ref()]), "Calibration from this session, 35 min old");
        assert!(pair_calibration_in_words([got[1].as_ref(), got[2].as_ref()]).starts_with("Saved calibration, "), "the older one speaks");
        assert_eq!(pair_calibration_in_words([got[1].as_ref(), None]), "No calibration, knob positions only");
        assert_eq!([30, 90, 3600, 7300, 900_000].map(age_in_words), ["just made", "1 min old", "1 hour old", "2 hours old", "10 days old"]);

        std::fs::write(&path, "not json").unwrap();
        let got = choose_corrections([None, Some(run), None], Some(&store), Some(&korg().key), later, |e| told = Some(e));
        assert_eq!(got.map(|c| c.is_some()), [false, true, false]);
        assert!(told.is_some());
        assert_eq!(choose_corrections([None; 3], Some(&store), None, later, |_| {}), [None; 3], "an unknown unit has no profile");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// All three panels or none, and only while the reading still holds.
    #[test]
    fn a_kept_sound_is_put_in_tune_by_a_fresh_calibration_of_all_three_panels() {
        let measured = crate::pot_law::tests::synthetic();
        let aged = |age_s: u64| correction(2.0, 0.0).map(|c| PanelCorrection { age_s, ..c });
        let says = |used, laws| in_tune_in_words(&fresh_calibration(&used, laws));

        let (by, age_s) = fresh_calibration(&[aged(60), aged(IN_TUNE_FOR_S), aged(0)], InUse::CURVE).unwrap();
        assert_eq!((by.map(|c| c.fine_cents), age_s), ([2.0; 3], IN_TUNE_FOR_S), "the oldest speaks for the three");
        assert_eq!(says([aged(7300); 3], InUse::CURVE), "In tune by the calibration, 2 hours old.");
        for (used, laws, why, short) in [
            ([None; 3], InUse::CURVE, "there is no calibration", "there is no tuning check yet"),
            ([None, aged(0), None], InUse::CURVE, "there is no calibration of LEFT and RIGHT", "there is no tuning check of LEFT and RIGHT"),
            ([aged(0), aged(IN_TUNE_FOR_S + 1), aged(0)], InUse::CURVE, "the calibration is over 3 hours old, and one is good for 3 hours", "the last tuning check is over 3 hours old"),
            ([aged(900_000); 3], InUse::CURVE, "the calibration is 10 days old, and one is good for 3 hours", "the last tuning check is 10 days old"),
            ([aged(0); 3], measured, "the TEMPERAMENT knobs were measured after the calibration, so it no longer fits", "the last tuning check no longer fits"),
        ] {
            assert_eq!(says(used, laws), format!("Not put in tune: {why}."));
            assert_eq!(fresh_calibration(&used, laws).unwrap_err().in_short(), short);
        }
    }

    /// A session run keeps the minutes since power-on its calibrate_tuning was given, as a saved
    /// profile does; a panel the run left out takes the profile's, minutes and all. Seen failing
    /// when the session's minutes were dropped (the 2026-12-10 manifests said null after a run
    /// given 520).
    #[test]
    fn a_session_correction_keeps_its_minutes_since_power_on() {
        let start = std::time::Instant::now();
        let run = SessionTuning { correction: TuningCorrection { fine_cents: 4.0, ..Default::default() }, at: start, minutes_since_power_on: Some(520.0) };
        let saved = [None, None, correction(1.0, 0.0)];
        let got = corrections_in_use([Some(run), None, None], Some(saved), start + std::time::Duration::from_secs(90));
        let left = got[0].expect("LEFT takes the session run");
        assert_eq!((left.source, left.age_s, left.minutes_since_power_on), (CorrectionSource::Session, 90, Some(520.0)));
        assert_eq!(got[2].map(|c| (c.source, c.minutes_since_power_on)), Some((CorrectionSource::Profile, Some(50.0))));
        assert!(got[1].is_none());
        let unknown = SessionTuning { minutes_since_power_on: None, ..run };
        assert_eq!(corrections_in_use([Some(unknown), None, None], None, start)[0].unwrap().minutes_since_power_on, None);
    }

    fn correction(fine: f32, pot: f32) -> Option<PanelCorrection> {
        Some(PanelCorrection {
            correction: TuningCorrection { fine_cents: fine, pot_cents: std::array::from_fn(|k| pot + k as f32), ..Default::default() },
            age_s: 30,
            source: CorrectionSource::Profile,
            minutes_since_power_on: Some(50.0),
        })
    }

    fn intended(fines: [f32; 3]) -> PresetFile {
        let mut p = crate::factory::console_presets().swap_remove(0).1;
        for (i, f) in fines.into_iter().enumerate() {
            p.patch.panels[i].fine_cents = f;
        }
        p.tuning = Some(PresetTuning { stored_as: PitchStorage::Intended });
        p
    }

    #[test]
    fn an_intended_preset_gets_each_panels_correction_and_says_so() {
        let p = intended([-13.6, 0.0, 13.6]);
        let (out, t) = tune_for_unit(&p, &[correction(18.0, -2.0), None, correction(11.0, 1.0)]);
        assert_eq!(out.patch.panels[0].fine_cents, -13.6 + 18.0);
        assert_eq!(out.patch.panels[0].temperament_cents[3], -2.0 + 3.0);
        assert_eq!(out.patch.panels[1], p.patch.panels[1], "CENTER has no correction");
        assert_eq!(out.patch.panels[2].fine_cents, 13.6 + 11.0);
        assert_eq!((t.stored_as, t.calibrated, t.uncalibrated_panels.as_slice()), ("intended", false, [2u8].as_slice()));
        assert_eq!(t.applied.iter().map(|a| (a.panel, a.fine_cents, a.age_s)).collect::<Vec<_>>(), [(1, 18.0, 30), (3, 11.0, 30)]);
        assert!(t.note.contains("Panel 2 has no calibration"), "{}", t.note);
        assert_eq!(out.patch.mixer, p.patch.mixer);
        assert!(t.clamped.is_empty());

        let (same, none) = tune_for_unit(&p, &[None, None, None]);
        assert_eq!(same, p, "no profile: the intended pitch as stored");
        assert!(!none.calibrated && none.note.starts_with("Uncalibrated") && none.applied.is_empty(), "{none:?}");

        let (_, all) = tune_for_unit(&p, &[correction(1.0, 0.0), correction(1.0, 0.0), correction(1.0, 0.0)]);
        assert!(all.calibrated && all.uncalibrated_panels.is_empty());

        let (far, t) = tune_for_unit(&intended([95.0, 0.0, 0.0]), &[correction(10.0, 95.0), None, None]);
        assert_eq!(far.patch.panels[0].fine_cents, 100.0);
        // Pots asked 95 + k: C# (96) fits, F# (101) stops at 100.
        assert_eq!(t.clamped.first().map(String::as_str), Some("LEFT FINE"));
        assert!(t.clamped.contains(&"LEFT TEMPERAMENT F#".to_string()) && !t.clamped.contains(&"LEFT TEMPERAMENT F".to_string()), "{:?}", t.clamped);
        assert_eq!(far.patch.panels[0].temperament_cents[6], 100.0);
    }

    #[test]
    fn a_preset_saved_as_played_loads_unchanged() {
        let mut p = intended([16.0, 0.0, 0.0]);
        p.tuning = None;
        let (out, t) = tune_for_unit(&p, &[correction(12.0, 0.0), correction(10.0, 0.0), correction(11.0, 0.0)]);
        assert_eq!(out, p);
        assert_eq!((t.stored_as, t.calibrated, t.applied.len()), ("as_saved", true, 0));
    }

    #[test]
    fn trajectory_keyframes_get_the_same_correction_per_panel() {
        // Two-Step Menu Blip: the step sets FINE +18 on CENTER inside the trajectory.
        let mut p = crate::factory::console_presets().into_iter().find(|(f, _)| f.starts_with("18_")).unwrap().1;
        p.tuning = Some(PresetTuning { stored_as: PitchStorage::Intended });
        let traj = p.trajectory.as_mut().unwrap();
        traj.keyframes[0].patch_target.all_panels = Some(crate::semantic::PartialPanelParams { fine_cents: Some(2.0), ..Default::default() });
        let before: Vec<Option<f32>> = traj.keyframes.iter().map(|k| k.patch_target.panel_2.as_ref().and_then(|x| x.fine_cents)).collect();
        assert!(before.contains(&Some(18.0)), "{before:?}");
        let (out, _) = tune_for_unit(&p, &[None, correction(9.8, 0.0), None]);
        let kfs = &out.trajectory.as_ref().unwrap().keyframes;
        for (kf, was) in kfs.iter().zip(&before) {
            let now = kf.patch_target.panel_2.as_ref().and_then(|x| x.fine_cents);
            match was {
                Some(f) => assert!((now.unwrap() - (f + 9.8)).abs() < 1e-4, "{now:?} from {f}"),
                None if std::ptr::eq(kf, &kfs[0]) => assert!((now.unwrap() - 11.8).abs() < 1e-4, "all_panels copied to CENTER: {now:?}"),
                None => assert_eq!(now, None, "a keyframe that leaves FINE alone still does"),
            }
        }
        let first = &kfs[0].patch_target;
        assert_eq!(first.all_panels.as_ref().unwrap().fine_cents, Some(2.0), "LEFT and RIGHT keep the shared value");
        assert!(first.panel_1.is_none() && first.panel_3.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_profile_save_goes_through_the_jail() {
        let dir = tmp("jail");
        let outside = tmp("jail-outside");
        let victim = outside.join("victim.json");
        std::fs::write(&victim, "keep").unwrap();
        let unit = korg();
        std::os::unix::fs::symlink(&victim, dir.join(format!("{}.json", unit.key))).unwrap();
        let err = ProfileStore::new(&dir).save(&UnitProfile::new(unit)).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
