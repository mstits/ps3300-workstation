//! The TEMPERAMENT pot law every pot plan reads: the cents a pot sounds for the cents it is sent.
//! [`InUse::for_panel`] is the one way in. `scala::pot_sounds`, `scala::pot_for`,
//! `scala::plan_pots`, `scala::snap_chord`, calibrate_tuning's proposal and gain take, replay's
//! keep_calibration, the JI planner and every report built on them take the law it returns for
//! the panel they plan; a structural test below refuses any other reader.
//!
//! Two laws exist. With no table the shipped curve (`curves::TEMPERAMENT_POT`) plans, as it did
//! before tables existed: five points, the inner two carrying a gain of 0.994 from the 2026-12-09
//! rotating JI check. With a measured table, `reference/calibration/pot_law.json` (or the file
//! `PS3300_POT_LAW` names), read once when the process starts ([`InUse::startup`]) and held by
//! the MIDI engine, each panel the table lists plans through its levels instead. The law is a
//! value, not a build setting, so one test process runs the curve and a synthetic table side by
//! side.
//!
//! Why levels. The pot is a staircase (`p7check/pot_law`, 10-bit sweeps of LEFT D, CENTER A and
//! RIGHT F#, 2026-12-10): the pitch holds flat for 4.8 to 5 ten-bit values, then moves one level
//! of about 0.9555 cents. LEFT D and RIGHT F# change level at the same 10-bit values from 440 to
//! 512 (445, 450 to 480, 484, 489 to 509); CENTER A changes 1 to 3 values off them. Every one of
//! the 108 pot-gain moves of that day's JI runs was a whole number of levels, 14 to 17, which is
//! the whole spread of those gains (0.937 to 1.077), and one span of CC values moved 16 and 14
//! levels on two LEFT pots and 15 and 15 on CENTER. On the 48 played pairs of those runs the move
//! error was 0.68 cents RMS through a per-pot straight line, 0.44 through one staircase shared by
//! all pots, and 0.16 with each pot's level count known. So a table holds levels, not a slope, per
//! panel with per-pot overrides.
//!
//! # The shipped table
//!
//! `reference/calibration/pot_law.json` is the wide sweep of 2026-12-10
//! (reference/measured-response.md, Night runs (2026-12-10)): each panel held its 12 keys at 4'
//! while its 12 pots stepped together by 41h dump through 10-bit 330 to 700, built by
//! `scripts/measure/pot_law_table.py` from drift-corrected readings files. The range came in six
//! chunks, each played once rising and once falling minutes apart, with every take returning to
//! 516 between thirds; each reading was taken against its own key's line through those anchors,
//! with a fitted settling correction after big jumps. All three panels, every pot its own levels,
//! 76 to 78 a pot; mean level 0.9517 cents on LEFT, 0.9522 on CENTER, 0.9539 on RIGHT, within
//! 0.4% of the 0.9555 the pot-gain moves gave. (An earlier sweep over 394 to 630 without the
//! anchors read about 1% short, 0.945 to 0.948, because each key drifted during it.) All 1714
//! level changes inside 394 to 630 fell on the same 10-bit values as that earlier sweep. Rising
//! less falling per level: rms 0.060, 0.066, 0.082 cents, with 93 of 2758 levels over 0.15. On
//! the 96 notes played in the table-mode JI run the table predicts each note within 0.142 cents
//! rms, against 0.249 for the earlier sweep, and the error no longer grows with pot distance from
//! the calibration point. Each key's offset over the table (`table_offset_cents`) is still
//! calibrated right before a take. The table was built from audio cents and 10-bit values sent
//! by dump, so the CC map does not enter it. `the_shipped_table_is_the_night_sweep` pins it.
//!
//! # Table format (`ps3300-pot-law/2`)
//!
//! ```json
//! {
//!   "format": "ps3300-pot-law/2",
//!   "what": "levels of each pot, 10-bit runs and cents, offset removed",
//!   "source": { "measured": "2026-12-11", "files": ["..."], "script": "scripts/measure/pot_law_table.py" },
//!   "panels": {
//!     "LEFT": {
//!       "levels": [[440, 444, -6.69], [445, 449, -5.73], [450, 454, -4.78]],
//!       "pots": { "A": { "levels": [[441, 445, -6.69], [446, 450, -5.73], [451, 455, -4.78]] } }
//!     }
//!   }
//! }
//! ```
//!
//! - `panels`: by name, `LEFT`, `CENTER`, `RIGHT`. A panel the table leaves out plans through the
//!   curve.
//! - `levels`: the panel's staircase, one `[first, last, cents]` per level: the run of 10-bit
//!   values (as the synth stores the pot in a 41h dump, 0 to 1023, read as cents sent by
//!   `codec::ten_bit_to_bipolar` at +/-100 with 0 on 516, where CC 64 lands) over which the pot
//!   holds one pitch, and that pitch in cents from equal temperament with the pot's own offset
//!   taken out, so the level that holds 512 reads 0. 512 is the format's fixed anchor, where the
//!   2026-12-10 sweeps were normalised, not 0 cents sent: a table's cents are relative, and each
//!   key's offset over its level is measured on the synth (`table_offset_cents`), so the anchor
//!   cancels and a table written before the CC map was measured plans the same 10-bit values
//!   inside its range (past its ends the curve's shape is read on the new scale). The levels
//!   follow on without a gap (each `first` is the last one's `last` plus 1), their cents rise
//!   strictly, and there are at least two.
//! - `pots`: optional, by pitch class name (`C`, `C#`, `D` ... `B`), each with its own `levels`
//!   under the same rules. A pot not listed reads its panel's.
//! - A pot is read at the 10-bit value the synth stores and sounds the level that holds
//!   it. A plan sends the middle of a level's run, `(first + last) / 2` rounded down
//!   ([`Level::mid`]): the run's ends are where the measured transitions sat, and a value read one
//!   off there would sound a level off.
//! - Past the table's ends the shipped curve's shape continues from the end value, and the
//!   reading says extrapolated.
//! - No per-pot gain applies under a table: the levels carry what the gains measured.
//! - `source` and `what` are kept for reports and are not read otherwise.
//!
//! # Dumps only
//!
//! A table is measured with pots set by 41h dumps. A pot set by a 7-bit CC lands on a 10-bit value
//! through the synth's own CC map. That map is now the measured one (`codec::cc_to_ten_bit`, bit
//! replication, CC 64 on 516; reference/measured-response.md, the FINE ladder and Night runs
//! (2026-12-10)), but pot A at CC 64 read 517 to
//! 518 by glide and 515 by the pot law fit, one level is 4.8 to 5 values, and one level of
//! mismatch is 0.9555 cents; no pot's CC has been stepped on its own. So while a table is in use
//! no pot leaves by CC: the MIDI worker
//! sends every pot move in a 41h dump (and waits for the edit buffer, or for a slot write to end,
//! rather than fall back to CC), and `Engine::send_channel_messages` refuses a pot CC.
//! calibrate_tuning sets each pot by dump to the middle of the level nearest 0 cents (or one the
//! caller names), whatever the last playback left, measures each
//! key there, and stores the key's offset over the table (`scala::TuningCorrection::
//! table_offset_cents`); set_microtuning, its harmonic series, play_spectrum's retune and a
//! replay's keep_calibration plan through the table and those offsets and send by dump. What
//! [`InUse::refuse_cc_pots`] still stops is a plan that would read a calibration made by CC under
//! the curve, and a `play_midi_file` playback on the 7-bit grid.

use std::sync::OnceLock;

use serde::Deserialize;

use crate::codec::{bipolar_to_ten_bit, ten_bit_to_bipolar};
use crate::curves::{Range, Reading, Setting, TEMPERAMENT_POT};

/// The table file's format tag.
pub const FORMAT: &str = "ps3300-pot-law/2";
/// Panel names as the table lists them, zero-based panel order.
pub const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];
/// Pitch class names as the table lists pots, C to B.
pub const POT_NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/// One level of the measured staircase, cents: the 108 pot-gain moves of 2026-12-10 fit whole
/// multiples of it at 0.112 cents RMS, against 0.276 for moves spread evenly.
pub const LEVEL_CENTS_MEASURED: f64 = 0.9555;
/// Where the table lives, from the workspace root.
pub const TABLE_PATH: &str = "reference/calibration/pot_law.json";
/// A pot's travel, cents sent either side of the centre.
const TRAVEL: f64 = 100.0;

/// The 10-bit value a pot sent at `cents` stands for, unrounded: 516 at 0 (where CC 64 lands),
/// 0 at -100, 1023 at +100, the scale `codec::bipolar_to_ten_bit` rounds (`codec::ten_bit_place`).
pub fn ten_bit_of(cents: f64) -> f64 {
    crate::codec::ten_bit_place(cents, TRAVEL)
}

/// The cents a 10-bit value stands for, the inverse of [`ten_bit_of`].
pub fn cents_of(ten_bit: f64) -> f64 {
    crate::codec::bipolar_at_ten_bit(ten_bit, TRAVEL)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TableFile {
    format: String,
    #[serde(default)]
    #[allow(dead_code)]
    what: String,
    #[serde(default)]
    source: serde_json::Value,
    panels: std::collections::BTreeMap<String, PanelFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PanelFile {
    levels: Vec<(u16, u16, f64)>,
    #[serde(default)]
    pots: std::collections::BTreeMap<String, PotFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PotFile {
    levels: Vec<(u16, u16, f64)>,
}

/// One level of a pot: the run of 10-bit values over which it holds one pitch, and that pitch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    pub first: u16,
    pub last: u16,
    /// Cents from equal temperament, the pot's own offset taken out.
    pub cents: f64,
}

impl Level {
    /// The value a plan sends for this level: the middle of its run, rounded down.
    pub fn mid(self) -> u16 {
        self.first + (self.last - self.first) / 2
    }

    /// [`Self::mid`] as cents sent; `codec::bipolar_to_ten_bit` gives the value back exactly.
    pub fn mid_sent(self) -> f64 {
        f64::from(ten_bit_to_bipolar(self.mid(), TRAVEL as f32))
    }
}

/// A pot's staircase: levels that follow on without a gap, cents rising strictly.
#[derive(Debug, Clone, PartialEq)]
pub struct Levels(Vec<Level>);

impl Levels {
    /// Levels from `[first, last, cents]` runs. Every rule of the format is checked; the first one
    /// broken is the error, naming `whose` levels.
    pub fn new(runs: &[(u16, u16, f64)], whose: &str) -> Result<Self, String> {
        if runs.len() < 2 {
            return Err(format!("{whose}: {} levels, at least 2 are needed", runs.len()));
        }
        for (i, &(first, last, cents)) in runs.iter().enumerate() {
            if last > 1023 {
                return Err(format!("{whose}: level {i} runs to 10-bit value {last}, past 1023"));
            }
            if first > last {
                return Err(format!("{whose}: level {i} starts at {first}, after its last value {last}"));
            }
            if !cents.is_finite() {
                return Err(format!("{whose}: level {i} has no finite cents"));
            }
            if first <= 512 && 512 <= last && cents != 0.0 {
                return Err(format!("{whose}: level {i} holds 512 and reads {cents}, not 0: take the pot's offset out"));
            }
        }
        for (i, w) in runs.windows(2).enumerate() {
            if u32::from(w[1].0) != u32::from(w[0].1) + 1 {
                return Err(format!("{whose}: levels must follow on, level {} starts at {} after one that ends at {}", i + 1, w[1].0, w[0].1));
            }
            if w[1].2 <= w[0].2 {
                return Err(format!("{whose}: cents must rise, level {} ({}) follows {}", i + 1, w[1].2, w[0].2));
            }
        }
        Ok(Self(runs.iter().map(|&(first, last, cents)| Level { first, last, cents }).collect()))
    }

    /// A synthetic staircase with the measured shape, for tests and checks: from 10-bit value `lo`
    /// to `hi` (which must hold 512), a new level of [`LEVEL_CENTS_MEASURED`] wherever
    /// `floor((x - phase) / width)` changes, the level holding 512 at 0. The 2026-12-10 sweeps put
    /// `width` at 4.8 to 5.
    pub fn staircase(lo: u16, hi: u16, width: f64, phase: f64) -> Self {
        let step = |x: u16| ((f64::from(x) - phase) / width).floor() as i64;
        let centre = step(512);
        let mut runs: Vec<(u16, u16, f64)> = Vec::new();
        for x in lo..=hi {
            let cents = (step(x) - centre) as f64 * LEVEL_CENTS_MEASURED;
            match runs.last_mut() {
                Some(r) if r.2 == cents => r.1 = x,
                _ => runs.push((x, x, cents)),
            }
        }
        Self::new(&runs, "staircase").expect("a staircase holding 512 keeps the format's rules")
    }

    pub fn levels(&self) -> &[Level] {
        &self.0
    }

    /// The 10-bit values the levels cover.
    pub fn ten_bit_range(&self) -> (u16, u16) {
        (self.0[0].first, self.0[self.0.len() - 1].last)
    }

    /// The level holding 10-bit value `x`, if the table covers it.
    fn index_of(&self, x: u16) -> Option<usize> {
        self.0.iter().position(|l| l.first <= x && x <= l.last)
    }

    /// The cents sounded at 10-bit value `x`: the level that holds it, or past an end the shipped
    /// curve's shape from that end, extrapolated.
    pub fn at(&self, x: u16) -> Reading {
        let (first, last) = (self.0[0], self.0[self.0.len() - 1]);
        match self.index_of(x) {
            Some(i) => Reading { value: self.0[i].cents, range: Range::Measured },
            None if x < first.first => Self::spliced(x, first.first, first.cents),
            None => Self::spliced(x, last.last, last.cents),
        }
    }

    fn spliced(x: u16, xe: u16, ye: f64) -> Reading {
        let r = TEMPERAMENT_POT.forward(cents_of(f64::from(x)));
        let range = if r.range == Range::Clamped { Range::Clamped } else { Range::Extrapolated };
        Reading { value: ye + r.value - TEMPERAMENT_POT.forward(cents_of(f64::from(xe))).value, range }
    }

    /// The pot, cents sent, that sounds nearest `sounded`: inside the table the middle of the
    /// level whose cents are nearest; past an end, the curve's shape from that end.
    pub fn sent_for(&self, sounded: f64) -> Setting {
        let (first, last) = (self.0[0], self.0[self.0.len() - 1]);
        if !sounded.is_finite() {
            return Setting { knob: 0.0, range: Range::Clamped };
        }
        let outside = |xe: u16, ye: f64| {
            let s = TEMPERAMENT_POT.inverse(sounded - ye + TEMPERAMENT_POT.forward(cents_of(f64::from(xe))).value);
            let range = if s.range == Range::Clamped { Range::Clamped } else { Range::Extrapolated };
            Setting { knob: s.knob, range }
        };
        let half = |a: Level, b: Level| (a.cents + b.cents) / 2.0;
        if sounded < first.cents - (self.0[1].cents - first.cents) / 2.0 {
            return outside(first.first, first.cents);
        }
        let n = self.0.len();
        if sounded > last.cents + (last.cents - self.0[n - 2].cents) / 2.0 {
            return outside(last.last, last.cents);
        }
        let i = self.0.windows(2).position(|w| sounded < half(w[0], w[1])).unwrap_or(n - 1);
        Setting { knob: self.0[i].mid_sent(), range: Range::Measured }
    }

    /// The pots, cents sent, a chord plan chooses among for a pot near `sent`: the middle of the
    /// level holding it and of the level either side. `None` past the table's ends.
    pub fn choices(&self, sent: f64) -> Option<Vec<f64>> {
        let i = self.index_of(bipolar_to_ten_bit(sent as f32, TRAVEL as f32))?;
        Some((i.saturating_sub(1)..=(i + 1).min(self.0.len() - 1)).map(|j| self.0[j].mid_sent()).collect())
    }
}

/// One panel's table: its staircase, and the pots that have their own.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelTable {
    levels: Levels,
    pots: [Option<Levels>; 12],
    source: serde_json::Value,
}

impl PanelTable {
    /// A panel whose every pot reads `levels`, for tests and the script's checks.
    pub fn uniform(levels: Levels) -> Self {
        Self { levels, pots: std::array::from_fn(|_| None), source: serde_json::Value::Null }
    }

    /// The panel with pot `k` reading its own `levels`.
    pub fn with_pot(mut self, k: usize, levels: Levels) -> Self {
        self.pots[k % 12] = Some(levels);
        self
    }

    /// The levels pot `k` reads.
    pub fn levels_of(&self, k: usize) -> &Levels {
        self.pots[k % 12].as_ref().unwrap_or(&self.levels)
    }
}

/// A whole table file: the panels it lists.
#[derive(Debug, Clone, PartialEq)]
pub struct PotLawTables {
    panels: [Option<PanelTable>; 3],
}

impl PotLawTables {
    /// Read a table file. Every rule of the format is checked; the first one broken is the error.
    pub fn parse(text: &str) -> Result<Self, String> {
        let f: TableFile = serde_json::from_str(text).map_err(|e| format!("{TABLE_PATH} does not read: {e}"))?;
        if f.format != FORMAT {
            return Err(format!("{TABLE_PATH}: format {:?}, expected {FORMAT:?}", f.format));
        }
        if f.panels.is_empty() {
            return Err(format!("{TABLE_PATH}: no panels"));
        }
        let mut panels: [Option<PanelTable>; 3] = [None, None, None];
        for (name, p) in f.panels {
            let pi = PANEL_NAMES.iter().position(|n| *n == name).ok_or_else(|| format!("{TABLE_PATH}: panel {name:?} is not one of {PANEL_NAMES:?}"))?;
            let mut t = PanelTable::uniform(Levels::new(&p.levels, &format!("{TABLE_PATH} {name}"))?);
            for (pot, own) in p.pots {
                let k = POT_NAMES.iter().position(|n| *n == pot).ok_or_else(|| format!("{TABLE_PATH} {name}: pot {pot:?} is not one of {POT_NAMES:?}"))?;
                t = t.with_pot(k, Levels::new(&own.levels, &format!("{TABLE_PATH} {name} {pot}"))?);
            }
            t.source = f.source.clone();
            panels[pi] = Some(t);
        }
        Ok(Self { panels })
    }

    /// Panel `pi`'s table, zero-based, if the file lists it.
    pub fn panel(&self, pi: usize) -> Option<&PanelTable> {
        self.panels.get(pi).and_then(Option::as_ref)
    }
}

/// The law a pot plan reads for one panel. Get it from [`InUse::for_panel`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PotLaw {
    /// The shipped five-point curve, `curves::TEMPERAMENT_POT`, the same for every pot.
    Curve,
    /// A panel's measured levels, per pot.
    Table(&'static PanelTable),
}

/// The environment variable that names the table file a process starts with, in place of
/// [`TABLE_PATH`].
pub const TABLE_ENV: &str = "PS3300_POT_LAW";

/// The pot law a process plans through: the curve, or a table file read once when it starts. The
/// MIDI engine holds the one copy (`ps3300_midi::Engine::pot_law`), set from its config when it
/// starts and never changed, so every plan, refusal, worker decision and report of a process
/// reads the same table. The app takes [`InUse::startup`]; a test that needs the curve
/// says so with [`InUse::CURVE`], and a table-mode test injects a synthetic table with
/// [`InUse::of`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InUse(Source);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Source {
    /// No table: `looked` is the file looked for, if one was.
    Curve { looked: Option<&'static str> },
    Table { tables: &'static PotLawTables, from: &'static str },
    /// A file was there and does not read: the curve plans, and every report names the error.
    Unread { from: &'static str, error: &'static str },
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

impl Default for InUse {
    /// The law the process started with ([`InUse::startup`]).
    fn default() -> Self {
        Self::startup()
    }
}

impl InUse {
    /// The shipped curve for every panel, no table.
    pub const CURVE: Self = Self(Source::Curve { looked: None });

    /// A table already read, from `from` (a path, or what a test built it from). The table lives
    /// as long as the process: a process reads one at startup, a test a few.
    pub fn of(tables: PotLawTables, from: &str) -> Self {
        Self(Source::Table { tables: Box::leak(Box::new(tables)), from: leak(from.to_string()) })
    }

    /// The table file at `path`: the curve when no file is there, the table when it reads, and
    /// when it does not, the curve with the error kept for every report.
    pub fn read(path: &std::path::Path) -> Self {
        let from = leak(path.display().to_string());
        if !path.is_file() {
            return Self(Source::Curve { looked: Some(from) });
        }
        // The parser names the shipped path; the error names the file read.
        let parsed = |t: String| PotLawTables::parse(&t).map_err(|e| e.replacen(TABLE_PATH, from, 1));
        match std::fs::read_to_string(path).map_err(|e| format!("{from}: {e}")).and_then(parsed) {
            Ok(t) => Self(Source::Table { tables: Box::leak(Box::new(t)), from }),
            Err(e) => Self(Source::Unread { from, error: leak(e) }),
        }
    }

    /// The file a process starts with: the one [`TABLE_ENV`] names when it is set, else the copy
    /// the app carries or [`TABLE_PATH`] in a source checkout. A missing resource gives
    /// an empty path so the reader reports an error and uses the fallback curve.
    pub fn startup_path() -> std::path::PathBuf {
        match std::env::var_os(TABLE_ENV).filter(|v| !v.is_empty()) {
            Some(p) => std::path::PathBuf::from(p),
            None => std::env::current_exe().ok()
                .and_then(|exe| crate::paths::bundled_or_checkout_at(&exe, "pot_law.json", TABLE_PATH))
                .unwrap_or_default(),
        }
    }

    /// The law this process starts with, [`InUse::read`] of [`InUse::startup_path`], read once.
    pub fn startup() -> Self {
        static ONCE: OnceLock<InUse> = OnceLock::new();
        *ONCE.get_or_init(|| Self::read(&Self::startup_path()))
    }

    /// The pot law panel `pi` (zero-based) plans through: its levels when the table lists it, else
    /// the curve.
    pub fn for_panel(self, pi: usize) -> PotLaw {
        match self.0 {
            Source::Table { tables, .. } => tables.panel(pi).map_or(PotLaw::Curve, PotLaw::Table),
            _ => PotLaw::Curve,
        }
    }

    /// Each panel's law, LEFT to RIGHT.
    pub fn laws(self) -> [PotLaw; 3] {
        std::array::from_fn(|pi| self.for_panel(pi))
    }

    /// Whether any panel plans through a measured table.
    pub fn table(self) -> bool {
        (0..3).any(|pi| matches!(self.for_panel(pi), PotLaw::Table(_)))
    }

    /// The error of a table file that is there and does not read.
    pub fn error(self) -> Option<&'static str> {
        match self.0 {
            Source::Unread { error, .. } => Some(error),
            _ => None,
        }
    }

    /// Why `what` may not run under this law, if it may not ([`cc_refusal`]). See the module doc,
    /// Dumps only.
    pub fn refuse_cc_pots(self, what: &str) -> Result<(), String> {
        let from = match self.0 {
            Source::Table { from, .. } => from,
            _ => TABLE_PATH,
        };
        cc_refusal(self.table().then_some(from), what).map_or(Ok(()), Err)
    }

    /// Every panel's law for results and the knowledge resource.
    pub fn describe_all(self) -> serde_json::Value {
        serde_json::Value::Array((0..3).map(|pi| self.describe_panel(pi)).collect())
    }

    /// Panel `pi`'s law for a result about its pots.
    pub fn describe_panel(self, pi: usize) -> serde_json::Value {
        let law = self.for_panel(pi);
        let mut v = law.describe();
        v["panel"] = serde_json::json!(PANEL_NAMES[pi.min(2)]);
        match self.0 {
            Source::Curve { looked: None } => v["table"] = serde_json::json!("none: this process was started with the curve"),
            Source::Curve { looked: Some(p) } => v["table"] = serde_json::json!(format!("none: no table file at {p} when this process started")),
            Source::Table { from, .. } if law == PotLaw::Curve => v["table"] = serde_json::json!(format!("{from} does not list this panel")),
            Source::Table { from, .. } => v["from"] = serde_json::json!(from),
            Source::Unread { from, error } => {
                v["table"] = serde_json::json!(from);
                v["table_error"] = serde_json::json!(format!("{error}; the curve plans instead"));
            }
        }
        v
    }
}

/// The refusal [`InUse::refuse_cc_pots`] gives for `what` when `table` names the table file in
/// use.
pub fn cc_refusal(table: Option<&str>, what: &str) -> Option<String> {
    table.map(|from| {
        format!(
            "{what} sets TEMPERAMENT pots by 7-bit CC or plans from pots set that way, and the pot law in use is a measured \
             table ({from}), read at the 10-bit values 41h dumps set. The synth's map from a CC to its 10-bit value is \
             measured on FINE and one pot (CC 64 on 516), not on each pot, and one level of mismatch is \
             {LEVEL_CENTS_MEASURED} cents, so the two are not mixed. Under a \
             table pots go by 41h dump only: play_midi_file needs adaptive_ji at pot_resolution fine, and a calibration \
             in use must have been made under the table (run calibrate_tuning again; it sets the pots by dump)."
        )
    })
}

impl PotLaw {
    /// What pot `k` sent at `sent` cents sounds, cents from equal temperament before its own
    /// offset. A table reads the 10-bit value the synth stores for the pot.
    pub fn sounds(self, k: usize, sent: f64) -> Reading {
        match self {
            PotLaw::Curve => TEMPERAMENT_POT.forward(sent),
            PotLaw::Table(t) => t.levels_of(k).at(bipolar_to_ten_bit(sent as f32, TRAVEL as f32)),
        }
    }

    /// The pot `k`, cents sent, that sounds `sounded`: under the curve its inverse, under a table
    /// the middle of the level nearest.
    pub fn sent_for(self, k: usize, sounded: f64) -> Setting {
        match self {
            PotLaw::Curve => TEMPERAMENT_POT.inverse(sounded),
            PotLaw::Table(t) => {
                let s = t.levels_of(k).sent_for(sounded);
                Setting { knob: s.knob.clamp(-TRAVEL, TRAVEL), range: s.range }
            }
        }
    }

    /// The pots, cents sent, a chord plan tries for pot `k` near `sent`: under a table the level
    /// holding it and the one either side ([`Levels::choices`]); `None` under the curve or past the
    /// table's ends, where the plan's grid gives the choices.
    pub fn choices(self, k: usize, sent: f64) -> Option<Vec<f64>> {
        match self {
            PotLaw::Curve => None,
            PotLaw::Table(t) => t.levels_of(k).choices(sent),
        }
    }

    /// The 10-bit values pot `k`'s table covers, first to last; `None` under the curve.
    pub fn ten_bit_range(self, k: usize) -> Option<(u16, u16)> {
        match self {
            PotLaw::Curve => None,
            PotLaw::Table(t) => Some(t.levels_of(k).ten_bit_range()),
        }
    }

    /// The middles of pot `k`'s first and last levels, cents sent: the lowest and highest pots a
    /// plan sends inside the table. `None` under the curve.
    pub fn end_mids(self, k: usize) -> Option<(f64, f64)> {
        match self {
            PotLaw::Curve => None,
            PotLaw::Table(t) => {
                let l = t.levels_of(k).levels();
                Some((l[0].mid_sent(), l[l.len() - 1].mid_sent()))
            }
        }
    }

    /// The middle of the level of pot `k` that holds 10-bit value `x` ([`Level::mid`]); `None`
    /// under the curve or past the table's ends.
    pub fn level_mid_at(self, k: usize, x: u16) -> Option<u16> {
        match self {
            PotLaw::Curve => None,
            PotLaw::Table(t) => {
                let levels = t.levels_of(k);
                levels.index_of(x).map(|i| levels.levels()[i].mid())
            }
        }
    }

    /// Whether pot `k` sent at `sent` cents lies inside the table: always under the curve.
    pub fn inside(self, k: usize, sent: f64) -> bool {
        self.ten_bit_range(k).is_none_or(|(lo, hi)| (lo..=hi).contains(&bipolar_to_ten_bit(sent as f32, TRAVEL as f32)))
    }

    /// Whether this is a measured table.
    pub fn is_table(self) -> bool {
        matches!(self, PotLaw::Table(_))
    }

    /// Whether a calibration's measured per-pot gain is applied: under the curve, as before
    /// tables; never under a table, whose levels carry what the gains measured.
    pub fn applies_pot_gain(self) -> bool {
        matches!(self, PotLaw::Curve)
    }

    /// What a per-pot gain multiplies: under the curve the cents sent (a straight line through the
    /// calibrated pot, as before tables), under a table the cents the table sounds.
    pub fn gain_basis(self, k: usize, sent: f64) -> f64 {
        match self {
            PotLaw::Curve => sent,
            PotLaw::Table(_) => self.sounds(k, sent).value,
        }
    }

    /// The pot `k` whose [`Self::gain_basis`] is `basis`, and where it lies.
    pub fn from_gain_basis(self, k: usize, basis: f64) -> Setting {
        match self {
            PotLaw::Curve if basis.abs() > TRAVEL => Setting { knob: basis, range: Range::Clamped },
            PotLaw::Curve => Setting { knob: basis, range: TEMPERAMENT_POT.forward(basis).range },
            PotLaw::Table(_) => self.sent_for(k, basis),
        }
    }

    /// The pot `k` that sounds `sounded_move` cents more than one at `sent`, moved over `gain`
    /// where the law applies one. Under the curve this is calibrate_tuning's proposal as before
    /// tables: one cent sent per cent wanted over the gain, not through the curve. A pot past
    /// +/-100 cents is marked clamped and not stopped there; the caller stops it.
    pub fn moved(self, k: usize, sent: f64, sounded_move: f64, gain: Option<f32>) -> Setting {
        let g = gain.filter(|g| g.is_finite() && *g > 0.0 && self.applies_pot_gain()).map_or(1.0, f64::from);
        self.from_gain_basis(k, self.gain_basis(k, sent) + sounded_move / g)
    }

    /// The law for a result about one panel's pots; [`InUse::describe_panel`] adds where it came
    /// from.
    pub fn describe(self) -> serde_json::Value {
        match self {
            PotLaw::Curve => serde_json::json!({
                "law": "curve",
                "from": "crates/ps3300-core/src/curves.rs TEMPERAMENT_POT, five points",
                "per_pot_gain": "applied where calibrate_tuning measured one: the gain times the cents sent from the calibrated pot",
            }),
            PotLaw::Table(t) => {
                let (lo, hi) = t.levels.ten_bit_range();
                let own: Vec<&str> = (0..12).filter(|&k| t.pots[k].is_some()).map(|k| POT_NAMES[k]).collect();
                serde_json::json!({
                    "law": "table",
                    "levels": t.levels.levels().len(),
                    "ten_bit_range": [lo, hi],
                    "pots_with_own_levels": own,
                    "inside": "a pot sounds the level holding the 10-bit value the synth stores; a plan sends the middle of a level's run by 41h dump",
                    "past_the_ends": "the shipped curve's shape continued from the end value, extrapolated",
                    "per_pot_gain": "not applied: each pot is its levels plus its own offset",
                    "cc_pots": "refused: see pot_law.rs, Dumps only",
                    "source": t.source,
                })
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A panel whose every pot reads `levels`, as a law.
    pub(crate) fn table_law(levels: Levels) -> PotLaw {
        PotLaw::Table(Box::leak(Box::new(PanelTable::uniform(levels))))
    }

    /// The synthetic staircase has the sweeps' shape: runs of 4 and 5 values averaging the width,
    /// one level of 0.9555 cents each, 0 at 512.
    #[test]
    fn a_staircase_has_the_measured_shape() {
        let s = Levels::staircase(394, 630, 4.88, 0.0);
        let inner = &s.levels()[1..s.levels().len() - 1];
        let mean = inner.iter().map(|l| f64::from(l.last - l.first + 1)).sum::<f64>() / inner.len() as f64;
        assert!((mean - 4.88).abs() < 0.05, "{mean}");
        assert!(inner.iter().all(|l| (4..=5).contains(&(l.last - l.first + 1))));
        for w in s.levels().windows(2) {
            assert!((w[1].cents - w[0].cents - LEVEL_CENTS_MEASURED).abs() < 1e-9);
        }
        assert_eq!(s.at(512).value, 0.0);
    }

    /// A pot is read at the 10-bit value the synth stores, the cents rounded to it, not cut down
    /// to it: a CC whose cents fall past the middle between two values is stored at the upper,
    /// and with a level starting there the pot sounds that level. Seen failing with `sounds`
    /// truncating (`ten_bit_of(sent) as u16`).
    #[test]
    fn a_pot_is_read_at_the_ten_bit_value_the_synth_stores() {
        let (sent, stored) = (65..=127u8)
            .map(|v| f64::from(crate::codec::cc_to_bipolar(v, 100.0)))
            .map(|s| (s, ten_bit_of(s)))
            .find(|(_, x)| x.fract() > 0.5 && *x < 600.0)
            .expect("a CC whose 10-bit value has a fraction past the middle");
        let upper = stored.ceil() as u16;
        assert_eq!(crate::codec::bipolar_to_ten_bit(sent as f32, 100.0), upper);
        let levels = Levels::new(&[(400, 511, -1.0), (512, upper - 1, 0.0), (upper, 700, 1.0)], "test").unwrap();
        let r = table_law(levels).sounds(0, sent);
        assert_eq!(r.value, 1.0, "stored at {upper}, read {r:?}");
        assert_eq!(r.range, Range::Measured);
    }

    /// Inside the table a plan sends the middle of the nearest level, which reads back that level
    /// exactly; past its ends the curve's shape continues from the end value, extrapolated.
    #[test]
    fn the_table_reads_both_ways_and_continues_with_the_curves_shape() {
        let levels = Levels::staircase(394, 630, 4.88, 1.3);
        let law = table_law(levels.clone());
        for l in levels.levels() {
            for off in [-0.4, 0.0, 0.4] {
                let s = law.sent_for(3, l.cents + off);
                assert_eq!(s.range, Range::Measured, "{l:?}");
                assert_eq!(crate::codec::bipolar_to_ten_bit(s.knob as f32, 100.0), l.mid(), "{l:?} {off}");
                assert_eq!(law.sounds(3, s.knob).value, l.cents);
            }
        }
        let (lo_x, lo_y) = (levels.levels()[0].first, levels.levels()[0].cents);
        let far = law.sounds(0, -60.0);
        let want = lo_y + TEMPERAMENT_POT.forward(-60.0).value - TEMPERAMENT_POT.forward(cents_of(f64::from(lo_x))).value;
        assert!((far.value - want).abs() < 0.2, "{far:?} against {want}");
        assert_eq!(far.range, Range::Extrapolated);
        let s = law.sent_for(0, far.value);
        assert!((s.knob - -60.0).abs() < 0.3, "{s:?}");
        assert_eq!(s.range, Range::Extrapolated);
        assert_eq!(law.sent_for(0, -500.0).range, Range::Clamped);
    }

    /// A pot listed with its own levels reads them; the rest of its panel read the panel's.
    #[test]
    fn a_pot_with_its_own_levels_reads_them() {
        let panel = PanelTable::uniform(Levels::staircase(394, 630, 4.88, 0.0)).with_pot(9, Levels::staircase(394, 630, 4.88, 2.0));
        let law = PotLaw::Table(Box::leak(Box::new(panel)));
        let differ = (394..=630u16).map(|x| f64::from(crate::codec::ten_bit_to_bipolar(x, 100.0))).find(|&s| law.sounds(9, s).value != law.sounds(2, s).value);
        assert!(differ.is_some(), "A and D read different levels somewhere");
        let text = r#"{"format": "ps3300-pot-law/2", "panels": {"CENTER": {"levels": [[500, 511, -1.0], [512, 520, 0.0]],
            "pots": {"A": {"levels": [[500, 510, -1.0], [511, 520, 0.0]]}}}}}"#;
        let t = PotLawTables::parse(text).unwrap();
        assert!(t.panel(0).is_none() && t.panel(2).is_none(), "LEFT and RIGHT are not listed");
        let centre = PotLaw::Table(Box::leak(Box::new(t.panel(1).unwrap().clone())));
        let at_511 = f64::from(crate::codec::ten_bit_to_bipolar(511, 100.0));
        assert_eq!((centre.sounds(9, at_511).value, centre.sounds(2, at_511).value), (0.0, -1.0));
    }

    /// A chord plan tries the level holding the pot and the one either side, each sent at the
    /// middle of its run, which the synth stores as that exact value.
    #[test]
    fn a_plan_chooses_among_the_level_and_its_neighbours() {
        let levels = Levels::staircase(394, 630, 4.88, 0.0);
        let law = table_law(levels.clone());
        let at = f64::from(crate::codec::ten_bit_to_bipolar(520, 100.0));
        let c = law.choices(4, at).unwrap();
        assert_eq!(c.len(), 3);
        let i = levels.levels().iter().position(|l| l.first <= 520 && 520 <= l.last).unwrap();
        let mids: Vec<u16> = c.iter().map(|&s| crate::codec::bipolar_to_ten_bit(s as f32, 100.0)).collect();
        assert_eq!(mids, (i - 1..=i + 1).map(|j| levels.levels()[j].mid()).collect::<Vec<_>>());
        assert_eq!(law.choices(4, f64::from(crate::codec::ten_bit_to_bipolar(394, 100.0))).unwrap().len(), 2, "the lowest level has one neighbour");
        assert_eq!(law.choices(4, -60.0), None, "past the table the grid chooses");
        assert_eq!(PotLaw::Curve.choices(4, at), None);
    }

    #[test]
    fn a_table_that_breaks_the_format_is_refused_with_the_rule() {
        let file = |levels: &str, extra: &str| format!(r#"{{"format": "{FORMAT}", "panels": {{"LEFT": {{"levels": {levels}{extra}}}}}}}"#);
        assert!(PotLawTables::parse(&file("[[500, 511, -1.0], [512, 520, 0.0], [521, 530, 1.0]]", "")).is_ok());
        let cases = [
            (file("[[512, 520, 0.0]]", ""), "at least 2"),
            (file("[[500, 511, -1.0], [513, 520, 0.0]]", ""), "must follow on"),
            (file("[[500, 511, 1.0], [512, 520, 0.0]]", ""), "must rise"),
            (file("[[500, 511, -1.0], [512, 520, 0.5]]", ""), "not 0"),
            (file("[[500, 511, -1.0], [512, 1024, 0.0]]", ""), "past 1023"),
            (file("[[500, 511, -1.0], [512, 510, 0.0]]", ""), "after its last value"),
            (file("[[500, 511, -1.0], [512, 520, 0.0]]", ", \"pots\": {\"H\": {\"levels\": []}}"), "is not one of"),
            (file("[[500, 511, -1.0], [512, 520, 0.0]]", ", \"extra\": 1"), "does not read"),
            (file("[[500, 511, -1.0], [512, 520, 0.0]]", "").replace("LEFT", "MIDDLE"), "is not one of"),
            (file("[[500, 511, -1.0], [512, 520, 0.0]]", "").replace(FORMAT, "ps3300-pot-law/1"), "expected"),
            (format!(r#"{{"format": "{FORMAT}", "panels": {{}}}}"#), "no panels"),
        ];
        for (text, why) in cases {
            let e = PotLawTables::parse(&text).unwrap_err();
            assert!(e.contains(why), "{text}: {e}");
        }
    }

    /// The synthetic table the table-mode tests and the table-mode suite run read
    /// (`tests/fixtures/pot_law_synthetic.json`: every panel a staircase of 0.9555 cents every
    /// 4.88 values from 300 to 724, A on its own).
    pub(crate) fn synthetic() -> InUse {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pot_law_synthetic.json");
        let t = InUse::read(&path);
        assert!(t.table(), "{}: {:?}", path.display(), t.error());
        t
    }

    /// The table that ships, `reference/calibration/pot_law.json`, read as the app reads it.
    pub(crate) fn shipped() -> InUse {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(TABLE_PATH);
        let t = InUse::read(&path);
        assert!(t.table(), "{}: {:?}", path.display(), t.error());
        t
    }

    /// Every table a table-mode test runs under: the synthetic staircase and the shipped table.
    pub(crate) fn tables() -> [InUse; 2] {
        [synthetic(), shipped()]
    }

    /// The shipped table is the wide sweep of 2026-12-10 (reference/measured-response.md, Night
    /// runs): all three panels, every pot its own levels over 10-bit 330 to 700, 76 to 78 levels a
    /// pot, a level of 0.951 to 0.954 cents on average per panel. Seen failing with the synthetic
    /// table read in its place (levels from 300 to 724), and with the narrow 394 to 630 sweep.
    #[test]
    fn the_shipped_table_is_the_night_sweep() {
        check_night_sweep(shipped());
    }

    fn check_night_sweep(t: InUse) {
        for pi in 0..3 {
            let PotLaw::Table(panel) = t.for_panel(pi) else { panic!("panel {pi} plans through the curve") };
            let mut steps = Vec::new();
            for k in 0..12 {
                let levels = panel.levels_of(k);
                assert_eq!(levels.ten_bit_range(), (330, 700), "panel {pi} pot {k}");
                assert!((76..=78).contains(&levels.levels().len()), "panel {pi} pot {k}: {} levels", levels.levels().len());
                steps.extend(levels.levels().windows(2).map(|w| w[1].cents - w[0].cents));
            }
            let mean = steps.iter().sum::<f64>() / steps.len() as f64;
            assert!((0.951..=0.954).contains(&mean), "panel {pi}: mean level {mean}");
        }
    }

    /// The check above sees a table that is not the night sweep.
    #[test]
    #[should_panic(expected = "pot 0")]
    fn the_night_sweep_check_refuses_the_synthetic_table() {
        check_night_sweep(synthetic());
    }

    /// A table file in the repo must read: one that does not would leave the curve planning while
    /// the repo says the table does. The startup law is read from it, or from the file
    /// `PS3300_POT_LAW` names.
    #[test]
    fn a_shipped_table_reads() {
        let on_disk = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(TABLE_PATH);
        let t = InUse::read(&on_disk);
        assert_eq!(t.error(), None);
        assert_eq!(t.table(), on_disk.is_file(), "a table exactly when the file exists");
        if !t.table() {
            assert!((0..3).all(|pi| t.for_panel(pi) == PotLaw::Curve));
            assert_eq!(t.refuse_cc_pots("set_microtuning"), Ok(()), "with no table nothing is refused");
        }
        let started = InUse::startup();
        assert_eq!(started.error(), None, "{}", InUse::startup_path().display());
        assert_eq!(started, InUse::read(&InUse::startup_path()), "startup reads the startup path");
    }

    /// The law is set per process (per engine), not per build: one test process holds the curve
    /// and a table side by side, and each reports where it came from. A file that is not there is
    /// the curve, one that does not read is the curve with its error named. Seen failing with
    /// `for_panel` ignoring its table (every panel the curve).
    #[test]
    fn the_law_in_use_is_chosen_at_runtime() {
        let table = synthetic();
        assert!(matches!(table.for_panel(1), PotLaw::Table(_)));
        assert_eq!(InUse::CURVE.for_panel(1), PotLaw::Curve);
        assert!(table.describe_all()[1]["from"].as_str().unwrap().ends_with("pot_law_synthetic.json"));
        assert_eq!(InUse::CURVE.describe_all()[0]["law"], "curve");
        let missing = InUse::read(std::path::Path::new("/nonexistent/pot_law.json"));
        assert!(!missing.table() && missing.error().is_none());
        assert!(missing.describe_panel(0)["table"].as_str().unwrap().contains("no table file at /nonexistent"));
        let dir = std::env::temp_dir().join(format!("ps3300-pot-law-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad = dir.join("pot_law.json");
        std::fs::write(&bad, r#"{"format": "ps3300-pot-law/1", "panels": {}}"#).unwrap();
        let unread = InUse::read(&bad);
        assert!(!unread.table());
        assert!(unread.error().unwrap().contains("expected"), "{:?}", unread.error());
        assert!(unread.describe_panel(2)["table_error"].as_str().unwrap().contains("the curve plans instead"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Under a table every CC path is refused by name, naming the table file read; with none,
    /// none is. Seen failing with `cc_refusal` ignoring `table`, and with the refusal naming the
    /// shipped path when another file was read (`PS3300_POT_LAW`).
    #[test]
    fn under_a_table_cc_pots_are_refused() {
        let why = cc_refusal(Some(TABLE_PATH), "calibrate_tuning").unwrap();
        assert!(why.starts_with("calibrate_tuning sets TEMPERAMENT pots by 7-bit CC"), "{why}");
        assert!(why.contains("0.9555"));
        assert_eq!(cc_refusal(None, "calibrate_tuning"), None);
        let t = synthetic();
        let refused = t.refuse_cc_pots("play_midi_file").unwrap_err();
        assert!(refused.contains("pot_law_synthetic.json") && !refused.contains(TABLE_PATH), "{refused}");
        let refused = shipped().refuse_cc_pots("play_midi_file").unwrap_err();
        assert!(refused.contains(TABLE_PATH), "the shipped table is named: {refused}");
    }

    /// Under the curve, the gain basis and the proposal's move are what they were before tables:
    /// the cents sent, one cent sent per cent wanted over the gain. A table ignores the gain and
    /// moves to the middle of the level nearest the move.
    #[test]
    fn under_the_curve_the_gain_works_on_the_cents_sent() {
        let law = PotLaw::Curve;
        assert_eq!(law.gain_basis(0, 12.5), 12.5);
        assert!((law.moved(0, 10.0, -4.1, Some(0.82)).knob - (10.0 - 4.1 / 0.82)).abs() < 1e-6);
        assert!((law.moved(0, 10.0, -4.1, None).knob - 5.9).abs() < 1e-9);
        assert_eq!(law.moved(0, 95.0, 10.0, None).range, Range::Clamped);
        let table = table_law(Levels::staircase(300, 700, 4.88, 0.0));
        let m = table.moved(0, 10.0, -4.1, Some(0.82)).knob;
        let want = table.sounds(0, 10.0).value - 4.1;
        assert!((table.sounds(0, m).value - want).abs() <= LEVEL_CENTS_MEASURED / 2.0 + 1e-9, "the level nearest: {m}");
        assert!(!table.applies_pot_gain());
        assert_eq!(table.moved(0, 10.0, -4.1, None).knob, m);
    }

    /// Every source file of the workspace, as (path, text), tests and integration tests included.
    fn workspace_sources() -> Vec<(String, String)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut out = Vec::new();
        let mut dirs = vec![root.join("crates")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                if path.is_dir() {
                    if name != "target" && name != "fixtures" && name != "snapshots" {
                        dirs.push(path);
                    }
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let shown = path.strip_prefix(&root).unwrap_or(&path).display().to_string();
                    out.push((shown, std::fs::read_to_string(&path).unwrap()));
                }
            }
        }
        assert!(out.len() >= 60, "the workspace's sources were found: {}", out.len());
        out
    }

    /// A line of code that reads the pot law itself rather than through [`InUse::for_panel`].
    fn reads_the_law_itself(line: &str) -> bool {
        let code = line.split("//").next().unwrap_or_default();
        code.contains("TEMPERAMENT_POT.") || code.contains("pot_for_sounding")
    }

    /// Every caller of the pot law goes through [`InUse::for_panel`]: no file but this one and the curve's
    /// own (which defines it and tests its points) reads `TEMPERAMENT_POT` or the old
    /// `pot_for_sounding`. Before the table, scala, session_tools and the tests that stand in for
    /// the synth read the curve directly, so a table would have planned some pots and not others.
    #[test]
    fn every_pot_law_caller_goes_through_one_function() {
        let mut found = Vec::new();
        for (path, text) in workspace_sources() {
            if path.ends_with("pot_law.rs") || path.ends_with("curves.rs") {
                continue;
            }
            for (i, line) in text.lines().enumerate() {
                if reads_the_law_itself(line) {
                    found.push(format!("{path}:{}: {}", i + 1, line.trim()));
                }
            }
        }
        assert!(found.is_empty(), "read the pot law through pot_law::for_panel():\n{}", found.join("\n"));
        assert!(reads_the_law_itself("        crate::curves::TEMPERAMENT_POT.forward(f64::from(cents)).value"), "the check sees the old scala::law");
        assert!(reads_the_law_itself("let s = crate::curves::pot_for_sounding(x);"));
        assert!(!reads_the_law_itself("/// read through the shared law (`curves::TEMPERAMENT_POT`)."));
        assert!(!reads_the_law_itself("    for c in [&curves::MG2_RATE, &curves::TEMPERAMENT_POT] {"), "listing the curve is not reading it");
    }
}
