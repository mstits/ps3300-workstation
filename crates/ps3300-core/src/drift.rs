//! The drift log: how each panel's tuning moves over hours and days.
//!
//! This unit's panels read 10 to 12 cents flat on average on the morning of 2026-12-09, and by
//! 12:35 UTC LEFT read C +10, G -9 and F -13 cents with its pots at 0 (`reference/measured-response.md`,
//! tuning calibration and Phase 1 checks). So every measurement of pitch is worth keeping with its
//! time. `calibrate_tuning` and `hold_beating_drone` append what they measured to one JSONL file
//! per unit beside the unit profiles, `<data dir>/ps3300/profiles/<unit>.drift.jsonl`, written
//! through a jail rooted there, oldest first, at most [`MAX_ENTRIES`] lines. [`report`] reads it
//! back as a trend per panel and per servo pair.
//!
//! What an entry holds:
//! - From `calibrate_tuning`, per panel measured: the mean cents off target over the keys read,
//!   with FINE and the pots as they were (`mean_cents`), and the same with FINE and the pots'
//!   nominal cents taken out (`bare_cents`), which is what the trend follows. The pot law is not
//!   exact (TEMPERAMENT +50 measured +52 and -100 measured -86), so `bare_cents` is exact only
//!   near pots 0.
//! - From `hold_beating_drone`: the trimmed panel against the reference panel, the cents their
//!   coincident partials sit apart beyond what the keys, FINE and the pots say (`pair`). One
//!   servo sees only the difference of two panels' drifts.
//! - From either, while `record_session` records: the session's name (`session`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::preset::safe_stem;
use crate::save_jail::{SaveJail, write_replacing};

/// Lines kept; the oldest go first.
pub const MAX_ENTRIES: usize = 5000;

/// One panel's pitch as one measurement read it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelDrift {
    /// Mean cents off target over the keys read, FINE and pots as set.
    pub mean_cents: f64,
    /// The same with FINE and the pots' nominal cents taken out: the panel's own pitch.
    pub bare_cents: f64,
    /// Keys the mean is over.
    pub keys: u32,
}

impl PanelDrift {
    /// From readings of (pitch class 0 to 11, cents off target), the targets, FINE and the pots.
    pub fn from_readings(readings: impl IntoIterator<Item = (usize, f64)>, target: &[f32; 12], fine: f32, pots: &[f32; 12]) -> Option<Self> {
        let (mut n, mut mean, mut bare) = (0u32, 0.0, 0.0);
        for (pc, c) in readings {
            let pc = pc % 12;
            n += 1;
            mean += c;
            bare += c + f64::from(target[pc]) - f64::from(fine) - f64::from(pots[pc]);
        }
        (n > 0).then(|| Self { mean_cents: mean / f64::from(n), bare_cents: bare / f64::from(n), keys: n })
    }
}

/// Two panels as a beat servo read them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairDrift {
    /// The trimmed panel, 1 to 3.
    pub panel: u8,
    /// The reference panel, 1 to 3.
    pub against: u8,
    /// Cents the trimmed partial sits above the reference partial beyond what the knobs say.
    pub cents: f64,
    /// The MIDI keys held on `panel` and on `against`. Each key has an error of its own, up to 17
    /// cents between two panels here (`reference/calibration/2026-12-09-before.json`), so two
    /// readings show a drift only where the keys are the same. A line from before keys were kept
    /// has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keys: Option<[u8; 2]>,
}

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriftEntry {
    pub at_unix_s: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minutes_since_power_on: Option<f64>,
    /// The tool that measured it.
    pub source: String,
    /// LEFT, CENTER, RIGHT.
    #[serde(default)]
    pub panels: [Option<PanelDrift>; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pair: Option<PairDrift>,
    /// The record_session session recording when it was measured, so a drift reading can be
    /// found beside the take it was heard in. The server fills it in as it appends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}

/// One unit's log.
#[derive(Debug, Clone)]
pub struct DriftLog {
    dir: PathBuf,
    key: String,
}

impl DriftLog {
    /// The log of the unit filed under `key`, in the profiles directory `dir`.
    pub fn new(dir: impl Into<PathBuf>, key: &str) -> Self {
        Self { dir: dir.into(), key: key.to_string() }
    }

    fn file_name(&self) -> String {
        format!("{}.drift.jsonl", safe_stem(&self.key))
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(self.file_name())
    }

    /// Every entry, oldest first, and how many lines did not read. No file is an empty log.
    pub fn read(&self) -> Result<(Vec<DriftEntry>, usize), String> {
        read_entries(&self.path())
    }

    /// Add `entry` at the end, dropping the oldest past [`MAX_ENTRIES`], and return the path.
    /// The file is written whole beside the old one and renamed onto it, through the jail.
    pub fn append(&self, entry: &DriftEntry) -> Result<PathBuf, String> {
        let jail = SaveJail::new("drift log", Some(self.dir.clone()), Vec::new()).require_extension("jsonl");
        let path = jail.resolve(&self.file_name()).map_err(|e| e.0)?;
        let text = std::fs::read_to_string(&path).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(String::new()) } else { Err(e) });
        let text = text.map_err(|e| format!("{}: {e}", path.display()))?;
        let mut lines: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
        lines.push(serde_json::to_string(entry).map_err(|e| e.to_string())?);
        let drop = lines.len().saturating_sub(MAX_ENTRIES);
        let mut out = lines[drop..].join("\n");
        out.push('\n');
        write_replacing(&path, out.as_bytes()).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }
}

fn read_entries(path: &Path) -> Result<(Vec<DriftEntry>, usize), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut skipped = 0;
    let entries = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).map_err(|_| skipped += 1).ok())
        .collect();
    Ok((entries, skipped))
}

/// How one series moved.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trend {
    pub entries: usize,
    pub first_unix_s: u64,
    pub last_unix_s: u64,
    pub first_cents: f64,
    pub last_cents: f64,
    pub change_cents: f64,
    /// Least-squares slope over wall time, once the entries span a minute.
    pub cents_per_hour: Option<f64>,
    /// Least-squares slope over time since power-on, from the entries that state it, once they
    /// span a minute of it.
    pub cents_per_hour_since_power_on: Option<f64>,
}

/// One servo pair's trend.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PairTrend {
    pub panel: u8,
    pub against: u8,
    /// The keys all its readings held ([`PairDrift::keys`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<[u8; 2]>,
    pub trend: Trend,
}

/// The log as a trend per panel and per pair.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DriftReport {
    pub entries: usize,
    /// LEFT, CENTER, RIGHT: `bare_cents` from calibrate_tuning entries.
    pub panels: [Option<Trend>; 3],
    pub pairs: Vec<PairTrend>,
}

fn slope_per_hour(points: &[(f64, f64)]) -> Option<f64> {
    let n = points.len() as f64;
    let (lo, hi) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
    if points.len() < 2 || hi - lo < 60.0 {
        return None;
    }
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sxy: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let sxx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    (sxx > 0.0).then(|| sxy / sxx * 3600.0)
}

/// `series` holds (entry, cents) in log order.
fn trend(series: &[(&DriftEntry, f64)]) -> Option<Trend> {
    let (first, last) = (series.first()?, series.last()?);
    let wall: Vec<(f64, f64)> = series.iter().map(|(e, c)| (e.at_unix_s as f64, *c)).collect();
    let power: Vec<(f64, f64)> = series.iter().filter_map(|(e, c)| e.minutes_since_power_on.map(|m| (m * 60.0, *c))).collect();
    Some(Trend {
        entries: series.len(),
        first_unix_s: first.0.at_unix_s,
        last_unix_s: last.0.at_unix_s,
        first_cents: first.1,
        last_cents: last.1,
        change_cents: last.1 - first.1,
        cents_per_hour: slope_per_hour(&wall),
        cents_per_hour_since_power_on: slope_per_hour(&power),
    })
}

/// The trend of every panel and every servo pair in `entries` (oldest first).
pub fn report(entries: &[DriftEntry]) -> DriftReport {
    let panels = std::array::from_fn(|i| {
        let series: Vec<(&DriftEntry, f64)> = entries.iter().filter_map(|e| e.panels[i].as_ref().map(|p| (e, p.bare_cents))).collect();
        trend(&series)
    });
    let of = |p: &PairDrift| (p.panel, p.against, p.keys);
    let mut held: Vec<_> = entries.iter().filter_map(|e| e.pair.as_ref().map(of)).collect();
    held.sort_unstable();
    held.dedup();
    let pairs = held
        .into_iter()
        .filter_map(|(panel, against, keys)| {
            let series: Vec<(&DriftEntry, f64)> = entries
                .iter()
                .filter_map(|e| e.pair.as_ref().filter(|p| of(p) == (panel, against, keys)).map(|p| (e, p.cents)))
                .collect();
            trend(&series).map(|trend| PairTrend { panel, against, keys, trend })
        })
        .collect();
    DriftReport { entries: entries.len(), panels, pairs }
}

/// The newest reading in `entries` of the pair `trim` against `against`, each a panel (1 to 3) and
/// the MIDI key it holds: when, and the cents the first sat above the second. A reading of the same
/// two the other way round counts, its sign turned. One on other keys, or with none kept, does not:
/// the difference would hold the keys' own errors.
pub fn last_pair(entries: &[DriftEntry], trim: (u8, u8), against: (u8, u8)) -> Option<(u64, f64)> {
    entries.iter().rev().find_map(|e| {
        let p = e.pair.as_ref()?;
        let [first, second] = p.keys?;
        match ((p.panel, first), (p.against, second)) {
            (a, b) if (a, b) == (trim, against) => Some((e.at_unix_s, p.cents)),
            (a, b) if (a, b) == (against, trim) => Some((e.at_unix_s, -p.cents)),
            _ => None,
        }
    })
}

/// What was seen, in words: how far a pitch moved since the reading at `then` (the time as the
/// person's clock shows it), and how long the synth has been on where that is known. It names no
/// cause, since nothing here measures one: no temperature is read.
pub fn moved_in_words(cents: f64, then: &str, on_for_min: Option<f64>) -> String {
    let moved = match (cents * 10.0).round() / 10.0 {
        0.0 => format!("the same as at {then}"),
        c => format!("{:.1} cents {} than at {then}", c.abs(), if c < 0.0 { "flatter" } else { "sharper" }),
    };
    match on_for_min.filter(|m| m.is_finite() && *m >= 1.0) {
        Some(m) if m >= 60.0 => format!("{moved}, the synth has been on for {} h {}", m as u64 / 60, m as u64 % 60),
        Some(m) => format!("{moved}, the synth has been on for {} min", m as u64),
        None => moved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        crate::test_dir::fresh(&format!("drift-{tag}"))
    }

    fn calibration(at: u64, minutes: Option<f64>, left: f64) -> DriftEntry {
        DriftEntry {
            at_unix_s: at,
            minutes_since_power_on: minutes,
            source: "calibrate_tuning".into(),
            panels: [Some(PanelDrift { mean_cents: left, bare_cents: left, keys: 12 }), None, None],
            pair: None,
            session: None,
        }
    }

    #[test]
    fn the_bare_pitch_takes_out_fine_and_the_pots() {
        // Two keys read +1 and -1 cents off a target of 0 with FINE +10 and those pots at +2 and -2:
        // the panel itself sits 10 cents flat.
        let mut pots = [0.0; 12];
        pots[0] = 2.0;
        pots[7] = -2.0;
        let d = PanelDrift::from_readings([(0, 1.0), (7, -1.0)], &[0.0; 12], 10.0, &pots).unwrap();
        assert_eq!((d.mean_cents, d.bare_cents, d.keys), (0.0, -10.0, 2));
        assert!(PanelDrift::from_readings([], &[0.0; 12], 0.0, &pots).is_none());
    }

    #[test]
    fn entries_append_in_order_and_read_back() {
        let d = dir("append");
        let log = DriftLog::new(&d, "mfr42-family00ee-member0001");
        assert_eq!(log.read().unwrap(), (Vec::new(), 0), "no file is an empty log");
        for (i, c) in [-12.0, -10.0, -9.0].into_iter().enumerate() {
            log.append(&calibration(1000 + 600 * i as u64, Some(10.0 * i as f64), c)).unwrap();
        }
        let path = log.path();
        assert!(path.starts_with(&d) && path.extension().is_some_and(|e| e == "jsonl"), "{}", path.display());
        let (entries, skipped) = log.read().unwrap();
        assert_eq!((entries.len(), skipped), (3, 0));
        assert_eq!(entries[2].panels[0].as_ref().unwrap().bare_cents, -9.0);
        // A line that does not read is counted and passed over.
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("not json\n");
        std::fs::write(&path, text).unwrap();
        assert_eq!(log.read().unwrap().1, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_log_keeps_the_newest_lines() {
        let d = dir("cap");
        let log = DriftLog::new(&d, "unit");
        let lines: Vec<String> = (0..MAX_ENTRIES).map(|i| serde_json::to_string(&calibration(i as u64, None, 0.0)).unwrap()).collect();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(log.path(), lines.join("\n") + "\n").unwrap();
        log.append(&calibration(99_999, None, 1.0)).unwrap();
        let (entries, _) = log.read().unwrap();
        assert_eq!((entries.len(), entries[0].at_unix_s, entries.last().unwrap().at_unix_s), (MAX_ENTRIES, 1, 99_999));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The words say what was read and when, and never why. Seen failing with the sign left out.
    #[test]
    fn a_move_is_told_as_seen_with_no_cause() {
        assert_eq!(moved_in_words(-2.1, "09:55", Some(100.0)), "2.1 cents flatter than at 09:55, the synth has been on for 1 h 40");
        assert_eq!(moved_in_words(0.84, "09:55", None), "0.8 cents sharper than at 09:55");
        assert_eq!(moved_in_words(-0.02, "09:55", Some(12.5)), "the same as at 09:55, the synth has been on for 12 min");
        for said in [moved_in_words(-2.1, "09:55", Some(100.0)), moved_in_words(5.0, "9 Dec 23:10", None)] {
            for cause in ["because", "warm", "cold", "temperature", "heat", "due to"] {
                assert!(!said.contains(cause), "{said}");
            }
        }
    }

    #[test]
    fn the_newest_reading_of_a_pair_is_found_either_way_round() {
        let pair = |at, panel, against, cents| held(at, (panel, 48), (against, 48), cents);
        let log = [pair(10, 3, 2, 4.0), pair(20, 2, 3, 1.5), pair(30, 2, 1, 9.0), calibration(40, None, 1.0)];
        assert_eq!(last_pair(&log, (3, 48), (2, 48)), Some((20, -1.5)));
        assert_eq!(last_pair(&log, (2, 48), (3, 48)), Some((20, 1.5)));
        assert_eq!(last_pair(&log, (3, 48), (1, 48)), None);
    }

    /// A pair as a servo logs it: (panel, key) against (panel, key).
    fn held(at: u64, (panel, first): (u8, u8), (against, second): (u8, u8), cents: f64) -> DriftEntry {
        let pair = PairDrift { panel, against, cents, keys: Some([first, second]) };
        DriftEntry { panels: [None, None, None], pair: Some(pair), ..calibration(at, None, 0.0) }
    }

    /// RIGHT less CENTER was -17 cents on C and -2 on C sharp on 2026-12-09. A pulse on C and then
    /// one on C sharp is not a drift of 15 cents: neither the last reading nor the trend puts the
    /// two together, and a line that kept no keys is compared with nothing. Seen failing with the
    /// keys left out of the comparison: C sharp was compared with C.
    #[test]
    fn two_keys_are_never_read_as_a_drift() {
        let mut old = held(5, (3, 48), (2, 48), 30.0);
        old.pair.as_mut().unwrap().keys = None;
        let log = [old, held(10, (3, 48), (2, 48), -17.0), held(3700, (3, 49), (2, 49), -2.0)];
        assert_eq!(last_pair(&log, (3, 48), (2, 48)), Some((10, -17.0)));
        assert_eq!(last_pair(&log, (3, 49), (2, 49)), Some((3700, -2.0)));
        assert_eq!(last_pair(&log, (3, 50), (2, 50)), None, "nothing was read on D");
        assert_eq!(last_pair(&log[..1], (3, 48), (2, 48)), None, "a line with no keys");
        let r = report(&log);
        assert_eq!(r.pairs.len(), 3);
        assert!(r.pairs.iter().all(|p| p.trend.change_cents == 0.0), "{r:?}");
        // A line written before the keys were kept still reads.
        let line = r#"{"at_unix_s":1,"source":"hold_beating_drone","pair":{"panel":3,"against":2,"cents":1.5}}"#;
        assert_eq!(serde_json::from_str::<DriftEntry>(line).unwrap().pair.unwrap().keys, None);
    }

    #[test]
    fn the_report_gives_each_panel_and_pair_a_trend() {
        // LEFT from -12 to -9 cents over 20 minutes: +9 cents an hour, by wall time and since power-on.
        let mut entries: Vec<DriftEntry> = [(0u64, -12.0), (600, -10.5), (1200, -9.0)]
            .into_iter()
            .map(|(t, c)| calibration(1_000_000 + t, Some(t as f64 / 60.0), c))
            .collect();
        entries.push(DriftEntry {
            at_unix_s: 1_000_100,
            minutes_since_power_on: None,
            source: "hold_beating_drone".into(),
            panels: [None, None, None],
            pair: Some(PairDrift { panel: 2, against: 1, cents: 3.0, keys: None }),
            session: None,
        });
        let r = report(&entries);
        let left = r.panels[0].as_ref().unwrap();
        assert_eq!((left.entries, left.change_cents), (3, 3.0));
        assert!((left.cents_per_hour.unwrap() - 9.0).abs() < 1e-9, "{left:?}");
        assert!((left.cents_per_hour_since_power_on.unwrap() - 9.0).abs() < 1e-9, "{left:?}");
        assert!(r.panels[1].is_none() && r.panels[2].is_none());
        assert_eq!(r.pairs.len(), 1);
        assert_eq!((r.pairs[0].panel, r.pairs[0].against, r.pairs[0].trend.entries), (2, 1, 1));
        assert_eq!(r.pairs[0].trend.cents_per_hour, None, "one entry has no slope");
    }
}
