//! What the synth does, as measured on one PS-3300 on 2026-12-29 and 2026-12-30.
//!
//! The figures were read from that instrument's own return with a panel's mixer volume at 40. A
//! second unit, or this one after service, will differ: measure again and load the new tables
//! with [`Laws::from_dir`] before trusting a plan on it.
//!
//! The six tables are the files of `scripts/measure/planned_speech/data`, read as they are. In
//! their names P1, P2 and P3 are LEFT, CENTER and RIGHT.

use std::fmt;
use std::path::Path;
use std::sync::OnceLock;

use crate::json::{self, Value};
use crate::npy::Npz;

pub const LEFT: u8 = 1;
pub const CENTER: u8 = 2;
pub const RIGHT: u8 = 3;
pub const PANELS: [u8; 3] = [LEFT, CENTER, RIGHT];

/// Every level in the tables was measured with the panel's mixer volume at this control value.
pub const REF_CC: f64 = 40.0;
/// LEFT at the player's RESONANCE INT with its bands parked at the top, against CENTER at INT 0.
pub const LEFT_DRY_DB: f64 = -8.9;
/// Bands of the grid noise is read on: sixth octaves from 250 Hz to 11.3 kHz.
pub const BANDS: usize = 34;

/// Dry path and summed band gain at RESONANCE INT 1.0, against the same panel at INT 0.
const CENTER_GAINS: (f64, f64) = (0.146, -1.987);
const RIGHT_GAINS: (f64, f64) = (0.123, -2.007);
/// The curvature CENTER's band centres take from LEFT's law.
const CENTER_CURVE: f64 = -0.029968;

/// The mixer volume law, (control value, dB against value 100), checked on CENTER within 0.5 dB.
pub const VOLUME: [(f64, f64); 20] = [
    (0.0, -70.0),
    (4.0, -60.0),
    (8.0, -50.0),
    (12.0, -43.9),
    (16.0, -38.9),
    (20.0, -34.1),
    (24.0, -29.7),
    (28.0, -25.7),
    (32.0, -22.2),
    (36.0, -19.0),
    (40.0, -16.2),
    (44.0, -13.7),
    (50.0, -10.6),
    (56.0, -8.0),
    (64.0, -5.3),
    (70.0, -3.8),
    (80.0, -2.0),
    (90.0, -0.8),
    (100.0, 0.0),
    (127.0, 0.0),
];

/// The low-pass: attenuation in dB against the open filter, by frequency over the -6 dB corner.
pub(crate) const LOWPASS_RATIO: [f64; 20] =
    [0.1, 0.5, 0.6, 0.72, 0.84, 0.96, 1.0, 1.09, 1.21, 1.33, 1.45, 1.57, 1.69, 1.93, 2.17, 2.41, 2.65, 2.9, 4.0, 8.0];
pub(crate) const LOWPASS_DB: [f64; 20] = [
    0.0, 0.5, 0.5, -1.0, -3.0, -5.0, -6.0, -8.0, -11.0, -15.0, -19.0, -22.0, -23.0, -24.0, -26.0, -32.0, -40.0, -42.0,
    -44.0, -48.0,
];

/// The keys whose low-pass corners were measured.
pub const CORNER_KEYS: [f64; 3] = [48.0, 60.0, 72.0];
/// The CUTOFF knob positions a plan stays between.
pub const CUTOFF_RANGE: [f64; 2] = [0.05, 0.75];

/// How the file sets RIGHT up for one kind of key-cluster noise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseKind {
    pub name: &'static str,
    pub keys: &'static [u8],
    pub sg_waveform: &'static str,
    pub scale: &'static str,
    pub sg_mod_mg1: f64,
}

/// RIGHT's noise kinds. The three-key clusters were not recorded themselves: their levels in
/// right-noise.npz are twelve-key recordings less 6 dB.
pub const NOISE_KINDS: [NoiseKind; 6] = [
    NoiseKind { name: "hi3_saw4", keys: &[85, 89, 93], sg_waveform: "sawtooth", scale: "ft4", sg_mod_mg1: 1.0 },
    NoiseKind { name: "hi3_pulse4", keys: &[85, 89, 93], sg_waveform: "pulse", scale: "ft4", sg_mod_mg1: 0.25 },
    NoiseKind { name: "hi3_saw2", keys: &[85, 89, 93], sg_waveform: "sawtooth", scale: "ft2", sg_mod_mg1: 0.25 },
    NoiseKind { name: "mid3_saw4", keys: &[73, 77, 81], sg_waveform: "sawtooth", scale: "ft4", sg_mod_mg1: 0.25 },
    NoiseKind { name: "lo3_saw4", keys: &[61, 65, 69], sg_waveform: "sawtooth", scale: "ft4", sg_mod_mg1: 0.25 },
    NoiseKind { name: "one_saw4", keys: &[90], sg_waveform: "sawtooth", scale: "ft4", sg_mod_mg1: 1.0 },
];

/// The setup of the noise kind of this name.
pub fn noise_kind(name: &str) -> Option<&'static NoiseKind> {
    NOISE_KINDS.iter().find(|kind| kind.name == name)
}

/// Why the tables could not be read.
#[derive(Debug)]
pub struct Error {
    pub file: String,
    pub what: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file, self.what)
    }
}

impl std::error::Error for Error {}

fn bad(file: &str, what: impl fmt::Display) -> Error {
    Error { file: file.to_string(), what: what.to_string() }
}

/// numpy's `interp`: the line through the points on either side of `x`, the end values outside.
pub fn interp(x: f64, xp: &[f64], fp: &[f64]) -> f64 {
    let last = xp.len() - 1;
    if x.is_nan() {
        return x;
    }
    if x < xp[0] {
        return fp[0];
    }
    if x >= xp[last] {
        return fp[last];
    }
    // The last point at or under x.
    let j = xp.partition_point(|&point| point <= x) - 1;
    if xp[j] == x {
        return fp[j];
    }
    let slope = (fp[j + 1] - fp[j]) / (xp[j + 1] - xp[j]);
    slope * (x - xp[j]) + fp[j]
}

/// Where a rising law reaches `target`, by 30 halvings between `low` and `high`.
pub fn bisect(law: impl Fn(f64) -> f64, target: f64, mut low: f64, mut high: f64) -> f64 {
    for _ in 0..30 {
        let mid = (low + high) / 2.0;
        if law(mid) < target {
            low = mid;
        } else {
            high = mid;
        }
    }
    (low + high) / 2.0
}

/// CENTER's or RIGHT's three resonators at RESONANCE INT 1.0.
///
/// `poly` holds, per band, the coefficients of log10 of the band centre in Hz as a quadratic in
/// the knob. `dry` and `wet` are linear gains against the same panel at INT 0.
#[derive(Clone, Debug, PartialEq)]
pub struct Bank {
    pub poly: [[f64; 3]; 3],
    pub dry: f64,
    pub wet: f64,
}

impl Bank {
    /// Centre of one band, Hz, at this knob position (0 to 1).
    pub fn hz(&self, band: usize, knob: f64) -> f64 {
        let [c0, c1, c2] = self.poly[band];
        10f64.powf(c0 + c1 * knob + c2 * knob * knob)
    }

    /// Knob position that puts one band's centre at `hz`.
    pub fn knob(&self, band: usize, hz: f64) -> f64 {
        bisect(|knob| self.hz(band, knob), hz, 0.0, 1.0)
    }
}

/// LEFT's resonators at the RESONANCE INT the player keeps: one curve for all three bands, the
/// gain of a band against the dry path, and Q as `q0 + q1 * log2(centre / 500 Hz)`.
#[derive(Clone, Debug, PartialEq)]
pub struct LeftBank {
    pub poly: [f64; 3],
    pub ratio: f64,
    pub q0: f64,
    pub q1: f64,
}

impl LeftBank {
    /// Centre of a LEFT band, Hz, at this knob position.
    pub fn hz(&self, knob: f64) -> f64 {
        let [c0, c1, c2] = self.poly;
        10f64.powf(c0 + c1 * knob + c2 * knob * knob)
    }

    /// Knob position that puts a LEFT band's centre at `hz`.
    pub fn knob(&self, hz: f64) -> f64 {
        bisect(|knob| self.hz(knob), hz, 0.0, 1.0)
    }

    /// Q of a band centred at `hz`.
    pub fn q(&self, hz: f64) -> f64 {
        (self.q0 + self.q1 * (hz / 500.0).log2()).clamp(2.5, 8.0)
    }
}

/// Measured CUTOFF knob positions and log2 of the corner there, for one panel and held key.
#[derive(Clone, Debug, Default, PartialEq)]
struct CornerTable {
    knobs: Vec<f64>,
    log2_hz: Vec<f64>,
}

/// The measured tables, ready to ask.
#[derive(Clone, Debug)]
pub struct Laws {
    pub center_bank: Bank,
    pub right_bank: Bank,
    pub left_bank: LeftBank,
    /// CENTER at RESONANCE INT 0 with its low-pass open, as a sawtooth key's harmonics show it:
    /// log of each harmonic's frequency, and its level with the sawtooth's own 1/h slope taken
    /// out, smoothed over five harmonics (dBFS at mixer value 40).
    pub saw_log_hz: Vec<f64>,
    pub saw_path_db: Vec<f64>,
    /// Band levels of each noise kind RIGHT makes at RESONANCE INT 0, dBFS at mixer value 40, in
    /// the file's order. The fit tries them in that order and keeps the first of equals, so the
    /// order is part of the result.
    pub noise_sources: Vec<(String, Vec<f64>)>,
    /// Band levels of CENTER keys 50, 55 and 62 under noise on their pitch at full depth.
    center_noise: [Vec<f64>; 3],
    /// Corners of LEFT's and CENTER's low-pass on keys 48, 60 and 72.
    corners: [[CornerTable; 3]; 2],
    /// dB a key on a panel reads over what these laws say. Nothing has been measured, so the
    /// built-in tables have none and every correction is 0 dB.
    key_gain: Vec<(u8, i64, f64)>,
}

/// The six files of one measurement, as bytes or text.
pub struct Tables<'a> {
    pub resonator_bands: &'a str,
    pub left_bank: &'a str,
    pub lowpass_corners: &'a str,
    pub sawtooth_spectra: &'a [u8],
    pub center_noise: &'a [u8],
    pub right_noise: &'a [u8],
    /// `keygain.json`, where a measurement has one.
    pub key_gain: Option<&'a str>,
}

fn number(value: &Value, file: &str, what: &str) -> Result<f64, Error> {
    value.as_f64().ok_or_else(|| bad(file, format!("{what} is not a number")))
}

fn numbers(value: &Value, file: &str, what: &str) -> Result<Vec<f64>, Error> {
    value
        .as_list()
        .ok_or_else(|| bad(file, format!("{what} is not a list")))?
        .iter()
        .map(|item| number(item, file, what))
        .collect()
}

fn three(values: Vec<f64>, file: &str, what: &str) -> Result<[f64; 3], Error> {
    <[f64; 3]>::try_from(values).map_err(|_| bad(file, format!("{what} does not hold three numbers")))
}

/// The line through points by least squares, as (offset, slope).
fn line_fit(x: &[f64], y: &[f64]) -> (f64, f64) {
    let n = x.len() as f64;
    let mean_x = x.iter().sum::<f64>() / n;
    let mean_y = y.iter().sum::<f64>() / n;
    let over: f64 = x.iter().zip(y).map(|(a, b)| (a - mean_x) * (b - mean_y)).sum();
    let under: f64 = x.iter().map(|a| (a - mean_x) * (a - mean_x)).sum();
    let slope = over / under;
    (mean_y - slope * mean_x, slope)
}

impl Laws {
    /// The tables this crate was built with: the files of `scripts/measure/planned_speech/data`.
    pub fn measured() -> &'static Laws {
        static LAWS: OnceLock<Laws> = OnceLock::new();
        LAWS.get_or_init(|| {
            macro_rules! table {
                ($name:literal) => {
                    concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/measure/planned_speech/data/", $name)
                };
            }
            let tables = Tables {
                resonator_bands: include_str!(table!("resonator-bands.json")),
                left_bank: include_str!(table!("left-bank.json")),
                lowpass_corners: include_str!(table!("lowpass-corners.json")),
                sawtooth_spectra: include_bytes!(table!("sawtooth-spectra.npz")),
                center_noise: include_bytes!(table!("center-noise.npz")),
                right_noise: include_bytes!(table!("right-noise.npz")),
                key_gain: None,
            };
            // A test reads these same bytes, so a table that does not parse fails the build's tests.
            Laws::from_tables(&tables).expect("the built-in tables parse")
        })
    }

    /// Tables measured on another unit, from a folder with the same six file names.
    pub fn from_dir(dir: &Path) -> Result<Laws, Error> {
        let text = |name: &str| std::fs::read_to_string(dir.join(name)).map_err(|error| bad(name, error));
        let bytes = |name: &str| std::fs::read(dir.join(name)).map_err(|error| bad(name, error));
        let (bands, left, corners) = (text("resonator-bands.json")?, text("left-bank.json")?, text("lowpass-corners.json")?);
        let (saw, center, right) = (bytes("sawtooth-spectra.npz")?, bytes("center-noise.npz")?, bytes("right-noise.npz")?);
        let key_gain = std::fs::read_to_string(dir.join("keygain.json")).ok();
        Laws::from_tables(&Tables {
            resonator_bands: &bands,
            left_bank: &left,
            lowpass_corners: &corners,
            sawtooth_spectra: &saw,
            center_noise: &center,
            right_noise: &right,
            key_gain: key_gain.as_deref(),
        })
    }

    pub fn from_tables(tables: &Tables<'_>) -> Result<Laws, Error> {
        let json = |text: &str, file: &str| json::parse(text).map_err(|error| bad(file, error));
        let npz = |bytes: &[u8], file: &str| Npz::parse(bytes).map_err(|error| bad(file, error));

        let file = "resonator-bands.json";
        let bands = json(tables.resonator_bands, file)?;
        let mut center_poly = [[0.0; 3]; 3];
        let mut right_poly = [[0.0; 3]; 3];
        for band in 0..3 {
            let name = (band + 1).to_string();
            let measured = &bands["P2"]["bands"][name.as_str()];
            // CENTER takes LEFT's curvature, which fits its four measured points within 4 cents,
            // and a line fitted through what is left.
            let knobs = numbers(&measured["knob"], file, "P2 knob")?;
            let hz = numbers(&measured["hz"], file, "P2 hz")?;
            if knobs.len() < 2 || knobs.len() != hz.len() {
                return Err(bad(file, "P2 needs two or more knob positions, each with its centre"));
            }
            let straightened: Vec<f64> =
                knobs.iter().zip(&hz).map(|(knob, hz)| hz.log10() - CENTER_CURVE * knob * knob).collect();
            let (offset, slope) = line_fit(&knobs, &straightened);
            center_poly[band] = [offset, slope, CENTER_CURVE];
            let poly = numbers(&bands["P3"]["bands"][name.as_str()]["poly_log10hz"], file, "P3 poly_log10hz")?;
            right_poly[band] = three(poly, file, "P3 poly_log10hz")?;
        }

        let file = "left-bank.json";
        let left = json(tables.left_bank, file)?;
        let left_bank = LeftBank {
            poly: three(numbers(&left["poly"], file, "poly")?, file, "poly")?,
            ratio: number(&left["ratio"], file, "ratio")?,
            q0: number(&left["q0"], file, "q0")?,
            q1: number(&left["q1"], file, "q1")?,
        };

        let file = "lowpass-corners.json";
        let measured = json(tables.lowpass_corners, file)?;
        let mut corners: [[CornerTable; 3]; 2] = Default::default();
        for (panel_at, panel) in [LEFT, CENTER].into_iter().enumerate() {
            for (key_at, key) in CORNER_KEYS.iter().enumerate() {
                let name = format!("P{panel} key {key}");
                let rows = measured[name.as_str()].as_list().ok_or_else(|| bad(file, format!("no rows for {name}")))?;
                let table = &mut corners[panel_at][key_at];
                for row in rows {
                    // A knob position where no corner could be read is left out.
                    let Some(f6) = row["f6"].as_f64().filter(|&f6| f6 != 0.0) else { continue };
                    table.knobs.push(number(&row["cutoff"], file, "cutoff")?);
                    table.log2_hz.push(f6.log2());
                }
                if table.knobs.len() < 2 {
                    return Err(bad(file, format!("{name} has fewer than two corners")));
                }
            }
        }

        let file = "sawtooth-spectra.npz";
        let saw = npz(tables.sawtooth_spectra, file)?;
        let hz = &saw.get("P2 INT 0/f").map_err(|error| bad(file, error))?.data;
        let db = &saw.get("P2 INT 0/db").map_err(|error| bad(file, error))?.data;
        if hz.is_empty() || hz.len() != db.len() {
            return Err(bad(file, "P2 INT 0 needs a level for each harmonic"));
        }
        let path_db: Vec<f64> = db.iter().enumerate().map(|(i, db)| db + 20.0 * ((i + 1) as f64).log10()).collect();
        let last = path_db.len() - 1;
        let padded = |i: usize| path_db[i.saturating_sub(2).min(last)];
        // A box of five harmonics with the ends held, each harmonic weighing a fifth.
        let saw_path_db = (0..path_db.len()).map(|i| (0..5).map(|k| padded(i + k) * 0.2).sum()).collect();
        let saw_log_hz = hz.iter().map(|hz| hz.ln()).collect();

        let file = "right-noise.npz";
        let right = npz(tables.right_noise, file)?;
        let noise_sources: Vec<(String, Vec<f64>)> = right
            .iter()
            .filter(|(name, _)| *name != "grid")
            .map(|(name, levels)| (name.to_string(), levels.data.clone()))
            .collect();
        for (name, levels) in &noise_sources {
            if levels.len() != BANDS {
                return Err(bad(file, format!("{name} does not hold {BANDS} band levels")));
            }
            if noise_kind(name).is_none() {
                return Err(bad(file, format!("{name} is a noise kind with no setup")));
            }
        }

        let file = "center-noise.npz";
        let center = npz(tables.center_noise, file)?;
        let mut center_noise: [Vec<f64>; 3] = Default::default();
        for (slot, key) in center_noise.iter_mut().zip([50, 55, 62]) {
            let name = format!("C_noise_keys_{key}_depth_1.0");
            *slot = center.get(&name).map_err(|error| bad(file, error))?.data.clone();
            if slot.len() != BANDS {
                return Err(bad(file, format!("{name} does not hold {BANDS} band levels")));
            }
        }

        let mut key_gain = Vec::new();
        if let Some(text) = tables.key_gain {
            let file = "keygain.json";
            let table = json(text, file)?;
            for (panel, keys) in table.as_table().ok_or_else(|| bad(file, "not a table by panel"))? {
                let panel: u8 = panel.parse().map_err(|_| bad(file, format!("{panel} is not a panel number")))?;
                for (key, db) in keys.as_table().ok_or_else(|| bad(file, "not a table by key"))? {
                    let key: i64 = key.parse().map_err(|_| bad(file, format!("{key} is not a key number")))?;
                    key_gain.push((panel, key, number(db, file, "a correction")?));
                }
            }
        }

        Ok(Laws {
            center_bank: Bank { poly: center_poly, dry: CENTER_GAINS.0, wet: CENTER_GAINS.1 },
            right_bank: Bank { poly: right_poly, dry: RIGHT_GAINS.0, wet: RIGHT_GAINS.1 },
            left_bank,
            saw_log_hz,
            saw_path_db,
            noise_sources,
            center_noise,
            corners,
            key_gain,
        })
    }

    /// Band levels of one CENTER key under noise on its pitch at full depth: RESONANCE INT 0,
    /// low-pass open, dBFS at mixer value 40.
    ///
    /// Measured on keys 50, 55 and 62. Other keys are read off the line through those.
    pub fn center_noise_src(&self, key: f64) -> Vec<f64> {
        let [on_50, on_55, on_62] = &self.center_noise;
        let from_55 = key.clamp(46.0, 68.0) - 55.0;
        (0..BANDS).map(|band| on_55[band] + from_55 * (on_62[band] - on_50[band]) / 12.0).collect()
    }

    /// -6 dB corner in Hz of LEFT's or CENTER's low-pass at this knob on this held key, with KBD
    /// FILTER BALANCE at 0.
    ///
    /// Between measured knob positions the corner is interpolated in log2, past the ends it
    /// follows the end slope. Between the three measured keys it is interpolated, outside them it
    /// follows the slope from key 48 to key 72. Only LEFT and CENTER were measured: any other
    /// panel number reads CENTER's table.
    pub fn cutoff_f6(&self, panel: u8, knob: f64, key: f64) -> f64 {
        let tables = &self.corners[usize::from(panel != LEFT)];
        let mut log_corner = [0.0; 3];
        for (slot, table) in log_corner.iter_mut().zip(tables) {
            let (knobs, log_hz) = (&table.knobs, &table.log2_hz);
            let last = knobs.len() - 1;
            *slot = interp(knob, knobs, log_hz);
            if knob < knobs[0] {
                let slope = (log_hz[1] - log_hz[0]) / (knobs[1] - knobs[0]);
                *slot = log_hz[0] + slope * (knob - knobs[0]);
            }
            if knob > knobs[last] {
                let slope = (log_hz[last] - log_hz[last - 1]) / (knobs[last] - knobs[last - 1]);
                *slot = log_hz[last] + slope * (knob - knobs[last]);
            }
        }
        if (48.0..=72.0).contains(&key) {
            return 2f64.powf(interp(key, &CORNER_KEYS, &log_corner));
        }
        2f64.powf(log_corner[1] + (log_corner[2] - log_corner[0]) / 24.0 * (key - 60.0))
    }

    /// CUTOFF knob position inside [`CUTOFF_RANGE`] that puts the corner at `f6` Hz on this held key.
    pub fn cutoff_knob(&self, panel: u8, f6: f64, key: f64) -> f64 {
        let [low, high] = CUTOFF_RANGE;
        bisect(|knob| self.cutoff_f6(panel, knob, key), f6, low, high)
    }

    /// What was measured of LEFT's or CENTER's low-pass on each of [`CORNER_KEYS`]: the CUTOFF
    /// knob positions and log2 of the corner there, Hz. Any other panel number reads CENTER's.
    pub fn corner_points(&self, panel: u8) -> [Vec<(f64, f64)>; 3] {
        let tables = &self.corners[usize::from(panel != LEFT)];
        std::array::from_fn(|at| tables[at].knobs.iter().copied().zip(tables[at].log2_hz.iter().copied()).collect())
    }

    /// dB a key on a panel reads over what these laws say.
    pub fn key_gain(&self, panel: u8, key: i64) -> f64 {
        self.key_gain.iter().find(|row| row.0 == panel && row.1 == key).map_or(0.0, |row| row.2)
    }

    /// Whether any key correction was measured.
    pub fn has_key_gain(&self) -> bool {
        !self.key_gain.is_empty()
    }
}

/// Level of a mixer volume control value, dB against value 100.
pub fn vol_db(cc: f64) -> f64 {
    let (values, levels) = volume_columns();
    interp(cc, values, levels)
}

/// Smallest control value whose level is at least `db` (dB against value 100); never over 100.
pub fn vol_cc(db: f64) -> f64 {
    let (values, levels) = volume_columns();
    interp(db.min(0.0), &levels[..19], &values[..19])
}

fn volume_columns() -> &'static ([f64; 20], [f64; 20]) {
    static COLUMNS: OnceLock<([f64; 20], [f64; 20])> = OnceLock::new();
    COLUMNS.get_or_init(|| (VOLUME.map(|row| row.0), VOLUME.map(|row| row.1)))
}

fn lowpass_log_ratio() -> &'static [f64; 20] {
    static LOG_RATIO: OnceLock<[f64; 20]> = OnceLock::new();
    LOG_RATIO.get_or_init(|| LOWPASS_RATIO.map(f64::ln))
}

/// Attenuation of the low-pass at `hz` when its -6 dB corner is at `f6` Hz, dB.
pub fn lp_db(hz: f64, f6: f64) -> f64 {
    interp((hz / f6).ln(), lowpass_log_ratio(), &LOWPASS_DB)
}

/// Centres of the grid bands, Hz.
pub fn grid() -> &'static [f64; BANDS] {
    static GRID: OnceLock<[f64; BANDS]> = OnceLock::new();
    GRID.get_or_init(|| std::array::from_fn(|k| 250.0 * 2f64.powf(k as f64 / 6.0)))
}

/// Edges of the grid bands, Hz: band `k` runs from `edges()[k]` up to `edges()[k + 1]`.
pub fn edges() -> &'static [f64; BANDS + 1] {
    static EDGES: OnceLock<[f64; BANDS + 1]> = OnceLock::new();
    EDGES.get_or_init(|| std::array::from_fn(|k| grid()[0] * 2f64.powf((k as f64 - 0.5) / 6.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interp_follows_numpy() {
        let (xp, fp) = ([0.0, 1.0, 3.0], [10.0, 20.0, 0.0]);
        assert_eq!(interp(-1.0, &xp, &fp), 10.0);
        assert_eq!(interp(0.0, &xp, &fp), 10.0);
        assert_eq!(interp(0.5, &xp, &fp), 15.0);
        assert_eq!(interp(1.0, &xp, &fp), 20.0);
        assert_eq!(interp(2.0, &xp, &fp), 10.0);
        assert_eq!(interp(3.0, &xp, &fp), 0.0);
        assert_eq!(interp(9.0, &xp, &fp), 0.0);
        assert!(interp(f64::NAN, &xp, &fp).is_nan());
    }

    #[test]
    fn bisect_finds_where_a_rising_law_reaches_its_target() {
        let found = bisect(|x| x * x, 0.25, 0.0, 1.0);
        assert!((found - 0.5).abs() < 1e-9);
    }

    #[test]
    fn the_built_in_tables_parse_and_hold_what_was_measured() {
        let laws = Laws::measured();
        // left-bank.json, read 2026-12-30.
        assert_eq!(laws.left_bank.ratio, -3.904697533428863);
        assert_eq!(laws.left_bank.poly, [1.8132392391149506, 2.107486271376999, 0.13634765974284865]);
        // P2 INT 0 has 138 harmonics.
        assert_eq!((laws.saw_log_hz.len(), laws.saw_path_db.len()), (138, 138));
        let names: Vec<&str> = laws.noise_sources.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["hi3_saw4", "hi3_pulse4", "hi3_saw2", "mid3_saw4", "lo3_saw4", "one_saw4"]);
        assert_eq!(laws.center_bank.poly[0][2], CENTER_CURVE);
        assert!(!laws.has_key_gain());
        assert_eq!(laws.key_gain(CENTER, 60), 0.0);
    }

    #[test]
    fn a_band_knob_and_its_centre_are_each_other_s_inverse() {
        let laws = Laws::measured();
        for band in 0..3 {
            let knob = laws.center_bank.knob(band, 1500.0);
            assert!((laws.center_bank.hz(band, knob) - 1500.0).abs() < 1e-3);
            let knob = laws.right_bank.knob(band, 4000.0);
            assert!((laws.right_bank.hz(band, knob) - 4000.0).abs() < 1e-2);
        }
        let knob = laws.left_bank.knob(700.0);
        assert!((laws.left_bank.hz(knob) - 700.0).abs() < 1e-3);
        // CENTER's first band at its measured knob 0.55 reads its measured 1039.5 Hz within 4 cents.
        let cents = 1200.0 * (laws.center_bank.hz(0, 0.55) / 1039.5372515064664).log2();
        assert!(cents.abs() < 4.0, "{cents} cents");
    }

    #[test]
    fn the_volume_law_reads_its_table_both_ways() {
        assert_eq!(vol_db(40.0), -16.2);
        assert_eq!(vol_db(42.0), -14.95);
        assert_eq!(vol_cc(-16.2), 40.0);
        assert_eq!(vol_cc(5.0), 100.0);
        assert_eq!(vol_cc(-200.0), 0.0);
    }

    #[test]
    fn the_low_pass_reads_six_decibels_down_at_its_corner() {
        assert_eq!(lp_db(1000.0, 1000.0), -6.0);
        assert_eq!(lp_db(10.0, 1000.0), 0.0);
        assert_eq!(lp_db(1.0e5, 1000.0), -48.0);
        let laws = Laws::measured();
        // A corner asked for comes back from the knob that was found for it.
        for (panel, key) in [(LEFT, 48.0), (CENTER, 60.0), (CENTER, 66.0), (LEFT, 80.0)] {
            let knob = laws.cutoff_knob(panel, 900.0, key);
            assert!((laws.cutoff_f6(panel, knob, key) - 900.0).abs() < 1e-3, "panel {panel} key {key}");
        }
    }

    #[test]
    fn the_grid_runs_in_sixth_octaves_from_250_hz() {
        assert_eq!(grid()[0], 250.0);
        assert!((grid()[6] - 500.0).abs() < 1e-9);
        assert!((edges()[1] / edges()[0] - 2f64.powf(1.0 / 6.0)).abs() < 1e-12);
        assert!(edges()[0] < grid()[0] && grid()[0] < edges()[1]);
    }

    #[test]
    fn center_noise_reads_off_the_line_through_three_keys() {
        let laws = Laws::measured();
        let (low, at, high) = (laws.center_noise_src(50.0), laws.center_noise_src(55.0), laws.center_noise_src(62.0));
        assert_eq!(at, laws.center_noise[1]);
        // 12 semitones along the line is the measured difference between keys 62 and 50.
        for band in 0..BANDS {
            let along = (high[band] - low[band]) - (laws.center_noise[2][band] - laws.center_noise[0][band]);
            assert!(along.abs() < 1e-9);
        }
        assert_eq!(laws.center_noise_src(20.0), laws.center_noise_src(46.0));
    }
}
