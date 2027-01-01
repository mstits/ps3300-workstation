//! `.ps3300.json` preset files and the on-disk library.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::cables::VirtualCable;
use crate::hardware::{HardwarePatch, PatchMetadata, ProgramSlot};
use crate::profile::PresetTuning;
use crate::semantic::SemanticPatch;
use crate::trajectory::{NoteSwoop, TrajectorySpec};

pub const PRESET_FORMAT: &str = "ps3300-preset";
pub const PRESET_VERSION: u32 = 1;
pub const PATCH_EXTENSION: &str = ".ps3300.json";

fn format_tag() -> String {
    PRESET_FORMAT.into()
}

fn version_tag() -> u32 {
    PRESET_VERSION
}

/// A preset as stored on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PresetFile {
    /// Always "ps3300-preset".
    #[serde(default = "format_tag")]
    pub format: String,
    /// File format version.
    #[serde(default = "version_tag")]
    pub version: u32,
    /// Preset name.
    pub name: String,
    /// What it sounds like and how it works.
    #[serde(default)]
    pub description: String,
    /// Category such as "Brass", "FX" or "Trajectory".
    #[serde(default)]
    pub category: String,
    /// Short lowercase labels for filtering, such as "8-bit", "vibrato" or "80s".
    /// Files written before tags existed load with none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Patch values in musical units.
    pub patch: SemanticPatch,
    /// Physical cords the patch needs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cables: Vec<VirtualCable>,
    /// Hardware memory slot, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_slot: Option<ProgramSlot>,
    /// Gesture to play after loading, if this is a trajectory preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trajectory: Option<TrajectorySpec>,
    /// Pitch swoop played on every note while this preset is loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note_swoop: Option<NoteSwoop>,
    /// How FINE and TEMPERAMENT are stored. Absent: as set on the unit the preset was saved from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuning: Option<PresetTuning>,
    /// The stored recording of the original this sound was last compared against, by its WAV's
    /// hash, with the take compared and the error read. Absent: not verified against stored audio.
    /// A figure in the description alone is not this: it names no recording a reader can find.
    /// Files written before this field load with none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_against: Option<VerifiedAgainst>,
}

/// One comparison of a preset's sound with a recording of the original, kept with the preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VerifiedAgainst {
    /// SHA-256 of the reference WAV file the take was compared to, 64 lowercase hex digits.
    pub wav_sha256: String,
    /// The take that was compared: its saved WAV's file name, or the run that made it.
    pub take_id: String,
    /// The comparison's harmonic error, dB: synth minus reference, averaged as `metric` says.
    pub harmonic_err_db: f32,
    /// Which cells harmonic_err_db averages, so figures read under one definition are not
    /// compared with figures read under the other.
    pub metric: HarmonicMetric,
}

/// What a harmonic error figure averages. A new measurement stores one of the two by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum HarmonicMetric {
    /// Harmonics 2 to 8 relative to the fundamental, nothing above. The figures quoted in preset
    /// descriptions ("h2 to h8 within 2 dB") are read under this definition.
    #[serde(rename = "h2-h8")]
    H2ToH8,
    /// Harmonics 2 to 8 with the octave bands above h8 (h9-h16 up to h65-h128) pooled in, as
    /// measure's harmonic_err_db reads them.
    #[serde(rename = "h2-h8+bands")]
    H2ToH8AndBands,
}

/// What `list_presets` shows for a preset with no `verified_against`.
pub const NOT_VERIFIED: &str = "not verified against stored audio";

impl PresetFile {
    pub fn from_hardware(name: &str, description: &str, hw: &HardwarePatch) -> Self {
        Self {
            format: format_tag(),
            version: PRESET_VERSION,
            name: name.into(),
            description: description.into(),
            category: String::new(),
            tags: Vec::new(),
            patch: SemanticPatch::from_hardware(hw),
            cables: hw.virtual_cables.clone(),
            program_slot: hw.metadata.program_slot,
            trajectory: None,
            note_swoop: None,
            tuning: None,
            verified_against: None,
        }
    }

    pub fn to_hardware(&self) -> HardwarePatch {
        let mut hw = self.patch.to_hardware(PatchMetadata {
            name: self.name.clone(),
            rationale: self.description.clone(),
            author: String::new(),
            program_slot: self.program_slot,
        });
        hw.virtual_cables = self.cables.clone();
        hw
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

/// Playback information available before the preset touches the instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MotionSummary {
    pub duration_ms: u64,
    /// Includes hold and release clusters on either of the two event tracks.
    pub note_events: usize,
}

impl From<&TrajectorySpec> for MotionSummary {
    fn from(spec: &TrajectorySpec) -> Self {
        use crate::trajectory::{MAX_DURATION_MS, MIN_DURATION_MS};
        Self {
            duration_ms: spec.duration_ms.clamp(MIN_DURATION_MS, MAX_DURATION_MS),
            note_events: spec.audition_notes.len() + spec.keyframes.iter().map(|k| k.note_events.len()).sum::<usize>(),
        }
    }
}

/// One row of a library listing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PresetSummary {
    pub name: String,
    pub file: String,
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub description: String,
    pub has_trajectory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion: Option<MotionSummary>,
    /// Keys the file holds that this version does not take, each by its JSON path
    /// (`trajectory.keyframes[0].patch_target.panel_1.cutof`). They were dropped and the rest
    /// loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_keys: Vec<String>,
    /// Why the file does not load, for a file in the folder that is not a preset this version
    /// reads. The row's name is then the file name without its extension, and loading the file
    /// reports the same error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The preset's `verified_against`, if it has one. A file that does not load has none.
    #[serde(default)]
    pub verified_against: Option<VerifiedAgainst>,
}

impl PresetSummary {
    pub fn of(file: &str, f: &PresetFile) -> Self {
        Self {
            name: f.name.clone(),
            file: file.to_string(),
            category: f.category.clone(),
            tags: f.tags.clone(),
            description: f.description.clone(),
            has_trajectory: f.trajectory.is_some(),
            motion: f.trajectory.as_ref().map(MotionSummary::from),
            dropped_keys: Vec::new(),
            error: None,
            verified_against: f.verified_against.clone(),
        }
    }

    /// The row for a file in the library that does not load, so it is listed rather than left out.
    pub fn unreadable(file: &str, error: String) -> Self {
        Self {
            name: strip_extension(file).to_string(),
            file: file.to_string(),
            category: String::new(),
            tags: Vec::new(),
            description: String::new(),
            has_trajectory: false,
            motion: None,
            dropped_keys: Vec::new(),
            error: Some(error),
            verified_against: None,
        }
    }

    pub fn candidate(&self) -> Candidate {
        Candidate { name: self.name.clone(), file: self.file.clone(), category: self.category.clone() }
    }
}

/// A preset a load query could mean. An ambiguous query reports all of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Candidate {
    pub name: String,
    pub file: String,
    pub category: String,
}

fn join_candidates(c: &[Candidate]) -> String {
    c.iter().map(|c| format!("{:?} ({})", c.name, c.file)).collect::<Vec<_>>().join(", ")
}

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("no preset named {0:?} in the library")]
    NotFound(String),
    #[error("{query:?} matches {} presets: {}; give the full name or the file name", .candidates.len(), join_candidates(.candidates))]
    Ambiguous { query: String, candidates: Vec<Candidate> },
    #[error("preset name {0:?} is empty after removing unsafe characters")]
    BadName(String),
    #[error("{path}: {source}")]
    Io { path: String, source: std::io::Error },
    #[error("{path}: {source}")]
    Json { path: String, source: serde_json::Error },
    #[error(transparent)]
    Refused(#[from] crate::save_jail::SaveRefused),
}

/// A preset the library loaded, with where it came from and what the lenient read dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub preset: PresetFile,
    /// The library file read; `None` for a preset from the built-in factory set.
    pub file: Option<PathBuf>,
    /// Each key the file held that this version does not take, by its JSON path
    /// (`trajectory.keyframes[0].patch_target.cutof`). It was dropped and the rest loaded.
    pub dropped_keys: Vec<String>,
}

/// Presets in one directory. A clone is the same library, not a copy: the window and the MCP
/// server each hold one, and [`PresetLibrary::move_to`] moves every clone to the new folder.
#[derive(Debug, Clone)]
pub struct PresetLibrary {
    /// The folder now. It reads as a [`Path`], and each read sees the latest move.
    pub dir: LibraryDir,
}

/// A library's folder, shared by every clone of the library. It reads as the [`Path`] of the
/// folder now.
///
/// Each move adds a step and none is ever taken away, so a path read before a move stays valid
/// for as long as any clone lives, and a reader never waits on a lock. A move is a person's
/// choice in the settings, so the steps stay few.
#[derive(Clone)]
pub struct LibraryDir(std::sync::Arc<FolderStep>);

/// One folder a library has had, and the step it moved to after it.
struct FolderStep {
    path: PathBuf,
    next: std::sync::OnceLock<Box<FolderStep>>,
}

impl LibraryDir {
    fn new(path: PathBuf) -> Self {
        Self(std::sync::Arc::new(FolderStep { path, next: std::sync::OnceLock::new() }))
    }

    /// The step every move so far leads to.
    fn newest(&self) -> &FolderStep {
        let mut step: &FolderStep = &self.0;
        while let Some(next) = step.next.get() {
            step = next;
        }
        step
    }

    /// Make `path` the folder of every clone. Two moves at once both land, in some order.
    fn push(&self, path: PathBuf) {
        let mut step = Box::new(FolderStep { path, next: std::sync::OnceLock::new() });
        while let Err(back) = self.newest().next.set(step) {
            step = back;
        }
    }
}

impl std::ops::Deref for LibraryDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.newest().path
    }
}

impl AsRef<Path> for LibraryDir {
    fn as_ref(&self) -> &Path {
        self
    }
}

impl std::fmt::Debug for LibraryDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.newest().path, f)
    }
}

/// Reduce a user-supplied name to a safe file stem (no separators, no dots).
pub fn safe_stem(name: &str) -> String {
    let stem: String = name
        .trim()
        .trim_end_matches(".json")
        .trim_end_matches(".ps3300")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    stem.trim_matches('_').to_string()
}

fn normalise(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

fn strip_extension(file: &str) -> &str {
    file.trim_end_matches(".json").trim_end_matches(".ps3300")
}

/// Pick the one entry a query means. A query ending in `.json` is a file name
/// and matches only a file name, as typed and then ignoring case, so it never
/// lands on a different file with the same stem. Any other query tries, in
/// order, each as typed and then ignoring case: the file stem, the preset's
/// full name. Only after those come the loose tiers that also ignore
/// punctuation: the stem, the name, then any entry whose stem or name contains
/// the query. The first tier with a hit decides; if it holds more than one
/// entry, every one of them comes back as `Ambiguous` instead of a guess, and
/// so does a query that is one entry's stem and another's full name as typed. A
/// file name is unique in a directory, so a candidate's own file name always
/// reaches it, even beside a file that differs only in punctuation
/// (`My_Pad.ps3300.json` beside `MyPad.ps3300.json`).
pub fn resolve(query: &str, entries: &[Candidate]) -> Result<usize, LibraryError> {
    let raw = query.trim();
    let raw_stem = strip_extension(raw);
    let q = normalise(raw_stem);
    if q.is_empty() {
        return Err(LibraryError::NotFound(query.into()));
    }
    let file_query = raw.to_ascii_lowercase().ends_with(".json");
    // Each entry's best tier, 0 the strictest. A file name query stops after
    // the two file name tiers.
    let rank = |c: &Candidate| {
        let (stem, name) = (strip_extension(&c.file), c.name.trim());
        let (loose_stem, loose_name) = (normalise(stem), normalise(name));
        let has_name = !loose_name.is_empty();
        let tiers = [
            c.file == raw,
            c.file.eq_ignore_ascii_case(raw),
            stem == raw_stem,
            stem.eq_ignore_ascii_case(raw_stem),
            has_name && name == raw,
            has_name && name.eq_ignore_ascii_case(raw),
            loose_stem == q,
            has_name && loose_name == q,
            loose_stem.contains(&q) || (has_name && loose_name.contains(&q)),
        ];
        tiers[..if file_query { 2 } else { tiers.len() }].iter().position(|&hit| hit)
    };
    let ranks: Vec<Option<usize>> = entries.iter().map(rank).collect();
    let Some(best) = ranks.iter().flatten().min().copied() else {
        return Err(LibraryError::NotFound(query.into()));
    };
    let mut hits: Vec<usize> = (0..entries.len()).filter(|&i| ranks[i] == Some(best)).collect();
    // One preset's file stem as typed can be another's full name as typed ("a_b" is the stem of
    // "a b", saved first): both come back, since either may be meant.
    let named = |i: &usize| entries[*i].name.trim() == raw;
    if !file_query && best >= 2 && !hits.iter().any(named) {
        hits.extend((0..entries.len()).filter(named));
    }
    match hits.as_slice() {
        [i] => Ok(*i),
        _ => Err(LibraryError::Ambiguous { query: query.into(), candidates: hits.iter().map(|&i| entries[i].clone()).collect() }),
    }
}

/// Narrows a listing. Every field given must match; case and punctuation are
/// ignored. `category` and `tag` match whole values; every word of `text`
/// must appear somewhere in the name, file, category, tags or description.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PresetFilter {
    pub category: Option<String>,
    pub tag: Option<String>,
    pub text: Option<String>,
}

impl PresetFilter {
    pub fn is_empty(&self) -> bool {
        [&self.category, &self.tag, &self.text].iter().all(|f| f.as_deref().is_none_or(|s| normalise(s).is_empty()))
    }

    pub fn matches(&self, p: &PresetSummary) -> bool {
        let wanted = |f: &Option<String>| f.as_deref().map(normalise).filter(|s| !s.is_empty());
        if let Some(c) = wanted(&self.category)
            && normalise(&p.category) != c
        {
            return false;
        }
        if let Some(t) = wanted(&self.tag)
            && !p.tags.iter().any(|x| normalise(x) == t)
        {
            return false;
        }
        if let Some(text) = &self.text {
            let hay = normalise(&format!("{} {} {} {} {}", p.name, p.file, p.category, p.tags.join(" "), p.description));
            return text.split_whitespace().map(normalise).filter(|w| !w.is_empty()).all(|w| hay.contains(&w));
        }
        true
    }
}

/// The group name `group_by_category` gives presets with no category, such
/// as ones saved from the panel.
pub const NO_CATEGORY: &str = "Other";

/// Presets grouped by category, each group in listing order and the groups in
/// the order their first preset appears, so the numbered factory files set
/// the order. Presets with no category come last, under `NO_CATEGORY`.
pub fn group_by_category(list: &[PresetSummary]) -> Vec<(String, Vec<&PresetSummary>)> {
    let mut groups: Vec<(String, Vec<&PresetSummary>)> = Vec::new();
    let mut other = Vec::new();
    for p in list {
        let key = p.category.trim();
        if key.is_empty() {
            other.push(p);
        } else if let Some((_, g)) = groups.iter_mut().find(|(c, _)| normalise(c) == normalise(key)) {
            g.push(p);
        } else {
            groups.push((key.to_string(), vec![p]));
        }
    }
    if !other.is_empty() {
        match groups.iter_mut().find(|(c, _)| normalise(c) == normalise(NO_CATEGORY)) {
            Some((_, g)) => g.extend(other),
            None => groups.push((NO_CATEGORY.to_string(), other)),
        }
    }
    groups
}

/// A preset, and each key its file held that this version does not take, by its JSON path.
type WithDropped = (PresetFile, Vec<String>);

/// A preset file's text read leniently. Most input types refuse a key they do not know, so a file
/// written before a field was renamed or removed would no longer load whole; here such a key is
/// dropped and the rest loads. A key is dropped only where serde refuses it (an alias serde takes
/// stays) and only from an object the schema closes; serde's list of the names the refusing type
/// takes picks that object out when the key sits in more than one place. The file itself, its patch
/// and a few more of its types are open: serde passes over a key there without a word, so the walk
/// over the schema names it. None of them takes a key by a second name, which the schema leaves out.
///
/// A file of a later version is refused in words before the rest of it is read: only that version
/// knows what it means. Text that is not JSON, or that still fails once nothing more can be dropped,
/// is the error, with the line and column of a strict read when that read fails the same way.
pub fn parse_lenient(text: &str) -> Result<WithDropped, serde_json::Error> {
    let (preset, mut dropped) = parse_known(text)?;
    each_object(&PRESET_SCHEMA, &mut serde_json::from_str(text)?, &mut |o| {
        if !o.closed {
            dropped.extend(o.holds.keys().filter(|k| !o.fields.contains_key(*k)).map(|k| path_of(o.at, k)));
        }
    });
    Ok((preset, dropped))
}

/// [`parse_lenient`] but for the names of the keys serde passes over, which take another read of the text.
fn parse_known(text: &str) -> Result<WithDropped, serde_json::Error> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        version: u64,
    }
    if let Ok(Head { version }) = serde_json::from_str(text)
        && version > u64::from(PRESET_VERSION)
    {
        return Err(serde::de::Error::custom(format!(
            "this preset was saved by a newer app (file version {version}, and this app reads up to {PRESET_VERSION}). Update the app to load it"
        )));
    }
    lenient_read(text, &PRESET_SCHEMA)
}

/// [`parse_lenient`] for any type that refuses unknown keys, read against `schema`, its JSON schema
/// with the `$defs` it points into: the schema says which objects are closed, and only a key serde
/// refuses in one of them is dropped. A schema that leaves out a closed type the text holds keeps
/// that type strict: a key it refuses there fails the read.
pub fn parse_lenient_with<T: serde::de::DeserializeOwned>(text: &str, schema: &serde_json::Value) -> Result<(T, Vec<String>), serde_json::Error> {
    lenient_read(text, schema)
}

fn lenient_read<T: serde::de::DeserializeOwned>(text: &str, schema: &serde_json::Value) -> Result<(T, Vec<String>), serde_json::Error> {
    let strict = match serde_json::from_str::<T>(text) {
        Ok(f) => return Ok((f, Vec::new())),
        Err(e) => e,
    };
    let mut v: serde_json::Value = serde_json::from_str(text)?;
    let mut dropped = Vec::new();
    loop {
        let e = match T::deserialize(&v) {
            Ok(f) => return Ok((f, dropped)),
            Err(e) => e,
        };
        if !drop_refused_key(schema, &mut v, &e.to_string(), &mut dropped) {
            return Err(if strict.to_string().starts_with(&e.to_string()) { strict } else { e });
        }
    }
}

/// One step of the lenient read: take out of `v` the key serde's refusal `message` names ("unknown
/// field `cutof`, expected one of `cutoff`, ..."), from each object `schema` closes that does not
/// name it, and add each path taken to `dropped`. Serde's list of the names the refusing type takes
/// picks that object out when the key sits in more than one place. False when `message` is not an
/// unknown-key refusal or nothing was taken, so the caller stops: a key serde takes, an alias
/// included, never goes. `schema` holds the `$defs` its pointers name.
pub fn drop_refused_key(schema: &serde_json::Value, v: &mut serde_json::Value, message: &str, dropped: &mut Vec<String>) -> bool {
    let Some((key, expected)) = refused_key(message) else { return false };
    let before = dropped.len();
    for by_its_names in [true, false] {
        each_object(schema, v, &mut |o| {
            let refusing = !by_its_names || o.fields.keys().all(|f| expected.contains(f));
            if o.closed && refusing && !o.fields.contains_key(&key) && o.holds.remove(&key).is_some() {
                dropped.push(path_of(o.at, &key));
            }
        });
        if dropped.len() > before {
            return true;
        }
    }
    false
}

/// The JSON schema of a preset file, which says where each type is closed.
static PRESET_SCHEMA: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| schemars::schema_for!(PresetFile).to_value());

/// The key serde refused as unknown, and the names the refusing type takes ("unknown field
/// `cutof`, expected one of `cutoff`, `peak` ..."); `None` for any other error.
fn refused_key(message: &str) -> Option<(String, Vec<String>)> {
    let (key, rest) = message.strip_prefix("unknown field `")?.split_once('`')?;
    Some((key.to_string(), rest.split('`').skip(1).step_by(2).map(str::to_string).collect()))
}

/// The schema `s` names, `$ref` followed into `defs`.
fn resolved<'a>(s: &'a serde_json::Value, defs: &'a serde_json::Map<String, serde_json::Value>) -> &'a serde_json::Value {
    match s.get("$ref").and_then(serde_json::Value::as_str).and_then(|r| r.strip_prefix("#/$defs/")).and_then(|n| defs.get(n)) {
        Some(d) => resolved(d, defs),
        None => s,
    }
}

/// The shapes a value of schema `s` may take: `s`, or each branch of its `anyOf` or `oneOf` (an
/// Option is `anyOf` the type and null), each resolved.
fn shapes<'a>(s: &'a serde_json::Value, defs: &'a serde_json::Map<String, serde_json::Value>) -> Vec<&'a serde_json::Value> {
    let s = resolved(s, defs);
    match s.get("anyOf").or_else(|| s.get("oneOf")).and_then(serde_json::Value::as_array) {
        Some(branches) => branches.iter().map(|b| resolved(b, defs)).collect(),
        None => vec![s],
    }
}

/// One object of a file beside the shape its schema gives it.
struct Shaped<'a> {
    holds: &'a mut serde_json::Map<String, serde_json::Value>,
    fields: &'a serde_json::Map<String, serde_json::Value>,
    /// Serde refuses a key that is not in `fields`. An open type passes over it.
    closed: bool,
    /// The object's JSON path.
    at: &'a str,
}

/// The JSON path of `key` in the object at `at`.
fn path_of(at: &str, key: &str) -> String {
    if at.is_empty() { key.to_owned() } else { format!("{at}.{key}") }
}

/// Give `each` every object in `v` that `schema` allows one shape, an outer one before those in it.
/// One that may have more than one shape is passed by, with all it holds.
fn each_object(schema: &serde_json::Value, v: &mut serde_json::Value, each: &mut dyn FnMut(Shaped)) {
    let none = serde_json::Map::new();
    let defs = schema.get("$defs").and_then(serde_json::Value::as_object).unwrap_or(&none);
    each_object_of(schema, defs, v, "", each);
}

/// [`each_object`] from the value at `at`, whose schema is `s`.
fn each_object_of(s: &serde_json::Value, defs: &serde_json::Map<String, serde_json::Value>, v: &mut serde_json::Value, at: &str, each: &mut dyn FnMut(Shaped)) {
    let may_hold_one = |x: &serde_json::Value| x.is_object() || x.is_array();
    let shapes = shapes(s, defs);
    match v {
        serde_json::Value::Object(holds) => {
            let objects: Vec<&serde_json::Value> = shapes.into_iter().filter(|x| x.get("properties").is_some_and(serde_json::Value::is_object)).collect();
            let [shape] = objects[..] else { return };
            let Some(fields) = shape.get("properties").and_then(serde_json::Value::as_object) else { return };
            let closed = shape.get("additionalProperties") == Some(&serde_json::Value::Bool(false));
            each(Shaped { holds: &mut *holds, fields, closed, at });
            for (k, x) in holds.iter_mut().filter(|(_, x)| may_hold_one(x)) {
                if let Some(field) = fields.get(k) {
                    each_object_of(field, defs, x, &path_of(at, k), each);
                }
            }
        }
        serde_json::Value::Array(items) => {
            if let [item] = shapes.iter().filter_map(|x| x.get("items")).collect::<Vec<_>>()[..] {
                for (i, x) in items.iter_mut().enumerate().filter(|(_, x)| may_hold_one(x)) {
                    each_object_of(item, defs, x, &format!("{at}[{i}]"), each);
                }
            }
        }
        _ => {}
    }
}

impl PresetLibrary {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: LibraryDir::new(dir.into()) }
    }

    /// Read and save presets in `dir` from now on, in this library and every clone of it. A call
    /// already reading or saving finishes in the folder it started in. Moving to the folder in use
    /// changes nothing.
    pub fn move_to(&self, dir: impl Into<PathBuf>) {
        let dir = dir.into();
        if *self.dir != *dir {
            self.dir.push(dir);
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .map(|rd| {
                rd.filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "json"))
                    .collect()
            })
            .unwrap_or_default();
        out.sort();
        out
    }

    /// The preset at `path`, read by [`parse_lenient`], with the keys it dropped.
    pub fn read_lenient(path: &Path) -> Result<WithDropped, LibraryError> {
        Self::read_by(path, parse_lenient)
    }

    /// The preset at `path` as [`parse_lenient`] reads it. What it dropped is not returned.
    pub fn read(path: &Path) -> Result<PresetFile, LibraryError> {
        Self::read_by(path, parse_known).map(|(f, _)| f)
    }

    fn read_by(path: &Path, parse: fn(&str) -> Result<WithDropped, serde_json::Error>) -> Result<WithDropped, LibraryError> {
        let text = std::fs::read_to_string(path)
            .map_err(|source| LibraryError::Io { path: path.display().to_string(), source })?;
        let (mut preset, dropped) = parse(&text)
            .map_err(|source| LibraryError::Json { path: path.display().to_string(), source })?;
        // The first export after the CENTER level change still described
        // the old fader. Only that verbatim file gets the new guidance.
        if text == include_str!("../tests/fixtures/gate_pad_fa8ddb4.json")
            && let Some((_, pad)) = crate::factory::pulse_examples().iter().find(|(file, example)| {
                path.file_name().is_some_and(|name| name == *file) && preset.name == example.name
            })
        {
            preset.description.clone_from(&pad.description);
        }
        Ok((preset, dropped))
    }

    /// One row per file in the library. A file read with keys dropped names them
    /// (`dropped_keys`); a file that does not load is listed with its error, so nothing in the
    /// folder goes missing from the list without a word.
    pub fn list(&self) -> Vec<PresetSummary> {
        self.files()
            .into_iter()
            .map(|p| {
                let file = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                match Self::read_lenient(&p) {
                    Ok((f, dropped)) => PresetSummary { dropped_keys: dropped, ..PresetSummary::of(&file, &f) },
                    Err(LibraryError::Io { source, .. }) => PresetSummary::unreadable(&file, source.to_string()),
                    Err(LibraryError::Json { source, .. }) => PresetSummary::unreadable(&file, source.to_string()),
                    Err(e) => PresetSummary::unreadable(&file, e.to_string()),
                }
            })
            .collect()
    }

    /// The listing narrowed by `filter`.
    pub fn list_filtered(&self, filter: &PresetFilter) -> Vec<PresetSummary> {
        self.list().into_iter().filter(|p| filter.matches(p)).collect()
    }

    /// Find a file by query (see [`resolve`]). A file that does not parse can
    /// still be found by its file name, so loading it reports the parse error.
    pub fn find(&self, query: &str) -> Result<PathBuf, LibraryError> {
        let files = self.files();
        let entries: Vec<Candidate> = files
            .iter()
            .map(|p| {
                let file = p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                match Self::read(p) {
                    Ok(f) => Candidate { name: f.name, file, category: f.category },
                    Err(_) => Candidate { name: String::new(), file, category: String::new() },
                }
            })
            .collect();
        resolve(query, &entries).map(|i| files[i].clone())
    }

    /// The preset a query means, read by [`parse_lenient`]. What the read dropped is not returned:
    /// a caller that reports it uses [`Self::load_lenient`].
    pub fn load(&self, query: &str) -> Result<PresetFile, LibraryError> {
        self.load_lenient(query).map(|l| l.preset)
    }

    /// [`Self::load`], with the file read and each key it held that was dropped.
    pub fn load_lenient(&self, query: &str) -> Result<Loaded, LibraryError> {
        let path = self.find(query)?;
        let (preset, dropped_keys) = Self::read_lenient(&path)?;
        Ok(Loaded { preset, file: Some(path), dropped_keys })
    }

    /// The library first, then the built-in factory set when the library has
    /// no match, so a missing or partial presets directory never hides a
    /// factory preset. An ambiguous query in the library is reported, not
    /// passed on to the factory set. What the read dropped is not returned: a
    /// caller that reports it uses [`Self::load_or_factory_lenient`].
    pub fn load_or_factory(&self, query: &str) -> Result<PresetFile, LibraryError> {
        self.load_or_factory_lenient(query).map(|l| l.preset)
    }

    /// [`Self::load_or_factory`], with the file read and each key it held that was dropped. A
    /// factory preset has no file and drops nothing: the set is built into the program from
    /// sources a strict read parses.
    pub fn load_or_factory_lenient(&self, query: &str) -> Result<Loaded, LibraryError> {
        match self.load_lenient(query) {
            Err(LibraryError::NotFound(_)) => crate::factory::find(query).map(|preset| Loaded { preset, file: None, dropped_keys: Vec::new() }),
            other => other,
        }
    }

    /// Keep a new variation without replacing another preset. Return the
    /// display name, including its number if the requested name was in use.
    pub fn save_copy(&self, mut preset: PresetFile) -> Result<String, LibraryError> {
        let name = preset.name.trim().to_owned();
        if safe_stem(&name).is_empty() {
            return Err(LibraryError::BadName(name));
        }
        let folder = Self::new(self.dir.to_path_buf());
        let jail = crate::save_jail::SaveJail::new("preset", Some(folder.dir.to_path_buf()), Vec::new()).require_extension("json");
        let names: std::collections::HashSet<_> = folder.list().iter().map(|row| normalise(&row.name)).collect();
        let mut n = 1u64;
        loop {
            preset.name = if n == 1 { name.clone() } else { format!("{name} {n}") };
            n += 1;
            if names.contains(&normalise(&preset.name)) {
                continue;
            }
            let path = jail.resolve(&format!("{}{PATCH_EXTENSION}", safe_stem(&preset.name)))?;
            let text = preset.to_json() + "\n";
            match crate::save_jail::write_new(&path, text.as_bytes()) {
                Ok(()) => return Ok(preset.name),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(source) => return Err(LibraryError::Io { path: path.display().to_string(), source }),
            }
        }
    }

    /// [`Self::save_kept`], for a caller that wants only the path written.
    pub fn save(&self, preset: &PresetFile) -> Result<PathBuf, LibraryError> {
        self.save_kept(preset).map(|s| s.path)
    }

    /// Write a preset as `<safe name>.ps3300.json` in the library directory
    /// and nowhere else: a file there that is a symlink is refused, so a save
    /// cannot be carried outside.
    ///
    /// No preset is lost to a save. Different names can come to one file name
    /// ("My Pad" and "My_Pad", or "pad" and "Pad" on a disk that ignores case):
    /// a file that holds another name, or that does not load, is left alone and
    /// this one goes to `<safe name>_2.ps3300.json`, or the next number free.
    /// A file that holds this name is replaced once its old text is kept beside
    /// it, as `<file>.bak`, or `.bak2` and up when that is there already.
    pub fn save_kept(&self, preset: &PresetFile) -> Result<Saved, LibraryError> {
        /// Held from the look at the files to the write, so two saves in this program never pick
        /// one file. Another program's save in that gap is not held off.
        static SAVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let stem = safe_stem(&preset.name);
        if stem.is_empty() {
            return Err(LibraryError::BadName(preset.name.clone()));
        }
        let _saving = SAVING.lock().unwrap_or_else(|e| e.into_inner());
        let io = |path: &Path, source| LibraryError::Io { path: path.display().to_string(), source };
        let jail = crate::save_jail::SaveJail::new("preset", Some(self.dir.to_path_buf()), Vec::new()).require_extension("json");
        let plain = jail.resolve(&format!("{stem}{PATCH_EXTENSION}"))?;
        let numbered = |file: &str| {
            let file = file.to_ascii_lowercase();
            let rest = file.strip_suffix(PATCH_EXTENSION).and_then(|f| f.strip_prefix(&stem.to_ascii_lowercase()));
            rest.is_some_and(|r| r.is_empty() || r.strip_prefix('_').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
        };
        let own = self.files().iter().find_map(|p| {
            let file = p.file_name()?.to_str().filter(|f| numbered(f))?;
            Self::read(p).is_ok_and(|f| f.name.trim() == preset.name.trim()).then(|| file.to_string())
        });
        let text = preset.to_json() + "\n";
        let (path, kept) = match own {
            Some(file) => {
                let path = jail.resolve(&file)?;
                let old = std::fs::read(&path).map_err(|e| io(&path, e))?;
                let kept = if old == text.as_bytes() { None } else { Some(keep_beside(&path, &old).map_err(|e| io(&path, e))?) };
                (path, kept)
            }
            None => {
                let (mut path, mut n) = (plain.clone(), 1u32);
                while path.exists() {
                    n += 1;
                    path = jail.resolve(&format!("{stem}_{n}{PATCH_EXTENSION}"))?;
                }
                (path, None)
            }
        };
        crate::save_jail::write_replacing(&path, text.as_bytes()).map_err(|e| io(&path, e))?;
        let taken = (kept.is_none() && path != plain).then_some(plain);
        Ok(Saved { path, kept, taken })
    }
}

/// What a save wrote, and what it left for the person to know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub path: PathBuf,
    /// The copy of the file this save replaced; `None` when it replaced nothing or the same text.
    pub kept: Option<PathBuf>,
    /// The file the name comes to by itself, when another preset has it.
    pub taken: Option<PathBuf>,
}

/// Write `old` beside `path` under the first free name of `<file>.bak`, `<file>.bak2` and up.
/// None ends in `.json`, so the library does not list it.
fn keep_beside(path: &Path, old: &[u8]) -> std::io::Result<PathBuf> {
    use std::io::Write as _;
    let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut n = 1u32;
    loop {
        let kept = path.with_file_name(if n == 1 { format!("{file}.bak") } else { format!("{file}.bak{n}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&kept) {
            Ok(mut f) => {
                f.write_all(old)?;
                f.sync_all()?;
                return Ok(kept);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        crate::test_dir::fresh(&format!("lib-{tag}"))
    }

    /// A clone is the same library: a move made through one is what the other lists, loads and
    /// saves into next, and a path read before the move still names the old folder.
    #[test]
    fn a_move_reaches_every_clone_of_the_library() {
        let (a, b) = (tmp_dir("move-a"), tmp_dir("move-b"));
        let window = PresetLibrary::new(&a);
        let server = window.clone();
        let before: &Path = &server.dir;
        assert_eq!(before, a.as_path());
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(b.join("Moved.ps3300.json"), PresetFile::from_hardware("Moved", "", &HardwarePatch::default()).to_json()).unwrap();
        window.move_to(&b);
        assert_eq!(&*server.dir, b.as_path(), "the other clone reads the new folder");
        assert_eq!(server.list().iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Moved"]);
        let saved = server.save(&PresetFile::from_hardware("Second", "", &HardwarePatch::default())).unwrap();
        assert_eq!(saved.parent(), Some(b.canonicalize().unwrap().as_path()));
        assert_eq!(window.load("second").unwrap().name, "Second");
        assert_eq!(before, a.as_path(), "a path read before the move still names the old folder");
        window.move_to(&b);
        server.move_to(&a);
        assert_eq!(&*window.dir, a.as_path());
        assert_eq!(format!("{:?}", window.dir), format!("{a:?}"));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn racing_variations_are_individually_recallable_and_never_replace_the_original() {
        let lib = PresetLibrary::new(tmp_dir("variation-copy"));
        let preset = PresetFile::from_hardware("Bloom", "original", &HardwarePatch::default());
        let original = lib.save(&preset).unwrap();
        let before = std::fs::read(&original).unwrap();
        let handles: Vec<_> = (0..4).map(|i| {
            let lib = lib.clone();
            let mut variant = preset.clone();
            variant.description = format!("variation {i}");
            std::thread::spawn(move || lib.save_copy(variant).unwrap())
        }).collect();
        for (i, handle) in handles.into_iter().enumerate() {
            let name = handle.join().unwrap();
            assert_eq!(lib.load(&name).unwrap().description, format!("variation {i}"));
        }
        assert_eq!(std::fs::read(original).unwrap(), before);
        assert_eq!(std::fs::read_dir(&lib.dir).unwrap().count(), 5);
        std::fs::remove_dir_all(&lib.dir).unwrap();
    }

    const OLD_GATE_PAD: &str = include_str!("../tests/fixtures/gate_pad_fa8ddb4.json");

    #[test]
    fn gate_pad_guidance_matches_the_center_fader() {
        let pad = crate::factory::find("Trance Sixteenth Gate Pad").unwrap();
        let value = pad.to_hardware().mixer[crate::cc::mixer::CH2_VOLUME as usize];
        assert_eq!(value, 61);
        assert!(pad.description.contains(&format!("mixer 0.48 (MIDI value {value})")));
        assert!(!pad.description.contains("mixer 0.748"));
        assert!(pad.description.contains("9.22 to 9.23 Hz"));
    }

    #[test]
    fn gate_pad_library_corrects_only_the_original_export_in_memory() {
        let lib = PresetLibrary::new(tmp_dir("gate-pad"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let path = lib.dir.join("62_Trance_Sixteenth_Gate_Pad_Trajectory.json");
        std::fs::write(&path, OLD_GATE_PAD).unwrap();
        let (mut expected, dropped) = parse_lenient(OLD_GATE_PAD).unwrap();
        assert!(dropped.is_empty());
        assert!(expected.description.contains("mixer 0.748"));
        let pad = lib.load_or_factory_lenient(&expected.name).unwrap();
        assert_eq!(pad.file.as_ref(), Some(&path));
        assert!(pad.dropped_keys.is_empty());
        assert!(pad.preset.description.contains("mixer 0.48 (MIDI value 61)"));
        assert_eq!(lib.list()[0].description, pad.preset.description);
        expected.description = crate::factory::find(&expected.name).unwrap().description;
        assert_eq!(pad.preset, expected);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), OLD_GATE_PAD);
        std::fs::remove_dir_all(&lib.dir).unwrap();
    }

    #[test]
    fn gate_pad_library_respects_renames_edits_and_even_reformatting() {
        let lib = PresetLibrary::new(tmp_dir("personal-gate-pad"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let path = lib.dir.join("62_Trance_Sixteenth_Gate_Pad_Trajectory.json");
        let other = lib.dir.join("My pad.json");
        std::fs::write(&other, OLD_GATE_PAD).unwrap();
        assert_eq!(PresetLibrary::read(&other).unwrap(), parse_lenient(OLD_GATE_PAD).unwrap().0);
        std::fs::remove_file(other).unwrap();
        for text in [
            OLD_GATE_PAD.replacen("0.48031497", "0.39", 1),
            OLD_GATE_PAD.replacen("A sawtooth", "My own", 1),
            OLD_GATE_PAD.replacen('{', r#"{"future": true,"#, 1),
            format!("{OLD_GATE_PAD}\n"),
        ] {
            assert_ne!(text, OLD_GATE_PAD);
            std::fs::write(&path, &text).unwrap();
            let (original, dropped) = parse_lenient(&text).unwrap();
            let row = &lib.list()[0];
            assert_eq!(row.description, original.description);
            assert_eq!(row.dropped_keys, dropped);
            assert_eq!(lib.load(&original.name).unwrap(), original);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        std::fs::remove_dir_all(&lib.dir).unwrap();
    }

    #[test]
    fn save_list_load_round_trip() {
        let lib = PresetLibrary::new(tmp_dir("rt"));
        let mut hw = HardwarePatch::default();
        hw.virtual_cables.push(VirtualCable::new(crate::cables::JackId::Mg2Out(1), crate::cables::JackId::ExtPwmControl(2), "slow PWM"));
        let p = PresetFile::from_hardware("My Pad / v2", "warm", &hw);
        let path = lib.save(&p).unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().ends_with("My_Pad___v2.ps3300.json"));
        assert_eq!(lib.list().len(), 1);
        let back = lib.load("my pad").unwrap();
        assert_eq!(back, p);
        assert_eq!(back.to_hardware().virtual_cables.len(), 1);
        assert!(back.to_hardware().same_sound(&hw));
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// Names that come to one file name each get a file, in either order and saved again: none is
    /// replaced, a file that does not load is left alone, and a name that is another file's stem
    /// is asked about, not guessed. Seen failing with every save sent to the plain file: "a_b" was
    /// written over "a b".
    #[test]
    fn a_name_that_lands_on_another_presets_file_gets_its_own() {
        let lib = PresetLibrary::new(tmp_dir("collide"));
        let preset = |name: &str, note: &str| PresetFile::from_hardware(name, note, &HardwarePatch::default());
        let file = |s: &Saved| s.path.file_name().unwrap().to_string_lossy().into_owned();
        let first = lib.save_kept(&preset("a b", "one")).unwrap();
        assert_eq!((file(&first).as_str(), &first.kept, &first.taken), ("a_b.ps3300.json", &None, &None));
        let second = lib.save_kept(&preset("a_b", "two")).unwrap();
        assert_eq!((file(&second).as_str(), &second.kept), ("a_b_2.ps3300.json", &None));
        assert_eq!(second.taken.as_ref(), Some(&first.path));
        let third = lib.save_kept(&preset("a?b", "three")).unwrap();
        assert_eq!(file(&third), "a_b_3.ps3300.json");
        for (name, note) in [("a b", "one"), ("a?b", "three")] {
            assert_eq!(lib.load(name).unwrap(), preset(name, note));
        }
        assert!(matches!(lib.load("a_b"), Err(LibraryError::Ambiguous { candidates, .. }) if candidates.len() == 2));
        assert_eq!(lib.load("a_b_2.ps3300.json").unwrap(), preset("a_b", "two"));

        // Saved again, each finds its own file, even once the plain one is free.
        assert_eq!(lib.save(&preset("a_b", "two, again")).unwrap(), second.path);
        std::fs::remove_file(&first.path).unwrap();
        assert_eq!(lib.save(&preset("a?b", "three, again")).unwrap(), third.path);

        std::fs::write(lib.dir.join("Broken.ps3300.json"), "{ not a preset").unwrap();
        assert!(lib.save(&preset("Broken", "")).unwrap().ends_with("Broken_2.ps3300.json"));
        assert_eq!(std::fs::read_to_string(lib.dir.join("Broken.ps3300.json")).unwrap(), "{ not a preset");
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// A save over the same name keeps each old file beside the new one, unlisted, and a save that
    /// changes nothing keeps no copy. Seen failing with no copy made: the first text was gone.
    #[test]
    fn a_save_over_the_same_name_keeps_the_old_file() {
        let lib = PresetLibrary::new(tmp_dir("kept"));
        let preset = |note: &str| PresetFile::from_hardware("My Pad", note, &HardwarePatch::default());
        let first = lib.save_kept(&preset("one")).unwrap();
        let mut kept = Vec::new();
        for note in ["two", "three", "four"] {
            let s = lib.save_kept(&preset(note)).unwrap();
            assert_eq!((&s.path, &s.taken), (&first.path, &None));
            kept.push(s.kept.expect("the old file is kept"));
        }
        let told: Vec<String> = kept.iter().map(|k| PresetLibrary::read(k).unwrap().description).collect();
        assert_eq!(told, ["one", "two", "three"]);
        assert!(kept[0].ends_with("My_Pad.ps3300.json.bak") && kept[2].ends_with("My_Pad.ps3300.json.bak3"), "{kept:?}");
        assert_eq!(lib.save_kept(&preset("four")).unwrap().kept, None, "the same text again");
        assert_eq!(lib.list().iter().map(|p| p.description.as_str()).collect::<Vec<_>>(), ["four"], "a copy is not a preset");
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    #[test]
    fn names_cannot_escape_the_directory() {
        assert_eq!(safe_stem("../../etc/passwd"), "etc_passwd");
        assert_eq!(safe_stem("..."), "");
        let lib = PresetLibrary::new(tmp_dir("esc"));
        let p = PresetFile::from_hardware("..", "", &HardwarePatch::default());
        assert!(matches!(lib.save(&p), Err(LibraryError::BadName(_))));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_preset_file_is_not_written_through() {
        let lib = PresetLibrary::new(tmp_dir("symlink"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let outside = tmp_dir("symlink-outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("victim"), b"keep").unwrap();
        std::os::unix::fs::symlink(outside.join("victim"), lib.dir.join("Trap.ps3300.json")).unwrap();
        let p = PresetFile::from_hardware("Trap", "", &HardwarePatch::default());
        let err = lib.save(&p).unwrap_err();
        assert!(matches!(err, LibraryError::Refused(_)), "{err}");
        assert!(err.to_string().contains("symlink"), "{err}");
        assert_eq!(std::fs::read(outside.join("victim")).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&lib.dir);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn missing_preset_is_an_error() {
        let lib = PresetLibrary::new(tmp_dir("missing"));
        assert!(matches!(lib.load("nope"), Err(LibraryError::NotFound(_))));
    }

    fn entry(name: &str, file: &str, category: &str) -> Candidate {
        Candidate { name: name.into(), file: file.into(), category: category.into() }
    }

    #[test]
    fn an_ambiguous_query_reports_every_candidate() {
        let e = [
            entry("Fading Poly Brass", "02_Fading_Poly_Brass.ps3300.json", "Brass"),
            entry("Mellow Swell Brass", "09_Mellow_Swell_Brass.ps3300.json", "Brass"),
            entry("Trance Lead", "06_Trance_Lead.ps3300.json", "Lead"),
        ];
        match resolve("brass", &e) {
            Err(LibraryError::Ambiguous { candidates, .. }) => assert_eq!(candidates, vec![e[0].clone(), e[1].clone()]),
            other => panic!("expected ambiguity, got {other:?}"),
        }
        let msg = resolve("brass", &e).unwrap_err().to_string();
        assert!(msg.contains("Fading Poly Brass") && msg.contains("09_Mellow_Swell_Brass.ps3300.json"), "{msg}");
        assert_eq!(resolve("fading", &e).unwrap(), 0);
        assert_eq!(resolve("MELLOW swell brass", &e).unwrap(), 1);
        assert_eq!(resolve("06_Trance_Lead.ps3300.json", &e).unwrap(), 2);
        assert!(matches!(resolve("  ", &e), Err(LibraryError::NotFound(_))));
        assert!(matches!(resolve("organ", &e), Err(LibraryError::NotFound(_))));
    }

    #[test]
    fn an_exact_name_beats_a_longer_name_that_contains_it() {
        let e = [entry("Acid Bass 2", "31_Acid_Bass_2.ps3300.json", "Bass"), entry("Acid Bass", "30_Acid_Bass.ps3300.json", "Bass")];
        assert_eq!(resolve("acid bass", &e).unwrap(), 1);
        assert_eq!(resolve("acid bass 2", &e).unwrap(), 0);
        // Two files with the same name are still reported, not picked.
        let dup = [entry("Pad", "Pad.ps3300.json", ""), entry("Pad", "07_Pad.ps3300.json", "Pad")];
        assert_eq!(resolve("Pad.ps3300.json", &dup).unwrap(), 0, "the file name is exact");
        assert!(matches!(resolve("07 pad", &dup), Ok(1)));
        let same_name = [entry("Pad", "a.ps3300.json", ""), entry("Pad", "b.ps3300.json", "")];
        assert!(matches!(resolve("pad", &same_name), Err(LibraryError::Ambiguous { .. })));
    }

    /// Files whose stems differ only in punctuation each load by their own
    /// file name and by their own full name; only a loose query is ambiguous.
    #[test]
    fn near_twin_files_each_reach_themselves() {
        let lib = PresetLibrary::new(tmp_dir("twins"));
        let names = ["My Pad", "MyPad", "Pad 2", "Pad-2", "Pad2"];
        let mut files = Vec::new();
        for name in names {
            let path = lib.save(&PresetFile::from_hardware(name, "", &HardwarePatch::default())).unwrap();
            files.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
        assert_eq!(lib.list().len(), names.len(), "five distinct files: {files:?}");
        for (name, file) in names.iter().zip(&files) {
            assert_eq!(lib.load(file).unwrap().name, *name, "by file name {file}");
            assert_eq!(lib.load(name).unwrap().name, *name, "by full name");
            assert_eq!(lib.load(strip_extension(file)).unwrap().name, *name, "by stem");
        }
        assert_eq!(lib.load("my pad").unwrap().name, "My Pad", "full name ignoring case");
        assert_eq!(lib.load("MYPAD.ps3300.json").unwrap().name, "MyPad", "file name ignoring case");
        match lib.load("my-pad") {
            Err(LibraryError::Ambiguous { candidates, .. }) => assert_eq!(candidates.len(), 2),
            other => panic!("a loose query fits both, got {:?}", other.map(|f| f.name)),
        }
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// A user file named like a factory file but with the other extension
    /// leaves both reachable by file name, and the factory fallback intact.
    #[test]
    fn same_stem_with_another_extension_stays_reachable() {
        let e = [entry("Swell", "05_Swell.json", "Trajectory"), entry("Mine", "05_Swell.ps3300.json", "")];
        assert_eq!(resolve("05_Swell.json", &e).unwrap(), 0);
        assert_eq!(resolve("05_Swell.ps3300.json", &e).unwrap(), 1);
        assert!(matches!(resolve("05_Swell", &e), Err(LibraryError::Ambiguous { .. })), "the bare stem fits both");
        assert!(matches!(resolve("05_Swell.json", &e[1..]), Err(LibraryError::NotFound(_))), "a file name never lands on another file");
        assert_eq!(resolve("05_swell.JSON", &e).unwrap(), 0, "file name ignoring case");

        let lib = PresetLibrary::new(tmp_dir("stem-twin"));
        let factory = crate::factory::find("05_Cluster_to_Chord_Trajectory.json").unwrap();
        let mine = PresetFile::from_hardware("05 Cluster to Chord Trajectory", "", &HardwarePatch::default());
        let saved = lib.save(&mine).unwrap();
        assert!(saved.ends_with("05_Cluster_to_Chord_Trajectory.ps3300.json"));
        assert_eq!(lib.load_or_factory("05_Cluster_to_Chord_Trajectory.json").unwrap(), factory, "factory fallback by file name");
        std::fs::write(lib.dir.join("05_Cluster_to_Chord_Trajectory.json"), factory.to_json()).unwrap();
        assert_eq!(lib.load_or_factory("05_Cluster_to_Chord_Trajectory.json").unwrap(), factory);
        assert_eq!(lib.load_or_factory("05_Cluster_to_Chord_Trajectory.ps3300.json").unwrap().name, mine.name);
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    #[test]
    fn a_file_without_tags_loads_unchanged() {
        let lib = PresetLibrary::new(tmp_dir("old"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let mut old = serde_json::to_value(PresetFile::from_hardware("Old One", "before tags", &HardwarePatch::default())).unwrap();
        old.as_object_mut().unwrap().remove("tags");
        assert!(!old.to_string().contains("\"tags\""));
        std::fs::write(lib.dir.join("Old_One.ps3300.json"), old.to_string()).unwrap();
        let back = lib.load("old one").unwrap();
        assert!(back.tags.is_empty());
        assert_eq!(lib.list()[0].tags, Vec::<String>::new());
        let mut tagged = back.clone();
        tagged.tags = vec!["test".into()];
        assert!(tagged.to_json().contains("\"tags\""));
        assert!(!back.to_json().contains("\"tags\""), "an untagged preset writes no tags field");
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    fn bundled(file: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets").join(file);
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// A factory trajectory preset written before some keys went away: one in a keyframe's
    /// patch_target and one in each closed type a preset holds (the trajectory, a keyframe, a
    /// note cluster, a note event, a physical patch and a panel in it, a cable). It loads, by file
    /// and by name, as the same file without those keys would; each dropped key is named by its
    /// path, on the load and on the list row. A keyframe that spells patch_target by its alias
    /// `patch` keeps its patch, and a cable that spells acknowledged_by_user by its alias keeps it
    /// while the same key in a patch_target is dropped: only what serde refuses is dropped, and
    /// only where it refuses it. Seen failing on the strict
    /// read this replaced (`serde_json::from_str` in `read_lenient`): "unknown field `colour`,
    /// expected one of `id`, `from`, `to` ... at line 5 column 14".
    #[test]
    fn an_old_preset_loads_without_the_keys_this_version_no_longer_takes() {
        let lib = PresetLibrary::new(tmp_dir("lenient"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let mut clean: serde_json::Value = serde_json::from_str(&bundled("05_Cluster_to_Chord_Trajectory.json")).unwrap();
        let k1 = clean["trajectory"]["keyframes"][1].as_object_mut().unwrap();
        let target = k1.remove("patch_target").unwrap();
        k1.insert("patch".into(), target);
        clean["trajectory"]["keyframes"][2]["physical"] = serde_json::json!({"key": 60, "panel_2": {"cutoff_hz": 900.0}});
        clean["trajectory"]["audition_notes"] = serde_json::json!([{"time_norm": 0.5, "notes": [62], "action": "hold"}]);
        clean["cables"] = serde_json::json!([{"from": {"mg1_out": 1}, "to": {"ext_freq_control": 2}, "purpose": "vibrato", "acknowledged": true}]);
        let expected: PresetFile = serde_json::from_value(clean.clone()).expect("the file without the old keys is a preset");
        assert!(expected.cables[0].acknowledged_by_user, "the cable's alias is read");
        let mut old = clean;
        old["trajectory"]["keyframes"][0]["patch_target"]["cutof"] = 0.5.into();
        old["trajectory"]["keyframes"][0]["patch_target"]["acknowledged"] = true.into();
        old["trajectory"]["loop"] = true.into();
        old["trajectory"]["keyframes"][3]["ease"] = "linear".into();
        old["trajectory"]["keyframes"][0]["note_events"][0]["velocty"] = 40.into();
        old["trajectory"]["audition_notes"][0]["pannel"] = 3.into();
        old["trajectory"]["keyframes"][2]["physical"]["all_panel"] = serde_json::json!({});
        old["trajectory"]["keyframes"][2]["physical"]["panel_2"]["cutoff"] = 0.4.into();
        old["cables"][0]["colour"] = "#3a7be0".into();
        let text = serde_json::to_string_pretty(&old).unwrap();
        let file = "05_Cluster_to_Chord_Trajectory.json";
        std::fs::write(lib.dir.join(file), &text).unwrap();
        assert!(serde_json::from_str::<PresetFile>(&text).is_err(), "a strict read refuses the old file");
        let mut want = vec![
            "trajectory.keyframes[0].patch_target.cutof",
            "trajectory.keyframes[0].patch_target.acknowledged",
            "trajectory.loop",
            "trajectory.keyframes[3].ease",
            "trajectory.keyframes[0].note_events[0].velocty",
            "trajectory.audition_notes[0].pannel",
            "trajectory.keyframes[2].physical.all_panel",
            "trajectory.keyframes[2].physical.panel_2.cutoff",
            "cables[0].colour",
        ];
        want.sort_unstable();
        let loaded = lib.load_lenient(file).unwrap_or_else(|e| panic!("{e}"));
        let mut dropped = loaded.dropped_keys.clone();
        dropped.sort_unstable();
        assert_eq!(dropped, want);
        assert_eq!(loaded.preset, expected, "the rest loads as written, the aliased patch included");
        assert_eq!(loaded.file.as_deref(), Some(lib.dir.join(file).as_path()), "the file read is named");
        let through_factory = lib.load_or_factory_lenient("Cluster to Chord").unwrap();
        assert_eq!((through_factory.file, through_factory.dropped_keys.len()), (Some(lib.dir.join(file)), want.len()), "the library file wins over the factory's");
        assert_eq!(lib.load("Cluster to Chord").unwrap(), expected, "found by its name too");
        let rows = lib.list();
        assert_eq!(rows.len(), 1, "{rows:?}");
        let mut listed = rows[0].dropped_keys.clone();
        listed.sort_unstable();
        assert_eq!((rows[0].name.as_str(), listed, rows[0].error.as_deref()), ("Cluster to Chord", want.iter().map(|s| s.to_string()).collect(), None));
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// Put the key "unheard_of" in every object of `v` and its path in `marked`. A cord's two jacks are
    /// left out: their key says which jack, and a second one is refused with the whole file.
    fn mark_every_object(v: &mut serde_json::Value, at: &str, marked: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m.iter_mut().filter(|(k, _)| !matches!(k.as_str(), "from" | "to")) {
                    mark_every_object(x, &path_of(at, k), marked);
                }
                m.insert("unheard_of".into(), 1.into());
                marked.push(path_of(at, "unheard_of"));
            }
            serde_json::Value::Array(items) => {
                for (i, x) in items.iter_mut().enumerate() {
                    mark_every_object(x, &format!("{at}[{i}]"), marked);
                }
            }
            _ => {}
        }
    }

    /// A preset that holds every part one can, with a key nobody has heard of in every object: each is
    /// named by its path, on the load and on the list row, and the rest reads as without them. So cords
    /// under a misspelt "cabels" do not go missing without a word. A part added to the file has to be
    /// added here. Seen failing without the walk over what serde passes over: only the cord and the
    /// trajectory named theirs.
    #[test]
    fn a_key_no_part_takes_is_named_wherever_it_sits() {
        use crate::cables::JackId;
        let whole = PresetFile {
            tags: vec!["test".into()],
            cables: vec![VirtualCable::new(JackId::Mg1Out(1), JackId::ExtFreqControl(2), "vibrato")],
            program_slot: Some(ProgramSlot::new(1, 2)),
            note_swoop: Some(NoteSwoop { semitones: 1.5, time_ms: 200, easing: Default::default() }),
            tuning: Some(PresetTuning { stored_as: crate::profile::PitchStorage::Intended }),
            verified_against: Some(VerifiedAgainst {
                wav_sha256: "0a".repeat(32),
                take_id: "take-3.wav".into(),
                harmonic_err_db: 1.5,
                metric: HarmonicMetric::H2ToH8,
            }),
            ..serde_json::from_str(&bundled("05_Cluster_to_Chord_Trajectory.json")).unwrap()
        };
        let mut v = serde_json::to_value(&whole).unwrap();
        let not_held: Vec<&String> = PRESET_SCHEMA["properties"].as_object().unwrap().keys().filter(|part| v.get(part.as_str()).is_none()).collect();
        assert!(not_held.is_empty(), "the preset of this test has no {not_held:?}");
        let mut marked = Vec::new();
        mark_every_object(&mut v, "", &mut marked);
        for part in ["unheard_of", "patch.unheard_of", "patch.panels[2].unheard_of", "patch.mixer.unheard_of", "cables[0].unheard_of"] {
            assert!(marked.iter().any(|m| m == part), "{part}: {marked:?}");
        }
        marked.sort_unstable();
        let lib = PresetLibrary::new(tmp_dir("unheard-of"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        std::fs::write(lib.dir.join("Marked.ps3300.json"), v.to_string()).unwrap();
        let Loaded { preset, mut dropped_keys, .. } = lib.load_lenient("Marked.ps3300.json").unwrap_or_else(|e| panic!("{e}"));
        dropped_keys.sort_unstable();
        assert_eq!(dropped_keys, marked);
        assert_eq!(preset, whole, "the rest loads as written");
        let mut listed = lib.list()[0].dropped_keys.clone();
        listed.sort_unstable();
        assert_eq!(listed, marked);
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// A preset a newer app saved is not read as one of this app's: a save under its name leaves it as it
    /// is, and the load and the list row say in the same words what to do, also where this app could not
    /// have read it anyway. Seen failing without the look at the version: the save wrote over it, and it
    /// loaded.
    #[test]
    fn a_preset_of_a_later_version_is_refused_and_never_replaced() {
        let lib = PresetLibrary::new(tmp_dir("later"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let mine = PresetFile::from_hardware("My Pad", "", &HardwarePatch::default());
        let file = lib.dir.join("My_Pad.ps3300.json");
        let says = "this preset was saved by a newer app (file version 2, and this app reads up to 1). Update the app to load it";
        for patch in [serde_json::to_value(mine.patch).unwrap(), serde_json::json!({ "knobs": [] })] {
            let mut later = serde_json::to_value(&mine).unwrap();
            (later["version"], later["patch"]) = ((PRESET_VERSION + 1).into(), patch);
            std::fs::write(&file, later.to_string()).unwrap();
            let saved = lib.save_kept(&mine).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), later.to_string(), "the newer file is as it was");
            assert_eq!(saved.path.file_name().unwrap(), "My_Pad_2.ps3300.json");
            std::fs::remove_file(saved.path).unwrap();
            assert_eq!(lib.load("My Pad").map(|p| p.name).map_err(|e| e.to_string()), Err(format!("{}: {says}", file.display())));
            let rows = lib.list();
            assert_eq!((rows.len(), rows[0].name.as_str(), rows[0].error.as_deref()), (1, "My_Pad", Some(says)));
        }
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// A file in the folder that does not load is a row with its error, never left out of the
    /// list, and loading it reports the same error. Seen failing on the list this replaced
    /// (`Self::read(&p).ok()?`): the folder's three files listed as one.
    #[test]
    fn a_file_that_does_not_load_is_listed_with_its_error() {
        let lib = PresetLibrary::new(tmp_dir("unreadable"));
        lib.save(&PresetFile::from_hardware("Good", "", &HardwarePatch::default())).unwrap();
        std::fs::write(lib.dir.join("Broken.ps3300.json"), "{ \"name\": \"Broken\", ").unwrap();
        std::fs::write(lib.dir.join("Wrong.ps3300.json"), "{\"name\": \"Wrong\", \"patch\": 7}").unwrap();
        let rows = lib.list();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Broken", "Good", "Wrong"], "{rows:#?}");
        assert_eq!(rows[1].error, None);
        for row in [&rows[0], &rows[2]] {
            let error = row.error.as_deref().unwrap_or_else(|| panic!("{} has no error: {row:?}", row.file));
            let loading = lib.load(&row.file).unwrap_err().to_string();
            assert!(loading.ends_with(error), "{}: the list says {error:?}, loading says {loading:?}", row.file);
            assert!(error.contains("line 1 column"), "{}: {error}", row.file);
        }
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    /// Every bundled preset reads strictly: none needs the lenient path, and the list of the
    /// folder holds no error and no dropped key.
    #[test]
    fn every_bundled_preset_lists_without_an_error_or_a_dropped_key() {
        let lib = PresetLibrary::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../presets"));
        let rows = lib.list();
        assert!(rows.len() >= 67, "{}", rows.len());
        for r in &rows {
            assert!(r.error.is_none() && r.dropped_keys.is_empty(), "{r:?}");
            assert!(serde_json::from_str::<PresetFile>(&bundled(&r.file)).is_ok(), "{} reads strictly", r.file);
        }
    }

    /// A file written before verified_against existed loads with none and writes none back; a
    /// record round-trips with its metric's name, and each metric keeps its own name on disk.
    /// Seen failing with PresetSummary::of leaving the record out: the listed summary had none.
    #[test]
    fn verified_against_is_optional_both_ways_and_names_its_metric() {
        let lib = PresetLibrary::new(tmp_dir("verified"));
        std::fs::create_dir_all(&lib.dir).unwrap();
        let mut old = serde_json::to_value(PresetFile::from_hardware("Old One", "h2 to h8 within 2 dB", &HardwarePatch::default())).unwrap();
        old.as_object_mut().unwrap().remove("verified_against");
        std::fs::write(lib.dir.join("Old_One.ps3300.json"), old.to_string()).unwrap();
        let back = lib.load("old one").unwrap();
        assert_eq!(back.verified_against, None);
        assert!(!back.to_json().contains("verified_against"), "an unverified preset writes no field");
        assert_eq!(lib.list()[0].verified_against, None);

        let mut proven = back.clone();
        proven.name = "Proven".into();
        proven.verified_against = Some(VerifiedAgainst {
            wav_sha256: "0a".repeat(32),
            take_id: "take-3.wav".into(),
            harmonic_err_db: 1.5,
            metric: HarmonicMetric::H2ToH8AndBands,
        });
        lib.save(&proven).unwrap();
        let text = std::fs::read_to_string(lib.dir.join("Proven.ps3300.json")).unwrap();
        assert!(text.contains("\"metric\": \"h2-h8+bands\""), "{text}");
        assert_eq!(lib.load("Proven").unwrap(), proven);
        assert_eq!(lib.list().iter().find(|p| p.name == "Proven").unwrap().verified_against, proven.verified_against);
        assert_eq!(serde_json::to_value(HarmonicMetric::H2ToH8).unwrap(), "h2-h8");
        let _ = std::fs::remove_dir_all(&lib.dir);
    }

    fn summary(name: &str, category: &str, tags: &[&str], description: &str) -> PresetSummary {
        PresetSummary {
            name: name.into(),
            file: format!("{}.ps3300.json", safe_stem(name)),
            category: category.into(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
            description: description.into(),
            has_trajectory: false,
            motion: None,
            dropped_keys: Vec::new(),
            error: None,
            verified_against: None,
        }
    }

    #[test]
    fn filters_match_category_tag_and_every_word_of_text() {
        let thin = summary("Thin Pulse Lead", "Console", &["console", "lead", "8bit"], "A quarter pulse for a hero theme");
        let hollow = summary("Hollow Square Lead", "Console", &["console", "square-wave", "handheld"], "A square for a road theme");
        let brass = summary("Mellow Swell Brass", "Brass", &["vibrato"], "A slow lead");
        let f = |category: Option<&str>, tag: Option<&str>, text: Option<&str>| PresetFilter {
            category: category.map(Into::into),
            tag: tag.map(Into::into),
            text: text.map(Into::into),
        };
        assert!(f(None, None, None).is_empty() && f(Some(" "), None, None).is_empty());
        assert!(f(Some("console"), None, None).matches(&thin) && !f(Some("console"), None, None).matches(&brass));
        assert!(f(None, Some("Square Wave"), None).matches(&hollow), "punctuation and case ignored");
        assert!(!f(None, Some("square"), None).matches(&hollow), "a tag matches whole");
        assert!(f(None, None, Some("hero lead")).matches(&thin) && !f(None, None, Some("hero lead")).matches(&hollow));
        assert!(f(None, None, Some("8BIT")).matches(&thin), "text searches tags too");
        assert!(f(Some("console"), Some("lead"), Some("quarter")).matches(&thin));
        assert!(!f(Some("brass"), Some("lead"), None).matches(&thin));
    }

    #[test]
    fn groups_follow_listing_order_with_uncategorised_last() {
        let list = [
            summary("Sine", "Fundamentals", &[], ""),
            summary("Mine", "", &[], ""),
            summary("Fading", "Brass", &[], ""),
            summary("Mellow", "brass", &[], ""),
            summary("Lead", "Lead", &[], ""),
        ];
        let g = group_by_category(&list);
        let shape: Vec<(&str, Vec<&str>)> = g.iter().map(|(c, ps)| (c.as_str(), ps.iter().map(|p| p.name.as_str()).collect())).collect();
        assert_eq!(
            shape,
            vec![("Fundamentals", vec!["Sine"]), ("Brass", vec!["Fading", "Mellow"]), ("Lead", vec!["Lead"]), (NO_CATEGORY, vec!["Mine"])]
        );
        assert!(group_by_category(&[]).is_empty());
    }
}
