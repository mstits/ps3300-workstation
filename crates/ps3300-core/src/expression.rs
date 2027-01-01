//! Expressions: how a sound moved, kept apart from the sound itself.
//!
//! An [`Expression`] holds only the movement of a take: how loud it was against its loudest moment,
//! how bright against its own middle, how far its pitch went from where it began, when it was struck
//! and how fast it died away. It holds no audio, and playing one needs none. A policy's `gesture`
//! section plays it on whatever sound is on the synth (`policy::PolicyGesture`).
//!
//! A file is small and can be written or changed by hand. Each lane is one line of numbers, one
//! value every `frame_s` seconds, read in a straight line between two of them. A lane left out is a
//! part of the movement the expression says nothing about.
//!
//! [`Expression::from_take`] makes one from a take already read: the steps `voice::analyze` gives.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::phrase::{Seen, check_name};

mod edit;
pub use edit::{BIGGER, Draft, SMALLER};

/// The end of an expression file's name.
pub const EXPRESSION_EXTENSION: &str = ".expression.json";
/// The longest expression, s.
pub const MAX_SECONDS: f64 = 60.0;
/// Most onsets in one.
const MAX_STRIKES: usize = 400;
/// What a value of each kind may be.
const FRAME_S: [f64; 2] = [0.005, 2.0];
const LEVEL_DB: [f64; 2] = [-60.0, 0.0];
const BRIGHTNESS_OCT: [f64; 2] = [-6.0, 6.0];
const PITCH_ST: [f64; 2] = [-24.0, 24.0];
const DECAY_S: [f64; 2] = [0.02, 30.0];
/// The level taken as silence, dB under the loudest moment.
pub const SILENT_DB: f64 = LEVEL_DB[0];
/// An expression of onsets alone lasts this long after the last one, unless it says otherwise, s.
const AFTER_LAST_STRIKE_S: f64 = 1.0;

/// A value this often holds a swell and a vibrato, and keeps a taken file short enough to read, s.
const KEPT_S: f64 = 0.02;

/// A rise of this many dB inside [`RISE_S`] is an onset.
const RISE_DB: f64 = 9.0;
const RISE_S: f64 = 0.06;
/// Two onsets of a take closer than this are one, s.
const STRIKES_APART_S: f64 = 0.1;
/// Strikes come at least this far apart, in a file and as they are played, s: 20 a second. Each is a
/// note-off and a note-on for every key held on two panels.
pub const STRIKES_LEAST_S: f64 = 0.05;
/// Quieter than this under the loudest moment, a take's brightness is the room's, dB.
const BRIGHT_OVER_DB: f64 = -30.0;
/// The fewest steps that give a take a brightness or a pitch.
const MIN_READINGS: usize = 5;
/// A fall of at least this many dB after an onset gives a decay, and [`DECAY_READ_DB`] is enough.
const DECAY_LEAST_DB: f64 = 10.0;
const DECAY_READ_DB: f64 = 20.0;

/// One part of a movement: when it was struck, how loud from moment to moment, how bright, how its
/// pitch moved, and how fast it died away after each onset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    // No doc on each: the schema would then spell every one out as a choice of its own.
    Rhythm,
    Accent,
    Brightness,
    Pitch,
    Decay,
}

impl Lane {
    pub const ALL: [Self; 5] = [Self::Rhythm, Self::Accent, Self::Brightness, Self::Pitch, Self::Decay];

    pub fn word(self) -> &'static str {
        match self {
            Self::Rhythm => "rhythm",
            Self::Accent => "accent",
            Self::Brightness => "brightness",
            Self::Pitch => "pitch",
            Self::Decay => "decay",
        }
    }
}

/// `lanes` in words: "rhythm, accent and pitch".
pub fn in_words(lanes: &[Lane]) -> String {
    match lanes {
        [] => "nothing".into(),
        [one] => one.word().into(),
        [most @ .., last] => format!("{} and {}", most.iter().map(|l| l.word()).collect::<Vec<_>>().join(", "), last.word()),
    }
}

/// A movement taken from a sound, or written by hand. It holds no audio.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Expression {
    /// 1 to 40 letters, digits, spaces, hyphens or underscores. A file goes by its own name.
    #[serde(default)]
    pub name: String,
    /// What it was taken from, in words.
    #[serde(default)]
    pub made_from: String,
    /// Seconds from one value of a lane to the next, 0.005 to 2.
    pub frame_s: f64,
    /// Its length, s, at most 60. Left out: as long as its longest lane, or 1 s past the last strike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_s: Option<f64>,
    /// true: one round of a movement that starts over where it ends, such as a breath.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeats: bool,
    pub lanes: Lanes,
}

/// The parts of a movement. Leave out what it does not have.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lanes {
    /// Accent: dB against its loudest moment, -60 (silent) to 0.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub level_db: Vec<f64>,
    /// Octaves brighter or darker than its own middle, -6 to 6.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brightness_oct: Vec<f64>,
    /// Semitones from the pitch it begins on, -24 to 24.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pitch_st: Vec<f64>,
    /// Rhythm: when it was struck, s from its start, rising.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strikes: Vec<f64>,
    /// Seconds it takes to fall by 60 dB after a strike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decay_s: Option<f64>,
}

/// One step of a take's reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    pub level_dbfs: f32,
    /// The middle of its spectrum, where it was loud enough to have one.
    pub centroid_hz: Option<f32>,
    /// Its pitch as a fractional MIDI note, where it had one.
    pub midi: Option<f32>,
}

/// A take as `voice::analyze` read it.
#[derive(Debug, Clone, Copy)]
pub struct Take<'a> {
    pub steps: &'a [Heard],
    pub step_s: f64,
    /// Under this a step is silence, dBFS.
    pub gate_dbfs: f32,
    /// The notes found: when each starts, s from the take's start, and its pitch, MIDI.
    pub notes: &'a [(f32, f32)],
}

fn outside(v: f64, [lo, hi]: [f64; 2]) -> bool {
    !(v.is_finite() && (lo..=hi).contains(&v))
}

/// `lane` at `at_s`, on the straight line between two values and held at its ends.
fn along(lane: &[f64], frame_s: f64, at_s: f64) -> f64 {
    let last = lane.len() - 1;
    let at = (at_s / frame_s).clamp(0.0, last as f64);
    let i = (at.floor() as usize).min(last);
    let j = (i + 1).min(last);
    lane[i] + (lane[j] - lane[i]) * (at - i as f64)
}

fn median(v: &[f64]) -> Option<f64> {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some((v[n / 2 - 1] + v[n / 2]) / 2.0),
    }
}

/// Each value as the median of itself and its neighbours up to `reach` steps away. A step with no
/// value takes the last one before it, and one before the first takes the first.
fn steadied(v: &[Option<f64>], reach: usize) -> Option<Vec<f64>> {
    let mut last = v.iter().flatten().next().copied()?;
    let near = |i: usize| v[i.saturating_sub(reach)..(i + reach + 1).min(v.len())].iter().flatten().copied().collect::<Vec<_>>();
    Some((0..v.len()).map(|i| {
        if v[i].is_some() {
            last = median(&near(i)).unwrap_or(last);
        }
        last
    }).collect())
}

fn rounded(v: f64, to: f64) -> f64 {
    let r = (v / to).round() * to;
    // Off the binary dust that multiplying by a tenth leaves, so that a file reads -12.3.
    (r * 1e4).round() / 1e4 + 0.0
}

impl Expression {
    /// Every problem with it, in words.
    pub fn check(&self) -> Result<(), String> {
        let mut errors: Vec<String> = check_name(&self.name).err().into_iter().collect();
        if outside(self.frame_s, FRAME_S) {
            return Err(format!("frame_s {} is outside {} to {}", self.frame_s, FRAME_S[0], FRAME_S[1]));
        }
        let l = &self.lanes;
        for (name, lane, range) in [("level_db", &l.level_db, LEVEL_DB), ("brightness_oct", &l.brightness_oct, BRIGHTNESS_OCT), ("pitch_st", &l.pitch_st, PITCH_ST)] {
            if lane.len() == 1 {
                errors.push(format!("{name} has one value: give two or more, or leave it out"));
            }
            if let Some(i) = lane.iter().position(|&v| outside(v, range)) {
                errors.push(format!("{name}[{i}] is {}, outside {} to {}", lane[i], range[0], range[1]));
            }
        }
        if l.strikes.len() > MAX_STRIKES {
            errors.push(format!("{} strikes: at most {MAX_STRIKES}", l.strikes.len()));
        }
        let rising = l.strikes.windows(2).all(|w| w[1] > w[0]);
        if !rising || l.strikes.iter().any(|&t| outside(t, [0.0, MAX_SECONDS])) {
            errors.push(format!("strikes must rise from 0 to at most {MAX_SECONDS} s"));
        } else if let Some(w) = l.strikes.windows(2).find(|w| w[1] - w[0] < STRIKES_LEAST_S - 1e-6) {
            errors.push(format!("the strikes at {} and {} s are closer than {STRIKES_LEAST_S} s", w[0], w[1]));
        }
        if let Some(d) = l.decay_s.filter(|&d| outside(d, DECAY_S)) {
            errors.push(format!("decay_s {d} is outside {} to {}", DECAY_S[0], DECAY_S[1]));
        }
        if self.has().is_empty() {
            errors.push("it has no lanes: give level_db, brightness_oct, pitch_st, strikes or decay_s".into());
        }
        let long = self.seconds();
        if outside(long, [0.02, MAX_SECONDS]) {
            errors.push(format!("it lasts {long} s: 0.02 to {MAX_SECONDS} s"));
        }
        if l.strikes.last().is_some_and(|&t| t > long) {
            errors.push(format!("its last strike comes after its end at {long} s"));
        }
        if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
    }

    /// The parts it has.
    pub fn has(&self) -> Vec<Lane> {
        let l = &self.lanes;
        Lane::ALL
            .into_iter()
            .filter(|lane| match lane {
                Lane::Rhythm => !l.strikes.is_empty(),
                Lane::Accent => !l.level_db.is_empty(),
                Lane::Brightness => !l.brightness_oct.is_empty(),
                Lane::Pitch => !l.pitch_st.is_empty(),
                Lane::Decay => l.decay_s.is_some(),
            })
            .collect()
    }

    /// Its length at speed 1, s.
    pub fn seconds(&self) -> f64 {
        let l = &self.lanes;
        let values = l.level_db.len().max(l.brightness_oct.len()).max(l.pitch_st.len());
        self.length_s.unwrap_or(match values {
            0 => l.strikes.last().copied().unwrap_or(0.0) + l.decay_s.unwrap_or(AFTER_LAST_STRIKE_S).min(AFTER_LAST_STRIKE_S * 4.0),
            n => (n - 1) as f64 * self.frame_s,
        })
    }

    /// dB against its loudest moment at `at_s`: its level lane, or, with `decays`, the fall after the
    /// last strike before `at_s`. Nothing sounds before the first strike.
    pub fn level_at(&self, at_s: f64, decays: bool) -> f64 {
        let l = &self.lanes;
        if !decays {
            return if l.level_db.is_empty() { 0.0 } else { along(&l.level_db, self.frame_s, at_s) };
        }
        let struck = if l.strikes.is_empty() { Some(0.0) } else { l.strikes.iter().copied().take_while(|&t| t <= at_s).last() };
        match (struck, l.decay_s) {
            (Some(t), Some(d)) => (-60.0 * (at_s - t) / d).clamp(SILENT_DB, 0.0),
            (None, Some(_)) => SILENT_DB,
            _ => 0.0,
        }
    }

    /// Octaves from its own middle brightness at `at_s`.
    pub fn brightness_at(&self, at_s: f64) -> f64 {
        if self.lanes.brightness_oct.is_empty() { 0.0 } else { along(&self.lanes.brightness_oct, self.frame_s, at_s) }
    }

    /// Semitones from the pitch it begins on at `at_s`.
    pub fn pitch_at(&self, at_s: f64) -> f64 {
        if self.lanes.pitch_st.is_empty() { 0.0 } else { along(&self.lanes.pitch_st, self.frame_s, at_s) }
    }

    /// The file: one line a lane.
    pub fn to_text(&self) -> String {
        let l = &self.lanes;
        let mut lines = vec![format!("\"name\": {}", json!(self.name)), format!("\"made_from\": {}", json!(self.made_from)), format!("\"frame_s\": {}", json!(self.frame_s))];
        lines.extend(self.length_s.map(|s| format!("\"length_s\": {}", json!(s))));
        lines.extend(self.repeats.then(|| "\"repeats\": true".to_string()));
        let lists = [("level_db", &l.level_db), ("brightness_oct", &l.brightness_oct), ("pitch_st", &l.pitch_st), ("strikes", &l.strikes)];
        let mut lanes: Vec<String> = lists.into_iter().filter(|(_, v)| !v.is_empty()).map(|(n, v)| format!("    \"{n}\": {}", json!(v))).collect();
        lanes.extend(l.decay_s.map(|d| format!("    \"decay_s\": {}", json!(d))));
        lines.push(format!("\"lanes\": {{\n{}\n  }}", lanes.join(",\n")));
        format!("{{\n  {}\n}}\n", lines.join(",\n  "))
    }

    /// Read a file's text, checked. It goes by `name`, whatever name it holds, so that a copy can be
    /// kept under another.
    pub fn from_text(name: &str, text: &str) -> Result<Self, String> {
        let read: Self = serde_json::from_str(text).map_err(|e| format!("the expression does not parse: {e}"))?;
        let e = Self { name: name.to_owned(), ..read };
        e.check().map_err(|why| format!("the expression is not valid: {why}"))?;
        Ok(e)
    }

    /// The movement of a take, from its first sound to its last. Levels are against its loudest step,
    /// brightness against its own middle, pitch against its first note.
    pub fn from_take(name: &str, made_from: &str, take: &Take) -> Result<Self, String> {
        let sounds = |h: &Heard| h.level_dbfs.is_finite() && h.level_dbfs >= take.gate_dbfs;
        let (Some(a), Some(b)) = (take.steps.iter().position(sounds), take.steps.iter().rposition(sounds)) else {
            return Err("the take is silent: nothing in it moves".into());
        };
        let steps = &take.steps[a..=b];
        let frame_s = take.step_s;
        if steps.len() as f64 * frame_s > MAX_SECONDS {
            return Err(format!("the take sounds for {:.1} s and an expression lasts at most {MAX_SECONDS} s. Take part of it with from_s and to_s", steps.len() as f64 * frame_s));
        }
        let raw: Vec<Option<f64>> = steps.iter().map(|h| sounds(h).then_some(f64::from(h.level_dbfs))).collect();
        let level: Vec<f64> = raw
            .iter()
            .enumerate()
            .map(|(i, v)| v.map_or(f64::NEG_INFINITY, |_| median(&raw[i.saturating_sub(1)..(i + 2).min(raw.len())].iter().flatten().copied().collect::<Vec<_>>()).unwrap_or(f64::NEG_INFINITY)))
            .collect();
        let top = level.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let level: Vec<f64> = level.into_iter().map(|v| (v - top).max(SILENT_DB)).collect();

        let hz: Vec<Option<f64>> = steps.iter().zip(&level).map(|(h, &db)| h.centroid_hz.filter(|c| *c > 0.0 && db >= BRIGHT_OVER_DB).map(|c| f64::from(c).log2())).collect();
        let brightness = enough(&hz).and_then(|there| Some((median(&there)?, steadied(&hz, 2)?))).map(|(middle, v)| {
            v.into_iter().map(|o| rounded((o - middle).clamp(BRIGHTNESS_OCT[0], BRIGHTNESS_OCT[1]), 0.01)).collect::<Vec<_>>()
        });
        let midi: Vec<Option<f64>> = steps.iter().map(|h| h.midi.map(f64::from)).collect();
        let began = a as f64 * frame_s;
        let first = take.notes.first().map(|n| f64::from(n.1));
        let pitch = enough(&midi).and_then(|there| Some((first.or(median(&there[..MIN_READINGS]))?, steadied(&midi, 2)?))).map(|(first, v)| {
            v.into_iter().map(|m| rounded((m - first).clamp(PITCH_ST[0], PITCH_ST[1]), 0.01)).collect::<Vec<_>>()
        });
        let strikes = strikes(&level, frame_s, take.notes.iter().map(|n| f64::from(n.0) - began));
        let decay_s = decay(&level, frame_s, &strikes);
        let every = (KEPT_S / frame_s).round().max(1.0) as usize;
        let thin = |v: Option<Vec<f64>>| v.unwrap_or_default().into_iter().step_by(every).collect::<Vec<_>>();
        // It ends in silence, so that a key still down after it does not sound on.
        let level_db = level.into_iter().step_by(every).map(|v| rounded(v, 0.1)).chain([SILENT_DB]).collect();
        let e = Self {
            name: name.to_owned(),
            made_from: made_from.to_owned(),
            frame_s: rounded(frame_s * every as f64, 0.0001),
            length_s: None,
            repeats: false,
            lanes: Lanes { level_db, brightness_oct: thin(brightness), pitch_st: thin(pitch), strikes, decay_s },
        };
        e.check()?;
        Ok(e)
    }
}

/// The values there are, if they are enough to read a movement from.
fn enough(v: &[Option<f64>]) -> Option<Vec<f64>> {
    let there: Vec<f64> = v.iter().flatten().copied().collect();
    (there.len() >= MIN_READINGS).then_some(there)
}

/// When a take was struck: where it begins, where each of its notes begins, and where its level
/// rises at once with no note, as a tap or a knock does.
fn strikes(level: &[f64], frame_s: f64, notes: impl Iterator<Item = f64>) -> Vec<f64> {
    let end = (level.len() - 1) as f64 * frame_s;
    let reach = (RISE_S / frame_s).round().max(1.0) as usize;
    let mut found: Vec<f64> = std::iter::once(0.0).chain(notes.filter(|t| (0.0..=end).contains(t))).collect();
    let mut i = 1;
    while i < level.len() {
        let before = &level[i.saturating_sub(reach)..i];
        let (low, at) = before.iter().zip(i.saturating_sub(reach)..).fold((f64::INFINITY, 0), |m, (&v, k)| if v <= m.0 { (v, k) } else { m });
        if level[i] - low >= RISE_DB {
            found.push((at + 1) as f64 * frame_s);
            i += reach;
        }
        i += 1;
    }
    found.sort_by(f64::total_cmp);
    let mut kept: Vec<f64> = Vec::new();
    for t in found {
        if kept.last().is_none_or(|&k| t - k >= STRIKES_APART_S) {
            kept.push(rounded(t, 0.001));
        }
    }
    kept.truncate(MAX_STRIKES);
    kept
}

/// Seconds to fall 60 dB after a strike, at the rate the take fell from each strike's loudest step
/// until it was [`DECAY_READ_DB`] down or was struck again: the middle one of its strikes.
fn decay(level: &[f64], frame_s: f64, strikes: &[f64]) -> Option<f64> {
    let step = |t: f64| ((t / frame_s).round() as usize).min(level.len());
    let falls: Vec<f64> = strikes
        .iter()
        .enumerate()
        .filter_map(|(n, &t)| {
            let part = &level[step(t)..strikes.get(n + 1).map_or(level.len(), |&next| step(next))];
            let (peak, top) = part.iter().copied().enumerate().fold((0, f64::NEG_INFINITY), |m, (i, v)| if v > m.1 { (i, v) } else { m });
            let after = &part[peak.min(part.len())..];
            let down = after.iter().position(|&v| top - v >= DECAY_READ_DB).or_else(|| after.iter().enumerate().min_by(|a, b| a.1.total_cmp(b.1)).map(|(i, _)| i))?;
            let fell = top - after[down];
            (fell >= DECAY_LEAST_DB && down > 0).then(|| 60.0 * down as f64 * frame_s / fell)
        })
        .collect();
    median(&falls).map(|d| rounded(d.clamp(DECAY_S[0], DECAY_S[1]), 0.01))
}

/// The folder expressions are kept in, one file each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}{EXPRESSION_EXTENSION}"))
    }

    /// Every expression file here, in the order of their names, whether or not it can be played.
    pub fn files(&self) -> Vec<Seen> {
        let mut files: Vec<Seen> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().strip_suffix(EXPRESSION_EXTENSION)?.to_owned();
                let about = e.metadata().ok()?;
                Some((name, about.modified().ok(), about.len()))
            })
            .collect();
        files.sort_unstable();
        files
    }

    /// The names kept, in order, whether or not each can be played.
    pub fn names(&self) -> Vec<String> {
        self.files().into_iter().map(|(name, ..)| name).collect()
    }

    /// Read one, or none if it is not here.
    pub fn load(&self, name: &str) -> Result<Option<Expression>, String> {
        check_name(name)?;
        let path = self.file(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => Expression::from_text(name, &text).map(Some).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Keep `e` under a name nothing has yet, whether in capitals or not: the Mac's disk takes "hum"
    /// and "Hum" for one file. One in use is refused, also one taken since the names were read.
    pub fn save_new(&self, e: &Expression) -> Result<PathBuf, String> {
        e.check()?;
        let taken = |by: &str| format!("there is a movement named {by:?} already. Give this one another name");
        if let Some(by) = names(Some(self)).iter().find(|n| n.eq_ignore_ascii_case(&e.name)) {
            return Err(taken(by));
        }
        let path = self.file(&e.name);
        std::fs::create_dir_all(&self.dir).map_err(|why| format!("{}: {why}", self.dir.display()))?;
        crate::save_jail::write_new(&path, e.to_text().as_bytes()).map_err(|why| match why.kind() {
            std::io::ErrorKind::AlreadyExists => taken(&e.name),
            _ => format!("{}: {why}", path.display()),
        })?;
        Ok(path)
    }
}

/// Expressions that come with the app: name and file.
const BUILT_IN: [(&str, &str); 2] = [
    ("Rising hum", include_str!("expressions/Rising hum.expression.json")),
    ("Breathe", include_str!("expressions/Breathe.expression.json")),
];

fn built_in(name: &str) -> Option<Result<Expression, String>> {
    let (name, text) = BUILT_IN.iter().find(|(n, _)| *n == name)?;
    Some(Expression::from_text(name, text).map_err(|e| format!("{name}: {e}")))
}

/// Every name [`find`] knows: the app's own, then those kept in `store`.
pub fn names(store: Option<&Store>) -> Vec<String> {
    let own = BUILT_IN.iter().map(|(n, _)| n.to_string());
    let kept = store.map(Store::names).unwrap_or_default().into_iter().filter(|n| built_in(n).is_none());
    own.chain(kept).collect()
}

/// The expression of that name: one of the app's own, or one kept in `store`.
pub fn find(name: &str, store: Option<&Store>) -> Result<Arc<Expression>, String> {
    if let Some(own) = built_in(name) {
        return own.map(Arc::new);
    }
    match store.map(|s| s.load(name)).transpose()?.flatten() {
        Some(kept) => Ok(Arc::new(kept)),
        None => Err(format!("no expression named {name:?}. There are: {}", names(store).join(", "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(lanes: Lanes) -> Expression {
        Expression { name: "test".into(), made_from: String::new(), frame_s: 0.5, length_s: None, repeats: false, lanes }
    }

    /// Steps of 10 ms from (level dBFS, centroid Hz, MIDI).
    fn steps(n: usize, at: impl Fn(f64) -> (f64, Option<f64>, Option<f64>)) -> Vec<Heard> {
        (0..n)
            .map(|i| {
                let (level, hz, midi) = at(i as f64 * 0.01);
                Heard { level_dbfs: level as f32, centroid_hz: hz.map(|v| v as f32), midi: midi.map(|v| v as f32) }
            })
            .collect()
    }

    fn take<'a>(steps: &'a [Heard], notes: &'a [(f32, f32)]) -> Take<'a> {
        Take { steps, step_s: 0.01, gate_dbfs: -45.0, notes }
    }

    #[test]
    fn the_apps_own_can_be_played() {
        for (name, _) in BUILT_IN {
            let e = find(name, None).unwrap();
            assert_eq!(e.name, name);
            assert!(e.seconds() > 1.0 && !e.made_from.is_empty(), "{name}");
        }
        let breath = find("Breathe", None).unwrap();
        assert!(breath.repeats && (4.0..6.0).contains(&breath.seconds()), "{} s", breath.seconds());
        // It starts over with no step: its last value is its first.
        let l = &breath.lanes;
        assert_eq!((l.level_db.first(), l.brightness_oct.first()), (l.level_db.last(), l.brightness_oct.last()));
        let hum = find("Rising hum", None).unwrap();
        assert!([Lane::Rhythm, Lane::Accent, Lane::Brightness, Lane::Pitch].iter().all(|l| hum.has().contains(l)), "{:?}", hum.has());
    }

    #[test]
    fn a_file_is_one_line_a_lane_and_reads_back_the_same() {
        let e = find("Rising hum", None).unwrap();
        let text = e.to_text();
        assert_eq!(Expression::from_text("Rising hum", &text).unwrap(), *e);
        assert_eq!(text.lines().filter(|l| l.contains("\"level_db\": [") && l.ends_with("],")).count(), 1);
        assert!(text.lines().count() < 16, "{} lines", text.lines().count());
    }

    /// Seen failing with the values' ranges not checked.
    #[test]
    fn each_problem_is_named() {
        let why = |e: Expression| e.check().unwrap_err();
        let level = |v: Vec<f64>| written(Lanes { level_db: v, ..Default::default() });
        assert!(why(level(vec![0.0, 3.0])).contains("level_db[1] is 3, outside -60 to 0"));
        assert!(why(level(vec![0.0, f64::NAN])).contains("level_db[1]"));
        assert!(why(level(vec![0.0])).contains("level_db has one value"));
        assert!(why(level(vec![])).contains("it has no lanes"));
        assert!(why(level(vec![0.0; 200])).contains("it lasts 99.5 s"));
        assert!(why(written(Lanes { pitch_st: vec![0.0, 30.0], ..Default::default() })).contains("pitch_st[1] is 30, outside -24 to 24"));
        assert!(why(written(Lanes { strikes: vec![1.0, 0.5], ..Default::default() })).contains("strikes must rise"));
        assert!(why(Expression { length_s: Some(1.0), ..written(Lanes { strikes: vec![0.0, 1.5], ..Default::default() }) }).contains("last strike comes after its end"));
        assert!(why(written(Lanes { strikes: vec![0.0, 0.5, 0.502], ..Default::default() })).contains("the strikes at 0.5 and 0.502 s are closer than 0.05 s"));
        assert!(written(Lanes { strikes: vec![0.0, 0.05, 0.1, 0.15], ..Default::default() }).check().is_ok());
        assert!(why(written(Lanes { decay_s: Some(0.0), ..Default::default() })).contains("decay_s 0 is outside"));
        assert!(why(Expression { frame_s: 0.0, ..level(vec![0.0, 0.0]) }).contains("frame_s 0 is outside"));
        assert!(why(Expression { name: "../x".into(), ..level(vec![0.0, 0.0]) }).contains("name"));
        assert!(level(vec![-60.0, 0.0]).check().is_ok());
        let odd = r#"{"name":"x","frame_s":0.5,"lanes":{"loudness":[0,0]}}"#;
        assert!(Expression::from_text("x", odd).unwrap_err().contains("unknown field `loudness`"));
    }

    #[test]
    fn a_lane_is_read_in_straight_lines_and_held_at_its_ends() {
        let e = written(Lanes { level_db: vec![-20.0, 0.0, -10.0], pitch_st: vec![0.0, 4.0], ..Default::default() });
        assert_eq!([-1.0, 0.0, 0.25, 0.5, 0.75, 1.0, 9.0].map(|t| e.level_at(t, false)), [-20.0, -20.0, -10.0, 0.0, -5.0, -10.0, -10.0]);
        assert_eq!((e.seconds(), e.pitch_at(0.25), e.pitch_at(1.0), e.brightness_at(0.3)), (1.0, 2.0, 4.0, 0.0));
    }

    #[test]
    fn a_decay_falls_from_each_strike() {
        let e = written(Lanes { strikes: vec![0.2, 1.0], decay_s: Some(2.0), ..Default::default() });
        let at = |t: f64| (e.level_at(t, true) * 1e6).round() / 1e6;
        assert_eq!([0.1, 0.2, 0.5, 0.999_999_9, 1.0, 1.5].map(at), [-60.0, 0.0, -9.0, -23.999_997, 0.0, -15.0]);
        assert_eq!(e.seconds(), 3.0);
    }

    /// Seen failing with the silence at its end left out.
    #[test]
    fn a_take_gives_its_swell_brightness_pitch_and_notes() {
        // 0.3 s of room, then 1 s: two notes a fourth apart, a swell of 12 dB, and an octave brighter.
        let heard = steps(150, |t| {
            let s = t - 0.3;
            if !(0.0..1.0).contains(&s) {
                return (-70.0, None, None);
            }
            (-24.0 + 12.0 * s, Some(500.0 * 2f64.powf(s)), Some(if s < 0.5 { 57.2 } else { 62.2 }))
        });
        let e = Expression::from_take("two notes", "a made up take", &take(&heard, &[(0.3, 57.2), (0.8, 62.2)])).unwrap();
        assert_eq!(e.has(), Lane::ALL[..4].to_vec(), "nothing in it dies away");
        assert!((e.seconds() - 1.0).abs() < 0.011, "the room before it is left out: {} s", e.seconds());
        for t in [0.0, 0.25, 0.5, 0.9] {
            assert!((e.level_at(t, false) - (12.0 * t - 11.9)).abs() < 0.3, "{t}: {} dB", e.level_at(t, false));
            assert!((e.brightness_at(t) - (t - 0.5)).abs() < 0.03, "{t}: {} octaves", e.brightness_at(t));
        }
        assert_eq!((e.pitch_at(0.3), e.pitch_at(0.9)), (0.0, 5.0));
        assert_eq!(e.lanes.strikes, [0.0, 0.5]);
        assert_eq!(e.lanes.level_db.last(), Some(&SILENT_DB), "a key held past its end sounds on");
    }

    #[test]
    fn taps_with_no_pitch_give_a_rhythm_and_a_decay() {
        // Three taps that each fall 100 dB a second.
        let heard = steps(120, |t| {
            let last = [0.1, 0.4, 0.55].into_iter().rfind(|&s| t >= s - 1e-9);
            (last.map_or(-80.0, |s| (-10.0 - 100.0 * (t - s)).max(-80.0)), None, None)
        });
        let e = Expression::from_take("taps", "", &take(&heard, &[])).unwrap();
        assert_eq!(e.has(), [Lane::Rhythm, Lane::Accent, Lane::Decay]);
        let near = |a: f64, b: f64| (a - b).abs() < 0.021;
        assert!(e.lanes.strikes.len() == 3 && near(e.lanes.strikes[1], 0.3) && near(e.lanes.strikes[2], 0.45), "{:?}", e.lanes.strikes);
        assert!((e.lanes.decay_s.unwrap() - 0.6).abs() < 0.05, "{:?}", e.lanes.decay_s);
        assert!(Expression::from_take("none", "", &take(&steps(50, |_| (-80.0, None, None)), &[])).unwrap_err().contains("silent"));
    }

    /// A kept movement is never written over: not by one whose name differs in capitals alone, not by
    /// one kept in the same moment, and the app's own names are taken too. Seen failing with the look at
    /// the names off, and with the new file renamed over the one there is.
    #[test]
    fn a_name_in_use_is_refused_in_capitals_or_not() {
        let dir = std::env::temp_dir().join(format!("ps3300-expressions-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(dir.clone());
        let named = |name: &str, db: f64| Expression { name: name.into(), ..written(Lanes { level_db: vec![db, 0.0], ..Default::default() }) };
        let path = store.save_new(&named("Hum", -12.0)).unwrap();
        let first = std::fs::read(&path).unwrap();
        for (asked, there) in [("Hum", "Hum"), ("hum", "Hum"), ("HUM", "Hum"), ("breathe", "Breathe"), ("Rising Hum", "Rising hum")] {
            let why = store.save_new(&named(asked, -20.0)).unwrap_err();
            assert!(why.contains(&format!("a movement named {there:?} already")), "{asked}: {why}");
        }
        assert_eq!((std::fs::read(&path).unwrap(), store.names()), (first, vec!["Hum".to_owned()]));
        // The window and a tool may each keep one under a new name at once. One of them has it.
        for round in 0..40 {
            let (name, both) = (format!("Both {round}"), std::sync::Barrier::new(2));
            let keep = |db: f64| {
                both.wait();
                store.save_new(&named(&name, db)).is_ok().then_some(db)
            };
            let kept = std::thread::scope(|s| [-12.0, -20.0].map(|db| s.spawn(move || keep(db))).map(|t| t.join().unwrap()));
            let there = store.load(&name).unwrap().unwrap().lanes.level_db[0];
            assert_eq!(kept.into_iter().flatten().collect::<Vec<_>>(), [there], "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Seen failing with a file opened before its name was checked.
    #[test]
    fn a_store_keeps_one_a_file_and_goes_by_the_files_name() {
        let dir = std::env::temp_dir().join(format!("ps3300-expressions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Store::new(dir.clone());
        assert_eq!((store.names(), store.load("Mine").unwrap()), (vec![], None));
        let mine = Expression { name: "Mine".into(), ..written(Lanes { level_db: vec![-12.0, 0.0], ..Default::default() }) };
        let path = store.save_new(&mine).unwrap();
        assert_eq!(*find("Mine", Some(&store)).unwrap(), mine);
        // A copy changed by hand goes by its new name.
        std::fs::copy(&path, dir.join(format!("Another{EXPRESSION_EXTENSION}"))).unwrap();
        assert_eq!(find("Another", Some(&store)).unwrap().name, "Another");
        assert_eq!(names(Some(&store)), ["Rising hum", "Breathe", "Another", "Mine"]);
        std::fs::write(dir.join(format!("Broken{EXPRESSION_EXTENSION}")), "{").unwrap();
        assert!(find("Broken", Some(&store)).unwrap_err().contains("Broken.expression.json"));
        assert!(find("Nobody", Some(&store)).unwrap_err().contains("There are: Rising hum, Breathe"));
        // A name is no way out of the folder, even to a file that is there.
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let inner = Store::new(dir.join("in"));
        let why = find("../Mine", Some(&inner)).unwrap_err();
        assert!(why.contains("letters, digits") && !why.contains(EXPRESSION_EXTENSION), "it opened the file: {why}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
