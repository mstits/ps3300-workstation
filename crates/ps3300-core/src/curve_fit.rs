//! Fit one panel's knob law from recorded (knob, value) points, in the same shapes as the
//! unit-wide laws in `curves.rs`: a straight line in log10 of the value where the shipped curve is
//! one (the resonator bands), and a monotone table everywhere else, interpolated the same way.
//!
//! No tool calls it now: the one that took the points with its call was removed, since no tool
//! used its fits. It stays for the sweep that plays each knob on the synth and records the points,
//! which is not built, so nothing it fits has been measured.
//!
//! A fit names the key and footage its sweep sounded ([`Sounding`]) and keeps them. The cutoff
//! follows the key (`curves.rs`), so a cutoff sweep is set against the cutoff read on its own key
//! (`curves::cutoff_on_key`), not the A3 table: knob 0.4 is 2058 Hz on A3 (57) and 6321 Hz on B5
//! (83). The footage does not move the cutoff, but it sets the note's harmonics and so the one
//! harmonic a -6 dB reading resolves; it is kept with the fit.

use serde::{Deserialize, Serialize};

use crate::curves::{self, Curve, Interp, Range, Setting, Shape};

/// The footages a panel's SCALE sets, as the measured record writes them.
pub const FOOTAGES: [&str; 4] = ["16'", "8'", "4'", "2'"];

/// The key and footage a sweep sounded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sounding<'a> {
    /// The MIDI key played, 0 to 127.
    pub key: u8,
    /// The panel's footage: one of [`FOOTAGES`].
    pub footage: &'a str,
}

/// What a sweep passed to [`fit`] is documented as sounding: the key and footage of the A3 cutoff
/// table (`curves::CUTOFF`, key 57 at 16'), since its points carry neither. Where a
/// sweep was played on another key this stands in for it and the cutoff comparison is off by the
/// key's tracking; a sweep that names its key goes through [`fit_on`].
pub const A3_SWEEP: Sounding<'static> = Sounding { key: curves::CUTOFF_KEY, footage: "16'" };

/// One recorded reading: the knob as sent and what it gave, in the curve's unit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub knob: f64,
    pub value: f64,
}

/// The fitted law.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FittedLaw {
    /// value = 10^(a + b * knob), least squares in log10 of the value.
    Exp10 { a: f64, b: f64 },
    /// (knob, value) pairs, knob ascending and value strictly ascending, read between points the
    /// way the shipped curve reads its table (in log10 of the value, or linearly).
    Table { points: Vec<(f64, f64)> },
}

/// One panel's fitted curve for one knob.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FittedCurve {
    /// The semantic field, as in `curves.rs` ("cutoff", "reso_2", "mg1_freq" ...).
    pub field: String,
    /// 1 LEFT, 2 CENTER, 3 RIGHT.
    pub panel: u8,
    pub unit: String,
    pub law: FittedLaw,
    /// True when values are read in log10 (frequencies, rates, times).
    pub log: bool,
    /// Lowest and highest knob recorded.
    pub measured_knobs: (f64, f64),
    pub points_used: usize,
    /// Recorded knobs whose value broke the rising order and were averaged with a neighbour.
    pub pooled: usize,
    /// RMS distance from the recorded points: cents for a log curve, the curve's unit otherwise.
    pub rms_residual: f64,
    /// Largest distance from the shipped unit-wide curve over the recorded knobs, in the same unit:
    /// for cutoff, the curve read on `key`.
    pub max_from_shipped: f64,
    /// The MIDI key the sweep played. `None` on a fit kept before keys were recorded, which was
    /// set against the A3 table (key 57).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<u8>,
    /// The panel's footage while the sweep played, e.g. "16'". `None` on a fit kept before it
    /// was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at_unix_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes_since_power_on: Option<f32>,
}

/// Cents in one unit of log10.
const CENTS_PER_DECADE: f64 = 1200.0 * std::f64::consts::LOG2_10;

/// The shipped curve a field is fitted against, for panel index 0 to 2, on MIDI key `key`. For
/// cutoff that is the cutoff read on the key (`curves::cutoff_on_key`: the table of a measured
/// key, the tables read between measured keys, 85% tracking past them), since the cutoff follows
/// the key; on key 57 it is the A3 table. No other field's curve moves with the key.
pub fn shipped(field: &str, panel: usize, key: u8) -> Option<&'static Curve> {
    if field == "sg_mod_mg1" {
        return curves::SG_MG1_DEPTH.get(panel);
    }
    if field == "cutoff" {
        return Some(curves::cutoff_on_key(key));
    }
    curves::all().into_iter().find(|c| c.field == field)
}

/// The fields that can be fitted.
pub fn fields() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = curves::all().into_iter().map(|c| c.field).collect();
    v.dedup();
    v
}

impl FittedCurve {
    fn g(&self, v: f64) -> f64 {
        if self.log { v.log10() } else { v }
    }

    fn ungate(&self, g: f64) -> f64 {
        if self.log { 10f64.powf(g) } else { g }
    }

    /// The shipped curve this fit stands in for, when the fit cannot be read: a table needs two
    /// points or more, and [`fit`] writes no shorter one, but a profile file is read as it stands.
    fn shipped_instead(&self) -> Option<&'static Curve> {
        match &self.law {
            FittedLaw::Table { points } if points.len() < 2 => self.shipped(),
            _ => None,
        }
    }

    fn shipped(&self) -> Option<&'static Curve> {
        shipped(&self.field, usize::from(self.panel.saturating_sub(1)), self.key.unwrap_or(curves::CUTOFF_KEY))
    }

    /// The value at `knob`, extending the end segments past the recorded range. A table too short
    /// to read gives the shipped curve's value, and NaN for a field with no shipped curve.
    pub fn forward(&self, knob: f64) -> f64 {
        if let Some(c) = self.shipped_instead() {
            return c.forward(knob).value;
        }
        match &self.law {
            FittedLaw::Exp10 { a, b } => 10f64.powf(a + b * knob),
            FittedLaw::Table { points } if points.len() < 2 => f64::NAN,
            FittedLaw::Table { points } => {
                let p: Vec<(f64, f64)> = points.iter().map(|&(k, v)| (k, self.g(v))).collect();
                let i = p.windows(2).position(|w| knob <= w[1].0).unwrap_or(p.len() - 2);
                let ((k0, g0), (k1, g1)) = (p[i], p[i + 1]);
                self.ungate(g0 + (g1 - g0) * (knob - k0) / (k1 - k0))
            }
        }
    }

    /// The knob that gives `value` on this panel: the fitted law read backwards, its end segments
    /// extended past the recorded knobs, held to the knob's travel. The range says whether the
    /// knob falls among the recorded knobs (measured), past them (extrapolated), or at an end of
    /// travel because the value is out of reach (clamped). A table too short to read is read off the
    /// shipped curve, as in [`Self::forward`].
    pub fn inverse(&self, value: f64) -> Setting {
        const EPS: f64 = 1e-9;
        if let Some(c) = self.shipped_instead() {
            return c.inverse(value);
        }
        let travel = self.shipped().map_or((0.0, 1.0), |c| c.travel);
        let out_of_reach = |k: f64| Setting { knob: k, range: Range::Clamped };
        if !value.is_finite() || ((self.log || matches!(self.law, FittedLaw::Exp10 { .. })) && value <= 0.0) {
            return out_of_reach(travel.0);
        }
        let k = match &self.law {
            FittedLaw::Exp10 { a, b } => (value.log10() - a) / b,
            FittedLaw::Table { points } if points.len() < 2 => return out_of_reach(travel.0),
            FittedLaw::Table { points } => {
                let p: Vec<(f64, f64)> = points.iter().map(|&(k, v)| (k, self.g(v))).collect();
                let g = self.g(value);
                let i = p.windows(2).position(|w| g <= w[1].1).unwrap_or(p.len() - 2);
                let ((k0, g0), (k1, g1)) = (p[i], p[i + 1]);
                k0 + (k1 - k0) * (g - g0) / (g1 - g0)
            }
        };
        if k < travel.0 - EPS {
            return out_of_reach(travel.0);
        }
        if k > travel.1 + EPS {
            return out_of_reach(travel.1);
        }
        let measured = k >= self.measured_knobs.0 - EPS && k <= self.measured_knobs.1 + EPS;
        Setting { knob: k.clamp(travel.0, travel.1), range: if measured { Range::Measured } else { Range::Extrapolated } }
    }

    /// Distance between two values in the unit residuals are reported in.
    fn distance(&self, a: f64, b: f64) -> f64 {
        if self.log { (a.log10() - b.log10()).abs() * CENTS_PER_DECADE } else { (a - b).abs() }
    }
}

/// Pool adjacent violators: blocks of (knob sum, g sum, count) whose mean g rises strictly.
fn pool(points: &[(f64, f64)]) -> Vec<(f64, f64, usize)> {
    let mut blocks: Vec<(f64, f64, usize)> = Vec::new();
    for &(k, g) in points {
        blocks.push((k, g, 1));
        while blocks.len() >= 2 {
            let n = blocks.len();
            let (a, b) = (blocks[n - 2], blocks[n - 1]);
            if a.1 / a.2 as f64 >= b.1 / b.2 as f64 {
                blocks.truncate(n - 2);
                blocks.push((a.0 + b.0, a.1 + b.1, a.2 + b.2));
            } else {
                break;
            }
        }
    }
    blocks
}

/// Fit `field` on panel index `panel` (0 to 2) from `points` recorded on [`A3_SWEEP`], as the
/// sweeps are documented.
pub fn fit(field: &str, panel: usize, points: &[Point]) -> Result<FittedCurve, String> {
    fit_on(field, panel, A3_SWEEP, points)
}

/// Fit `field` on panel index `panel` (0 to 2) from `points` a sweep recorded on `on`'s key and
/// footage, against the shipped curve on that key, and keep both on the fit.
pub fn fit_on(field: &str, panel: usize, on: Sounding<'_>, points: &[Point]) -> Result<FittedCurve, String> {
    if panel > 2 {
        return Err(format!("panel {} does not exist; use 1, 2 or 3", panel + 1));
    }
    if on.key > 127 {
        return Err(format!("key {} is not a MIDI key", on.key));
    }
    if !FOOTAGES.contains(&on.footage) {
        return Err(format!("footage {:?} is not one a panel sets: {}", on.footage, FOOTAGES.join(", ")));
    }
    let Some(curve) = shipped(field, panel, on.key) else {
        return Err(format!("no curve named {field:?}; fields that fit: {}", fields().join(", ")));
    };
    let log = curve.interp == Interp::Log;
    let (lo, hi) = curve.travel;
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for p in points {
        if !p.knob.is_finite() || !p.value.is_finite() || p.knob < lo || p.knob > hi {
            return Err(format!("{field}: knob {} or value {} is not a number in the knob's travel {lo} to {hi}", p.knob, p.value));
        }
        if log && p.value <= 0.0 {
            return Err(format!("{field}: value {} at knob {} must be above 0 for a {} curve", p.value, p.knob, curve.unit));
        }
        pts.push((p.knob, if log { p.value.log10() } else { p.value }));
    }
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Repeated knobs become one point at their mean value.
    let mut merged: Vec<(f64, f64, usize)> = Vec::new();
    for &(k, g) in &pts {
        match merged.last_mut() {
            Some(m) if (m.0 - k).abs() < 1e-9 => {
                m.1 += g;
                m.2 += 1;
            }
            _ => merged.push((k, g, 1)),
        }
    }
    let distinct: Vec<(f64, f64)> = merged.iter().map(|&(k, g, n)| (k, g / n as f64)).collect();
    let exp10 = matches!(curve.shape, Shape::Exp10 { .. });
    let need = if exp10 { 3 } else { 2 };
    if distinct.len() < need {
        return Err(format!("{field}: {} distinct knob settings recorded; at least {need} are needed", distinct.len()));
    }
    let mut out = FittedCurve {
        field: field.to_string(),
        panel: panel as u8 + 1,
        unit: curve.unit.to_string(),
        law: FittedLaw::Table { points: Vec::new() },
        log,
        measured_knobs: (distinct[0].0, distinct[distinct.len() - 1].0),
        points_used: pts.len(),
        pooled: 0,
        rms_residual: 0.0,
        max_from_shipped: 0.0,
        key: Some(on.key),
        footage: Some(on.footage.to_string()),
        measured_at_unix_s: None,
        minutes_since_power_on: None,
    };
    if exp10 {
        let n = pts.len() as f64;
        let (mk, mg) = (pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n);
        let sxx: f64 = pts.iter().map(|p| (p.0 - mk).powi(2)).sum();
        let sxy: f64 = pts.iter().map(|p| (p.0 - mk) * (p.1 - mg)).sum();
        let b = sxy / sxx;
        if b <= 0.0 {
            return Err(format!("{field}: the recorded values fall as the knob rises; the knob raises it on this synth"));
        }
        out.law = FittedLaw::Exp10 { a: mg - b * mk, b };
    } else {
        let blocks = pool(&distinct);
        out.pooled = distinct.len() - blocks.len();
        if blocks.len() < 2 {
            return Err(format!("{field}: the recorded values never rise with the knob, so no rising curve fits them"));
        }
        let ungate = |g: f64| if log { 10f64.powf(g) } else { g };
        out.law = FittedLaw::Table { points: blocks.iter().map(|&(k, g, n)| (k / n as f64, ungate(g / n as f64))).collect() };
    }
    let raw = |g: f64| if log { 10f64.powf(g) } else { g };
    let sq: f64 = pts.iter().map(|&(k, g)| out.distance(out.forward(k), raw(g)).powi(2)).sum();
    out.rms_residual = (sq / pts.len() as f64).sqrt();
    out.max_from_shipped = distinct.iter().map(|&(k, _)| out.distance(out.forward(k), curve.forward(k).value)).fold(0.0, f64::max);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small fixed pseudo-random sequence in -1 to 1.
    fn jitter(seed: u32) -> impl FnMut() -> f64 {
        let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        move || {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            f64::from((x >> 8) & 0xFFFF) / 32_767.5 - 1.0
        }
    }

    #[test]
    fn a_resonator_band_law_comes_back_from_noisy_points() {
        // Spike (d), band 2: f = 10^(1.812 + 2.192 x). Record knob 0.3 to 1.0 with up to +/-20 cents
        // of reading noise and fit it back.
        let (a, b) = (1.812, 2.192);
        let mut noise = jitter(7);
        let pts: Vec<Point> = (0..15)
            .map(|i| {
                let knob = 0.3 + 0.05 * f64::from(i);
                let cents = 20.0 * noise();
                Point { knob, value: 10f64.powf(a + b * knob) * 2f64.powf(cents / 1200.0) }
            })
            .collect();
        let f = fit("reso_2", 1, &pts).unwrap();
        let FittedLaw::Exp10 { a: fa, b: fb } = f.law else { panic!("{f:?}") };
        assert!((fa - a).abs() < 0.01 && (fb - b).abs() < 0.015, "{fa} {fb}");
        assert!(f.rms_residual > 2.0 && f.rms_residual < 20.0, "residual in cents: {}", f.rms_residual);
        assert!(f.max_from_shipped < 10.0, "this band is the shipped band 2: {}", f.max_from_shipped);
        assert_eq!((f.panel, f.unit.as_str(), f.measured_knobs), (2, "Hz", (0.3, 1.0)));
        // A band 100 cents sharp of the shipped one reads as such.
        let sharp: Vec<Point> = pts.iter().map(|p| Point { knob: p.knob, value: p.value * 2f64.powf(100.0 / 1200.0) }).collect();
        let s = fit("reso_2", 1, &sharp).unwrap();
        assert!(s.max_from_shipped > 90.0 && s.max_from_shipped < 130.0, "{}", s.max_from_shipped);
    }

    #[test]
    fn a_table_fit_stays_rising_through_a_bad_reading() {
        // The shipped cutoff table, panel 3 reading 5% higher, with one reading at 0.35 that fell
        // below the one at 0.3 (a misread take).
        let truth = |k: f64| curves::CUTOFF.forward(k).value * 1.05;
        let mut pts: Vec<Point> = [0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7].iter().map(|&k| Point { knob: k, value: truth(k) }).collect();
        pts.push(Point { knob: 0.35, value: truth(0.3) * 0.9 });
        let f = fit("cutoff", 2, &pts).unwrap();
        assert_eq!(f.pooled, 1, "{f:?}");
        let FittedLaw::Table { points } = &f.law else { panic!() };
        assert!(points.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 < w[1].1), "{points:?}");
        // Away from the pooled pair the fit is the panel's own law: 5% is about 84 cents.
        for k in [0.1, 0.5, 0.65] {
            let cents = 1200.0 * (f.forward(k) / curves::CUTOFF.forward(k).value).log2();
            assert!((cents - 84.5).abs() < 1.0, "{k}: {cents}");
        }
        assert!(f.rms_residual > 10.0, "the misread point is far from the fit: {}", f.rms_residual);
    }

    #[test]
    fn repeated_knobs_average_and_linear_fields_fit_in_their_unit() {
        let pts = [
            Point { knob: 0.0, value: 0.12 },
            Point { knob: 0.1, value: 2.0 },
            Point { knob: 0.1, value: 2.2 },
            Point { knob: 0.5, value: 9.8 },
        ];
        let f = fit("mg2_freq", 0, &pts).unwrap();
        assert!(!f.log);
        let FittedLaw::Table { points } = &f.law else { panic!() };
        assert_eq!(points.len(), 3);
        assert!((points[1].1 - 2.1).abs() < 1e-9);
        assert!((f.rms_residual - (0.02f64 / 4.0).sqrt()).abs() < 1e-9, "two readings 0.1 Hz either side: {}", f.rms_residual);
        // The vibrato depth curve is per panel: CENTER's has a dead zone, so the same points sit
        // further from it than from LEFT's.
        let depth = [Point { knob: 0.0, value: 0.0 }, Point { knob: 1.0 / 127.0, value: 4.0 }, Point { knob: 2.0 / 127.0, value: 28.0 }];
        let left = fit("sg_mod_mg1", 0, &depth).unwrap();
        let center = fit("sg_mod_mg1", 1, &depth).unwrap();
        assert!(left.max_from_shipped < 1e-6 && center.max_from_shipped > 20.0, "{} {}", left.max_from_shipped, center.max_from_shipped);
    }

    #[test]
    fn unusable_points_are_refused_with_the_reason() {
        let one = [Point { knob: 0.5, value: 800.0 }, Point { knob: 0.5, value: 820.0 }];
        assert!(fit("reso_1", 0, &one).unwrap_err().contains("1 distinct"));
        let two = [Point { knob: 0.4, value: 500.0 }, Point { knob: 0.6, value: 1300.0 }];
        assert!(fit("reso_1", 0, &two).unwrap_err().contains("at least 3"), "a line needs a third point to show its error");
        let falling = [Point { knob: 0.3, value: 900.0 }, Point { knob: 0.5, value: 700.0 }, Point { knob: 0.7, value: 500.0 }];
        assert!(fit("reso_1", 0, &falling).unwrap_err().contains("fall"));
        assert!(fit("cutoff", 0, &falling).unwrap_err().contains("never rise"));
        assert!(fit("cutoff", 0, &[Point { knob: 0.2, value: 0.0 }, Point { knob: 0.4, value: 9.0 }]).unwrap_err().contains("above 0"));
        assert!(fit("cutoff", 0, &[Point { knob: 1.2, value: 50.0 }, Point { knob: 0.4, value: 90.0 }]).unwrap_err().contains("travel"));
        assert!(fit("volume", 0, &two).unwrap_err().contains("cutoff"), "the refusal lists the fields");
        assert!(fit("cutoff", 3, &two).unwrap_err().contains("panel 4"));
        assert!(fields().contains(&"reso_3") && fields().contains(&"sg_mod_mg1") && fields().contains(&"mg1_freq"));
    }

    #[test]
    fn the_inverse_reads_each_law_back_and_says_where_the_knob_falls() {
        // A table: the shipped cutoff law reading 5% higher, recorded from 0.1 to 0.7.
        let truth = |k: f64| curves::CUTOFF.forward(k).value * 1.05;
        let pts: Vec<Point> = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7].iter().map(|&k| Point { knob: k, value: truth(k) }).collect();
        let table = fit("cutoff", 0, &pts).unwrap();
        for k in [0.15, 0.42, 0.69] {
            let s = table.inverse(table.forward(k));
            assert!((s.knob - k).abs() < 1e-9 && s.range == Range::Measured, "{k}: {s:?}");
        }
        let past = table.inverse(table.forward(0.85));
        assert!((past.knob - 0.85).abs() < 1e-9 && past.range == Range::Extrapolated, "{past:?}");
        assert_eq!(table.inverse(1e9).range, Range::Clamped);
        assert_eq!(table.inverse(-5.0), Setting { knob: 0.0, range: Range::Clamped });
        // The panel's own law, not the shipped one: the same frequency needs a lower knob.
        let hz = curves::CUTOFF.forward(0.4).value;
        assert!(table.inverse(hz).knob < curves::CUTOFF.inverse(hz).knob);

        // An exp10 law: resonator band 2 as spike (d) gave it, f = 10^(1.812 + 2.192 x).
        let law = |k: f64| 10f64.powf(1.812 + 2.192 * k);
        let pts: Vec<Point> = [0.3, 0.5, 0.7, 0.9].iter().map(|&k| Point { knob: k, value: law(k) }).collect();
        let reso = fit("reso_2", 1, &pts).unwrap();
        let s = reso.inverse(law(0.6));
        assert!((s.knob - 0.6).abs() < 1e-9 && s.range == Range::Measured, "{s:?}");
        assert_eq!(reso.inverse(law(0.1)).range, Range::Extrapolated);
    }

    /// A profile file edited down to a table of no points or one still reads: the shipped curve
    /// stands in for it, both ways, and a field nothing ships a curve for reads as nothing. Seen
    /// failing with the last segment taken from the table's length unchecked, which panics.
    #[test]
    fn a_table_too_short_to_read_gives_the_shipped_curve() {
        let pts: Vec<Point> = [0.1, 0.4, 0.7].iter().map(|&k| Point { knob: k, value: curves::CUTOFF.forward(k).value * 1.05 }).collect();
        let whole = fit("cutoff", 0, &pts).unwrap();
        let hz = curves::CUTOFF.forward(0.5).value;
        for points in [vec![], vec![(0.4, 500.0)]] {
            let short = FittedCurve { law: FittedLaw::Table { points }, ..whole.clone() };
            assert_eq!(short.forward(0.5), hz);
            assert_eq!(short.inverse(hz), curves::CUTOFF.inverse(hz));
            let unknown = FittedCurve { field: "no_such_field".into(), ..short };
            assert!(unknown.forward(0.5).is_nan());
            assert_eq!(unknown.inverse(hz), Setting { knob: 0.0, range: Range::Clamped });
        }
    }

    /// A cutoff sweep on B5 (83, 8') is set against the cutoff read on B5, not
    /// the A3 table, and the fit keeps its key and footage. Points that follow the B5 table sit on
    /// the shipped curve there; read on A3 the same points sit over 2200 cents off (knob 0.3 is
    /// 3890 Hz on B5 and 1083 Hz on A3). `fit` keeps the documented A3 sweep.
    #[test]
    fn a_cutoff_sweep_is_set_against_the_cutoff_on_its_own_key() {
        let b5: Vec<Point> = [0.18, 0.24, 0.3, 0.4, 0.5].iter().map(|&k| Point { knob: k, value: curves::CUTOFF_B5.forward(k).value }).collect();
        let on_b5 = fit_on("cutoff", 0, Sounding { key: 83, footage: "8'" }, &b5).unwrap();
        assert!(on_b5.max_from_shipped < 1.0, "the B5 table against the cutoff on B5: {} cents", on_b5.max_from_shipped);
        assert_eq!((on_b5.key, on_b5.footage.as_deref()), (Some(83), Some("8'")));
        let as_a3 = fit_on("cutoff", 0, A3_SWEEP, &b5).unwrap();
        let at_03 = 1200.0 * (3890.0f64 / 1083.0).log2();
        assert!(as_a3.max_from_shipped > at_03 - 1.0, "read on A3 the same points are {} cents off", as_a3.max_from_shipped);
        let documented = fit("cutoff", 0, &b5).unwrap();
        assert_eq!((documented.key, documented.footage.as_deref()), (Some(57), Some("16'")));
        assert_eq!(documented.max_from_shipped, as_a3.max_from_shipped);
        // The key and footage survive the profile's JSON, and a fit kept before them still reads.
        let back: FittedCurve = serde_json::from_str(&serde_json::to_string(&on_b5).unwrap()).unwrap();
        assert_eq!((back.key, back.footage.as_deref()), (Some(83), Some("8'")));
        let mut old = serde_json::to_value(&on_b5).unwrap();
        old.as_object_mut().unwrap().retain(|k, _| k != "key" && k != "footage");
        let old: FittedCurve = serde_json::from_value(old).unwrap();
        assert_eq!((old.key, old.footage), (None, None));
        assert!(fit_on("cutoff", 0, Sounding { key: 83, footage: "32'" }, &b5).unwrap_err().contains("footage \"32'\""));
        assert!(fit_on("cutoff", 0, Sounding { key: 200, footage: "8'" }, &b5).unwrap_err().contains("not a MIDI key"));
        // A curve that does not move with the key fits alike on any key.
        let law = |k: f64| 10f64.powf(1.812 + 2.192 * k);
        let pts: Vec<Point> = [0.3, 0.5, 0.7, 0.9].iter().map(|&k| Point { knob: k, value: law(k) }).collect();
        let (a, b) = (fit_on("reso_2", 1, A3_SWEEP, &pts).unwrap(), fit_on("reso_2", 1, Sounding { key: 83, footage: "8'" }, &pts).unwrap());
        assert_eq!(a.max_from_shipped, b.max_from_shipped);
    }
}
