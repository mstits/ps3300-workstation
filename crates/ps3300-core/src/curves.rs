//! Knob values to physical units and back, from what this unit measured
//! (`reference/measured-response.md`, 2026-12-08 and 2026-12-09).
//!
//! Each curve passes through its measured points. Between them it
//! interpolates, in log10 of the value for frequencies, rates and times and
//! linearly for cents. Past the last point at either end it extends the end
//! segment and marks the answer `extrapolated`. An inverse that would need a
//! knob past the end of its travel stops there and is marked `clamped`.
//!
//! Every curve is monotone, so each value has one knob setting.
//!
//! Every curve carries its provenance ([`Provenance`]), one entry per batch of points: the day,
//! the keys played, the footage, the panels that sounded, the minutes since power-on, the takes
//! behind each point and the residual. A field that was not written down when the points were
//! taken is `None`, and stays so until the points are measured again: none of the 2026-12-08 and
//! 2026-12-09 batches recorded the minutes on, and none recorded a residual.
//!
//! The cutoff follows the key, not the footage: A3 (57) at 16', C4 (60) at 4' and B5 (83) at 8'
//! read 1083, 1300 and 3890 Hz at knob 0.3. B5 sits 26 keys over A3 and 38 semitones over it in
//! sounding pitch; 85% tracking over the 26 keys gives 3882 Hz, over the 38 semitones 7.0 kHz. So
//! a cutoff in Hz is read on a key ([`cutoff_on_key`]): the three tables measured on those keys,
//! read between them by key, and past them with the 85% tracking measured from A3 to A5. [`CUTOFF`]
//! alone is the law on key 57, and 1.84 octaves low on B5 at 0.3. Every table was measured at KBD
//! FILTER BALANCE 0; at any other balance a reading is past the measurements.

use std::sync::OnceLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codec::{Codec, bipolar_to_cc, cc_to_bipolar, cc_to_unit, unit_to_cc};
use crate::semantic::{PanelParams, PartialPanelParams, PartialSemanticPatch};

/// How a curve's value relates to its measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Range {
    /// Between two measured points.
    Measured,
    /// Outside the measured points, read from the end segment extended.
    Extrapolated,
    /// Asked for more than the knob reaches; the knob stops at its end.
    Clamped,
}

/// How values are interpolated between points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Interp {
    /// Straight lines in the value itself.
    Linear,
    /// Straight lines in log10 of the value.
    Log,
}

/// What a curve does below its first measured point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Below {
    /// Extend the first segment.
    Extend,
    /// Stay at the first point's value: lower knob settings were measured to
    /// give the same, down to `measured_from`. Below that the held value is
    /// read on, not measured, and is flagged extrapolated.
    Hold { measured_from: f64 },
}

/// The measured shape of a curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// Measured (knob, value) points, knob ascending and value strictly ascending.
    Table(&'static [(f64, f64)]),
    /// value = 10^(a + b * knob), fitted over the knob range `measured`.
    Exp10 { a: f64, b: f64, measured: (f64, f64) },
}

/// Where one batch of a curve's points came from. `None`, or an empty `keys`, is a field that was
/// not written down when the points were taken.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Provenance {
    /// The knob range the batch covers, in the curve's knob units.
    pub knobs: (f64, f64),
    /// The day it was measured, YYYY-MM-DD.
    pub date: &'static str,
    /// MIDI keys played.
    pub keys: &'static [u8],
    /// The panel's footage, e.g. "16'".
    pub footage: Option<&'static str>,
    /// The panels that sounded.
    pub panel: Option<&'static str>,
    /// Minutes since the synth was powered on.
    pub minutes_on: Option<f32>,
    /// Takes behind each point.
    pub n: Option<u32>,
    /// RMS distance of repeat readings, or of a fit's points, from the curve: cents for a curve
    /// read in log10, the curve's unit for one read linearly.
    pub residual: Option<f64>,
    /// The method, the script, and where the figures are written down.
    pub how: &'static str,
}

/// The knobs a curve's measurements cover.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Span {
    /// From the first point, or a measured hold under it, to the last point.
    Points,
    /// These knobs only, a narrower range than the points: a cutoff read on a key between the
    /// measured keys is measured where both keys' tables are.
    Knobs(f64, f64),
    /// Nothing was measured on this curve's key: every reading is extrapolated.
    Unmeasured,
}

/// One knob's measured law.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve {
    /// The semantic field the knob is, e.g. "cutoff".
    pub field: &'static str,
    /// Unit of the value, e.g. "Hz".
    pub unit: &'static str,
    /// What was measured and how.
    pub what: &'static str,
    /// Knob travel: 0 to 1, or -100 to 100 cents for a temperament pot.
    pub travel: (f64, f64),
    pub codec: Codec,
    pub interp: Interp,
    pub below: Below,
    pub shape: Shape,
    /// The knobs the measurements cover; `Span::Points` for every shipped table.
    pub span: Span,
    /// Where the points came from, batch by batch.
    pub provenance: &'static [Provenance],
}

/// A value read from a knob setting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub value: f64,
    pub range: Range,
}

/// The knob setting for a value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Setting {
    pub knob: f64,
    pub range: Range,
}

const EPS: f64 = 1e-9;

impl Curve {
    fn g_of(&self, v: f64) -> f64 {
        match self.interp {
            Interp::Linear => v,
            Interp::Log => v.log10(),
        }
    }

    fn value_at_g(&self, g: f64) -> f64 {
        match self.interp {
            Interp::Linear => g,
            Interp::Log => 10f64.powf(g),
        }
    }

    /// Measured points as (knob, g), where g is the value or its log10.
    fn points(&self) -> Vec<(f64, f64)> {
        (0..self.count()).map(|i| self.point(i)).collect()
    }

    fn count(&self) -> usize {
        match self.shape {
            Shape::Table(t) => t.len(),
            Shape::Exp10 { .. } => 2,
        }
    }

    /// Point `i` of [`Curve::points`], with no list made.
    fn point(&self, i: usize) -> (f64, f64) {
        match self.shape {
            Shape::Table(t) => (t[i].0, self.g_of(t[i].1)),
            Shape::Exp10 { a, b, measured } => {
                let k = if i == 0 { measured.0 } else { measured.1 };
                (k, a + b * k)
            }
        }
    }

    fn holds(&self) -> bool {
        matches!(self.below, Below::Hold { .. })
    }

    /// Knob range the measurements cover, a measured hold below the first
    /// point included. (NaN, NaN) for a curve on a key nothing was measured on.
    pub fn measured_knobs(&self) -> (f64, f64) {
        match self.span {
            Span::Knobs(low, high) => return (low, high),
            Span::Unmeasured => return (f64::NAN, f64::NAN),
            Span::Points => {}
        }
        let first = self.point(0).0;
        let low = match self.below {
            Below::Hold { measured_from } => measured_from.min(first),
            Below::Extend => first,
        };
        (low, self.point(self.count() - 1).0)
    }

    /// Whether `knob` lies among the measurements.
    fn is_measured(&self, knob: f64) -> bool {
        if self.span == Span::Unmeasured {
            return false;
        }
        let (low, high) = self.measured_knobs();
        knob >= low - EPS && knob <= high + EPS
    }

    /// The value at `knob`, which is first held to the knob's travel. Allocates nothing.
    pub fn forward(&self, knob: f64) -> Reading {
        let k = if knob.is_finite() { knob.clamp(self.travel.0, self.travel.1) } else { self.travel.0 };
        let first = self.point(0);
        let range = if self.is_measured(k) { Range::Measured } else { Range::Extrapolated };
        if k < first.0 && self.holds() {
            return Reading { value: self.value_at_g(first.1), range };
        }
        let last = self.count() - 2;
        let i = (0..last).find(|&i| k <= self.point(i + 1).0).unwrap_or(last);
        let ((k0, g0), (k1, g1)) = (self.point(i), self.point(i + 1));
        let g = g0 + (g1 - g0) * (k - k0) / (k1 - k0);
        Reading { value: self.value_at_g(g), range }
    }

    /// The knob setting that gives `value`.
    pub fn inverse(&self, value: f64) -> Setting {
        let p = self.points();
        let first = p[0];
        if !value.is_finite() || (self.interp == Interp::Log && value <= 0.0) {
            return Setting { knob: self.travel.0, range: Range::Clamped };
        }
        let g = self.g_of(value);
        if g < first.1 - EPS && self.holds() {
            return Setting { knob: first.0, range: Range::Clamped };
        }
        let i = p.windows(2).position(|w| g <= w[1].1).unwrap_or(p.len() - 2);
        let ((k0, g0), (k1, g1)) = (p[i], p[i + 1]);
        let k = k0 + (k1 - k0) * (g - g0) / (g1 - g0);
        if k < self.travel.0 - EPS {
            return Setting { knob: self.travel.0, range: Range::Clamped };
        }
        if k > self.travel.1 + EPS {
            return Setting { knob: self.travel.1, range: Range::Clamped };
        }
        let k = k.clamp(self.travel.0, self.travel.1);
        Setting { knob: k, range: if self.is_measured(k) { Range::Measured } else { Range::Extrapolated } }
    }

    /// `inverse`, flagged for the knob the synth will get: a measured answer whose 7-bit step
    /// lands past the measured points reads extrapolated. The knob itself is not rounded.
    pub fn inverse_on_grid(&self, value: f64) -> Setting {
        let setting = self.inverse(value);
        let (_, knob) = self.quantize(setting.knob);
        if setting.range == Range::Measured && self.forward(knob).range != Range::Measured {
            return Setting { range: Range::Extrapolated, ..setting };
        }
        setting
    }

    /// The 7-bit CC for `knob` and the knob value that CC stands for.
    pub fn quantize(&self, knob: f64) -> (u8, f64) {
        match self.codec {
            Codec::Bipolar(r) => {
                let cc = bipolar_to_cc(knob as f32, r);
                (cc, f64::from(cc_to_bipolar(cc, r)))
            }
            _ => {
                let cc = unit_to_cc(knob as f32);
                (cc, f64::from(cc_to_unit(cc)))
            }
        }
    }

    /// Size of one 7-bit step of the knob.
    pub fn step(&self) -> f64 {
        match self.codec {
            Codec::Bipolar(r) => f64::from(r) / 63.0,
            _ => 1.0 / 127.0,
        }
    }
}

/// How explore_region's recheck reads a take's cutoff: the -6 dB point of [`cutoff_point`], the
/// rule `scripts/measure/cal_filter.py` read the A3 table with and `cal_c4cut.py` the C4 table
/// with. Each script sets its own start and harmonic count, which the recheck takes per key. The
/// B5 table was read with `harm.py`'s harmonic reader; how its -6 dB point was taken (the open
/// take, the smoothing, the start) was not written down.
pub const CUTOFF_METHOD: &str = "a Hann-windowed spectrum of 32768 samples at 48 kHz from a set time after the key, each harmonic \
                                 against the same harmonic of an open take (CUTOFF 1.0), smoothed over three, the first under -6 dB; \
                                 one harmonic is the reading's resolution";

/// Whether a cutoff read at KBD FILTER BALANCE `balance` lies past the measurements: every cutoff
/// table was measured at balance 0.
pub fn balance_unmeasured(balance: f32) -> bool {
    balance != 0.0
}

const CUTOFF_A3_SOURCE: Provenance = Provenance {
    knobs: (0.0, 0.7),
    date: "2026-12-08",
    keys: &[57],
    footage: Some("16'"),
    panel: Some("LEFT alone (mixer channel 1 only)"),
    minutes_on: None,
    n: Some(1),
    residual: None,
    how: "cal_filter.py, sawtooth, PEAK 0, KBD FILTER BALANCE 0; one harmonic (54 Hz) is the resolution; \
          reference/measured-response.md, Filter",
};

const CUTOFF_C4_SOURCE: Provenance = Provenance {
    knobs: (0.3, 0.6),
    date: "2026-12-08",
    keys: &[60],
    footage: Some("4'"),
    panel: Some("LEFT alone (mixer channel 1 only)"),
    minutes_on: None,
    n: Some(1),
    residual: None,
    how: "cal_c4cut.py, sawtooth, PEAK 0, KBD FILTER BALANCE 0; one harmonic (258 Hz) is the resolution, and the \
          figures are written to two significant figures; reference/measured-response.md, Filter",
};

const CUTOFF_B5_SOURCE: Provenance = Provenance {
    knobs: (0.18, 0.5),
    date: "2026-12-08",
    keys: &[83],
    footage: Some("8'"),
    panel: None,
    minutes_on: None,
    n: None,
    residual: None,
    how: "harm.py, sawtooth; every reading is a whole harmonic of the 486 Hz note, so one harmonic is the resolution; \
          reference/measured-response.md, Trance Lead",
};

/// CUTOFF: -6 dB point of a sawtooth on the A3 key at 16' (54 Hz), KBD FILTER BALANCE 0. This is
/// the law on key 57 only; [`cutoff_on_key`] reads the cutoff on any key.
pub static CUTOFF: Curve = Curve {
    field: "cutoff",
    unit: "Hz",
    what: "-6 dB point of a sawtooth on the A3 key at 16' (54 Hz), KBD FILTER BALANCE 0; 0.8 and up is open. Higher \
           keys move it up (C4 at 4': 0.3 = 1.3 kHz; B5 at 8': 0.3 = 3.9 kHz)",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Extend,
    shape: Shape::Table(&[(0.0, 54.0), (0.1, 163.0), (0.2, 488.0), (0.3, 1083.0), (0.4, 2058.0), (0.5, 3737.0), (0.6, 5578.0), (0.7, 8612.0)]),
    span: Span::Points,
    provenance: &[CUTOFF_A3_SOURCE],
};

/// CUTOFF on the C4 key at 4' (`cal_c4cut.py`), the same reading as [`CUTOFF`].
pub static CUTOFF_C4: Curve = Curve {
    field: "cutoff",
    unit: "Hz",
    what: "-6 dB point of a sawtooth on the C4 key at 4' (258 Hz), KBD FILTER BALANCE 0",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Extend,
    shape: Shape::Table(&[(0.3, 1300.0), (0.4, 2300.0), (0.5, 4100.0), (0.6, 6400.0)]),
    span: Span::Points,
    provenance: &[CUTOFF_C4_SOURCE],
};

/// CUTOFF on the B5 key at 8' (sounding B4), from the Trance Lead's sweep.
pub static CUTOFF_B5: Curve = Curve {
    field: "cutoff",
    unit: "Hz",
    what: "-6 dB point of a sawtooth on the B5 key at 8' (486 Hz)",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Extend,
    shape: Shape::Table(&[
        (0.18, 1945.0),
        (0.21, 2431.0),
        (0.24, 2918.0),
        (0.27, 3404.0),
        (0.30, 3890.0),
        (0.35, 4863.0),
        (0.40, 6321.0),
        (0.45, 7294.0),
        (0.50, 8753.0),
    ]),
    span: Span::Points,
    provenance: &[CUTOFF_B5_SOURCE],
};

/// The cutoff tables, one per key measured, lowest key first.
pub static CUTOFF_TABLES: [&Curve; 3] = [&CUTOFF, &CUTOFF_C4, &CUTOFF_B5];

/// The key [`CUTOFF`] was measured on, and the key a cutoff in Hz is read on when a call names none.
pub const CUTOFF_KEY: u8 = 57;

/// Octaves the cutoff moves per octave of key past the measured keys: two octaves up from A3 moved
/// it 1.7 (`cal_filter.py` also plays A5 at 0.3, 0.6 and 1.0; reference/measured-response.md,
/// Filter). Between the measured keys the tables themselves are read, not this figure.
pub const CUTOFF_TRACKING: f64 = 0.85;

/// The key a cutoff table of [`CUTOFF_TABLES`] was measured on.
pub fn table_key(table: &Curve) -> u8 {
    table.provenance[0].keys[0]
}

/// A table's cutoff at `knob`, read on past its measured knobs with [`CUTOFF`]'s shape: the A3 law
/// is the one measured over the whole travel, so outside a table's knobs the cutoff is taken to
/// move as it does on A3.
fn table_on(table: &Curve, knob: f64) -> f64 {
    let (low, high) = table.measured_knobs();
    let a3 = |k: f64| CUTOFF.forward(k).value;
    if knob > high {
        table.forward(high).value * a3(knob) / a3(high)
    } else if knob < low {
        table.forward(low).value * a3(knob) / a3(low)
    } else {
        table.forward(knob).value
    }
}

/// The cutoff in Hz at `knob` on `key`: the table of a measured key, between two measured keys the
/// two tables read in log Hz in proportion to the key, and past the lowest or highest measured
/// key that table moved by [`CUTOFF_TRACKING`].
fn cutoff_hz_on_key(knob: f64, key: f64) -> f64 {
    let (first, last) = (CUTOFF_TABLES[0], CUTOFF_TABLES[CUTOFF_TABLES.len() - 1]);
    let tracked = |table: &Curve| table_on(table, knob) * 2f64.powf(CUTOFF_TRACKING * (key - f64::from(table_key(table))) / 12.0);
    if key <= f64::from(table_key(first)) {
        return tracked(first);
    }
    if key >= f64::from(table_key(last)) {
        return tracked(last);
    }
    let i = CUTOFF_TABLES.windows(2).position(|w| key < f64::from(table_key(w[1]))).unwrap_or(CUTOFF_TABLES.len() - 2);
    let (lo, hi) = (CUTOFF_TABLES[i], CUTOFF_TABLES[i + 1]);
    let t = (key - f64::from(table_key(lo))) / f64::from(table_key(hi) - table_key(lo));
    10f64.powf((1.0 - t) * table_on(lo, knob).log10() + t * table_on(hi, knob).log10())
}

/// The knobs measured on `key`: a table's own knobs on its key, the knobs both tables cover
/// between two measured keys, and none past the measured keys.
fn cutoff_span(key: u8) -> Span {
    let keys: Vec<u8> = CUTOFF_TABLES.iter().map(|t| table_key(t)).collect();
    if let Some(i) = keys.iter().position(|&k| k == key) {
        let (low, high) = CUTOFF_TABLES[i].measured_knobs();
        return Span::Knobs(low, high);
    }
    let Some(i) = keys.windows(2).position(|w| w[0] < key && key < w[1]) else { return Span::Unmeasured };
    let ((l0, h0), (l1, h1)) = (CUTOFF_TABLES[i].measured_knobs(), CUTOFF_TABLES[i + 1].measured_knobs());
    let (low, high) = (l0.max(l1), h0.min(h1));
    if low <= high { Span::Knobs(low, high) } else { Span::Unmeasured }
}

/// Every cutoff table's provenance, for the curves read on a key.
static CUTOFF_SOURCES: [Provenance; 3] = [CUTOFF_A3_SOURCE, CUTOFF_C4_SOURCE, CUTOFF_B5_SOURCE];

/// One curve per MIDI key, built once.
static CUTOFF_ON_KEYS: OnceLock<Vec<Curve>> = OnceLock::new();

/// The cutoff curve on `key` (0 to 127; a higher key reads as 127). Its table holds the cutoff at
/// every knob any table was measured at and at both ends of the travel; between those points each
/// table, and so the cutoff on any key, is a straight line in log Hz, so the curve gives exactly
/// what the tables give. On key 57 it is [`CUTOFF`]. It reads measured only where its key's
/// tables were measured.
pub fn cutoff_on_key(key: u8) -> &'static Curve {
    let curves = CUTOFF_ON_KEYS.get_or_init(|| {
        let mut knobs: Vec<f64> = vec![CUTOFF.travel.0, CUTOFF.travel.1];
        for t in CUTOFF_TABLES {
            if let Shape::Table(points) = t.shape {
                knobs.extend(points.iter().map(|p| p.0));
            }
        }
        knobs.sort_by(f64::total_cmp);
        knobs.dedup_by(|a, b| (*a - *b).abs() < EPS);
        (0..=127u8)
            .map(|key| {
                let points: Vec<(f64, f64)> = knobs.iter().map(|&k| (k, cutoff_hz_on_key(k, f64::from(key)))).collect();
                Curve {
                    field: "cutoff",
                    unit: "Hz",
                    what: "-6 dB point of a sawtooth on this key, KBD FILTER BALANCE 0: the tables measured on keys 57 (A3), 60 \
                           (C4) and 83 (B5), read between those keys by key in log Hz, and past them with 85% key tracking",
                    travel: CUTOFF.travel,
                    codec: Codec::Unit,
                    interp: Interp::Log,
                    below: Below::Extend,
                    shape: Shape::Table(Box::leak(points.into_boxed_slice())),
                    span: cutoff_span(key),
                    provenance: &CUTOFF_SOURCES,
                }
            })
            .collect()
    });
    &curves[usize::from(key.min(127))]
}

/// The -6 dB point the cutoff tables hold, read as `scripts/measure/cal_filter.py` reads it: each
/// harmonic of a take in dB against the same harmonic of an open take (CUTOFF 1.0), smoothed over
/// three neighbours with zero past either end (numpy's "same" convolution), and the first harmonic
/// whose smoothed level is under -6 dB. `open` and `take` are the linear magnitudes of harmonics 1,
/// 2, 3 and on; `f0` is the take's fundamental. Returns that harmonic's number and frequency, or
/// `None` when no harmonic read falls 6 dB.
pub fn cutoff_point(open: &[f64], take: &[f64], f0: f64) -> Option<(usize, f64)> {
    let m = open.len().min(take.len());
    let db: Vec<f64> = (0..m).map(|i| 20.0 * (take[i].max(1e-30) / open[i].max(1e-30)).log10()).collect();
    (0..m).find_map(|i| {
        let before = if i > 0 { db[i - 1] } else { 0.0 };
        let after = db.get(i + 1).copied().unwrap_or(0.0);
        ((before + db[i] + after) / 3.0 < -6.0).then(|| (i + 1, (i + 1) as f64 * f0))
    })
}

const RESO_SOURCE: Provenance = Provenance {
    knobs: (0.3, 1.0),
    date: "2026-12-09",
    keys: &[48],
    footage: Some("16'"),
    panel: Some("LEFT alone"),
    minutes_on: None,
    n: Some(1),
    residual: None,
    how: "spike_resonator.py (spike d): each band alone at a fixed intensity on a 32.7 Hz sawtooth, the band's peak at \
          knob 0.3 to 1.0 in steps of 0.1, fitted as f = 10^(a + b x); reference/measured-response.md, Phase 0 hardware spikes",
};

/// RESONATOR 1, 2 and 3: peak of each band alone (spike d, 2026-12-09), knob 0.3 to 1.0, Q about 4.
pub static RESO: [Curve; 3] = [
    Curve {
        field: "reso_1",
        unit: "Hz",
        what: "peak of band 1 alone, f = 10^(1.797 + 2.212 x), measured at knob 0.3 to 1.0, Q about 4",
        travel: (0.0, 1.0),
        codec: Codec::Unit,
        interp: Interp::Log,
        below: Below::Extend,
        shape: Shape::Exp10 { a: 1.797, b: 2.212, measured: (0.3, 1.0) },
        span: Span::Points,
        provenance: &[RESO_SOURCE],
    },
    Curve {
        field: "reso_2",
        unit: "Hz",
        what: "peak of band 2 alone, f = 10^(1.812 + 2.192 x), measured at knob 0.3 to 1.0, Q about 4",
        travel: (0.0, 1.0),
        codec: Codec::Unit,
        interp: Interp::Log,
        below: Below::Extend,
        shape: Shape::Exp10 { a: 1.812, b: 2.192, measured: (0.3, 1.0) },
        span: Span::Points,
        provenance: &[RESO_SOURCE],
    },
    Curve {
        field: "reso_3",
        unit: "Hz",
        what: "peak of band 3 alone, f = 10^(1.820 + 2.175 x), measured at knob 0.3 to 1.0, Q about 4",
        travel: (0.0, 1.0),
        codec: Codec::Unit,
        interp: Interp::Log,
        below: Below::Extend,
        shape: Shape::Exp10 { a: 1.820, b: 2.175, measured: (0.3, 1.0) },
        span: Span::Points,
        provenance: &[RESO_SOURCE],
    },
];

/// EM ATTACK: 10 to 90% rise time.
pub static EM_ATTACK: Curve = Curve {
    field: "em_attack",
    unit: "ms",
    what: "10 to 90% rise time",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Extend,
    shape: Shape::Table(&[(0.2, 10.0), (0.4, 35.0), (0.6, 250.0), (0.66, 1000.0), (0.8, 1260.0)]),
    span: Span::Points,
    provenance: &[Provenance {
        knobs: (0.2, 0.8),
        date: "2026-12-08",
        keys: &[57],
        footage: Some("8'"),
        panel: Some("LEFT alone (mixer channel 1 only)"),
        minutes_on: None,
        n: None,
        residual: None,
        how: "10 to 90% rise of the level; cal_reso_env.py plays 0.2, 0.4, 0.6 and 0.8, and 0.66 is written as about 1 s \
              with no script named; reference/measured-response.md, Envelope",
    }],
};

/// EM DECAY: time to -20 dB with SUSTAIN 0. 0.2 measured about 150 ms like 0.4, so the curve holds
/// there, measured from 0.2 and read on below it.
pub static EM_DECAY: Curve = Curve {
    field: "em_decay",
    unit: "ms",
    what: "time to -20 dB with SUSTAIN 0; 0.2 and 0.4 both measured about 150 ms, so nothing shorter is reachable",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Hold { measured_from: 0.2 },
    shape: Shape::Table(&[(0.4, 150.0), (0.6, 500.0), (0.7, 1000.0), (0.8, 2500.0), (0.9, 5500.0)]),
    span: Span::Points,
    provenance: &[
        Provenance {
            knobs: (0.2, 0.6),
            date: "2026-12-08",
            keys: &[57],
            footage: Some("8'"),
            panel: Some("LEFT alone (mixer channel 1 only)"),
            minutes_on: None,
            n: Some(1),
            residual: None,
            how: "cal_reso_env.py, time to -20 dB with SUSTAIN 0; reference/measured-response.md, Envelope",
        },
        Provenance {
            knobs: (0.7, 0.9),
            date: "2026-12-08",
            keys: &[60],
            footage: Some("4'"),
            panel: Some("LEFT alone (mixer channel 1 only)"),
            minutes_on: None,
            n: Some(1),
            residual: None,
            how: "cal_decay.py, time to -20 dB with SUSTAIN 0 read in 0.5 s frames; reference/measured-response.md, Envelope",
        },
    ],
};

/// EM RELEASE: time from note-off to -40 dB.
pub static EM_RELEASE: Curve = Curve {
    field: "em_release",
    unit: "ms",
    what: "time from note-off to -40 dB (0.0 to 0.2 measured 20 to 40 ms)",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Extend,
    shape: Shape::Table(&[
        (0.0, 20.0),
        (0.2, 40.0),
        (0.3, 50.0),
        (0.5, 150.0),
        (0.6, 250.0),
        (0.64, 350.0),
        (0.66, 430.0),
        (0.68, 500.0),
        (0.7, 650.0),
        (0.8, 1850.0),
    ]),
    span: Span::Points,
    provenance: &[
        Provenance {
            knobs: (0.0, 0.3),
            date: "2026-12-08",
            keys: &[60],
            footage: None,
            panel: Some("all three set (all_panels); the mixer was left as it was"),
            minutes_on: None,
            n: Some(1),
            residual: None,
            how: "cal_rel.py, note-off to -40 dB; reference/measured-response.md, Envelope",
        },
        Provenance {
            knobs: (0.5, 0.8),
            date: "2026-12-08",
            keys: &[60],
            footage: Some("8' and 4'"),
            panel: None,
            minutes_on: None,
            n: None,
            residual: None,
            how: "PWM, note-off to -40 dB read from the raw level curve; reference/measured-response.md, Envelope",
        },
    ],
};

/// MG1 FREQUENCY, with the 2026-12-09 correction (0.6 is 32.5 Hz) and spike (e) above it.
pub static MG1_RATE: Curve = Curve {
    field: "mg1_freq",
    unit: "Hz",
    what: "MG1 rate; 0.1 to 0.45 from pitch tracks, 0.6 to 1.0 from FM sideband spacing (2026-12-09); audio rate from about 0.72",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Log,
    below: Below::Extend,
    shape: Shape::Table(&[
        (0.1, 0.34),
        (0.2, 0.55),
        (0.3, 1.6),
        (0.45, 7.1),
        (0.6, 32.5),
        (0.65, 57.0),
        (0.7, 92.8),
        (0.75, 147.5),
        (0.8, 261.5),
        (0.85, 425.0),
        (0.9, 687.0),
        (0.95, 1201.0),
        (1.0, 1922.0),
    ]),
    span: Span::Points,
    provenance: &[
        Provenance {
            knobs: (0.1, 0.45),
            date: "2026-12-08",
            keys: &[57],
            footage: Some("8'"),
            panel: Some("LEFT alone (mixer channel 1 only)"),
            minutes_on: None,
            n: None,
            residual: None,
            how: "pitch tracks of MG1 on pitch (cal_mg.py plays 0.1, 0.3 and 0.45; 0.2 has no script named); \
                  reference/measured-response.md, Modulation",
        },
        Provenance {
            knobs: (0.6, 1.0),
            date: "2026-12-09",
            keys: &[96],
            footage: Some("2'"),
            panel: Some("LEFT alone"),
            minutes_on: None,
            n: None,
            residual: None,
            how: "spike_mg1_rate.py (spike e): the spacing of FM sideband pairs on a 4.2 kHz triangle carrier, 0.95 and 1.0 \
                  read by hand; reference/measured-response.md, Phase 0 hardware spikes",
        },
    ],
};

/// MG2 FREQUENCY: close to linear from 0.1 up.
pub static MG2_RATE: Curve = Curve {
    field: "mg2_freq",
    unit: "Hz",
    what: "MG2 rate, close to linear from 0.1 up",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Linear,
    below: Below::Extend,
    shape: Shape::Table(&[(0.0, 0.12), (0.03, 0.78), (0.06, 1.41), (0.1, 2.1), (0.3, 5.8), (0.5, 9.8), (0.7, 13.5)]),
    span: Span::Points,
    provenance: &[Provenance {
        knobs: (0.0, 0.7),
        date: "2026-12-08",
        keys: &[57],
        footage: Some("8'"),
        panel: Some("LEFT alone (mixer channel 1 only)"),
        minutes_on: None,
        n: None,
        residual: None,
        how: "MG2 on PWM at intensity 1.0 (cal_mg.py plays 0.1, 0.3, 0.5 and 0.7; 0.0 to 0.06 have no script named); \
              reference/measured-response.md, Modulation",
    }],
};

/// TEMPERAMENT pot: the cents sent against the cents it sounded. The ends were measured on one
/// pot (A): +50 sounded +52, -100 sounded -86. Near zero, the rotating JI check (2026-12-09)
/// moved 7 calibrated pots on all three panels by -18.86 to +15.25 cents and read a gain of 0.96
/// to 1.06, mean 0.994; the two inner points carry that gain. Between -18.86 and -100 nothing
/// was measured.
///
/// Pot plans do not read this curve directly: they read the law `pot_law::InUse` gives each panel,
/// which is this curve for a panel the measured table leaves out and the panel's levels otherwise.
/// The table ships as `reference/calibration/pot_law.json`, and the readings it was built from as
/// `reference/calibration/pot_law_readings/` (`POT_LAW_READINGS`).
pub static TEMPERAMENT_POT: Curve = Curve {
    field: "temperament_cents",
    unit: "cents",
    what: "cents sounded against cents sent: about one to one from -19 to +15 (gain 0.994, 7 pots), +50 sounded +52, \
           -100 sounded -86 (one pot, A)",
    travel: (-100.0, 100.0),
    codec: Codec::Bipolar(100.0),
    interp: Interp::Linear,
    below: Below::Extend,
    shape: Shape::Table(&[(-100.0, -86.0), (-18.86, -18.75), (0.0, 0.0), (15.25, 15.16), (50.0, 52.0)]),
    span: Span::Points,
    provenance: &[
        Provenance {
            knobs: (-100.0, 50.0),
            date: "2026-12-08",
            keys: &[57],
            footage: Some("8'"),
            panel: Some("LEFT (panel_1), pot A"),
            minutes_on: None,
            n: Some(1),
            residual: None,
            how: "cal_pitch.py, the pitch of A3 with pot A at +50 and at -100; reference/measured-response.md, Pitch",
        },
        Provenance {
            knobs: (-18.86, 15.25),
            date: "2026-12-09",
            keys: &[],
            footage: None,
            panel: Some("all three, 7 calibrated pots"),
            minutes_on: None,
            n: Some(7),
            residual: None,
            how: "the rotating JI check: pots moved -18.86 to +15.25 cents read a gain of 0.96 to 1.06, mean 0.994; \
                  reference/measured-response.md, section Pitch",
        },
    ],
};

/// Where the readings behind `reference/calibration/pot_law.json` live, from the workspace root:
/// one CSV per panel (pot, 10-bit value, cents), named in the table's `source.panels.*.files`.
/// `scripts/measure/pot_law_table.py --panel <PANEL> <file>` rebuilds that panel's part of the table.
pub const POT_LAW_READINGS: &str = "reference/calibration/pot_law_readings";

/// The vibrato depth of one panel's first steps, measured alone.
const fn depth_steps(top: f64, panel: &'static str) -> Provenance {
    Provenance {
        knobs: (0.0, top),
        date: "2026-12-08",
        keys: &[77, 71],
        footage: Some("4'"),
        panel: Some(panel),
        minutes_on: None,
        n: Some(1),
        residual: None,
        how: "multi-channel mode, FINE 0, MG1 triangle at 0.4 (4.4 Hz), half the peak to peak of the pitch; \
              reference/measured-response.md, Multi-channel mode measurements",
    }
}

/// The vibrato depth from 0.06 up, read with all three panels together.
const DEPTH_ALL_PANELS: Provenance = Provenance {
    knobs: (0.06, 0.25),
    date: "2026-12-08",
    keys: &[],
    footage: None,
    panel: Some("all three together"),
    minutes_on: None,
    n: None,
    residual: None,
    how: "MG1 triangle on pitch, half the peak to peak (0.06 = 626, 0.12 = 1168, 0.25 = about 2400 cents peak to peak); \
          reference/measured-response.md, Modulation",
};

/// SG MG1 INTENSITY: vibrato depth in +/- cents (half the peak to peak), per panel.
///
/// The first steps were measured on each panel alone (multi-channel mode, F5 and B4, MG1
/// triangle at 0.4); each pot has its own dead zone. From 0.06 up the points are the earlier
/// all-panels reading (0.06 = +/-313, 0.12 = +/-584, 0.25 = about +/-1200), shared by all three.
/// A second reading at C3 (2026-12-18) put LEFT's step 1 at about +/-10 and CENTER's step 2 at
/// about +/-6.5, 2.5 times these points; until a reading settles which holds, a depth this
/// shallow is set as a step, not in cents (`policy::SING_VIBRATO_STEPS`).
pub static SG_MG1_DEPTH: [Curve; 3] = [
    Curve {
        field: "sg_mod_mg1",
        unit: "cents",
        what: "LEFT vibrato depth, +/- cents: steps 1 and 2 measured alone (4 and 28), 0.06 and up read on all panels together",
        travel: (0.0, 1.0),
        codec: Codec::Unit,
        interp: Interp::Linear,
        below: Below::Extend,
        shape: Shape::Table(&[(0.0, 0.0), (1.0 / 127.0, 4.0), (2.0 / 127.0, 28.0), (0.06, 313.0), (0.12, 584.0), (0.25, 1200.0)]),
        span: Span::Points,
        provenance: &[depth_steps(2.0 / 127.0, "LEFT alone"), DEPTH_ALL_PANELS],
    },
    Curve {
        field: "sg_mod_mg1",
        unit: "cents",
        what: "CENTER vibrato depth, +/- cents: step 1 does nothing, steps 2 and 3 measured alone (3 and 21), 0.06 and up \
               read on all panels together",
        travel: (0.0, 1.0),
        codec: Codec::Unit,
        interp: Interp::Linear,
        // Steps 0 and 1 both give 0: held from step 1 down, both measured.
        below: Below::Hold { measured_from: 0.0 },
        shape: Shape::Table(&[(1.0 / 127.0, 0.0), (2.0 / 127.0, 3.0), (3.0 / 127.0, 21.0), (0.06, 313.0), (0.12, 584.0), (0.25, 1200.0)]),
        span: Span::Points,
        provenance: &[depth_steps(3.0 / 127.0, "CENTER alone"), DEPTH_ALL_PANELS],
    },
    Curve {
        field: "sg_mod_mg1",
        unit: "cents",
        what: "RIGHT vibrato depth, +/- cents: steps 1 and 2 measured alone (1 and 12), 0.06 and up read on all panels together",
        travel: (0.0, 1.0),
        codec: Codec::Unit,
        interp: Interp::Linear,
        below: Below::Extend,
        shape: Shape::Table(&[(0.0, 0.0), (1.0 / 127.0, 1.0), (2.0 / 127.0, 12.0), (0.06, 313.0), (0.12, 584.0), (0.25, 1200.0)]),
        span: Span::Points,
        provenance: &[depth_steps(2.0 / 127.0, "RIGHT alone"), DEPTH_ALL_PANELS],
    },
];

/// CH VOLUME, dB against CC 100, by CC. A sawtooth C4 on LEFT, 2026-12-18: each value read once
/// on the way down and once on the way up, 0.1 dB apart at most from CC 12 up. CC 4 and under sat
/// near the noise floor and are taken as silence.
const VOLUME_DB: [(f64, f64); 18] = [
    (4.0, -60.0),
    (8.0, -49.0),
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
];

/// `x` read off a rising table, held at its ends.
fn along(x: f64, table: impl Iterator<Item = (f64, f64)>) -> f64 {
    let mut last: Option<(f64, f64)> = None;
    for (a, b) in table {
        if x <= a {
            return last.map_or(b, |(a0, b0)| b0 + (x - a0) / (a - a0) * (b - b0));
        }
        last = Some((a, b));
    }
    last.map_or(0.0, |l| l.1)
}

/// The volume knob that sounds `db` from the knob `loudest`.
pub fn volume_under(loudest: f64, db: f64) -> f64 {
    let cc = loudest * 127.0;
    if cc <= VOLUME_DB[0].0 {
        return 0.0;
    }
    // Over CC 100 the law was not read; it is within 1 dB of flat by 90, so the knob stands as is.
    if db > -0.05 {
        return loudest;
    }
    let want = along(cc, VOLUME_DB.into_iter()) + db;
    if want <= VOLUME_DB[0].1 { 0.0 } else { along(want, VOLUME_DB.into_iter().map(|(c, d)| (d, c))) / 127.0 }
}

/// How far under CC 100 the volume CC `cc` sounds, dB, as [`volume_under`] reads the law: 0 at and
/// over CC 100, [`SILENCE_DB`] at and under CC 4.
pub fn volume_db(cc: u8) -> f64 {
    along(f64::from(cc), VOLUME_DB.into_iter())
}

/// The level taken as silence on both level laws, dB: the figure [`VOLUME_DB`] gives CC 4.
pub const SILENCE_DB: f64 = VOLUME_DB[0].1;

/// [`VOLUME_DB`] by knob.
const VOLUME_BY_KNOB: [(f64, f64); VOLUME_DB.len()] = {
    let mut t = VOLUME_DB;
    let mut i = 0;
    while i < t.len() {
        t[i].0 /= 127.0;
        i += 1;
    }
    t
};

/// CH VOLUME as a curve with an inverse over the whole travel, for a blend. It reads
/// [`VOLUME_DB`], as [`volume_under`] does, and differs from it over CC 100, where nothing was
/// measured: the last segment goes on (0.08 dB a CC, 2.2 dB at CC 127), so that two knobs up
/// there stay two levels. CC 4 and under give [`SILENCE_DB`].
pub static CH_VOLUME: Curve = Curve {
    field: "ch_volume",
    unit: "dB",
    what: "level against CC 100; CC 4 and under taken as silence at -60 dB, over CC 100 not measured",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Linear,
    below: Below::Hold { measured_from: 4.0 / 127.0 },
    shape: Shape::Table(&VOLUME_BY_KNOB),
    span: Span::Points,
    provenance: &[Provenance {
        knobs: (4.0 / 127.0, 100.0 / 127.0),
        date: "2026-12-18",
        keys: &[60],
        footage: None,
        panel: Some("LEFT"),
        minutes_on: None,
        n: Some(2),
        residual: None,
        how: "sawtooth, each CC read once falling and once rising, 0.1 dB apart at most from CC 12 up; \
              reference/measured-response.md, CH VOLUME down to silence",
    }],
};

/// EM SUSTAIN: a note's held level against SUSTAIN 1.0. Measured at 0.3 and from 0.5 to 1.0.
/// 0.9 read 0.0 dB on a script that prints tenths, so it stands half a tenth under 1.0 here: the
/// curve then rises all the way and each level has one knob. Knob 0 is taken as [`SILENCE_DB`],
/// and the straight line from there to 0.3 is not measured.
pub static EM_SUSTAIN: Curve = Curve {
    field: "em_sustain",
    unit: "dB",
    what: "held level against SUSTAIN 1.0; under 0.3 a straight line to -60 dB at 0, not measured",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Linear,
    below: Below::Extend,
    shape: Shape::Table(&[
        (0.0, SILENCE_DB),
        (0.3, -13.2),
        (0.5, -5.9),
        (0.6, -4.0),
        (0.7, -2.3),
        (0.8, -0.8),
        (0.9, -0.05),
        (1.0, 0.0),
    ]),
    span: Span::Knobs(0.3, 1.0),
    provenance: &[Provenance {
        knobs: (0.3, 1.0),
        date: "2026-12-08",
        keys: &[60],
        footage: Some("4'"),
        panel: Some("LEFT alone (mixer channel 1 only)"),
        minutes_on: None,
        n: Some(1),
        residual: None,
        how: "cal_sus.py, rms 0.7 to 0.9 s into the note against the one at SUSTAIN 1.0; \
              reference/measured-response.md, Envelope",
    }],
};

/// Every curve a physical unit can be asked in, for listing and for tests. The two level laws,
/// [`CH_VOLUME`] and [`EM_SUSTAIN`], are read by a blend only and are not listed.
pub fn all() -> Vec<&'static Curve> {
    let mut v = vec![&CUTOFF, &EM_ATTACK, &EM_DECAY, &EM_RELEASE, &MG1_RATE, &MG2_RATE, &TEMPERAMENT_POT];
    v.extend(RESO.iter());
    v.extend(SG_MG1_DEPTH.iter());
    v
}

/// Settings for one panel in physical units. Each one is turned into its knob through this
/// unit's measured curve; the result reports the knob sent, the value it should give, and
/// whether that value lies between measured points, beyond them, or past the knob's end.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PhysicalPanelParams {
    /// DLPF cutoff in Hz (the -6 dB point of a sawtooth) on the patch's key, sets `cutoff`. The filter follows the
    /// key: knob 0.3 is 1083 Hz on A3 (57), 1300 Hz on C4 (60), 3890 Hz on B5 (83). Measured on those three keys
    /// (A3 over 54 Hz to 8.6 kHz); between them read by key, past them extrapolated; open from about 0.8.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cutoff_hz: Option<f64>,
    /// Resonator band 1 peak in Hz, sets `reso_1`. Measured 290 Hz to 9.6 kHz (knob 0.3 to 1.0); lower is extrapolated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reso_1_hz: Option<f64>,
    /// Resonator band 2 peak in Hz, sets `reso_2`. Measured 300 Hz to 10 kHz (knob 0.3 to 1.0); lower is extrapolated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reso_2_hz: Option<f64>,
    /// Resonator band 3 peak in Hz, sets `reso_3`. Measured 300 Hz to 10 kHz (knob 0.3 to 1.0); lower is extrapolated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reso_3_hz: Option<f64>,
    /// EM attack in ms (10 to 90% rise), sets `em_attack`. Measured 10 ms to 1.26 s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub em_attack_ms: Option<f64>,
    /// EM decay in ms (to -20 dB at sustain 0), sets `em_decay`. Measured 150 ms to 5.5 s; nothing shorter than
    /// 150 ms is reachable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub em_decay_ms: Option<f64>,
    /// EM release in ms (note-off to -40 dB), sets `em_release`. Measured 20 ms to 1.85 s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub em_release_ms: Option<f64>,
    /// MG1 rate in Hz, sets `mg1_freq`. Measured 0.34 Hz to 1.92 kHz; audio rate from about 90 Hz (knob 0.7).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mg1_rate_hz: Option<f64>,
    /// MG2 rate in Hz, sets `mg2_freq`. Measured 0.12 to 13.5 Hz; faster is extrapolated (about 19 Hz at the top).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mg2_rate_hz: Option<f64>,
    /// MG1 pitch vibrato depth in +/- cents (half the peak to peak), sets `sg_mod_mg1` through each panel's own
    /// measured law (each pot has its own dead zone). The pot is steep: one step is 4 to 24 cents near zero.
    /// sg_mod_on must be true for it to act.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sg_mod_mg1_cents: Option<f64>,
}

/// A patch in physical units: `all_panels` first, then each panel's own settings, the same order
/// as the knob patch.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct PhysicalPatch {
    /// Physical settings for all three panels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_panels: Option<PhysicalPanelParams>,
    /// Physical settings for LEFT (MIDI channel 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_1: Option<PhysicalPanelParams>,
    /// Physical settings for CENTER (MIDI channel 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_2: Option<PhysicalPanelParams>,
    /// Physical settings for RIGHT (MIDI channel 3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_3: Option<PhysicalPanelParams>,
    /// MIDI key (0 to 127) the cutoff_hz settings are for: the filter follows the key, so one cutoff_hz needs a
    /// lower knob on a higher key. Default 57 (A3), the key the first cutoff table was measured on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<u8>,
}

impl PhysicalPatch {
    fn panel(&self, i: usize) -> Option<&PhysicalPanelParams> {
        match i {
            0 => self.panel_1.as_ref(),
            1 => self.panel_2.as_ref(),
            _ => self.panel_3.as_ref(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all_panels.is_none() && self.panel_1.is_none() && self.panel_2.is_none() && self.panel_3.is_none()
    }
}

/// One physical setting turned into a knob.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Conversion {
    /// Where it was asked: "all_panels", "panel_2", or "panel_2 from all_panels" for a law that differs per panel.
    pub scope: String,
    /// The physical field, e.g. "cutoff_hz".
    pub asked_field: &'static str,
    pub asked: f64,
    pub unit: &'static str,
    /// The knob field set, e.g. "cutoff".
    pub field: &'static str,
    /// The knob value sent, on the 7-bit grid.
    pub knob: f32,
    pub cc_value: u8,
    /// What the curve says that knob value gives.
    pub expected: f64,
    pub range: Range,
    /// The key the value holds on, for a law the key moves (cutoff_hz).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<u8>,
}

struct PhysField {
    asked: &'static str,
    get: fn(&PhysicalPanelParams) -> Option<f64>,
    knob_get: fn(&PartialPanelParams) -> Option<f32>,
    knob_set: fn(&mut PartialPanelParams, f32),
    /// The curve for a panel index (`None` when the law is the same on every panel) and a key.
    curve: fn(Option<usize>, u8) -> &'static Curve,
    per_panel: bool,
    /// The law moves with the key.
    keyed: bool,
}

const PHYS_FIELDS: [PhysField; 10] = [
    PhysField {
        asked: "cutoff_hz",
        get: |p| p.cutoff_hz,
        knob_get: |k| k.cutoff,
        knob_set: |k, v| k.cutoff = Some(v),
        curve: |_, key| cutoff_on_key(key),
        per_panel: false,
        keyed: true,
    },
    PhysField { asked: "reso_1_hz", get: |p| p.reso_1_hz, knob_get: |k| k.reso_1, knob_set: |k, v| k.reso_1 = Some(v), curve: |_, _| &RESO[0], per_panel: false, keyed: false },
    PhysField { asked: "reso_2_hz", get: |p| p.reso_2_hz, knob_get: |k| k.reso_2, knob_set: |k, v| k.reso_2 = Some(v), curve: |_, _| &RESO[1], per_panel: false, keyed: false },
    PhysField { asked: "reso_3_hz", get: |p| p.reso_3_hz, knob_get: |k| k.reso_3, knob_set: |k, v| k.reso_3 = Some(v), curve: |_, _| &RESO[2], per_panel: false, keyed: false },
    PhysField {
        asked: "em_attack_ms",
        get: |p| p.em_attack_ms,
        knob_get: |k| k.em_attack,
        knob_set: |k, v| k.em_attack = Some(v),
        curve: |_, _| &EM_ATTACK,
        per_panel: false,
        keyed: false,
    },
    PhysField {
        asked: "em_decay_ms",
        get: |p| p.em_decay_ms,
        knob_get: |k| k.em_decay,
        knob_set: |k, v| k.em_decay = Some(v),
        curve: |_, _| &EM_DECAY,
        per_panel: false,
        keyed: false,
    },
    PhysField {
        asked: "em_release_ms",
        get: |p| p.em_release_ms,
        knob_get: |k| k.em_release,
        knob_set: |k, v| k.em_release = Some(v),
        curve: |_, _| &EM_RELEASE,
        per_panel: false,
        keyed: false,
    },
    PhysField {
        asked: "mg1_rate_hz",
        get: |p| p.mg1_rate_hz,
        knob_get: |k| k.mg1_freq,
        knob_set: |k, v| k.mg1_freq = Some(v),
        curve: |_, _| &MG1_RATE,
        per_panel: false,
        keyed: false,
    },
    PhysField {
        asked: "mg2_rate_hz",
        get: |p| p.mg2_rate_hz,
        knob_get: |k| k.mg2_freq,
        knob_set: |k, v| k.mg2_freq = Some(v),
        curve: |_, _| &MG2_RATE,
        per_panel: false,
        keyed: false,
    },
    PhysField {
        asked: "sg_mod_mg1_cents",
        get: |p| p.sg_mod_mg1_cents,
        knob_get: |k| k.sg_mod_mg1,
        knob_set: |k, v| k.sg_mod_mg1 = Some(v),
        curve: |p, _| &SG_MG1_DEPTH[p.unwrap_or(0).min(2)],
        per_panel: true,
        keyed: false,
    },
];

const SCOPES: [&str; 3] = ["panel_1", "panel_2", "panel_3"];

/// The physical fields, e.g. "cutoff_hz", with their units, in `PhysicalPanelParams` order.
pub fn physical_fields() -> impl Iterator<Item = (&'static str, &'static str)> {
    PHYS_FIELDS.iter().map(|f| (f.asked, (f.curve)(None, CUTOFF_KEY).unit))
}

/// One physical field of `p` by name, e.g. "cutoff_hz"; `None` for an unknown name or an unset field.
pub fn physical_value(p: &PhysicalPanelParams, field: &str) -> Option<f64> {
    PHYS_FIELDS.iter().find(|f| f.asked == field).and_then(|f| (f.get)(p))
}

fn set_physical(p: &mut PhysicalPanelParams, field: &str, v: f64) {
    let slot = match field {
        "cutoff_hz" => &mut p.cutoff_hz,
        "reso_1_hz" => &mut p.reso_1_hz,
        "reso_2_hz" => &mut p.reso_2_hz,
        "reso_3_hz" => &mut p.reso_3_hz,
        "em_attack_ms" => &mut p.em_attack_ms,
        "em_decay_ms" => &mut p.em_decay_ms,
        "em_release_ms" => &mut p.em_release_ms,
        "mg1_rate_hz" => &mut p.mg1_rate_hz,
        "mg2_rate_hz" => &mut p.mg2_rate_hz,
        "sg_mod_mg1_cents" => &mut p.sg_mod_mg1_cents,
        _ => return,
    };
    *slot = Some(v);
}

/// `v` to four significant figures: 0.34 Hz stays 0.34, 1083.2 Hz becomes 1083.
fn four_figures(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let scale = 10f64.powi(3 - v.abs().log10().floor() as i32);
    (v * scale).round() / scale
}

/// One panel's knobs read through this unit's measured curves: every physical field set, to four
/// significant figures, and the names of those read past the measured points. `panel` (0 LEFT to
/// 2 RIGHT) picks the panel's own law where the laws differ (`sg_mod_mg1`), and `key` the key a
/// law that follows the key is read on (cutoff_hz). Every cutoff table was measured at KBD FILTER
/// BALANCE 0, so at any other balance cutoff_hz is listed as read past the measurements.
pub fn physical_of_panel(knobs: &PanelParams, panel: usize, key: u8) -> (PhysicalPanelParams, Vec<&'static str>) {
    let partial = knobs.to_partial();
    let mut out = PhysicalPanelParams::default();
    let mut extrapolated = Vec::new();
    for f in &PHYS_FIELDS {
        let Some(knob) = (f.knob_get)(&partial) else { continue };
        let reading = (f.curve)(Some(panel.min(2)), key).forward(f64::from(knob));
        set_physical(&mut out, f.asked, four_figures(reading.value));
        let unmeasured_balance = f.keyed && balance_unmeasured(knobs.kbd_filter_balance);
        if reading.range != Range::Measured || unmeasured_balance {
            extrapolated.push(f.asked);
        }
    }
    (out, extrapolated)
}

fn convert(scope: String, f: &PhysField, panel: Option<usize>, key: u8, asked: f64) -> Result<Conversion, String> {
    if !asked.is_finite() {
        return Err(format!("{scope}.{} is not a finite number", f.asked));
    }
    let curve = (f.curve)(panel, key);
    let setting = curve.inverse_on_grid(asked);
    let (cc_value, knob) = curve.quantize(setting.knob);
    let range = setting.range;
    Ok(Conversion {
        scope,
        asked_field: f.asked,
        asked,
        unit: curve.unit,
        field: curve.field,
        knob: knob as f32,
        cc_value,
        expected: curve.forward(knob).value,
        range,
        key: f.keyed.then_some(key),
    })
}

/// Fold physical settings into a knob patch. A physical setting and its knob field at the same
/// level (both in all_panels, or both in one panel) are refused as ambiguous. Across levels the
/// usual order holds: a panel's own setting beats all_panels, whichever form either is in. A
/// cutoff in Hz is read on `physical.key`, or on [`CUTOFF_KEY`] when it names none.
pub fn resolve_physical(knobs: &PartialSemanticPatch, physical: &PhysicalPatch) -> Result<(PartialSemanticPatch, Vec<Conversion>), String> {
    let key = physical.key.unwrap_or(CUTOFF_KEY);
    if key > 127 {
        return Err(format!("physical.key {key} is not a MIDI key (0 to 127)"));
    }
    let mut out = knobs.clone();
    let mut done = Vec::new();
    if let Some(all) = &physical.all_panels {
        let knob_all = knobs.all_panels.clone().unwrap_or_default();
        for f in &PHYS_FIELDS {
            let Some(asked) = (f.get)(all) else { continue };
            if (f.knob_get)(&knob_all).is_some() {
                return Err(format!("all_panels sets both {} and {}; send one", (f.curve)(None, key).field, f.asked));
            }
            if !f.per_panel {
                let c = convert("all_panels".into(), f, None, key, asked)?;
                (f.knob_set)(out.all_panels.get_or_insert_with(Default::default), c.knob);
                done.push(c);
                continue;
            }
            for (i, scope) in SCOPES.iter().enumerate() {
                let own_knob = knobs.panel(i).and_then(f.knob_get).is_some();
                let own_phys = physical.panel(i).and_then(f.get).is_some();
                if own_knob || own_phys {
                    continue;
                }
                let c = convert(format!("{scope} from all_panels"), f, Some(i), key, asked)?;
                (f.knob_set)(out.panel_mut(i), c.knob);
                done.push(c);
            }
        }
    }
    for (i, scope) in SCOPES.iter().enumerate() {
        let Some(pp) = physical.panel(i) else { continue };
        for f in &PHYS_FIELDS {
            let Some(asked) = (f.get)(pp) else { continue };
            if knobs.panel(i).and_then(f.knob_get).is_some() {
                return Err(format!("{scope} sets both {} and {}; send one", (f.curve)(Some(i), key).field, f.asked));
            }
            let c = convert((*scope).to_string(), f, Some(i), key, asked)?;
            (f.knob_set)(out.panel_mut(i), c.knob);
            done.push(c);
        }
    }
    Ok((out, done))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::SemanticPatch;

    #[test]
    fn every_curve_is_monotone_and_passes_through_its_points() {
        for c in all().into_iter().chain([&CH_VOLUME, &EM_SUSTAIN]) {
            let mut last = f64::NEG_INFINITY;
            for cc in 0..=127u8 {
                let k = match c.codec {
                    Codec::Bipolar(r) => f64::from(cc_to_bipolar(cc, r)),
                    _ => f64::from(cc_to_unit(cc)),
                };
                let v = c.forward(k).value;
                let flat_ok = c.holds() && k < c.points()[0].0 + 1e-6;
                assert!(v > last || (flat_ok && v == last), "{} not rising at cc {cc}: {last} then {v}", c.field);
                last = v;
            }
            if let Shape::Table(t) = c.shape {
                for &(k, v) in t {
                    let got = c.forward(k);
                    assert!((got.value - v).abs() < 1e-6 * v.abs().max(1.0), "{} at {k}: {} not {v}", c.field, got.value);
                    // SUSTAIN's floor at knob 0 is the one table point nobody measured.
                    let floor = c.field == EM_SUSTAIN.field && k == 0.0;
                    assert_eq!(got.range, if floor { Range::Extrapolated } else { Range::Measured });
                }
            }
        }
    }

    #[test]
    fn the_inverse_of_the_forward_is_the_identity_within_one_7_bit_step() {
        for c in all().into_iter().chain([&CH_VOLUME, &EM_SUSTAIN]) {
            for cc in 0..=127u8 {
                let k = match c.codec {
                    Codec::Bipolar(r) => f64::from(cc_to_bipolar(cc, r)),
                    _ => f64::from(cc_to_unit(cc)),
                };
                let inv = c.inverse(c.forward(k).value);
                let first = c.points()[0].0;
                if c.holds() && k < first {
                    assert!((inv.knob - first).abs() < 1e-9, "{} hold region gives its first knob: {inv:?}", c.field);
                    continue;
                }
                assert!((inv.knob - k).abs() <= c.step(), "{} cc {cc}: knob {k} came back {}", c.field, inv.knob);
                assert_eq!(c.quantize(inv.knob).0, cc, "{} cc {cc} lands on its own CC", c.field);
                assert_ne!(inv.range, Range::Clamped, "{} cc {cc}", c.field);
            }
        }
    }

    #[test]
    fn requests_outside_the_measurements_are_flagged() {
        assert_eq!(CUTOFF.inverse(2058.0).range, Range::Measured);
        assert!((CUTOFF.inverse(2058.0).knob - 0.4).abs() < 1e-9);
        let open = CUTOFF.inverse(12_000.0);
        assert_eq!(open.range, Range::Extrapolated, "past 8.6 kHz the end segment is extended");
        assert!(open.knob > 0.7 && open.knob < 1.0, "{open:?}");
        assert_eq!(CUTOFF.inverse(20.0), Setting { knob: 0.0, range: Range::Clamped }, "below the closed filter");
        assert_eq!(CUTOFF.inverse(-5.0).range, Range::Clamped);

        let f1 = RESO[0].inverse(250.0);
        assert_eq!(f1.range, Range::Extrapolated, "under knob 0.3 nothing was measured");
        assert_eq!(RESO[0].inverse(30.0), Setting { knob: 0.0, range: Range::Clamped });
        assert_eq!(RESO[0].inverse(20_000.0), Setting { knob: 1.0, range: Range::Clamped });

        assert_eq!(EM_DECAY.inverse(100.0), Setting { knob: 0.4, range: Range::Clamped }, "nothing decays faster than 150 ms");
        assert_eq!(MG1_RATE.inverse(1922.0).range, Range::Measured);
        assert_eq!(MG1_RATE.inverse(2500.0), Setting { knob: 1.0, range: Range::Clamped });
        assert_eq!(MG1_RATE.inverse(0.25).range, Range::Extrapolated, "below 0.34 Hz nothing was measured");
        assert_eq!(MG1_RATE.inverse(0.2).range, Range::Clamped, "the extended law reaches about 0.21 Hz at knob 0");
        assert_eq!(MG2_RATE.inverse(17.0).range, Range::Extrapolated);
    }

    #[test]
    fn mg1_follows_the_corrected_table() {
        assert!((MG1_RATE.forward(0.6).value - 32.5).abs() < 1e-9, "not the aliased 11.4 Hz");
        assert!((MG1_RATE.forward(1.0).value - 1922.0).abs() < 1e-9);
        let audio = MG1_RATE.inverse(100.0).knob;
        assert!((0.70..0.75).contains(&audio), "100 Hz sits between 0.70 and 0.75: {audio}");
    }

    #[test]
    fn the_temperament_pot_is_short_at_the_negative_end() {
        let p = TEMPERAMENT_POT.inverse(-86.0);
        assert!((p.knob + 100.0).abs() < 1e-9 && p.range == Range::Measured, "{p:?}");
        let p = TEMPERAMENT_POT.inverse(52.0);
        assert!((p.knob - 50.0).abs() < 1e-9, "{p:?}");
        let p = TEMPERAMENT_POT.inverse(-48.7);
        assert!((p.knob + 55.0).abs() < 0.01, "-48.7 needs about -55.0 sent: {p:?}");
        assert_eq!(TEMPERAMENT_POT.inverse(-95.0), Setting { knob: -100.0, range: Range::Clamped });
        assert_eq!(TEMPERAMENT_POT.inverse(90.0).range, Range::Extrapolated, "above +52 nothing was measured");
    }

    /// The rotating JI check (2026-12-09) moved calibrated pots by -18.9 to +15.3 cents and
    /// read a gain of 0.96 to 1.06, mean 0.994. A gain of 0.86 there sent LEFT A to -20.0
    /// cents for a -15.64 target.
    #[test]
    fn small_temperament_offsets_are_close_to_one_to_one() {
        let p = TEMPERAMENT_POT.inverse(-15.64);
        assert!((p.knob + 15.73).abs() < 0.05, "-15.64 needs about -15.7 sent, not -18.2: {p:?}");
        let p = TEMPERAMENT_POT.inverse(15.16);
        assert!((p.knob - 15.25).abs() < 0.05, "{p:?}");
        assert!((TEMPERAMENT_POT.forward(-18.86).value + 18.75).abs() < 1e-9);
    }

    #[test]
    fn vibrato_depth_follows_each_panels_own_law() {
        let left = SG_MG1_DEPTH[0].inverse(28.0);
        let (cc, _) = SG_MG1_DEPTH[0].quantize(left.knob);
        assert_eq!(cc, 2);
        let (cc, _) = SG_MG1_DEPTH[1].quantize(SG_MG1_DEPTH[1].inverse(21.0).knob);
        assert_eq!(cc, 3, "CENTER needs a step more");
        let (cc, _) = SG_MG1_DEPTH[2].quantize(SG_MG1_DEPTH[2].inverse(12.0).knob);
        assert_eq!(cc, 2);
    }

    /// A hold measured below the first point reads as measured; below where
    /// it was measured it reads as extrapolated.
    #[test]
    fn a_measured_hold_is_flagged_measured() {
        let d = EM_DECAY.forward(0.3);
        assert!((d.value - 150.0).abs() < 1e-9 && d.range == Range::Measured, "0.2 was measured at 150 ms: {d:?}");
        assert_eq!(EM_DECAY.forward(0.2).range, Range::Measured);
        assert_eq!(EM_DECAY.forward(0.1).range, Range::Extrapolated, "nothing under 0.2 was measured");
        assert_eq!(EM_DECAY.measured_knobs(), (0.2, 0.9));
    }

    /// CENTER's depth pot gives nothing at step 1, as measured, so neither
    /// the forward law nor a physical request claims depth there.
    #[test]
    fn center_vibrato_step_1_gives_no_depth() {
        let center = &SG_MG1_DEPTH[1];
        for cc in [0u8, 1] {
            let r = center.forward(f64::from(cc_to_unit(cc)));
            assert!(r.value.abs() < 0.01 && r.range == Range::Measured, "step {cc}: {r:?}");
        }
        assert!((center.forward(2.0 / 127.0).value - 3.0).abs() < 1e-9);
        for asked in [1.0, 1.4] {
            let phys: PhysicalPatch = serde_json::from_value(serde_json::json!({"panel_2": {"sg_mod_mg1_cents": asked}})).unwrap();
            let (_, conv) = resolve_physical(&PartialSemanticPatch::default(), &phys).unwrap();
            let c = &conv[0];
            assert_eq!(c.cc_value, 1, "{asked} cents is nearest step 1: {c:?}");
            assert!(c.expected.abs() < 0.01, "step 1 is expected to give 0 cents, as measured: {c:?}");
        }
    }

    #[test]
    fn physical_settings_become_knobs_with_their_flags() {
        let phys: PhysicalPatch = serde_json::from_value(serde_json::json!({
            "all_panels": {"cutoff_hz": 2058.0, "mg1_rate_hz": 32.5, "sg_mod_mg1_cents": 12.0},
            "panel_3": {"reso_1_hz": 250.0, "cutoff_hz": 100000.0}
        }))
        .unwrap();
        let (knobs, conv) = resolve_physical(&PartialSemanticPatch::default(), &phys).unwrap();
        let all = knobs.all_panels.as_ref().unwrap();
        assert_eq!(all.cutoff, Some(cc_to_unit(51)), "0.4 is CC 51");
        assert_eq!(all.mg1_freq, Some(cc_to_unit(76)), "0.6 is CC 76");
        // Vibrato goes through each panel's own law.
        let depth = |i: usize| knobs.panel(i).unwrap().sg_mod_mg1.unwrap();
        assert!(depth(1) > depth(0), "CENTER's dead zone needs more knob: {} {}", depth(1), depth(0));
        assert_eq!(knobs.panel(2).unwrap().cutoff, Some(1.0), "panel_3 beats all_panels");
        let flag = |field: &str, scope: &str| conv.iter().find(|c| c.asked_field == field && c.scope == scope).unwrap().range;
        assert_eq!(flag("cutoff_hz", "all_panels"), Range::Measured);
        assert_eq!(flag("cutoff_hz", "panel_3"), Range::Clamped);
        assert_eq!(flag("reso_1_hz", "panel_3"), Range::Extrapolated);
        assert_eq!(flag("sg_mod_mg1_cents", "panel_2 from all_panels"), Range::Measured);
        let sem = SemanticPatch::default().applied(&knobs);
        assert_eq!(sem.panels[0].cutoff, cc_to_unit(51));
        assert_eq!(sem.panels[2].cutoff, 1.0);
    }

    #[test]
    fn a_knob_and_its_physical_field_at_the_same_level_are_refused() {
        let knobs: PartialSemanticPatch = serde_json::from_value(serde_json::json!({"all_panels": {"cutoff": 0.3}})).unwrap();
        let phys: PhysicalPatch = serde_json::from_value(serde_json::json!({"all_panels": {"cutoff_hz": 900.0}})).unwrap();
        let e = resolve_physical(&knobs, &phys).unwrap_err();
        assert!(e.contains("cutoff") && e.contains("cutoff_hz"), "{e}");

        let knobs: PartialSemanticPatch = serde_json::from_value(serde_json::json!({"panel_2": {"sg_mod_mg1": 0.02}})).unwrap();
        let phys: PhysicalPatch = serde_json::from_value(serde_json::json!({"panel_2": {"sg_mod_mg1_cents": 10.0}})).unwrap();
        assert!(resolve_physical(&knobs, &phys).is_err());

        // A panel's own knob beats a physical all_panels setting, as it beats a knob one.
        let phys: PhysicalPatch = serde_json::from_value(serde_json::json!({"all_panels": {"sg_mod_mg1_cents": 10.0}})).unwrap();
        let (out, conv) = resolve_physical(&knobs, &phys).unwrap();
        assert_eq!(out.panel(1).unwrap().sg_mod_mg1, Some(0.02));
        assert!(conv.iter().all(|c| !c.scope.starts_with("panel_2")), "{conv:?}");
    }

    /// Knobs read back as physical units through each panel's own law, flagged where the reading
    /// lies past the measured points, and the field names list the ten physical fields.
    #[test]
    fn a_panels_knobs_read_as_physical_units() {
        let mut p = crate::semantic::PanelParams { cutoff: 0.3, mg1_freq: 0.1, sg_mod_mg1: 1.0 / 127.0, ..Default::default() };
        let (left, ext) = physical_of_panel(&p, 0, CUTOFF_KEY);
        assert_eq!((left.cutoff_hz, left.mg1_rate_hz, left.sg_mod_mg1_cents), (Some(1083.0), Some(0.34), Some(4.0)));
        assert!(!ext.contains(&"cutoff_hz") && !ext.contains(&"sg_mod_mg1_cents"), "{ext:?}");
        assert_eq!(physical_of_panel(&p, 1, CUTOFF_KEY).0.sg_mod_mg1_cents, Some(0.0), "CENTER's first step is in its dead zone");
        assert_eq!(physical_of_panel(&p, 2, CUTOFF_KEY).0.sg_mod_mg1_cents, Some(1.0));
        p.cutoff = 0.9;
        let (left, ext) = physical_of_panel(&p, 0, CUTOFF_KEY);
        assert!(ext.contains(&"cutoff_hz") && left.cutoff_hz.unwrap() > 8612.0, "past 0.7 is read on: {ext:?}");
        assert_eq!(physical_value(&left, "mg1_rate_hz"), Some(0.34));
        assert_eq!(physical_value(&left, "volume_db"), None);
        let names: Vec<&str> = physical_fields().map(|(n, _)| n).collect();
        assert_eq!(names.len(), 10);
        assert_eq!(physical_fields().find(|f| f.0 == "em_attack_ms"), Some(("em_attack_ms", "ms")));
    }

    /// The cutoff on a key reads that key's own table: knob 0.3 is 3890 Hz on B5, where the A3
    /// table alone said 1083 Hz, 1.84 octaves low. The two differ on any key but 57.
    #[test]
    fn the_cutoff_in_hz_follows_the_key_through_the_measured_tables() {
        let b5 = cutoff_on_key(83);
        assert_eq!(b5.forward(0.3), Reading { value: 3890.0, range: Range::Measured }, "B5's own table at 0.3");
        assert_eq!(b5.forward(0.5).range, Range::Measured);
        assert_eq!(b5.forward(0.6).range, Range::Extrapolated, "B5 was measured from 0.18 to 0.5");
        let c4 = cutoff_on_key(60);
        assert!((c4.forward(0.4).value - 2300.0).abs() < 1e-6, "{:?}", c4.forward(0.4));
        // Asked in Hz, the knob sent depends on the key: 3890 Hz is 0.3 on B5 and past 0.6 on A3.
        let on = |key: Option<u8>| {
            let phys = PhysicalPatch { all_panels: Some(PhysicalPanelParams { cutoff_hz: Some(3890.0), ..Default::default() }), key, ..Default::default() };
            resolve_physical(&PartialSemanticPatch::default(), &phys).unwrap().1.remove(0)
        };
        let (b5c, a3c) = (on(Some(83)), on(None));
        assert_eq!((b5c.cc_value, b5c.key, b5c.range), (unit_to_cc(0.3), Some(83), Range::Measured), "{b5c:?}");
        assert_eq!(a3c.key, Some(CUTOFF_KEY), "no key named reads A3: {a3c:?}");
        assert!(a3c.knob > 0.5, "on A3 3890 Hz needs about 0.51: {a3c:?}");
        // A key between the tables reads between them, measured where both were measured.
        let mid = cutoff_on_key(70).forward(0.3);
        assert!(mid.value > 1300.0 && mid.value < 3890.0 && mid.range == Range::Measured, "{mid:?}");
        assert_eq!(cutoff_on_key(70).forward(0.55).range, Range::Extrapolated, "B5 stops at 0.5");
        // Past the measured keys nothing is measured; 85% tracking reads on.
        let high = cutoff_on_key(95).forward(0.3);
        assert_eq!(high.range, Range::Extrapolated);
        assert!((high.value / 3890.0 - 2f64.powf(0.85)).abs() < 1e-9, "{high:?}");
        // The atlas reads the knob on the key a take played, and flags a balance nothing was measured at.
        let mut p = crate::semantic::PanelParams { cutoff: 0.3, ..Default::default() };
        assert_eq!(physical_of_panel(&p, 0, 83).0.cutoff_hz, Some(3890.0));
        p.kbd_filter_balance = 0.5;
        assert!(physical_of_panel(&p, 0, 83).1.contains(&"cutoff_hz"), "the tables were measured at balance 0");
        let bad = PhysicalPatch { key: Some(200), all_panels: Some(PhysicalPanelParams { cutoff_hz: Some(500.0), ..Default::default() }), ..Default::default() };
        assert!(resolve_physical(&PartialSemanticPatch::default(), &bad).unwrap_err().contains("not a MIDI key"));
    }

    /// The curve built for each key gives exactly what the tables give at every 7-bit step, rises
    /// at every step, and on key 57 is the A3 law itself, flags included.
    #[test]
    fn the_curve_on_every_key_is_the_tables_read_exactly() {
        for key in 0..=127u8 {
            let c = cutoff_on_key(key);
            let mut last = 0.0;
            for cc in 0..=127u8 {
                let k = f64::from(cc_to_unit(cc));
                let v = c.forward(k).value;
                let want = cutoff_hz_on_key(k, f64::from(key));
                assert!((v / want - 1.0).abs() < 1e-9, "key {key} cc {cc}: {v} not {want}");
                assert!(v > last, "key {key} not rising at cc {cc}");
                last = v;
                let back = c.inverse(v);
                assert!((back.knob - k).abs() < 1e-9, "key {key} cc {cc}: {back:?}");
            }
        }
        for cc in 0..=127u8 {
            let k = f64::from(cc_to_unit(cc));
            let (a, b) = (CUTOFF.forward(k), cutoff_on_key(CUTOFF_KEY).forward(k));
            assert!((a.value / b.value - 1.0).abs() < 1e-9 && a.range == b.range, "cc {cc}: {a:?} {b:?}");
        }
    }

    /// Every curve says where its points came from: a date, how, and batches that cover its
    /// measured knobs. A field not written down at the time stays None.
    #[test]
    fn every_curve_carries_its_provenance() {
        let mut curves = all();
        curves.extend([&CUTOFF_C4, &CUTOFF_B5, cutoff_on_key(70), &CH_VOLUME, &EM_SUSTAIN]);
        for c in curves {
            assert!(!c.provenance.is_empty(), "{} ({}) has no provenance", c.field, c.what);
            for p in c.provenance {
                let date = p.date.as_bytes();
                assert!(date.len() == 10 && date[4] == b'-' && date[7] == b'-', "{}: date {:?}", c.field, p.date);
                assert!(!p.how.is_empty() && p.knobs.0 <= p.knobs.1, "{}: {p:?}", c.field);
            }
            let (low, high) = c.measured_knobs();
            let covered = |k: f64| c.provenance.iter().any(|p| k >= p.knobs.0 - 1e-9 && k <= p.knobs.1 + 1e-9);
            assert!(covered(low) && covered(high), "{}: measured {low} to {high}, provenance {:?}", c.field, c.provenance);
        }
        for t in CUTOFF_TABLES {
            assert_eq!(t.provenance[0].keys.len(), 1, "a cutoff table names its one key");
        }
        let json = serde_json::to_value(CUTOFF.provenance[0]).unwrap();
        assert_eq!((json["keys"].clone(), json["footage"].clone(), json["minutes_on"].clone()), (serde_json::json!([57]), serde_json::json!("16'"), serde_json::Value::Null));
    }

    /// The -6 dB reading: each harmonic against the open take, smoothed over three with zero
    /// past the ends, the first under -6 dB.
    #[test]
    fn the_cutoff_point_is_the_first_harmonic_6_db_down_after_smoothing() {
        let open = vec![1.0; 10];
        // Harmonic 4 alone is 9 dB down: smoothed with 0 and 0 it is -3 dB, not a crossing.
        let mut take = open.clone();
        take[3] = 10f64.powf(-9.0 / 20.0);
        assert_eq!(cutoff_point(&open, &take, 100.0), None);
        // From harmonic 4 on, 9 dB down: harmonic 4 smooths to -6 dB (not under), harmonic 5 to -9.
        for t in take.iter_mut().skip(3) {
            *t = 10f64.powf(-9.0 / 20.0);
        }
        assert_eq!(cutoff_point(&open, &take, 100.0), Some((5, 500.0)));
        // The end is padded with 0 dB, as numpy's "same" mode pads.
        let mut last = open.clone();
        last[9] = 10f64.powf(-30.0 / 20.0);
        assert_eq!(cutoff_point(&open, &last, 100.0), Some((9, 900.0)), "-30 / 3 is -10 at harmonic 9");
    }

    /// The readings the pot law table was built from are in the repo, one file per panel the
    /// table names, each holding as many readings as the table says it was built from.
    #[test]
    fn the_pot_law_readings_ship_beside_the_table() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let table: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(root.join(crate::pot_law::TABLE_PATH)).unwrap()).unwrap();
        let panels = table["source"]["panels"].as_object().expect("the table names its sources per panel");
        assert_eq!(panels.len(), 3);
        for (panel, source) in panels {
            let files = source["files"].as_array().unwrap();
            let mut rows = 0;
            for f in files {
                let path = root.join(POT_LAW_READINGS).join(f.as_str().unwrap());
                let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{panel}: {} is not in the repo: {e}", path.display()));
                let mut lines = text.lines();
                assert_eq!(lines.next(), Some("pot,ten_bit,cents"), "{}", path.display());
                rows += lines.filter(|l| !l.trim().is_empty()).count();
            }
            assert_eq!(Some(rows as u64), source["readings"].as_u64(), "{panel}: rows against the table's readings count");
        }
    }
}
