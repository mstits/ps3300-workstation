//! The atlas: what the person at the synth thought of a sound. Each rating is one JSON line:
//! the score (1 to 5), free tags, a note, and the live patch both as knobs and read through this
//! unit's measured curves (`curves::physical_of_panel`), with the unit's identity and the age of
//! the calibration in use when it was rated. explore_region adds points of the same shape with
//! rating 0, the tag `explored`, and what each take sounded like (`Explored`), so one query reads
//! both.
//!
//! The physical summary is what a query filters on. Laws such as sg_mod_mg1 are steep (LEFT's
//! first two 7-bit steps give +/-4 and +/-28 cents, CENTER's first step gives nothing:
//! reference/measured-response.md), so the same knob value means different sounds on different
//! panels and units; Hz, ms and cents do not. The cutoff follows the key, so cutoff_hz is read on
//! a key and the summary names it (`PanelSummary::cutoff_key`): the key an explored take played,
//! A3 (57) for a rating. An explored take and a rating keep the minutes since power-on their
//! caller gave.
//! Lines written before either field existed still read: the cutoff then was read on A3 only.
//!
//! Atlases live as `.jsonl` files in one directory (`<data dir>/ps3300/atlas`). A caller names
//! one by a bare file name only, so no name reaches outside it, and a write goes through
//! `SaveJail` and `save_jail::write_replacing`, which never writes through a symlink. Appending
//! rewrites the file by way of a new one renamed onto it, under one lock per process, and keeps
//! every line it does not understand.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::curves::{self, PhysicalPanelParams};
use crate::profile::UnitIdentity;
use crate::save_jail::{self, SaveJail};
use crate::semantic::SemanticPatch;

pub const ATLAS_FORMAT: &str = "ps3300-atlas-entry";
/// Version 2 reports power-weighted brightness. Version 1 summed amplitudes.
pub const ATLAS_VERSION: u32 = 2;
/// The atlas a call names none.
pub const DEFAULT_ATLAS: &str = "atlas.jsonl";
pub const MAX_TAGS: usize = 16;
pub const MAX_TAG_CHARS: usize = 40;
pub const MAX_NOTE_CHARS: usize = 500;
/// Most ratings one atlas file holds; a rating past this is refused.
pub const MAX_ENTRIES: usize = 10_000;
/// Most entries a query returns.
pub const MAX_RESULTS: usize = 100;
pub const DEFAULT_RESULTS: usize = 10;
const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];

/// One panel of a rated sound.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelSummary {
    /// 1 LEFT, 2 CENTER, 3 RIGHT.
    pub panel: u8,
    pub name: String,
    /// Its mixer channel is on with a volume above zero.
    pub sounding: bool,
    pub waveform: String,
    pub scale: String,
    /// The knobs read through this unit's measured curves. sg_mod_mg1_cents is the depth that
    /// sounds: 0 while sg_mod_on is off. cutoff_hz is the cutoff on `cutoff_key`.
    pub physical: PhysicalPanelParams,
    /// Physical fields read past the measured points.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extrapolated: Vec<String>,
    /// The key cutoff_hz was read on: the key an explored take played, and 57 (A3,
    /// `curves::CUTOFF_KEY`) for a rating, which names no key. A line written before keys were
    /// recorded reads 57, the one key the cutoff was then read on.
    #[serde(default = "cutoff_key_default")]
    pub cutoff_key: u8,
}

fn cutoff_key_default() -> u8 {
    curves::CUTOFF_KEY
}

/// One rating.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AtlasEntry {
    /// Always "ps3300-atlas-entry".
    pub format: String,
    pub version: u32,
    /// Unique within its atlas: the rating's wall clock in ms and its line number.
    pub id: String,
    pub rated_at_unix_s: u64,
    /// 1 to 5; 0 for a point explore_region measured, which nobody rated.
    pub rating: u8,
    /// Lower case, trimmed, no duplicates.
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The patch name the window showed.
    pub patch_name: String,
    /// The synth as its Device Inquiry reply named it; `None` before a reply (offline).
    pub unit: Option<UnitIdentity>,
    /// Per panel, the age in seconds of the tuning calibration in use; `None` for a panel with none.
    pub calibration_age_s: [Option<u64>; 3],
    /// The newest of those.
    pub latest_calibration_age_s: Option<u64>,
    pub panels: [PanelSummary; 3],
    /// The patch as knobs, to load it again on this unit.
    pub knobs: SemanticPatch,
    /// For a point explore_region measured: the region, the knobs it moved and what the take
    /// sounded like. `None` for a rating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explored: Option<Explored>,
    /// Minutes since the synth was powered on when the take was made or the sound rated, as the
    /// caller gave it (the synth drifts as it warms up); `None` when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes_since_power_on: Option<f64>,
}

/// The most minutes since power-on a call may give, about 70 days: more is taken as a typo.
pub const MAX_MINUTES_ON: f64 = 100_000.0;

/// A caller's minutes since power-on, checked: a finite figure from 0 to [`MAX_MINUTES_ON`], or
/// none. Every tool that keeps the figure on a take checks it here, and refuses the call with
/// this message rather than drop the figure.
pub fn minutes_on(m: Option<f64>) -> Result<Option<f64>, String> {
    match m {
        Some(m) if !(m.is_finite() && (0.0..=MAX_MINUTES_ON).contains(&m)) => Err(format!(
            "minutes_since_power_on {m} is outside 0 to {MAX_MINUTES_ON}: give the minutes since the synth was switched on, \
             or leave it out"
        )),
        m => Ok(m),
    }
}

/// Minutes the synth is left on before work that reads its pitch or its filter. The pitch checks
/// on record ran 45 to 52 minutes after power-on (reference/measured-response.md, "Phase 2 and 3
/// hardware checks (2026-12-10)").
pub const WARM_UP_MINUTES: f64 = 45.0;

/// The warning a calibration or a recheck carries when the synth has been on under
/// [`WARM_UP_MINUTES`]; `None` when it has been on that long or the minutes were not given.
pub fn warm_up_warning(minutes: Option<f64>) -> Option<String> {
    let m = minutes.filter(|m| *m < WARM_UP_MINUTES)?;
    Some(format!(
        "the synth has been on {m:.0} minutes, under the {WARM_UP_MINUTES:.0} minute warm-up (reference/measured-response.md, \
         2026-12-10): it still drifts, so read this as a reading of a cold unit and run it again once it is warm"
    ))
}

/// The tag every explore_region point carries, so a query can keep or leave them.
pub const EXPLORED_TAG: &str = "explored";

/// One point of an explore_region job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Explored {
    /// The region's name, as the call gave it.
    pub region: String,
    /// When the run that measured it started, unix ms: the points of one run share it.
    pub run_started_unix_ms: u64,
    /// 1 for the live patch the region starts from, then one per take.
    pub take: u32,
    /// The key played and how long it was held.
    pub key: u8,
    pub hold_ms: u64,
    /// The moved knobs, "panel_1.cutoff" to the knob value set, on the 7-bit grid.
    pub moved: std::collections::BTreeMap<String, f64>,
    pub descriptors: Descriptors,
}

/// What one take of a held key sounded like, read from the recording.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Descriptors {
    /// "ok", "no_signal", "too_short" or "wrong_note", as measure reads a note.
    pub verdict: String,
    pub level_dbfs: Option<f32>,
    pub measured_hz: Option<f32>,
    pub cents_off: Option<f32>,
    /// Median power-weighted spectral centroid over the held part, 50 Hz to 12 kHz, Hz.
    pub centroid_hz: Option<f32>,
    /// h2 to h8 against h1, dB.
    pub harmonics_db: Vec<Option<f32>>,
    pub noise_floor_db: Option<f32>,
    pub attack_ms: Option<f32>,
    pub sustain_db: Option<f32>,
    pub release_ms: Option<f32>,
}

/// What rate_sound passes in besides the patch.
#[derive(Debug, Clone, Default)]
pub struct Rating {
    pub rating: i64,
    pub tags: Vec<String>,
    pub note: Option<String>,
}

/// Lower case and trimmed, duplicates dropped, order kept.
fn clean_tags(tags: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.trim().to_lowercase();
        if t.is_empty() {
            return Err("a tag is empty".into());
        }
        if t.chars().count() > MAX_TAG_CHARS {
            return Err(format!("tag {t:?} is longer than {MAX_TAG_CHARS} characters"));
        }
        if t.chars().any(char::is_control) {
            return Err(format!("tag {t:?} holds a control character"));
        }
        if !out.contains(&t) {
            out.push(t);
        }
    }
    if out.len() > MAX_TAGS {
        return Err(format!("{} tags; at most {MAX_TAGS}", out.len()));
    }
    Ok(out)
}

/// A selector position as a patch names it, e.g. "triangle" or "ft8".
fn name_of(v: impl Serialize) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

/// Each panel of `knobs` in physical units, the cutoff read on `key`.
pub fn summarize(knobs: &SemanticPatch, key: u8) -> [PanelSummary; 3] {
    std::array::from_fn(|i| {
        let p = &knobs.panels[i];
        let (mut physical, extrapolated) = curves::physical_of_panel(p, i, key);
        let mut extrapolated: Vec<String> = extrapolated.into_iter().map(str::to_string).collect();
        if !p.sg_mod_on {
            physical.sg_mod_mg1_cents = Some(0.0);
            extrapolated.retain(|f| f != "sg_mod_mg1_cents");
        }
        PanelSummary {
            panel: i as u8 + 1,
            name: PANEL_NAMES[i].to_string(),
            sounding: knobs.mixer.channel_on(i) && knobs.mixer.channel_volume(i) > 0.0,
            waveform: name_of(p.sg_waveform),
            scale: name_of(p.scale),
            physical,
            extrapolated,
            cutoff_key: key,
        }
    })
}

impl AtlasEntry {
    /// A checked rating of `knobs`. The id is filled in when it is appended.
    pub fn new(
        r: &Rating,
        patch_name: &str,
        knobs: SemanticPatch,
        unit: Option<UnitIdentity>,
        calibration_age_s: [Option<u64>; 3],
        rated_at_unix_s: u64,
    ) -> Result<Self, String> {
        if !(1..=5).contains(&r.rating) {
            return Err(format!("rating {} is outside 1 to 5", r.rating));
        }
        let tags = clean_tags(&r.tags)?;
        let note = r.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
        if note.as_ref().is_some_and(|n| n.chars().count() > MAX_NOTE_CHARS) {
            return Err(format!("the note is longer than {MAX_NOTE_CHARS} characters"));
        }
        Ok(Self {
            format: ATLAS_FORMAT.into(),
            version: ATLAS_VERSION,
            id: String::new(),
            rated_at_unix_s,
            rating: r.rating as u8,
            tags,
            note,
            patch_name: patch_name.to_string(),
            unit,
            calibration_age_s,
            latest_calibration_age_s: calibration_age_s.iter().flatten().min().copied(),
            panels: summarize(&knobs, curves::CUTOFF_KEY),
            knobs,
            explored: None,
            minutes_since_power_on: None,
        })
    }

    /// A point explore_region measured: rating 0, the tags `explored` and the region's name,
    /// and the same physical summary a rating gets, so query_atlas filters both alike, with the
    /// cutoff read on the key the take played.
    pub fn explored(
        point: Explored,
        patch_name: &str,
        knobs: SemanticPatch,
        unit: Option<UnitIdentity>,
        calibration_age_s: [Option<u64>; 3],
        measured_at_unix_s: u64,
    ) -> Result<Self, String> {
        let tags = clean_tags(&[EXPLORED_TAG.to_string(), point.region.clone()])?;
        let key = point.key;
        Ok(Self {
            format: ATLAS_FORMAT.into(),
            version: ATLAS_VERSION,
            id: String::new(),
            rated_at_unix_s: measured_at_unix_s,
            rating: 0,
            tags,
            note: None,
            patch_name: patch_name.to_string(),
            unit,
            calibration_age_s,
            latest_calibration_age_s: calibration_age_s.iter().flatten().min().copied(),
            panels: summarize(&knobs, key),
            knobs,
            explored: Some(point),
            minutes_since_power_on: None,
        })
    }
}

/// One physical range a query keeps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PhysicalRange {
    /// A physical field: cutoff_hz, reso_1_hz, reso_2_hz, reso_3_hz, em_attack_ms, em_decay_ms, em_release_ms,
    /// mg1_rate_hz, mg2_rate_hz or sg_mod_mg1_cents (the depth that sounds: 0 while sg_mod_on is off).
    pub field: String,
    /// Lowest value kept, in the field's unit. Omit for no floor.
    #[serde(default)]
    pub min: Option<f64>,
    /// Highest value kept, in the field's unit. Omit for no ceiling.
    #[serde(default)]
    pub max: Option<f64>,
    /// 1 LEFT, 2 CENTER, 3 RIGHT: that panel must be in range. Omit: any panel that sounds (mixer channel on,
    /// volume above zero) in range will do.
    #[serde(default)]
    pub panel: Option<u8>,
}

/// What query_atlas keeps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    /// Every one of these tags.
    pub tags: Vec<String>,
    /// At least one of these tags, when any are given.
    pub any_tags: Vec<String>,
    pub min_rating: Option<u8>,
    pub max_rating: Option<u8>,
    pub ranges: Vec<PhysicalRange>,
    /// Only ratings made on the unit with this key.
    pub unit_key: Option<String>,
    pub limit: usize,
}

impl Query {
    /// Check the query; every problem is named.
    pub fn check(&mut self) -> Result<(), String> {
        let mut errors = Vec::new();
        for (what, tags) in [("tags", &mut self.tags), ("any_tags", &mut self.any_tags)] {
            match clean_tags(tags) {
                Ok(t) => *tags = t,
                Err(e) => errors.push(format!("{what}: {e}")),
            }
        }
        for (what, r) in [("min_rating", self.min_rating), ("max_rating", self.max_rating)] {
            if r.is_some_and(|r| !(1..=5).contains(&r)) {
                errors.push(format!("{what} {} is outside 1 to 5", r.unwrap_or(0)));
            }
        }
        if let (Some(lo), Some(hi)) = (self.min_rating, self.max_rating)
            && lo > hi
        {
            errors.push(format!("min_rating {lo} is above max_rating {hi}"));
        }
        let fields: Vec<&str> = curves::physical_fields().map(|(f, _)| f).collect();
        for (i, r) in self.ranges.iter().enumerate() {
            if !fields.contains(&r.field.as_str()) {
                errors.push(format!("ranges[{i}]: no physical field {:?}; the fields are {}", r.field, fields.join(", ")));
            }
            if r.min.is_none() && r.max.is_none() {
                errors.push(format!("ranges[{i}] ({}): give min, max or both", r.field));
            }
            if r.min.is_some_and(|v| !v.is_finite()) || r.max.is_some_and(|v| !v.is_finite()) {
                errors.push(format!("ranges[{i}] ({}): min and max must be finite numbers", r.field));
            }
            if let (Some(lo), Some(hi)) = (r.min, r.max)
                && lo > hi
            {
                errors.push(format!("ranges[{i}] ({}): min {lo} is above max {hi}", r.field));
            }
            if r.panel.is_some_and(|p| !(1..=3).contains(&p)) {
                errors.push(format!("ranges[{i}] ({}): panel {} is not 1, 2 or 3", r.field, r.panel.unwrap_or(0)));
            }
        }
        if self.limit == 0 || self.limit > MAX_RESULTS {
            errors.push(format!("limit {} is outside 1 to {MAX_RESULTS}", self.limit));
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    fn in_range(r: &PhysicalRange, p: &PanelSummary) -> bool {
        curves::physical_value(&p.physical, &r.field).is_some_and(|v| r.min.is_none_or(|lo| v >= lo) && r.max.is_none_or(|hi| v <= hi))
    }

    /// Whether `e` passes every filter.
    pub fn keeps(&self, e: &AtlasEntry) -> bool {
        let has = |t: &String| e.tags.contains(t);
        self.tags.iter().all(has)
            && (self.any_tags.is_empty() || self.any_tags.iter().any(has))
            && self.min_rating.is_none_or(|r| e.rating >= r)
            && self.max_rating.is_none_or(|r| e.rating <= r)
            && self.unit_key.as_ref().is_none_or(|k| e.unit.as_ref().is_some_and(|u| &u.key == k))
            && self.ranges.iter().all(|r| match r.panel {
                // Panels count from 1. `check` refuses a 0; asked without it, there is no such panel.
                Some(p) => usize::from(p).checked_sub(1).and_then(|i| e.panels.get(i)).is_some_and(|s| Self::in_range(r, s)),
                None => e.panels.iter().any(|s| s.sounding && Self::in_range(r, s)),
            })
    }

    /// The entries kept, best rated first and newest first among equals, at most `limit`, and
    /// how many matched in all.
    pub fn run<'a>(&self, entries: &'a [AtlasEntry]) -> (Vec<&'a AtlasEntry>, usize) {
        let mut kept: Vec<&AtlasEntry> = entries.iter().filter(|e| self.keeps(e)).collect();
        let matched = kept.len();
        kept.sort_by(|a, b| b.rating.cmp(&a.rating).then(b.rated_at_unix_s.cmp(&a.rated_at_unix_s)).then(b.id.cmp(&a.id)));
        kept.truncate(self.limit);
        (kept, matched)
    }
}

/// What one atlas file held when read.
#[derive(Debug, Clone, Default)]
pub struct AtlasRead {
    pub path: PathBuf,
    pub entries: Vec<AtlasEntry>,
    /// Lines that did not read as an entry; they are kept in the file.
    pub unreadable_lines: usize,
}

impl AtlasRead {
    /// Points still available for their other readings, excluded from brightness matches.
    pub fn incompatible_brightness(&self) -> usize {
        self.entries.iter().filter(|e| e.explored.is_some() && e.version != ATLAS_VERSION).count()
    }
}

/// Atlas files in one directory.
#[derive(Debug, Clone)]
pub struct AtlasStore {
    dir: Option<PathBuf>,
}

/// One append at a time in this process, so two ratings never both rewrite the file from the same copy.
static WRITING: Mutex<()> = Mutex::new(());

impl AtlasStore {
    /// Atlases in `dir`; `None` when there is no data directory, which refuses every call.
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// The file `name` names: a bare file name ending in .jsonl, or the default atlas for `None`.
    fn file_name(name: Option<&str>) -> Result<String, String> {
        let name = name.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(DEFAULT_ATLAS);
        let bare = Path::new(name).file_name().is_some_and(|f| f == name) && !name.contains(['/', '\\']) && !name.starts_with('.');
        let jsonl = Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("jsonl"));
        if !bare || !jsonl || name.chars().count() > 80 {
            return Err(format!("atlas {name:?} refused: give a bare file name ending in .jsonl, at most 80 characters, such as {DEFAULT_ATLAS}"));
        }
        Ok(name.to_string())
    }

    fn root(&self) -> Result<&Path, String> {
        self.dir.as_deref().ok_or_else(|| "there is no data directory on this system to keep an atlas in".to_string())
    }

    /// Read atlas `name`. A file not there yet reads as empty.
    pub fn read(&self, name: Option<&str>) -> Result<AtlasRead, String> {
        let path = self.root()?.join(Self::file_name(name)?);
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!("{} is a symlink, and the atlas does not follow one", path.display()));
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AtlasRead { path, ..Default::default() }),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let (mut entries, mut unreadable_lines) = (Vec::new(), 0);
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<AtlasEntry>(line) {
                Ok(mut e) if e.format == ATLAS_FORMAT => {
                    // The spectrum isn't stored. Keep the patch, rating and other readings
                    // available without mixing incompatible brightness scales or rewriting the file.
                    if e.version != ATLAS_VERSION && let Some(point) = &mut e.explored {
                        point.descriptors.centroid_hz = None;
                    }
                    entries.push(e);
                }
                _ => unreadable_lines += 1,
            }
        }
        Ok(AtlasRead { path, entries, unreadable_lines })
    }

    /// Append `entry` to atlas `name` and give it its id. Returns the path and how many lines
    /// the file holds now.
    pub fn append(&self, name: Option<&str>, entry: &mut AtlasEntry, now_ms: u64) -> Result<(PathBuf, usize), String> {
        let file = Self::file_name(name)?;
        let jail = SaveJail::new("rate_sound atlas", Some(self.root()?.to_path_buf()), vec![]).require_extension("jsonl");
        let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        let path = jail.resolve(&file).map_err(|e| e.to_string())?;
        let mut text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
        if lines >= MAX_ENTRIES {
            return Err(format!("{} holds {lines} lines, the most an atlas keeps ({MAX_ENTRIES}); name another atlas", path.display()));
        }
        entry.id = format!("{now_ms}-{}", lines + 1);
        let line = serde_json::to_string(entry).map_err(|e| e.to_string())?;
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&line);
        text.push('\n');
        save_jail::write_replacing(&path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok((path, lines + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::SgWaveform;

    fn tmp(tag: &str) -> PathBuf {
        crate::test_dir::fresh(&format!("atlas-{tag}"))
    }

    fn rating(r: i64, tags: &[&str]) -> Rating {
        Rating { rating: r, tags: tags.iter().map(|t| t.to_string()).collect(), note: None }
    }

    fn patch(cutoff: f32) -> SemanticPatch {
        let mut k = SemanticPatch::default();
        for p in &mut k.panels {
            p.cutoff = cutoff;
        }
        k
    }

    #[test]
    fn a_rating_is_checked_and_stores_physical_units() {
        let mut k = patch(0.3);
        k.panels[1].sg_waveform = SgWaveform::Triangle;
        k.panels[0].sg_mod_mg1 = 2.0 / 127.0;
        k.panels[1].sg_mod_mg1 = 2.0 / 127.0;
        k.panels[1].sg_mod_on = true;
        k.mixer.ch3_volume = 0.0;
        let e = AtlasEntry::new(&Rating { note: Some("  warm  ".into()), ..rating(4, &[" Pad", "pad", "warm"]) }, "Test", k, None, [Some(30), None, Some(10)], 99)
            .unwrap();
        assert_eq!(e.tags, ["pad", "warm"]);
        assert_eq!(e.note.as_deref(), Some("warm"));
        assert_eq!(e.latest_calibration_age_s, Some(10));
        assert_eq!(e.panels[0].physical.cutoff_hz, Some(1083.0));
        assert_eq!(e.panels[1].waveform, "triangle");
        assert_eq!(e.panels[0].physical.sg_mod_mg1_cents, Some(0.0), "LEFT's switch is off, so nothing bends");
        assert_eq!(e.panels[1].physical.sg_mod_mg1_cents, Some(3.0), "CENTER's own law at step 2");
        assert!(e.panels[0].sounding && !e.panels[2].sounding, "RIGHT's volume is 0");
        let long = "a".repeat(41);
        for bad in [rating(0, &[]), rating(6, &[]), rating(3, &[""]), rating(3, &[long.as_str()])] {
            assert!(AtlasEntry::new(&bad, "x", patch(0.3), None, [None; 3], 1).is_err(), "{bad:?}");
        }
        let many: Vec<String> = (0..17).map(|i| format!("t{i}")).collect();
        let e = AtlasEntry::new(&Rating { rating: 3, tags: many, note: None }, "x", patch(0.3), None, [None; 3], 1).unwrap_err();
        assert!(e.contains("17 tags"), "{e}");
    }

    #[test]
    fn appends_keep_every_line_and_reads_skip_what_they_cannot_read() {
        let dir = tmp("append");
        let store = AtlasStore::new(Some(dir.clone()));
        assert!(store.read(None).unwrap().entries.is_empty(), "no file yet reads as empty");
        let mut a = AtlasEntry::new(&rating(5, &["bright"]), "A", patch(0.5), None, [None; 3], 10).unwrap();
        let (path, n) = store.append(None, &mut a, 1000).unwrap();
        assert_eq!((n, a.id.as_str()), (1, "1000-1"));
        std::fs::write(&path, format!("{}not json\n", std::fs::read_to_string(&path).unwrap())).unwrap();
        let mut b = AtlasEntry::new(&rating(2, &["dark"]), "B", patch(0.1), None, [None; 3], 20).unwrap();
        assert_eq!(store.append(None, &mut b, 2000).unwrap().1, 3);
        let read = store.read(None).unwrap();
        assert_eq!((read.entries.len(), read.unreadable_lines), (2, 1));
        assert_eq!(read.entries[1], b);
        assert!(std::fs::read_to_string(&path).unwrap().contains("not json"), "a line it cannot read is kept");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_atlas_is_named_by_a_bare_jsonl_file_name_only() {
        let dir = tmp("names");
        let store = AtlasStore::new(Some(dir.clone()));
        let mut e = AtlasEntry::new(&rating(3, &[]), "x", patch(0.3), None, [None; 3], 1).unwrap();
        for bad in ["../out.jsonl", "/tmp/x.jsonl", "sub/x.jsonl", "x.json", ".hidden.jsonl", "..", "a\\b.jsonl"] {
            assert!(store.append(Some(bad), &mut e, 1).is_err(), "{bad}");
            assert!(store.read(Some(bad)).is_err(), "{bad}");
        }
        assert!(store.append(Some("gigs.jsonl"), &mut e, 1).is_ok());
        assert!(dir.join("gigs.jsonl").exists());
        #[cfg(unix)]
        {
            let outside = tmp("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("t.jsonl"), "").unwrap();
            std::os::unix::fs::symlink(outside.join("t.jsonl"), dir.join("link.jsonl")).unwrap();
            assert!(store.append(Some("link.jsonl"), &mut e, 1).is_err(), "a symlink is not written through");
            assert!(store.read(Some("link.jsonl")).is_err(), "nor read through");
            assert_eq!(std::fs::read_to_string(outside.join("t.jsonl")).unwrap(), "");
            let _ = std::fs::remove_dir_all(outside);
        }
        assert!(AtlasStore::new(None).append(None, &mut e, 1).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_query_filters_by_tags_rating_unit_and_physical_range() {
        let unit = UnitIdentity::new("Korg PS-3300", &[0x42], 0xEE, 1, [0; 4]);
        let mut k = patch(0.3);
        k.mixer.ch1_on = false;
        k.panels[0].cutoff = 0.6;
        let entries = vec![
            AtlasEntry::new(&rating(5, &["pad", "warm"]), "A", patch(0.3), Some(unit.clone()), [None; 3], 10).unwrap(),
            AtlasEntry::new(&rating(3, &["pad"]), "B", patch(0.5), None, [None; 3], 20).unwrap(),
            AtlasEntry::new(&rating(4, &["lead"]), "C", k, None, [None; 3], 30).unwrap(),
        ];
        let names = |q: &Query| q.run(&entries).0.iter().map(|e| e.patch_name.clone()).collect::<Vec<_>>();
        let base = Query { limit: 10, ..Default::default() };
        assert_eq!(names(&base), ["A", "C", "B"], "best rated first");
        assert_eq!(names(&Query { tags: vec!["pad".into()], ..base.clone() }), ["A", "B"]);
        assert_eq!(names(&Query { any_tags: vec!["warm".into(), "lead".into()], ..base.clone() }), ["A", "C"]);
        assert_eq!(names(&Query { min_rating: Some(4), ..base.clone() }), ["A", "C"]);
        assert_eq!(names(&Query { unit_key: Some(unit.key.clone()), ..base.clone() }), ["A"]);
        let range = |lo: f64, hi: f64, panel: Option<u8>| PhysicalRange { field: "cutoff_hz".into(), min: Some(lo), max: Some(hi), panel };
        assert_eq!(names(&Query { ranges: vec![range(1000.0, 1200.0, None)], ..base.clone() }), ["A", "C"], "C's CENTER and RIGHT sit at 1083 Hz");
        assert_eq!(names(&Query { ranges: vec![range(5000.0, 6000.0, None)], ..base.clone() }), Vec::<String>::new(), "C's LEFT is muted");
        assert_eq!(names(&Query { ranges: vec![range(5000.0, 6000.0, Some(1))], ..base.clone() }), ["C"], "named, a muted panel counts");
        // Seen failing with 1 taken off the panel unchecked, which panics on an overflow.
        assert_eq!(names(&Query { ranges: vec![range(0.0, 1e6, Some(0))], ..base.clone() }), Vec::<String>::new(), "there is no panel 0");
        assert_eq!(names(&Query { ranges: vec![range(0.0, 1e6, Some(4))], ..base.clone() }), Vec::<String>::new(), "nor a panel 4");
        let (top, matched) = Query { limit: 1, ..base.clone() }.run(&entries);
        assert_eq!((top.len(), matched), (1, 3));
        // An explored point is filtered like a rating; min_rating leaves it out.
        let point = Explored {
            region: "Bright Pad".into(),
            run_started_unix_ms: 1000,
            take: 2,
            key: 60,
            hold_ms: 800,
            moved: [("all_panels.cutoff".to_string(), 0.6)].into(),
            descriptors: Descriptors { verdict: "ok".into(), centroid_hz: Some(900.0), ..Default::default() },
        };
        let mut with_point = entries.clone();
        with_point.push(AtlasEntry::explored(point, "D", patch(0.6), None, [None; 3], 40).unwrap());
        let names = |q: &Query| q.run(&with_point).0.iter().map(|e| e.patch_name.clone()).collect::<Vec<_>>();
        assert_eq!(with_point[3].tags, ["explored", "bright pad"]);
        assert_eq!(with_point[3].rating, 0);
        assert_eq!(with_point[3].panels[0].physical.cutoff_hz, Some(6400.0), "D played C4 (60): 0.6 is 6400 Hz there, 5578 on A3");
        assert_eq!(names(&Query { ranges: vec![range(6000.0, 7000.0, None)], ..base.clone() }), ["D"], "every panel of D sounds at 0.6");
        assert_eq!(names(&Query { tags: vec![EXPLORED_TAG.into()], ..base.clone() }), ["D"]);
        assert_eq!(names(&base), ["A", "C", "B", "D"], "rated first");
        assert_eq!(names(&Query { min_rating: Some(1), ..base.clone() }), ["A", "C", "B"]);
        let line = serde_json::to_string(&with_point[3]).unwrap();
        assert_eq!(serde_json::from_str::<AtlasEntry>(&line).unwrap(), with_point[3], "it reads back");
        assert!(!serde_json::to_string(&entries[0]).unwrap().contains("explored"), "a rating carries no explored field");
        let mut bad = Query {
            min_rating: Some(6),
            ranges: vec![PhysicalRange { field: "cutoff".into(), ..Default::default() }, range(10.0, 1.0, Some(4))],
            limit: 0,
            ..Default::default()
        };
        let e = bad.check().unwrap_err();
        for part in ["min_rating 6", "no physical field \"cutoff\"", "give min, max or both", "min 10 is above max 1", "panel 4", "limit 0"] {
            assert!(e.contains(part), "{part}: {e}");
        }
    }

    /// An explored take's cutoff is read on the key it played: knob 0.3 on B5 (83) is 3890 Hz,
    /// not the 1083 Hz of the A3 table. A rating names no key and reads A3.
    #[test]
    fn an_explored_point_reads_its_cutoff_on_the_key_it_played() {
        let point = Explored { region: "r".into(), key: 83, descriptors: Descriptors::default(), ..explored_point() };
        let e = AtlasEntry::explored(point, "B5", patch(0.3), None, [None; 3], 1).unwrap();
        assert_eq!((e.panels[0].physical.cutoff_hz, e.panels[0].cutoff_key), (Some(3890.0), 83));
        let r = AtlasEntry::new(&rating(3, &[]), "x", patch(0.3), None, [None; 3], 1).unwrap();
        assert_eq!((r.panels[0].physical.cutoff_hz, r.panels[0].cutoff_key), (Some(1083.0), 57));
    }

    /// A line written before the cutoff key and the warm-up minutes were recorded still reads,
    /// as a cutoff on A3, the one key it was then read on, with no minutes.
    #[test]
    fn a_line_without_a_cutoff_key_or_minutes_still_reads() {
        let dir = tmp("old-lines");
        let store = AtlasStore::new(Some(dir.clone()));
        let mut v = serde_json::to_value(AtlasEntry::new(&rating(4, &["old"]), "Old", patch(0.3), None, [None; 3], 5).unwrap()).unwrap();
        for p in v["panels"].as_array_mut().unwrap() {
            p.as_object_mut().unwrap().remove("cutoff_key");
        }
        v.as_object_mut().unwrap().remove("minutes_since_power_on");
        let line = serde_json::to_string(&v).unwrap();
        assert!(!line.contains("cutoff_key") && !line.contains("minutes"), "{line}");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(DEFAULT_ATLAS), format!("{line}\n")).unwrap();
        let read = store.read(None).unwrap();
        assert_eq!((read.entries.len(), read.unreadable_lines), (1, 0), "the old line reads");
        let e = &read.entries[0];
        assert_eq!((e.panels[0].cutoff_key, e.panels[0].physical.cutoff_hz, e.minutes_since_power_on), (57, Some(1083.0), None));
        let mut kept = e.clone();
        kept.minutes_since_power_on = Some(52.5);
        let back: AtlasEntry = serde_json::from_str(&serde_json::to_string(&kept).unwrap()).unwrap();
        assert_eq!(back.minutes_since_power_on, Some(52.5), "minutes on round trip");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Under the 45 minute warm-up a reading carries a warning that names the minutes and the
    /// figure; at 45 and past it, or with no minutes given, none. A figure outside 0 to
    /// MAX_MINUTES_ON is refused with what to give instead.
    #[test]
    fn a_cold_unit_is_warned_and_a_bad_figure_refused() {
        let cold = warm_up_warning(Some(10.0)).expect("10 minutes is under the warm-up");
        assert!(cold.contains("on 10 minutes") && cold.contains("45 minute warm-up"), "{cold}");
        assert!(warm_up_warning(Some(44.4)).is_some(), "44.4 is under 45");
        assert_eq!((warm_up_warning(Some(WARM_UP_MINUTES)), warm_up_warning(Some(450.0)), warm_up_warning(None)), (None, None, None));
        for bad in [-1.0, f64::NAN, MAX_MINUTES_ON + 1.0] {
            let e = minutes_on(Some(bad)).unwrap_err();
            assert!(e.contains("minutes_since_power_on") && e.contains("leave it out"), "{e}");
        }
        assert_eq!((minutes_on(Some(0.0)), minutes_on(None)), (Ok(Some(0.0)), Ok(None)));
    }

    #[test]
    fn old_brightness_is_not_ranked_or_rewritten() {
        let store = AtlasStore::new(Some(tmp("brightness")));
        let mut point = explored_point();
        point.descriptors = Descriptors {
            verdict: "ok".into(), centroid_hz: Some(700.0), attack_ms: Some(42.0), ..Default::default()
        };
        let mut current = AtlasEntry::explored(point, "New", patch(0.3), None, [None; 3], 1).unwrap();
        let mut old = current.clone();
        old.version = 1;
        old.patch_name = "Original".into();
        let (path, _) = store.append(None, &mut old, 1).unwrap();
        store.append(None, &mut current, 2).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let result = store.read(None).unwrap();
        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.incompatible_brightness(), 1);
        let target = crate::sound_match::SoundTarget { centroid_hz: Some(700.0), ..Default::default() };
        let (matches, count) = target.rank(result.entries.iter(), 10);
        assert_eq!(count, 1);
        assert_eq!(matches[0].0, &current);
        assert_eq!(target.rank([&old, &current].into_iter(), 10).1, 1);
        let previous = &result.entries[0];
        assert_eq!(previous.knobs, old.knobs);
        let d = &previous.explored.as_ref().unwrap().descriptors;
        assert_eq!((d.centroid_hz, d.attack_ms), (None, Some(42.0)));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    fn explored_point() -> Explored {
        Explored {
            region: "region".into(),
            run_started_unix_ms: 1000,
            take: 1,
            key: 60,
            hold_ms: 800,
            moved: Default::default(),
            descriptors: Descriptors::default(),
        }
    }
}
