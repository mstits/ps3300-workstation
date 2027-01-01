//! explore_region: a job that measures the sounds around the live patch and keeps each one in the
//! atlas. It moves 1 to 8 continuous knobs inside a box around their live values, at most 60
//! points: the live patch first (each knob held to its range), then a Halton sequence over the
//! box on the 7-bit grid, a point
//! that sends the same CCs as one already planned left out. Each point is one take of a held
//! key, read as measure reads a note plus the spectral centroid, and stored as an atlas line
//! with rating 0, the tags `explored` and the region's name, and the same physical summary a
//! rating gets, so query_atlas filters points and ratings alike. It sits on its own router
//! (`region_router`), joined to the main one in `server.rs`.
//!
//! Each take starts once the synth input has fallen quiet (`session_tools::wait_for_quiet`, the
//! wait a replay's take makes), so the last point's release tail is not in the next reading.
//! Every take goes through `admit` on the job's clone (the lease and the governor), names itself
//! explore_region on the window's strip, which reads it as MEASURING, and runs with the level
//! guard watching the hub's synth input; the guard cannot be switched off here. A trip sends
//! PANIC, which ends the run. A trajectory or MIDI file starting under the run ends it as well
//! (`measure::PlaybackWatch`, checked before and after each take): it rewrites the knobs every
//! tick, so the take it started in is not stored. The run is one undo step and puts back the patch
//! it started from, unless a playback took the sound over.
//!
//! The physical values a point reports are read as its take played: the cutoff on the key the
//! takes play (the key its atlas line keeps), and flagged extrapolated where the take's KBD FILTER
//! BALANCE is off 0, as the atlas line flags it.
//!
//! `recheck: "cutoff"` runs the same job as a re-check of a cutoff table (a three-point
//! re-check, kept inside this tool rather than a new one): on the table's key and footage, LEFT
//! alone, an open take (CUTOFF 1.0) and three of the table's own points, each held 900 ms and read
//! as the table's script read it where the record says how (`TableReading`: a Hann spectrum of
//! 32768 samples at 48 kHz from the script's start after the key, each harmonic against the open
//! take, `curves::cutoff_point`), and set against the table in cents. The A3 table's script was
//! cal_filter.py and the C4 table's cal_c4cut.py; the B5 table's method was not written down, and
//! its report says so. It stores nothing. Its takes end on every event an exploration's
//! do (a panic or the level guard, the governor, a playback starting, the window taking control
//! through `admit`), and an open take that reads nothing ends it, since every point is read against
//! that take. The base patch sets each panel's footage, a pitch field a drone servo holds
//! (`beat_tools::DroneClaims`), so before each take a drone on such a panel is asked to stop, as an
//! edit asks it. `minutes_since_power_on` is the caller's figure, advanced by the run's own time
//! at each take, kept on every point stored and on a recheck's report.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_audio::{Analyzer, NoteWindow};
use ps3300_audio::guard::GuardPolicy;
use ps3300_core::atlas::{AtlasEntry, Descriptors, EXPLORED_TAG, Explored};
use ps3300_core::codec::unit_to_cc;
use ps3300_core::curves::{self, Curve};
use ps3300_core::semantic::{PartialSemanticPatch, SemanticPatch};
use ps3300_core::trajectory::fold_note;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::atlas_tools::on_atlas;
use crate::clock::unix_ms;
use crate::jobs::JobFuture;
use crate::measure::{self, GestureOptions, GesturePlay, OnStart, PlaybackWatch};
use crate::search::{Param, Space};
use crate::search_tools::set_candidate;
use crate::server::{LevelGuardParams, Ps3300McpServer, Use, fail, ok, with_own_input};

mod lab;
pub use lab::LabPlan;

const TOOL: &str = "explore_region";
/// Most points, the live patch's included.
pub const MAX_POINTS: u32 = 60;
const DEFAULT_POINTS: u32 = 20;
const DEFAULT_RADIUS: f64 = 0.1;
const DEFAULT_KEY: u8 = 60;
const MIN_HOLD_MS: u64 = 400;
const MAX_HOLD_MS: u64 = 5000;
const DEFAULT_HOLD_MS: u64 = 1000;
/// Recording kept after the key is released, for its release.
const TAIL_MS: u64 = 400;
/// The level guard keeps watching this long after the key is released.
const GUARD_TAIL_MS: u64 = 1000;
/// Wall time a take uses beyond its sound: the recorder's pre-roll and the analysis.
const TAKE_OVERHEAD: Duration = Duration::from_millis(600);
/// The centroid is read from this long after the key starts to just before it is released.
const SETTLE_S: f32 = 0.15;
const END_TRIM_S: f32 = 0.05;
/// One base per knob for the Halton sequence.
const BASES: [u64; 8] = [2, 3, 5, 7, 11, 13, 17, 19];
/// Halton indices tried per point asked for before a small box is taken as full.
const TRIES_PER_POINT: u64 = 50;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegionKnob {
    /// The knob as scope.field: "panel_1.cutoff", "all_panels.reso_1", "mixer.ch2_volume". Continuous knobs only;
    /// switches, selectors and the pitch knobs (fine_cents, coarse_semitones, temperament_cents) stay out.
    pub field: String,
    /// [low, high] in knob units the points stay inside (0 to 1; -1 to 1 for the balance knobs). Default the whole
    /// travel. The box around the live value is cut to it.
    #[serde(default)]
    pub range: Option<[f64; 2]>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExploreRegionParams {
    /// The knobs to move, 1 to 8. Leave out with recheck.
    #[serde(default)]
    pub params: Vec<RegionKnob>,
    /// How far each knob moves from its live value either way, in knob units, 0.01 to 2. Default 0.1.
    #[serde(default)]
    pub radius: Option<f64>,
    /// Points to measure, the live patch first, 2 to 60. Default 20. Fewer when the box holds fewer distinct
    /// 7-bit settings. Each point is one take, charged to the governor (by default 60 takes in any 10 minutes and
    /// 30 minutes of sound in any hour, shared by every session), which can end the run sooner; a dry run's
    /// fits_governor says how many points it has room for now.
    #[serde(default)]
    pub takes: Option<u32>,
    /// MIDI key held for each take, folded into 48 to 96. Default 60.
    #[serde(default)]
    pub key: Option<u8>,
    /// How long the key is held, ms, 400 to 5000. Default 1000.
    #[serde(default)]
    pub hold_ms: Option<u64>,
    /// 1 LEFT, 2 CENTER, 3 RIGHT plays the key on that panel alone (multi-channel mode). Default every panel.
    #[serde(default)]
    pub panel: Option<u8>,
    /// The region's name: a tag on every point it stores, letters, digits, - and _, at most 40. Default "region".
    #[serde(default)]
    pub name: Option<String>,
    /// The atlas file to add the points to: a bare name ending in .jsonl. Default atlas.jsonl.
    #[serde(default)]
    pub atlas: Option<String>,
    /// The measured level guard's ceiling and hold. It is always on here: it watches the audio hub's synth input
    /// from each key's start to 1 s after its release and sends PANIC, which ends the run, when the peak stays over
    /// ceiling_dbfs for hold_ms. enabled false is refused.
    #[serde(default)]
    pub level_guard: Option<LevelGuardParams>,
    /// Audio input to record, by name or part of it. Default: the open Synth audio input; with none open the call is
    /// refused. Any other input needs Allow recording in the window.
    #[serde(default)]
    pub input_device: Option<String>,
    /// Input channel to record, 1-based. Default: the synth's, or 1 on another device. Any channel but the
    /// synth's needs input_device too.
    #[serde(default)]
    pub input_channel: Option<u16>,
    /// true returns the points it would measure, and plays and changes nothing.
    #[serde(default)]
    pub dry_run: Option<bool>,
    /// "cutoff" re-checks this unit's cutoff table instead of exploring, and stores nothing in the atlas: an open
    /// take (CUTOFF 1.0) and three of the table's own points on its key (57, 60 or 83; default 57) and footage, LEFT
    /// alone, sawtooth, PEAK, EXPAND, resonators, modulation and KBD balances at 0, each key held 900 ms as the
    /// tables' were. Each take's -6 dB point is read by the rule the A3 and C4 tables were read with (each harmonic
    /// against the open take, smoothed over three, the first under -6 dB), with that table's start and harmonic
    /// count, and set against the table in cents and in harmonics; one harmonic is the reading's resolution. The B5
    /// table's method was not written down, so on 83 the report's method says same_method_as_table false. Leave
    /// params, radius, takes and hold_ms out.
    #[serde(default)]
    pub recheck: Option<String>,
    /// Minutes since the synth was powered on, when known, 0 to 100000: the synth drifts as it warms up. Kept on
    /// every point stored and on a recheck's report, advanced by the run's own time at each take.
    #[serde(default)]
    pub minutes_since_power_on: Option<f64>,
}

impl ExploreRegionParams {
    fn hold(&self) -> u64 {
        if self.recheck.is_some() {
            return RECHECK_HOLD_MS;
        }
        self.hold_ms.unwrap_or(DEFAULT_HOLD_MS)
    }

    /// How long one take sounds, for the governor.
    fn sound(&self) -> Duration {
        Duration::from_millis(self.hold().clamp(MIN_HOLD_MS, MAX_HOLD_MS) + TAIL_MS)
    }
}

/// The radical inverse of `i` in `base`: the Halton sequence's coordinate.
fn radical_inverse(mut i: u64, base: u64) -> f64 {
    let (mut f, mut r) = (1.0, 0.0);
    while i > 0 {
        f /= base as f64;
        r += f * (i % base) as f64;
        i /= base;
    }
    r
}

/// The points of a region: `live` first, then Halton points over the box of `radius` around it
/// (cut to each knob's range), on the grid, none sending the same CCs as an earlier one.
pub(crate) fn plan_points(space: &Space, live: &[f64], radius: f64, n: usize) -> Vec<Vec<f64>> {
    let boxes: Vec<(f64, f64)> = space.params.iter().zip(live).map(|(p, &v)| ((v - radius).max(p.low), (v + radius).min(p.high))).collect();
    let mut out = vec![space.quantize(live)];
    let mut i = 1u64;
    while out.len() < n && i <= n as u64 * TRIES_PER_POINT {
        let x: Vec<f64> = boxes.iter().zip(BASES).map(|(&(lo, hi), b)| lo + (hi - lo) * radical_inverse(i, b)).collect();
        let x = space.quantize(&x);
        if !out.iter().any(|y| space.same(y, &x)) {
            out.push(x);
        }
        i += 1;
    }
    out
}

/// A name safe for a tag: letters, digits, - and _, at most 40.
fn region_name(name: Option<&str>) -> String {
    let n: String =
        name.unwrap_or("region").trim().chars().take(40).map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    if n.is_empty() { "region".into() } else { n }
}

/// The median of `v`, or `None` when it is empty.
fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    Some(v[v.len() / 2])
}

/// What one take of a held key sounded like: the note read as measure reads it, and the
/// median spectral centroid over the held part.
pub(crate) fn describe(samples: &[f32], sample_rate: u32, start_s: f32, hold_ms: u64, end_s: f32, expected_midi: f32) -> Descriptors {
    let an = Analyzer::new(sample_rate);
    let off_s = start_s + hold_ms as f32 / 1000.0;
    let a = an.analyze_note(samples, &NoteWindow { expected_midi, start_s, off_s, end_s });
    let centroid = median(an.centroid_track(samples, start_s + SETTLE_S, off_s - END_TRIM_S)).map(f32::round);
    Descriptors {
        verdict: a.verdict.to_string(),
        level_dbfs: a.level_dbfs,
        measured_hz: a.measured_hz,
        cents_off: a.cents_off,
        centroid_hz: centroid,
        harmonics_db: a.harmonics_db,
        noise_floor_db: a.noise_floor_db,
        attack_ms: a.attack_ms,
        sustain_db: a.sustain_db,
        release_ms: a.release_ms,
    }
}

/// Magnitudes of bins 0 to n/2 of the FFT of `x`, whose length is a power of two (radix 2,
/// iterative). ps3300-mcp has no FFT crate of its own, and the analysis crate keeps its own
/// spectra private.
fn magnitudes(x: &[f64]) -> Vec<f64> {
    let n = x.len();
    if n < 2 || !n.is_power_of_two() {
        return x.iter().map(|v| v.abs()).take(n / 2 + 1).collect();
    }
    let bits = n.trailing_zeros();
    let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
    for (i, &v) in x.iter().enumerate() {
        re[i.reverse_bits() >> (usize::BITS - bits)] = v;
    }
    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let twiddles: Vec<(f64, f64)> = (0..half).map(|j| (-2.0 * std::f64::consts::PI * j as f64 / len as f64).sin_cos()).collect();
        for start in (0..n).step_by(len) {
            for (j, &(s, c)) in twiddles.iter().enumerate() {
                let (a, b) = (start + j, start + j + half);
                let (tr, ti) = (re[b] * c - im[b] * s, re[b] * s + im[b] * c);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len *= 2;
    }
    (0..=n / 2).map(|k| re[k].hypot(im[k])).collect()
}

/// Harmonic magnitudes of `x` as `scripts/measure/harm.py` reads them: a Hann-windowed spectrum
/// (numpy's symmetric `hanning`), and for harmonic k the largest bin strictly within 1.5% of k f0,
/// 1e-9 where no bin is; harmonics 1 to 200, stopping past 0.9 of Nyquist. `x`'s length is the
/// spectrum's and is a power of two. `limit` is the most harmonics read.
pub(crate) fn harmonic_levels(x: &[f32], sample_rate: u32, f0: f64, limit: usize) -> Vec<f64> {
    let n = x.len();
    if n < 2 || f0.is_nan() || f0 <= 0.0 {
        return Vec::new();
    }
    let w: Vec<f64> = x
        .iter()
        .enumerate()
        .map(|(i, &v)| f64::from(v) * (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos()))
        .collect();
    let mags = magnitudes(&w);
    let bin_hz = f64::from(sample_rate) / n as f64;
    let mut out = Vec::new();
    for k in 1..=limit {
        let fk = k as f64 * f0;
        if fk > f64::from(sample_rate) / 2.0 * 0.9 {
            break;
        }
        let (lo, hi) = (fk * 0.985, fk * 1.015);
        let first = (lo / bin_hz).floor().max(0.0) as usize;
        let last = ((hi / bin_hz).ceil() as usize).min(mags.len() - 1);
        let peak = (first..=last).filter(|&b| (b as f64 * bin_hz) > lo && (b as f64 * bin_hz) < hi).map(|b| mags[b]).reduce(f64::max);
        out.push(peak.unwrap_or(1e-9));
    }
    out
}

/// A recheck's spectrum spans this long, or the largest power of two of samples under it: 32768
/// at 48 kHz, as cal_filter.py and cal_c4cut.py read.
const RECHECK_WINDOW_S: f32 = 32_768.0 / 48_000.0;
/// A recheck's key is held this long, as both scripts held theirs (900 ms). The window then runs
/// 83 ms (A3) or 133 ms (C4) past the release, into the recording's tail, as theirs did.
const RECHECK_HOLD_MS: u64 = 900;

/// The samples a recheck reads from a take: from `settle_s` after the key, the largest power of
/// two of samples that fits in `RECHECK_WINDOW_S`, whether or not the key is still held, as the
/// scripts cut theirs.
fn recheck_window(samples: &[f32], sample_rate: u32, start_s: f32, settle_s: f32) -> Option<&[f32]> {
    let sr = sample_rate as f32;
    let from = ((start_s + settle_s) * sr) as usize;
    let room = (RECHECK_WINDOW_S * sr) as usize;
    let n = if room == 0 { 0 } else { 1usize << (usize::BITS - 1 - room.leading_zeros()) };
    (n >= 1024 && from + n <= samples.len()).then(|| &samples[from..from + n])
}

/// What a recheck plays and reads on one table's key: three of the table's own points, the first
/// well above the note's first harmonics so the reading has harmonics to smooth over, and the
/// reading as the table's script made it, as far as the record says.
#[derive(Debug, Clone, Copy)]
struct TableReading {
    knobs: [f64; 3],
    /// From the key to the spectrum's start, s.
    settle_s: f32,
    /// Most harmonics read.
    harmonics: usize,
    /// The table was read this way, as far as its record goes.
    same_method: bool,
    /// How the table was read, and where this reading differs.
    against_table: &'static str,
}

fn table_reading(key: u8) -> Option<TableReading> {
    match key {
        57 => Some(TableReading {
            knobs: [0.2, 0.4, 0.6],
            settle_s: 0.3,
            harmonics: 200,
            same_method: true,
            against_table: "scripts/measure/cal_filter.py read the table with this hold, start, window, harmonic count and -6 dB \
                            rule. It found each onset in the recording in 50 ms frames, where this starts from the key, and read f0 \
                            with analyze.f0 on the window's first half, where this reads it as measure does",
        }),
        60 => Some(TableReading {
            knobs: [0.3, 0.4, 0.6],
            settle_s: 0.35,
            harmonics: 80,
            same_method: true,
            against_table: "scripts/measure/cal_c4cut.py read the table with this hold, start, window, harmonic count and -6 dB \
                            rule, from the onsets rig.aligned_starts found and on an f0 fixed at 257.6 Hz in the script, where this \
                            starts from the key and reads each take's own f0. The table's figures are written to two significant \
                            figures",
        }),
        83 => Some(TableReading {
            knobs: [0.18, 0.3, 0.45],
            settle_s: 0.3,
            harmonics: 200,
            // False by record, not by this unit: harm.py holds a harmonic reader (each harmonic's
            // peak within 1.5% of k f0) and an onset finder, no hold, start, open take, smoothing
            // or -6 dB rule, and no script in scripts/measure sweeps the cutoff on key 83.
            same_method: false,
            against_table: "the table was read with scripts/measure/harm.py's harmonic reader (reference/measured-response.md, \
                            Trance Lead); its hold, start, open take and smoothing were not written down: harm.py holds only \
                            the harmonic reader and an onset finder, and no script in scripts/measure sweeps the cutoff on this \
                            key. This reads the key as cal_filter.py read A3, so a difference here may be the method and not the \
                            unit, and same_method_as_table stays false on this key whatever the unit reads",
        }),
        _ => None,
    }
}

/// The footage a table names, as a patch names it.
fn footage_name(footage: Option<&str>) -> Option<&'static str> {
    match footage? {
        "16'" => Some("ft16"),
        "8'" => Some("ft8"),
        "4'" => Some("ft4"),
        "2'" => Some("ft2"),
        _ => None,
    }
}

/// A cutoff recheck: the table measured on one key, the three of its points played, and the
/// patch the takes play on.
struct Recheck {
    table: &'static Curve,
    key: u8,
    /// The footage the table names, e.g. "8'".
    footage: &'static str,
    /// The table's knob and Hz at each point played, in the order played after the open take.
    points: Vec<(f64, f64)>,
    /// The patch the takes play on, as rig.py's reset sets it: LEFT alone, sawtooth at the
    /// table's footage, PEAK, EXPAND, resonators, modulation and both KBD balances at 0, the
    /// envelope open; each take then moves panel_1.cutoff only.
    base: PartialSemanticPatch,
    /// How each take is read, against how the table was.
    reading: TableReading,
}

impl Recheck {
    fn plan(key: u8) -> Result<Self, String> {
        let table = curves::CUTOFF_TABLES.iter().copied().find(|t| t.provenance.first().and_then(|p| p.keys.first()) == Some(&key));
        let (Some(table), Some(reading)) = (table, table_reading(key)) else {
            return Err(format!("recheck cutoff runs on a key a cutoff table was measured on, 57, 60 or 83, not {key}"));
        };
        let knobs = reading.knobs;
        let footage = table.provenance[0].footage.ok_or("the table names no footage")?;
        let scale = footage_name(Some(footage)).ok_or(format!("the table's footage {footage} is not one a patch sets"))?;
        // The table's own readings at its own knobs, not the curve read back through its log interpolation.
        let curves::Shape::Table(rows) = table.shape else { return Err("a cutoff table is a table of readings".into()) };
        let points = knobs
            .iter()
            .map(|&k| rows.iter().find(|(at, _)| (at - k).abs() < 1e-9).copied().ok_or(format!("{k} is not one of the table's knobs")))
            .collect::<Result<Vec<_>, _>>()?;
        let base: PartialSemanticPatch = serde_json::from_value(json!({
            "all_panels": {
                "sg_waveform": "sawtooth", "scale": scale, "cutoff": 1.0, "peak": 0.0, "expand": 0.0,
                "kbd_filter_balance": 0.0, "kbd_volume_balance": 0.0, "reso_intensity": 0.0,
                "sg_mod_on": false, "cutoff_mod_on": false, "amp_mod_on": false, "reso_mg2_mod_on": false,
                "em_attack": 0.0, "em_decay": 1.0, "em_sustain": 1.0, "em_release": 0.0,
            },
            // rig.py set CH1 to 0.8, CC 102, over the speaker saver's clamp at 100; each point is
            // read as a ratio to the open take, so the level does not move the reading.
            "mixer": {"ch1_on": true, "ch2_on": false, "ch3_on": false, "ch1_volume": 0.78},
        }))
        .map_err(|e| format!("the recheck patch does not read: {e}"))?;
        Ok(Self { table, key, footage, points, base, reading })
    }

    /// How the takes are read, for the plan and the report.
    fn method(&self) -> Value {
        json!({
            "rule": curves::CUTOFF_METHOD,
            "hold_ms": RECHECK_HOLD_MS,
            "start_after_key_s": round_to(f64::from(self.reading.settle_s), 3),
            "harmonics_read": self.reading.harmonics,
            "same_method_as_table": self.reading.same_method,
            "against_table": self.reading.against_table,
        })
    }

    /// The knobs played: the open take, then each point.
    fn knobs(&self) -> Vec<Vec<f64>> {
        std::iter::once(vec![1.0]).chain(self.points.iter().map(|&(k, _)| vec![k])).collect()
    }
}

/// A checked call.
struct RegionPlan {
    space: Space,
    points: Vec<Vec<f64>>,
    name: String,
    key: u8,
    hold_ms: u64,
    sound: Duration,
    panel: Option<u8>,
    policy: GuardPolicy,
    device: Option<String>,
    channel: u16,
    atlas: Option<String>,
    atlas_path: String,
    /// A cutoff recheck instead of an exploration.
    recheck: Option<Recheck>,
    /// Minutes since power-on at the call, as the caller gave it.
    minutes_on: Option<f64>,
}

impl RegionPlan {
    /// The patch point `x` plays: the knobs moved, on a recheck's base patch for a recheck.
    fn patch(&self, x: &[f64]) -> PartialSemanticPatch {
        let Some(r) = &self.recheck else { return self.space.patch(x) };
        let mut p = r.base.clone();
        p.panel_mut(0).cutoff = x.first().map(|&k| k as f32);
        p
    }

    fn points_json(&self) -> Vec<Value> {
        self.points
            .iter()
            .enumerate()
            .map(|(i, x)| {
                let mut v = json!({ "take": i + 1, "knobs": self.space.named(x), "physical": self.space.physical(x) });
                if let Some(r) = &self.recheck {
                    v["physical"] = match i.checked_sub(1).and_then(|p| r.points.get(p)) {
                        Some(&(_, hz)) => json!({ "table_cutoff_hz": hz, "key": r.key }),
                        None => json!({ "open": "CUTOFF 1.0, the take every point is read against" }),
                    };
                }
                v
            })
            .collect()
    }
}

/// Everything the job owns.
struct RegionRun {
    route: u64,
    keyboard: [u64;16],
    lab: Option<LabPlan>,
    job: Ps3300McpServer,
    plan: RegionPlan,
    panics: u64,
    /// A trajectory or MIDI file starting under the run stops it.
    watch: PlaybackWatch,
    started_ms: u64,
    /// When the run started, for the minutes since power-on at each take.
    started: Instant,
    live: Arc<Mutex<Value>>,
}

/// How one point went.
enum Point {
    Stored(Value),
    /// The take ran but read nothing usable, or the atlas refused the line; the run goes on.
    Failed(String),
}

/// One take as played, before it is read.
struct Played {
    take: measure::GestureTake,
    knobs: SemanticPatch,
    patch_name: String,
    expected_midi: f32,
    quiet: Option<Value>,
    saver: Vec<String>,
    guard: Value,
    minutes_on: Option<f64>,
}

/// One recheck take as read.
struct RecheckTake {
    /// The fundamental measure reads, Hz.
    f0: f64,
    level_dbfs: Option<f32>,
    /// Harmonic magnitudes, h1 first.
    levels: Vec<f64>,
    minutes_on: Option<f64>,
    guard: Value,
    saver: Vec<String>,
}

impl RecheckTake {
    /// What every take's report carries besides its reading.
    fn context(&self, take: usize) -> Value {
        let mut v = json!({ "take": take, "f0_hz": round_to(self.f0, 2), "level_dbfs": self.level_dbfs, "level_guard": self.guard });
        if let Some(m) = self.minutes_on {
            v["minutes_since_power_on"] = json!(round_to(m, 2));
        }
        if !self.saver.is_empty() {
            v["speaker_saver"] = json!(self.saver);
        }
        v
    }
}

fn round_to(x: f64, places: i32) -> f64 {
    let m = 10f64.powi(places);
    (x * m).round() / m
}

impl RegionRun {
    fn check_capture(&self) -> Result<(), String> {
        let engine = self.job.engine();
        ps3300_midi::operation::Operation::check(engine)?;
        let seen = engine.status().keyboard_notes_seen;
        if !seen.held.is_empty() || seen.note_ons != self.keyboard {
            return Err("Keyboard activity interrupted the measurement. Release the keys before trying again.".into());
        }
        if let Some(plan) = &self.lab { plan.check(&self.job, false)?; }
        Ok(())
    }

    /// The minutes since power-on now, from the caller's figure and the run's own time.
    fn minutes_on(&self) -> Option<f64> {
        self.plan.minutes_on.map(|m| m + self.started.elapsed().as_secs_f64() / 60.0)
    }

    /// One take of point `i`: admitted as a recording, the knobs set, the key held with the level
    /// guard watching, the take described and stored in the atlas. An error ends the run.
    async fn measure_point(&self, i: usize) -> Result<Point, String> {
        let p = match self.play(i).await? {
            Ok(p) => p,
            Err(e) => return Ok(Point::Failed(e)),
        };
        let x = &self.plan.points[i];
        let hold = self.plan.hold_ms;
        let (start_s, end_s, expected_midi) = (p.take.start_s, p.take.end_s, p.expected_midi);
        let take = p.take;
        let described = crate::jobs::blocking(move || describe(&take.samples, take.sample_rate, start_s, hold, end_s, expected_midi))
            .await
            .map_err(|e| format!("the run stopped: the analysis failed: {e}"))?;
        let moved: BTreeMap<String, f64> = self.plan.space.params.iter().zip(x).map(|(p, v)| (p.name.clone(), *v)).collect();
        let point = Explored {
            region: self.plan.name.clone(),
            run_started_unix_ms: self.started_ms,
            take: i as u32 + 1,
            // The key the space reads the cutoff on, so the atlas line and the report agree.
            key: self.plan.space.key,
            hold_ms: hold,
            moved,
            descriptors: described.clone(),
        };
        let ages = self.job.corrections().map(|c| c.map(|c| c.age_s));
        self.check_capture()?;
        if self.lab.is_some() && (described.verdict != "ok" || described.centroid_hz.is_none() || described.attack_ms.is_none()) {
            return Ok(Point::Failed(format!("No usable brightness and attack measurement ({}).", described.verdict)));
        }
        let stored = match AtlasEntry::explored(point, &p.patch_name, p.knobs, self.job.unit(), ages, ps3300_core::profile::now_unix_s()) {
            Ok(mut entry) => {
                entry.minutes_since_power_on = p.minutes_on;
                let atlas = self.plan.atlas.clone();
                on_atlas(&self.job, move |store| store.append(atlas.as_deref(), &mut entry, unix_ms()).map(|_| entry.id)).await
            }
            Err(e) => Err(e),
        };
        let id = match stored {
            Ok(id) => id,
            Err(e) => return Ok(Point::Failed(format!("measured but not stored: {e}"))),
        };
        let mut v = json!({
            "take": i + 1,
            "id": id,
            "knobs": self.plan.space.named(x),
            "physical": self.plan.space.physical_on(x, &p.knobs),
            "verdict": described.verdict,
            "level_dbfs": described.level_dbfs,
            "centroid_hz": described.centroid_hz,
            "cents_off": described.cents_off,
            "level_guard": p.guard,
        });
        if let Some(m) = p.minutes_on {
            v["minutes_since_power_on"] = json!(m);
        }
        if let Some(q) = p.quiet {
            v["quiet_before_take"] = q;
        }
        if !p.saver.is_empty() {
            v["speaker_saver"] = json!(p.saver);
        }
        Ok(Point::Stored(v))
    }

    /// One take of point `i`, played and recorded but not read: admitted as a recording, the
    /// knobs set, the input quiet first, the key held with the level guard watching. The outer
    /// error ends the run; the inner one is a take that failed, and the run goes on.
    async fn play(&self, i: usize) -> Result<Result<Played, String>, String> {
        let engine = self.job.engine().clone();
        if engine.panic_count() != self.panics {
            return Err("a panic stopped the run (cancel_job, STOP, the level guard, or the person at the workstation took control)".into());
        }
        if let Some(why) = self.watch.taken_over(&engine) {
            return Err(format!("the run stopped: {why}"));
        }
        self.check_capture()?;
        let _admitted = self.job.admit(Use::Record(self.plan.sound)).map_err(|e| format!("the run stopped: {e}"))?;
        self.job.mark(TOOL);
        let point = self.plan.patch(&self.plan.points[i]);
        self.job.still_plays(&point).map_err(|why| format!("the run stopped: {why}"))?;
        let saver = set_candidate(&self.job, &point);
        // The last point's release, or the knob move's thump, dies away before the key: a tail in
        // the take reads as the input's noise in its preflight, or as part of this point's sound.
        // The input is open once the first take has run; before it nothing of this run sounds.
        let quiet = match self.job.hub().find(self.plan.device.as_deref(), self.plan.channel) {
            Some(input) => Some(crate::session_tools::wait_for_quiet(&self.job, self.panics, &input).await.map_err(|why| format!("the run stopped: {why}"))?),
            None => None,
        };
        let (knobs, patch_name) = engine.read(|s| (s.semantic(), s.assistant_banner.patch_name.clone()));
        self.check_capture()?;
        let offset = measure::sounding_offset(&knobs, self.plan.panel.map(usize::from));
        let expected_midi = f32::from(fold_note(self.plan.key)) + offset;
        let guard_job = format!("{TOOL} {} take {}", self.plan.name, i + 1);
        let (watcher, watched, policy, hold) = (self.job.clone(), guard_job.clone(), self.plan.policy, self.plan.hold_ms);
        let on_start: OnStart = Box::new(move || {
            let until = Instant::now() + Duration::from_millis(hold + GUARD_TAIL_MS);
            watcher.guard_sound(policy, &watched, move || Instant::now() < until)
        });
        let opts = GestureOptions { tail_ms: TAIL_MS, device: self.plan.device.clone(), channel: self.plan.channel, save_wav: None, on_start: Some(on_start) };
        let play = GesturePlay::Note { key: self.plan.key, hold_ms: hold, panel: self.plan.panel };
        let take_started_ms = unix_ms();
        let taken = measure::run_gesture(engine.clone(), self.job.hub().clone(), play, opts);
        let (taken, own) = self.job.guarding_its_input(policy, &guard_job, taken).await;
        let take = match taken {
            Ok(t) => t,
            Err(e) => {
                // Once its PANIC's outcome is in, so the message says sent only when it was.
                let tripped = self.job.guard_stop(&guard_job, take_started_ms).await;
                if let Some(t) = tripped {
                    return Err(format!("the level guard tripped: {}", t.message()));
                }
                if engine.panic_count() != self.panics {
                    return Err(format!("the run stopped: {e}"));
                }
                self.check_capture()?;
                return Ok(Err(e));
            }
        };
        self.check_capture()?;
        // A playback that started during the take rewrote the knobs under it: the take is not stored.
        if let Some(why) = self.watch.taken_over(&engine) {
            return Err(format!("the run stopped and take {} was not stored: {why}", i + 1));
        }
        self.job.still_plays(&point).map_err(|why| format!("the run stopped and take {} was not stored: {why}", i + 1))?;
        let guard = with_own_input(take.on_start.clone().unwrap_or(Value::Null), own);
        Ok(Ok(Played { take, knobs, patch_name, expected_midi, quiet, saver, guard, minutes_on: self.minutes_on() }))
    }

    /// One take of a recheck: played as an exploration's take is, its note read as measure
    /// reads it, and its harmonic levels read for the -6 dB point. Returns the take's fundamental,
    /// level and harmonic levels, or why the take gave none.
    async fn recheck_take(&self, i: usize) -> Result<Result<RecheckTake, String>, String> {
        let p = match self.play(i).await? {
            Ok(p) => p,
            Err(e) => return Ok(Err(e)),
        };
        let hold = self.plan.hold_ms;
        let reading = self.plan.recheck.as_ref().map(|r| r.reading).ok_or("the run stopped: a recheck take with no recheck planned")?;
        let (samples, sr, start_s, end_s, expected_midi) = (p.take.samples.clone(), p.take.sample_rate, p.take.start_s, p.take.end_s, p.expected_midi);
        let read = crate::jobs::blocking(move || {
            let d = describe(&samples, sr, start_s, hold, end_s, expected_midi);
            let f0 = d.measured_hz.map(f64::from).filter(|_| d.verdict == "ok");
            let Some(f0) = f0 else { return Err(format!("the note did not read ({})", d.verdict)) };
            let window = recheck_window(&samples, sr, start_s, reading.settle_s).ok_or("the take is too short for the reading's window")?;
            Ok((f0, d.level_dbfs, harmonic_levels(window, sr, f0, reading.harmonics)))
        })
        .await
        .map_err(|e| format!("the run stopped: the analysis failed: {e}"))?;
        Ok(read.map(|(f0, level_dbfs, levels)| RecheckTake { f0, level_dbfs, levels, minutes_on: p.minutes_on, guard: p.guard, saver: p.saver }))
    }

    fn progress(&self, done: usize, stored: usize, note: &str) {
        *self.live.lock().unwrap_or_else(|e| e.into_inner()) =
            json!({ "takes_done": done, "points": self.plan.points.len(), "stored": stored, "note": note });
    }
}

async fn run_region(r: RegionRun) -> Result<CallToolResult, ErrorData> {
    if let Some(op) = ps3300_midi::operation::Operation::current() {
        op.bind_route(r.route);
    }
    if let Some(plan) = &r.lab && let Err(why) = plan.check(&r.job, true) {
        return fail(why);
    }
    if let Err(e) = r.job.admit(Use::Edit) {
        return fail(format!("{e} The run did not start."));
    }
    let engine = r.job.engine().clone();
    // The patch put back at the end. Not point 1: that is the live patch held to each knob's range.
    let start = engine.read(|s| s.semantic());
    engine.write(|s| s.begin_gesture(format!("Explore: {}", r.plan.name)));
    if r.plan.recheck.is_some() {
        return run_recheck(r, start).await;
    }
    let (mut stored, mut failed, mut stopped) = (Vec::new(), Vec::new(), None::<String>);
    for i in 0..r.plan.points.len() {
        r.progress(i, stored.len(), &format!("measuring take {} of {}", i + 1, r.plan.points.len()));
        match r.measure_point(i).await {
            Ok(Point::Stored(v)) => stored.push(v),
            Ok(Point::Failed(e)) => failed.push(json!({ "take": i + 1, "knobs": r.plan.space.named(&r.plan.points[i]), "error": e })),
            Err(e) => {
                stopped = Some(e);
                break;
            }
        }
    }
    let (panicked, left) = put_back(&r, &start);
    let measured = stored.len() + failed.len();
    let report = json!({
        "region": r.plan.name,
        "points_planned": r.plan.points.len(),
        "takes_measured": measured,
        "stored": stored.len(),
        "atlas": r.plan.atlas_path,
        "run_started_unix_ms": r.started_ms,
        "points": stored,
        "not_stored": failed,
        "stopped": stopped,
        "live_patch": left,
        "undo": "undo_or_redo undo returns to the patch before the run, in one step",
        "query": format!("query_atlas with tags [\"{EXPLORED_TAG}\", \"{}\"] and physical ranges reads these points back", r.plan.name.to_lowercase()),
    });
    r.progress(measured, report["stored"].as_u64().unwrap_or(0) as usize, "done");
    if panicked { fail(serde_json::to_string_pretty(&report).unwrap_or_default()) } else { ok(report) }
}

/// Puts back the patch the run started from, unless a panic or a playback took the sound over.
/// Returns whether a panic stopped the run, and what the live patch is now.
fn put_back(r: &RegionRun, start: &SemanticPatch) -> (bool, String) {
    let engine = r.job.engine();
    let panicked = engine.panic_count() != r.panics;
    let left = if panicked {
        "not put back: a panic stopped the run, so the live patch is the last point played; undo_or_redo undo returns to the start".to_string()
    } else if r.watch.taken_over(engine).is_some() {
        "not put back: a trajectory or a MIDI file took the sound over, and it keeps it".to_string()
    } else {
        match r.job.admit(Use::Edit) {
            Ok(_) => {
                r.job.edit_back(|s| s.set_sound_live(start));
                "back on the patch the run started from".to_string()
            }
            Err(e) => format!("not put back: {e}"),
        }
    };
    (panicked, left)
}

/// A cutoff recheck: the open take, then each of the table's points read against it, nothing
/// stored. Before each take a drone holding a pitch the base patch sets (its footage) is stopped,
/// as an edit stops it, so a drone started during the run is stopped too.
async fn run_recheck(r: RegionRun, start: SemanticPatch) -> Result<CallToolResult, ErrorData> {
    let Some(rc) = r.plan.recheck.as_ref() else { return fail("explore_region: a recheck run with no recheck planned") };
    let n = r.plan.points.len();
    let fields = crate::beat_tools::pitch_fields(&rc.base);
    let (mut open, mut open_json, mut points, mut not_read) = (None::<RecheckTake>, Value::Null, Vec::new(), Vec::new());
    let mut stopped = None::<String>;
    for i in 0..n {
        match r.job.yield_drone(TOOL, &fields).await {
            Ok(Some(why)) => tracing::warn!("{TOOL}: {why} before cutoff recheck take {}", i + 1),
            Ok(None) => {}
            Err(e) => {
                stopped = Some(e);
                break;
            }
        }
        r.progress(i, points.len(), &format!("recheck take {} of {n}", i + 1));
        match r.recheck_take(i).await {
            Err(e) => stopped = Some(e),
            Ok(Err(e)) if i == 0 => stopped = Some(format!("the open take did not read, so no point can be read against it: {e}")),
            Ok(Err(e)) => not_read.push(json!({ "take": i + 1, "knob": r.plan.points[i][0], "error": e })),
            Ok(Ok(t)) if i == 0 => {
                open_json = t.context(1);
                open_json["cutoff"] = json!(1.0);
                open_json["harmonics_read"] = json!(t.levels.len());
                open = Some(t);
            }
            Ok(Ok(t)) => {
                let (knob, table_hz) = rc.points[i - 1];
                let mut v = t.context(i + 1);
                v["knob"] = json!(knob);
                v["cc"] = json!(unit_to_cc(knob as f32));
                v["table_hz"] = json!(table_hz);
                match open.as_ref().and_then(|o| curves::cutoff_point(&o.levels, &t.levels, t.f0)) {
                    Some((h, hz)) => {
                        v["harmonic"] = json!(h);
                        v["measured_hz"] = json!(round_to(hz, 1));
                        v["cents"] = json!(round_to(1200.0 * (hz / table_hz).log2(), 1));
                        v["harmonics_off"] = json!(round_to((hz - table_hz) / t.f0, 2));
                        v["resolution_cents"] = json!(round_to(1200.0 * ((h as f64 + 1.0) / h as f64).log2(), 1));
                        points.push(v);
                    }
                    None => {
                        v["error"] = json!("no harmonic fell 6 dB under the open take after smoothing");
                        not_read.push(v);
                    }
                }
            }
        }
        if stopped.is_some() {
            break;
        }
    }
    let (panicked, left) = put_back(&r, &start);
    let cents: Vec<f64> = points.iter().filter_map(|p| p["cents"].as_f64()).collect();
    let rms = (!cents.is_empty()).then(|| round_to((cents.iter().map(|c| c * c).sum::<f64>() / cents.len() as f64).sqrt(), 1));
    if let Some(why) = &stopped {
        tracing::warn!("{TOOL}: the cutoff recheck on key {} stopped: {why}", rc.key);
    }
    let mut report = json!({
        "recheck": "cutoff",
        "key": rc.key,
        "footage": rc.footage,
        "table": { "field": rc.table.field, "what": rc.table.what, "provenance": rc.table.provenance },
        "method": rc.method(),
        "minutes_since_power_on": r.plan.minutes_on,
        "takes_planned": n,
        "open_take": open_json,
        "points": points,
        "not_read": not_read,
        "rms_cents": rms,
        "stored": "nothing: a recheck reads the table against this unit and keeps no atlas line",
        "stopped": stopped,
        "live_patch": left,
        "undo": "undo_or_redo undo returns to the patch before the run, in one step",
    });
    // Read at the call's minutes, the figure the plan warned on.
    if let Some(w) = ps3300_core::atlas::warm_up_warning(r.plan.minutes_on) {
        report["warm_up_warning"] = json!(w);
    }
    r.progress(n, 0, "done");
    if panicked { fail(serde_json::to_string_pretty(&report).unwrap_or_default()) } else { ok(report) }
}

impl Ps3300McpServer {
    /// Check an explore_region call and start its job; nothing plays before the job's first take.
    async fn start_region(&self, p: ExploreRegionParams, lab: Option<LabPlan>) -> Result<Value, String> {
        let route = self.engine().route_generation();
        let minutes_on = ps3300_core::atlas::minutes_on(p.minutes_since_power_on)?;
        let recheck = match p.recheck.as_deref() {
            None => None,
            Some("cutoff") if !p.params.is_empty() || p.radius.is_some() || p.takes.is_some() || p.hold_ms.is_some() => {
                return Err(format!(
                    "recheck cutoff plays the cutoff table's own points, held {RECHECK_HOLD_MS} ms as the table's were: leave params, \
                     radius, takes and hold_ms out"
                ));
            }
            Some("cutoff") => Some(Recheck::plan(p.key.unwrap_or(curves::CUTOFF_KEY))?),
            Some(other) => return Err(format!("recheck {other:?} is not one this tool runs; \"cutoff\" is")),
        };
        let hold_ms = p.hold();
        if recheck.is_none() && !(MIN_HOLD_MS..=MAX_HOLD_MS).contains(&hold_ms) {
            return Err(format!("hold_ms {hold_ms} is outside {MIN_HOLD_MS} to {MAX_HOLD_MS}"));
        }
        let live: SemanticPatch = self.engine().read(|s| s.semantic());
        let (space, points, asked, radius, key) = match &recheck {
            Some(r) => {
                let space = Space::new(vec![Param::parse("panel_1.cutoff", None)?], r.key, &live.applied(&r.base))?;
                (space, r.knobs(), r.knobs().len() as u32, 0.0, r.key)
            }
            None => {
                let key = p.key.unwrap_or(DEFAULT_KEY);
                if key > 127 {
                    return Err(format!("key {key} is not a MIDI key"));
                }
                let params = p.params.iter().map(|k| Param::parse(&k.field, k.range)).collect::<Result<Vec<_>, _>>()?;
                // The cutoff in Hz is read on the key the takes play, the key the atlas lines keep.
                let space = Space::new(params, fold_note(key), &live)?;
                let radius = p.radius.unwrap_or(DEFAULT_RADIUS);
                if !(radius.is_finite() && (0.01..=2.0).contains(&radius)) {
                    return Err(format!("radius {radius} is outside 0.01 to 2"));
                }
                let asked = p.takes.unwrap_or(DEFAULT_POINTS);
                if !(2..=MAX_POINTS).contains(&asked) {
                    return Err(format!("takes {asked} is outside 2 to {MAX_POINTS}"));
                }
                let start = space.read(&live);
                let points = plan_points(&space, &start, radius, asked as usize);
                (space, points, asked, radius, key)
            }
        };
        // enabled false is refused here, as by every call that takes a level_guard.
        let policy = p.level_guard.as_ref().map_or_else(|| LevelGuardParams::default().policy(), LevelGuardParams::policy)?;
        let panel = self.resolve_panel(p.panel)?;
        let name = match &recheck {
            Some(r) => region_name(Some(p.name.clone().unwrap_or_else(|| format!("cutoff-recheck-{}", r.key)).as_str())),
            None => region_name(p.name.as_deref()),
        };
        let sound = p.sound();
        // Each take waits at least QUIET_SPAN for the input to fall quiet first.
        let expected = (sound + TAKE_OVERHEAD + crate::session_tools::QUIET_SPAN) * points.len() as u32;
        let mut plan = RegionPlan {
            space,
            points,
            name,
            key,
            hold_ms,
            sound,
            panel,
            policy,
            device: None,
            channel: 0,
            atlas: p.atlas.clone(),
            atlas_path: String::new(),
            recheck,
            minutes_on,
        };
        // Never take control for a silent review, which reads no input either. A real run checks
        // held controls both before taking over and after the asynchronous read.
        let mut sounds = Vec::new();
        if !p.dry_run.unwrap_or(false) {
            self.require_connected()?;
            (plan.device, plan.channel) = self.meant_input(p.input_device.as_deref(), p.input_channel)?;
            sounds.extend(plan.points.iter().map(|x| plan.patch(x)));
            self.patches_free(TOOL, &sounds)?;
            self.principal().take_for_job();
        }
        let watch = PlaybackWatch::start(self.engine());
        let panics = watch.panics();
        if plan.recheck.is_none() {
            let atlas = p.atlas.clone();
            plan.atlas_path = on_atlas(self, move |store| store.read(atlas.as_deref())).await?.path.display().to_string();
        }
        let mut v = json!({
            "region": plan.name,
            "takes_asked": asked,
            "points": plan.points_json(),
            "key": fold_note(key),
            "hold_ms": hold_ms,
            "radius": radius,
            "atlas": plan.atlas_path,
            "expected_s": (expected.as_secs_f64() * 10.0).round() / 10.0,
            "level_guard": { "ceiling_dbfs": policy.ceiling_dbfs, "hold_ms": policy.hold_ms },
        });
        if let Some(r) = &plan.recheck {
            let obj = v.as_object_mut().expect("a json object");
            obj.remove("radius");
            obj.remove("atlas");
            v["recheck"] = json!({
                "of": "cutoff",
                "footage": r.footage,
                "table": { "what": r.table.what, "provenance": r.table.provenance },
                "method": r.method(),
                "patch": r.base,
                "stores": "nothing in the atlas",
            });
            // A recheck on a cold unit reads its drift, not the table's: said in the plan and logged.
            if let Some(w) = ps3300_core::atlas::warm_up_warning(plan.minutes_on) {
                tracing::warn!("{TOOL}: cutoff recheck on key {}: {w}", r.key);
                v["recheck"]["warm_up_warning"] = json!(w);
            }
        }
        if let Some(m) = plan.minutes_on {
            v["minutes_since_power_on"] = json!(m);
        }
        if plan.points.len() < asked as usize {
            v["note_points"] = json!(format!("the box holds {} distinct 7-bit settings, so {} points", plan.points.len(), plan.points.len()));
        }
        if p.dry_run.unwrap_or(false) {
            v["dry_run"] = json!(true);
            let points = plan.points.len();
            let room = self.governor_takes_left(sound);
            v["fits_governor"] = match self.fits_sound(sound) {
                Err(why) => json!(why),
                Ok(()) if room < points => json!(format!(
                    "the governor has room for {room} of the {points} points now, under its take count and its sound budget \
                     both (shared by every session), so the run would stop after {room}"
                )),
                Ok(()) => json!(true),
            };
            v["note"] = json!("Nothing was sent, played or stored.");
            return Ok(v);
        }
        if panics != self.engine().panic_count() || route != self.engine().route_generation() {
            return Err("PANIC or connection change while reading the atlas".into());
        }
        if let Some(plan) = &lab {
            plan.check(self, true)?;
        }
        self.require_connected()?;
        if let Some(why) = watch.taken_over(self.engine()) { return Err(why); }
        self.patches_free(TOOL, &sounds)?;
        let job = self.for_job();
        let live = Arc::new(Mutex::new(json!({ "takes_done": 0, "points": plan.points.len(), "note": "starting" })));
        let run = RegionRun {
            route,
            keyboard: self.engine().status().keyboard_notes_seen.note_ons,
            lab,
            job,
            plan,
            panics,
            watch,
            started_ms: unix_ms(),
            started: Instant::now(),
            live: live.clone(),
        };
        let call: JobFuture = Box::pin(run_region(run));
        let id = self.launch_job(TOOL, sound, expected, call, Some(live))?;
        v["job_id"] = json!(id);
        v["note"] = json!("Runs on its own. Poll get_job with this id; cancel_job stops it.");
        Ok(v)
    }
}

#[tool_router(router = region_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// explore_region's description in full, served under the guide's Tool details.
    pub(crate) const EXPLORE_REGION_DETAILS: &str = "Explore the sounds around the live patch and keep each one in the atlas: start a job that moves 1 \
            to 8 continuous knobs (as search_patch names them, e.g. panel_1.cutoff, all_panels.reso_1) inside a box of \
            radius knob units around their live values, at most 60 points (the live patch first, then a Halton sequence \
            on the 7-bit grid). Each point is one take of a held key (default 60 for 1 s), read as measure reads a \
            note (level, pitch, h2 to h8, attack, sustain, release) plus the spectral centroid, and added to the atlas \
            with rating 0, the tags explored and the region's name, the knobs, and per panel the patch in physical units \
            (cutoff_hz, reso_1_hz ... sg_mod_mg1_cents) through this unit's measured curves, so query_atlas filters \
            them by tag and physical range (min_rating 1 leaves them out). Each take starts once the synth input has \
            fallen quiet (up to 6 s), so the last point's release is not in it. Every take needs control of the synth and \
            counts against the governor; the level guard is always on and its PANIC ends the run. A trajectory \
            (play_trajectory, play_factory_gesture) or a MIDI file starting under it ends the run too: it rewrites \
            the knobs every tick, so the take it started in is not stored and the patch is not put back over it. The \
            run is one undo step and puts back the patch it started from. dry_run returns the points and plays nothing. Returns the \
            job id at once: get_job shows progress, and at the end each point's knobs, physical values, level and \
            centroid. recheck \"cutoff\" re-reads this unit's cutoff table on key 57, 60 or 83 instead (an open take and \
            three of the table's points, read as the A3 and C4 tables were; the B5 table's method was not written down) \
            and reports each point's -6 dB frequency against the table in cents, storing nothing. minutes_since_power_on \
            is kept on every point and report.";

    #[tool(
        description = "Explore the sounds around the live patch and keep each one in the atlas: start a job that moves 1 to 8 \
            continuous knobs inside a box of radius knob units around their live values, at most 60 points. Each point is one \
            take of a held key, read as measure reads a note plus the spectral centroid, and added to the atlas with rating 0, \
            the tag explored, the knobs and the patch in physical units. The run is one undo step and puts back the patch it \
            started from. recheck re-reads the cutoff table instead. dry_run plays nothing. get_job shows progress. Full \
            rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    pub(crate) async fn explore_region(&self, params: Parameters<ExploreRegionParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("explore_region");
        match self.start_region(params.0, None).await {
            Ok(v) => ok(v),
            Err(e) => {
                tracing::warn!("{TOOL} refused: {e}");
                fail(format!("{e}. Nothing was played or stored."))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::Limits as Budget;
    use ps3300_audio::analysis::midi_to_hz;
    use ps3300_audio::{AudioHub, HubInput, Role};
    use ps3300_core::atlas::Query;
    use ps3300_core::curves::CUTOFF;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};

    const SR: u32 = 16_000;

    /// Harmonics 1 to 8 of `key` an octave down (the default patch is at 8'), each `gain`/h,
    /// through a two-pole low-pass at the frequency the measured CUTOFF curve gives `knob`.
    fn tone(key: u8, knob: f32, gain: f64, phase: &mut f64, n: usize, out: &mut Vec<f32>) {
        let f0 = f64::from(midi_to_hz(f32::from(key) - 12.0));
        let fc = CUTOFF.forward(f64::from(knob)).value;
        let gains: Vec<f64> = (1..=8).map(|h| gain / h as f64 / (1.0 + (h as f64 * f0 / fc).powi(4)).sqrt()).collect();
        for _ in 0..n {
            *phase += 2.0 * std::f64::consts::PI * f0 / f64::from(SR);
            out.push(gains.iter().enumerate().map(|(i, g)| g * (*phase * (i + 1) as f64).sin()).sum::<f64>() as f32);
        }
    }

    /// A server on a fake synth whose synth input sounds the key the engine holds, as bright as
    /// LEFT's live CUTOFF makes it, at `gain` per harmonic over h.
    struct Rig {
        fake: FakeSynth,
        server: Ps3300McpServer,
        dir: PathBuf,
        stop: Arc<AtomicBool>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.server.engine().shutdown();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn rig(tag: &str, gain: f64, budget: Option<Budget>) -> Rig {
        rig_with_tail(tag, gain, budget, None)
    }

    /// A release tail after each key on the rig's synth input: it starts at the key's level and
    /// falls 40 dB over `seconds`, over a hiss at about -80 dBFS RMS. `heads` gets the input's RMS,
    /// dBFS, over the 50 ms before each key starts.
    struct Tail {
        seconds: f64,
        heads: Arc<Mutex<Vec<f32>>>,
    }

    fn rig_with_tail(tag: &str, gain: f64, budget: Option<Budget>, tail: Option<Tail>) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("region-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = FakeSynth::new();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("synthetic synth", 0, SR);
        w.push(&[0.0; 64]);
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let (e, flag) = (engine.clone(), stop.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            let (mut pushed, mut phase, mut block) = (0u64, 0.0f64, Vec::with_capacity(64));
            // The last key sounded and its note-off, ms; the last 50 ms pushed; a noise seed.
            let (mut last, mut recent, mut seed) = (None::<(u8, u64)>, std::collections::VecDeque::new(), 7u32);
            while !flag.load(Ordering::SeqCst) {
                let due = (start.elapsed().as_secs_f64() * f64::from(SR)) as u64;
                while pushed < due {
                    block.clear();
                    let now_ms = unix_ms();
                    let audition = e.status().audition.filter(|a| (a.started_ms..a.until_ms).contains(&now_ms));
                    let key = audition.as_ref().and_then(|a| a.notes.first().copied());
                    let knob = e.read(|s| s.semantic().panels[0].cutoff);
                    match (key, &tail) {
                        (Some(k), _) => {
                            if let (Some(t), Some(a)) = (&tail, &audition)
                                && last.is_none_or(|(_, until)| until != a.until_ms)
                            {
                                let n = recent.len().max(1) as f32;
                                let rms = (recent.iter().map(|v: &f32| v * v).sum::<f32>() / n).sqrt();
                                t.heads.lock().unwrap().push(20.0 * rms.max(1e-9).log10());
                                last = Some((k, a.until_ms));
                            }
                            tone(k, knob, gain, &mut phase, 64, &mut block);
                        }
                        (None, Some(t)) => {
                            let fall = last.map_or(f64::INFINITY, |(_, until)| now_ms.saturating_sub(until) as f64 / 1000.0 / t.seconds);
                            if let (Some((k, _)), true) = (last, fall < 1.0) {
                                tone(k, knob, gain * 10f64.powf(-2.0 * fall), &mut phase, 64, &mut block);
                            } else {
                                block.extend([0.0f32; 64]);
                            }
                            for v in &mut block {
                                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                                *v += ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * 1.732e-4;
                            }
                        }
                        (None, None) => block.extend([0.0f32; 64]),
                    }
                    recent.extend(block.iter().copied());
                    while recent.len() > (SR / 20) as usize {
                        recent.pop_front();
                    }
                    w.push(&block);
                    pushed += 64;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let mut server = Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), hub);
        if let Some(b) = budget {
            server = server.with_governor(b);
        }
        let until = Instant::now() + Duration::from_secs(3);
        while !server.engine().status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        Rig { server, dir, stop, fake }
    }

    /// A server on a fake synth whose synth input, sampled at 48 kHz as cal_filter.py read, sounds
    /// the held key as a sawtooth (0.15/h up to 0.48 of the sample rate) at the pitch LEFT's live
    /// footage gives, through a two-pole low-pass whose -6 dB point is `drift` times the cutoff
    /// measured on that key at LEFT's live CUTOFF: a unit whose filter sits off the tables by `drift`.
    fn rig_rich(tag: &str, drift: f64) -> Rig {
        const RICH_SR: u32 = 48_000;
        let dir = ps3300_core::test_dir::fresh(&format!("region-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = FakeSynth::new();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("synthetic synth", 0, RICH_SR);
        w.push(&[0.0; 64]);
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let (e, flag) = (engine.clone(), stop.clone());
        std::thread::spawn(move || {
            let start = Instant::now();
            let (mut pushed, mut phase) = (0u64, 0.0f64);
            // |H|^2 = 1 / (1 + (f / fc)^4) is 6 dB down at this many times fc.
            let six_over_fc = (10f64.powf(0.6) - 1.0).powf(0.25);
            while !flag.load(Ordering::SeqCst) {
                while pushed < (start.elapsed().as_secs_f64() * f64::from(RICH_SR)) as u64 {
                    let now_ms = unix_ms();
                    let key = e.status().audition.filter(|a| (a.started_ms..a.until_ms).contains(&now_ms)).and_then(|a| a.notes.first().copied());
                    let mut block = [0.0f32; 64];
                    if let Some(k) = key {
                        let sem = e.read(|s| s.semantic());
                        let f0 = f64::from(midi_to_hz(f32::from(k) + measure::sounding_offset(&sem, None)));
                        let fc = curves::cutoff_on_key(k).forward(f64::from(sem.panels[0].cutoff)).value * drift / six_over_fc;
                        let top = (0.48 * f64::from(RICH_SR) / f0) as usize;
                        let gains: Vec<f64> = (1..=top).map(|h| 0.15 / h as f64 / (1.0 + (h as f64 * f0 / fc).powi(4)).sqrt()).collect();
                        for s in block.iter_mut() {
                            phase = (phase + std::f64::consts::TAU * f0 / f64::from(RICH_SR)) % std::f64::consts::TAU;
                            *s = gains.iter().enumerate().map(|(i, g)| g * (phase * (i + 1) as f64).sin()).sum::<f64>() as f32;
                        }
                    }
                    w.push(&block);
                    pushed += 64;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let server = Ps3300McpServer::with_hub(Some(&dir), engine, PresetLibrary::new(dir.join("presets")), hub);
        let until = Instant::now() + Duration::from_secs(3);
        while !server.engine().status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        Rig { server, dir, stop, fake }
    }

    fn params(v: Value) -> Parameters<ExploreRegionParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn text(r: &CallToolResult) -> String {
        r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default()
    }

    fn json_of(r: &CallToolResult) -> Value {
        assert_ne!(r.is_error, Some(true), "{}", text(r));
        serde_json::from_str(&text(r)).unwrap()
    }

    async fn ended(s: &Ps3300McpServer, id: &str) -> Value {
        for _ in 0..1200 {
            let v = s.jobs().get(id).unwrap();
            if !matches!(v["state"].as_str(), Some("running" | "cancelling")) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{id} never ended: {}", s.jobs().get(id).unwrap());
    }

    /// The job's result as JSON, whether it ended well or not.
    fn content(job: &Value) -> Value {
        let c = &job["result"]["content"];
        c.as_str().and_then(|t| serde_json::from_str(t).ok()).unwrap_or_else(|| c.clone())
    }

    fn cutoff(knob: f64) -> u8 {
        ps3300_core::codec::unit_to_cc(knob as f32)
    }

    #[test]
    fn the_points_start_at_the_live_patch_and_stay_in_the_box_on_the_grid() {
        let base = SemanticPatch::default();
        let two = vec![Param::parse("panel_1.cutoff", None).unwrap(), Param::parse("panel_2.reso_1", Some([0.0, 0.5])).unwrap()];
        let space = Space::new(two, DEFAULT_KEY, &base).unwrap();
        let live = space.quantize(&[0.5, 0.45]);
        let points = plan_points(&space, &live, 0.1, 60);
        assert_eq!(points.len(), 60);
        assert_eq!(points[0], live, "the live patch comes first");
        for (i, x) in points.iter().enumerate() {
            assert!((x[0] - 0.5).abs() <= 0.1 + 1e-9 && x[1] >= 0.35 - 1e-9 && x[1] <= 0.5 + 1e-9, "point {i} {x:?} leaves the box cut to the range");
            assert_eq!(&space.quantize(x), x, "point {i} is on the grid");
            assert!(!points[..i].iter().any(|y| space.same(y, x)), "point {i} repeats an earlier one");
        }
        // A box of five 7-bit steps holds five settings, however many points are asked for.
        let one = Space::new(vec![Param::parse("panel_1.cutoff", None).unwrap()], DEFAULT_KEY, &base).unwrap();
        let start = one.quantize(&[0.5]);
        assert_eq!(plan_points(&one, &start, 2.0 / 127.0, 60).len(), 5);
        assert_eq!(plan_points(&space, &live, 0.1, 20), plan_points(&space, &live, 0.1, 20), "the same call plans the same points");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lab_review_then_start_respects_panic_input_and_patch() {
        let r = rig("lab-check", 0.1, None);
        let s = &r.server;
        let plan = LabPlan::new(s, 1, 60, 2).unwrap();
        let preview = plan.review(s).await.unwrap();
        assert_eq!(preview["points"].as_array().unwrap().len(), 2);
        assert_eq!(s.budget().takes_used, 0);
        assert!(plan.review_invalidated(s).is_none());
        s.engine().stop_and_panic();
        assert!(plan.review_invalidated(s).unwrap().contains("PANIC"));
        assert!(plan.start(s).await.is_err());
        let plan = LabPlan::new(s, 1, 60, 2).unwrap();
        s.engine().write(|st| st.live_patch.panels[0][39] ^= 1);
        assert!(plan.start(s).await.is_err());
        let plan = LabPlan::new(s, 1, 60, 2).unwrap();
        let (other,mut writer) = HubInput::synthetic("synthetic synth",0,SR);
        writer.push(&[0.;64]);
        s.hub().insert(Role::Synth,other);
        assert!(plan.review_invalidated(s).unwrap().contains("input changed"));
        assert!(plan.start(s).await.is_err());
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.jobs().running().is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lab_keyboard_input_during_a_take_discards_it_and_stops() {
        let r = rig("lab-key", 0.1, None);
        let s = &r.server;
        let started = LabPlan::new(s, 1, 60, 2).unwrap().start(s).await.unwrap();
        tokio::time::timeout(Duration::from_secs(4), async {
            while s.engine().status().audition.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.unwrap();
        r.fake.play_key(68,true);
        r.fake.play_key(68,false);
        let job = ended(s,started["job_id"].as_str().unwrap()).await;
        let report = content(&job);
        assert!(report["stopped"].as_str().is_some_and(|m| m.contains("Keyboard")), "{job}");
        assert_eq!(s.budget().takes_used,1);
        assert!(s.atlas().read(None).unwrap().entries.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lab_two_notes_pass_through_admission_and_restore() {
        let r = rig("lab-store", 0.1, None);
        let s = &r.server;
        let before = s.engine().live_patch();
        let plan = LabPlan::new(s, 1, 60, 2).unwrap();
        let review = plan.review(s).await.unwrap();
        let started = plan.start(s).await.unwrap();
        assert_eq!(review["points"], started["points"]);
        let result = ended(s,started["job_id"].as_str().unwrap()).await;
        assert_eq!(content(&result)["stored"], 2, "{result}");
        assert_eq!(s.budget().takes_used, 2);
        assert_eq!(s.engine().live_patch(),before);
        assert_eq!(s.atlas().read(None).unwrap().entries.len(), 2);
        tokio::time::sleep(Duration::from_millis(300)).await;
        LabPlan::new(s, 1, 60, 2).unwrap().review(s).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_region_is_measured_through_admit_and_stored_in_the_atlas_for_query_atlas() {
        let r = rig("run", 0.3, None);
        let s = &r.server;
        let before = s.engine().read(|st| st.semantic());
        let v = json_of(
            &s.explore_region(params(json!({
                "params": [{"field": "all_panels.cutoff", "range": [0.0, 0.4]}],
                "radius": 0.3,
                "takes": 6,
                "hold_ms": 500,
                "name": "Bright Sweep",
            })))
            .await
            .unwrap(),
        );
        assert_eq!(v["points"].as_array().unwrap().len(), 6, "{v:#}");
        let id = v["job_id"].as_str().unwrap().to_string();
        let job = ended(s, &id).await;
        assert_eq!(job["state"], "done", "{job:#}");
        let res = content(&job);
        assert_eq!((res["takes_measured"].as_u64(), res["stored"].as_u64()), (Some(6), Some(6)), "{res:#}");
        // Every take passed admit: the governor counted each one.
        assert_eq!(s.budget().takes_used, 6);
        // The atlas holds each point with its physical summary and what it sounded like.
        let read = s.atlas().read(None).unwrap();
        assert_eq!(read.entries.len(), 6);
        let mut by_cutoff: Vec<(f64, f32)> = Vec::new();
        for e in &read.entries {
            let x = e.explored.as_ref().expect("an explored point");
            assert_eq!((e.rating, e.tags.clone()), (0, vec!["explored".to_string(), "bright-sweep".to_string()]));
            assert_eq!(x.descriptors.verdict, "ok", "{x:?}");
            let knob = x.moved["all_panels.cutoff"];
            assert!(e.knobs.panels.iter().all(|p| ps3300_core::codec::unit_to_cc(p.cutoff) == cutoff(knob)), "the stored patch is the point played");
            by_cutoff.push((e.panels[0].physical.cutoff_hz.unwrap(), x.descriptors.centroid_hz.unwrap()));
        }
        by_cutoff.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (dark, bright) = (by_cutoff[0], by_cutoff[5]);
        assert!(bright.1 > dark.1 + 50.0, "a higher cutoff reads brighter: {by_cutoff:?}");
        // query_atlas's filter keeps the explored points by tag and physical range.
        let mid = (dark.0 + bright.0) / 2.0;
        let mut q = Query {
            tags: vec!["explored".into()],
            ranges: vec![ps3300_core::atlas::PhysicalRange { field: "cutoff_hz".into(), min: Some(mid), max: None, panel: None }],
            limit: 10,
            ..Default::default()
        };
        q.check().unwrap();
        let (kept, matched) = q.run(&read.entries);
        let above = by_cutoff.iter().filter(|(hz, _)| *hz >= mid).count();
        assert!(matched == above && (1..6).contains(&matched), "{matched} of {by_cutoff:?} above {mid}");
        assert!(kept.iter().all(|e| e.panels[0].physical.cutoff_hz.unwrap() >= mid));
        let rated_only = Query { min_rating: Some(1), limit: 10, ..Default::default() };
        assert_eq!(rated_only.run(&read.entries).1, 0, "min_rating leaves explored points out");
        // The patch is back where the run started, though point 1 was the live cutoff held to the
        // range, and the run is one undo step.
        let after = s.engine().read(|st| st.semantic());
        assert!(after.panels.iter().zip(&before.panels).all(|(a, b)| a.cutoff == b.cutoff), "{res:#}");
        assert_eq!(s.engine().write(|st| st.undo()).as_deref(), Some("Explore: Bright-Sweep"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_governor_ends_a_run_and_the_level_guard_stops_a_loud_one() {
        let budget = Budget { takes: 3, ..Budget::default() };
        let r = rig("governor", 0.3, Some(budget));
        let s = &r.server;
        let v = json_of(&s.explore_region(params(json!({"params": [{"field": "panel_1.cutoff"}], "takes": 5, "hold_ms": 400}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = content(&job);
        assert_eq!(res["stored"], 3, "{res:#}");
        assert!(res["stopped"].as_str().unwrap().contains("the run stopped"), "{res:#}");
        assert_eq!(s.atlas().read(None).unwrap().entries.len(), 3);

        let loud = rig("guard", 0.9, None);
        let s = &loud.server;
        let v = json_of(
            &s.explore_region(params(json!({
                "params": [{"field": "panel_1.cutoff"}],
                "takes": 4,
                "hold_ms": 1500,
                "level_guard": {"ceiling_dbfs": -20.0, "hold_ms": 100},
            })))
            .await
            .unwrap(),
        );
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = content(&job);
        assert_eq!(job["result"]["is_error"], true, "{job:#}");
        assert!(res["stopped"].as_str().unwrap().contains("level guard tripped"), "{res:#}");
        assert_eq!(res["stored"], 0, "{res:#}");
        assert!(s.atlas().read(None).unwrap().entries.is_empty());
    }

    /// play_factory_gesture starting a trajectory under the run would rewrite the knobs under its
    /// takes every tick: the run stops, no take from then on is stored, and the patch is not put
    /// back over the gesture.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_gesture_starting_under_the_run_stops_it_and_no_later_take_is_stored() {
        let r = rig("gesture", 0.3, None);
        let s = &r.server;
        let v = json_of(&s.explore_region(params(json!({"params": [{"field": "panel_1.cutoff"}], "takes": 6, "hold_ms": 1500}))).await.unwrap());
        let id = v["job_id"].as_str().unwrap().to_string();
        let stored = || s.atlas().read(None).map(|a| a.entries.len()).unwrap_or(0);
        let until = Instant::now() + Duration::from_secs(20);
        while stored() == 0 && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(stored(), 1, "the first point is in");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let gesture = s.call_edit_tool("play_factory_gesture", json!({})).await.unwrap();
        assert_ne!(gesture.is_error, Some(true), "{}", text(&gesture));
        let stored_at_start = stored();
        let job = ended(s, &id).await;
        let res = content(&job);
        let stopped = res["stopped"].as_str().unwrap_or_default();
        assert!(stopped.starts_with("the run stopped") && stopped.contains("started under it"), "{res:#}");
        assert_eq!(res["stored"].as_u64(), Some(stored_at_start as u64), "no take from the gesture's start on was stored: {res:#}");
        assert_eq!(stored(), stored_at_start);
        assert!(res["live_patch"].as_str().unwrap().starts_with("not put back"), "{res:#}");
        s.engine().stop_and_panic();
    }

    /// Keep pressed on the swept panel, or its knob turned on the synth, while a take plays: the run
    /// stops before it scores a sound that does not play, and names the control. After the Keep the
    /// player's own cutoff is back, and the knob stays where they turned it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_swept_control_that_becomes_the_players_ends_the_run() {
        use ps3300_core::cc::panel::DLPF_CUTOFF;
        const LEFT: ps3300_core::hardware::CcTarget = ps3300_core::hardware::CcTarget::Panel(0);
        for turned in [false, true] {
            let r = rig(if turned { "turned" } else { "kept" }, 0.3, None);
            let s = &r.server;
            let cutoff = || s.engine().live_patch().get(LEFT, DLPF_CUTOFF);
            let mine = cutoff();
            let v = json_of(&s.explore_region(params(json!({"params": [{"field": "panel_1.cutoff"}], "takes": 6, "hold_ms": 1500}))).await.unwrap());
            let id = v["job_id"].as_str().unwrap().to_string();
            let until = Instant::now() + Duration::from_secs(20);
            while cutoff() == mine && Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_ne!(cutoff(), mine, "the second point is set");
            s.engine().write(|st| {
                if turned {
                    st.set_cc_live(LEFT, DLPF_CUTOFF, 9);
                    st.set_by_hand(LEFT, DLPF_CUTOFF);
                    st.hands.take(LEFT, DLPF_CUTOFF);
                } else {
                    st.keep(ps3300_core::keep::Pin::Panel(0));
                }
            });
            let job = ended(s, &id).await;
            let res = content(&job);
            let stopped = res["stopped"].as_str().unwrap_or_default();
            let why = if turned { "it moves panel_1.cutoff, which the person took" } else { "it moves LEFT, which the person keeps" };
            assert!(stopped.starts_with("the run stopped") && stopped.contains(why), "{res:#}");
            assert_eq!(res["stored"], if turned { 1 } else { 2 }, "no take of another sound is stored: {res:#}");
            assert_eq!(cutoff(), if turned { 9 } else { mine });
            s.engine().stop_and_panic();
        }
    }

    /// A take starts once the synth input has fallen quiet (hwfix's rule for a replay's take,
    /// `session_tools::wait_for_quiet`), so the last point's release tail is not in the next
    /// point's reading. The rig sounds a tail falling 40 dB over 1.5 s after each key, over hiss
    /// at about -80 dBFS. Seen failing with the wait off: the take's preflight read the tail as
    /// the input's noise (-28 and -26 dBFS before the note) and refused takes 2 and 3, so 1 of 3
    /// points was stored.
    #[tokio::test(flavor = "multi_thread")]
    async fn each_take_starts_after_the_last_ones_release_has_died_away() {
        let heads = Arc::new(Mutex::new(Vec::new()));
        let r = rig_with_tail("tail", 0.3, None, Some(Tail { seconds: 1.5, heads: heads.clone() }));
        let s = &r.server;
        let v = json_of(&s.explore_region(params(json!({"params": [{"field": "panel_1.cutoff"}], "takes": 3, "hold_ms": 400}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = content(&job);
        assert_eq!(res["stored"], 3, "{res:#}");
        let heads = heads.lock().unwrap().clone();
        assert_eq!(heads.len(), 3, "{heads:?}");
        for (i, h) in heads.iter().enumerate().skip(1) {
            assert!(*h < -65.0, "the 50 ms before key {} read {h} dBFS: {heads:?}", i + 1);
        }
        for p in res["points"].as_array().unwrap() {
            assert_eq!(p["quiet_before_take"]["quiet"], true, "{p:#}");
        }
    }

    /// A dry run says whether the governor has room for every point, under its take count and its
    /// sound budget both (`Governor::takes_left`, the room the search counts), not for one take.
    /// Seen failing with one take checked: fits_governor true for 5 points under a budget of 3
    /// takes, and for 5 points of 0.8 s under 2 s of sound.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_dry_run_says_how_many_points_the_governor_has_room_for() {
        let one = json!([{"field": "panel_1.cutoff"}]);
        let ask = json!({"params": one, "takes": 5, "hold_ms": 400, "dry_run": true});
        for (tag, budget, room) in [
            ("room-takes", Budget { takes: 3, ..Budget::default() }, 3),
            ("room-sound", Budget { sound: Duration::from_secs(2), ..Budget::default() }, 2),
        ] {
            let r = rig(tag, 0.3, Some(budget));
            let v = json_of(&r.server.explore_region(params(ask.clone())).await.unwrap());
            let fits = v["fits_governor"].as_str().unwrap_or_default();
            assert!(fits.contains(&format!("room for {room} of the 5")), "{tag}: {v:#}");
        }
        let r = rig("room-all", 0.3, None);
        let v = json_of(&r.server.explore_region(params(ask)).await.unwrap());
        assert_eq!(v["fits_governor"], true, "{v:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_bad_call_or_a_dry_run_plays_and_stores_nothing() {
        let r = rig("refuse", 0.3, None);
        let s = &r.server;
        let nine: Vec<Value> = ["cutoff", "peak", "expand", "em_attack", "em_decay", "em_release", "reso_1", "reso_2", "reso_3"]
            .iter()
            .map(|f| json!({"field": format!("panel_1.{f}")}))
            .collect();
        let one = json!([{"field": "panel_1.cutoff"}]);
        for (call, why) in [
            (json!({"params": nine}), "at most 8"),
            (json!({"params": one, "takes": 61}), "takes 61"),
            (json!({"params": one, "takes": 1}), "takes 1"),
            (json!({"params": one, "radius": 0.0}), "radius"),
            (json!({"params": one, "hold_ms": 100}), "hold_ms"),
            (json!({"params": one, "level_guard": {"enabled": false}}), "level guard on"),
            (json!({"params": one, "atlas": "../x.jsonl"}), "bare file name"),
            (json!({"params": [{"field": "panel_1.coarse_semitones"}]}), "moves the pitch"),
        ] {
            let res = s.explore_region(params(call.clone())).await.unwrap();
            assert_eq!(res.is_error, Some(true), "{call}");
            assert!(text(&res).contains(why) && text(&res).contains("Nothing was played"), "{why}: {}", text(&res));
        }
        let v = json_of(&s.explore_region(params(json!({"params": one, "takes": 8, "dry_run": true}))).await.unwrap());
        assert_eq!((v["dry_run"].as_bool(), v["points"].as_array().map(Vec::len)), (Some(true), Some(8)), "{v:#}");
        assert!(v["job_id"].is_null());
        assert_eq!(s.budget().takes_used, 0);
        assert!(s.atlas().read(None).unwrap().entries.is_empty());
    }

    /// The descriptors read the synthetic tone's pitch, level and brightness.
    #[test]
    fn a_take_is_described_as_a_held_note_with_its_centroid() {
        let mut x = vec![0.0f32; (0.3 * SR as f32) as usize];
        let (mut dark, mut bright) = (x.clone(), x.clone());
        tone(60, 0.2, 0.3, &mut 0.0, SR as usize, &mut dark);
        tone(60, 0.8, 0.3, &mut 0.0, SR as usize, &mut bright);
        for v in [&mut dark, &mut bright] {
            v.extend(vec![0.0f32; (0.5 * SR as f32) as usize]);
        }
        x.clear();
        let d = describe(&dark, SR, 0.3, 1000, 1.8, 48.0);
        let b = describe(&bright, SR, 0.3, 1000, 1.8, 48.0);
        assert_eq!((d.verdict.as_str(), b.verdict.as_str()), ("ok", "ok"), "{d:?} {b:?}");
        assert!(d.measured_hz.is_some_and(|hz| (hz - 130.8).abs() < 2.0), "{d:?}");
        // Predict each centroid directly from the eight partials in tone(), independent
        // of the FFT and its window. The production descriptor rounds to whole Hz.
        for (knob, measured) in [(0.2_f32, &d), (0.8, &b)] {
            let f0 = f64::from(midi_to_hz(48.0));
            let fc = CUTOFF.forward(f64::from(knob)).value;
            let (mut moment, mut power) = (0.0, 0.0);
            for h in 1..=8 {
                let f = f0 * f64::from(h);
                let p = 1.0 / (f64::from(h * h) * (1.0 + (f / fc).powi(4)));
                moment += p * f;
                power += p;
            }
            assert!((f64::from(measured.centroid_hz.unwrap()) - moment / power).abs() < 1.0, "{measured:?}");
        }
        assert!(b.centroid_hz.unwrap() > d.centroid_hz.unwrap(), "{d:?} {b:?}");
        assert!(b.harmonics_db.len() >= 7 && b.level_dbfs.is_some());
    }

    /// The FFT gives what a direct DFT gives, and the harmonic reader finds each harmonic's level
    /// as harm.py does: on a 250 Hz tone at 16 kHz (on a bin) the ratios to h1 are the tone's own,
    /// up to 0.45 of the sample rate and no further.
    #[test]
    fn the_fft_matches_a_direct_dft_and_reads_harmonics_as_harm_py_does() {
        let n = 256;
        let x: Vec<f64> = (0..n).map(|i| (i * 37 % 101) as f64 / 50.0 - 1.0 + (i as f64 * 0.3).sin()).collect();
        let fast = magnitudes(&x);
        assert_eq!(fast.len(), n / 2 + 1);
        for (k, got) in fast.iter().enumerate() {
            let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (t, &v)| {
                let a = -std::f64::consts::TAU * (k * t) as f64 / n as f64;
                (re + v * a.cos(), im + v * a.sin())
            });
            assert!((got - re.hypot(im)).abs() < 1e-9, "bin {k}: {got} against {}", re.hypot(im));
        }
        let (sr, f0) = (16_000u32, 250.0);
        let amp = |h: usize| if h == 3 { 0.5 / 3.0 } else if h <= 10 { 1.0 / h as f64 } else { 0.0 };
        let tone: Vec<f32> = (0..4096)
            .map(|t| (1..=10).map(|h| amp(h) * (std::f64::consts::TAU * h as f64 * f0 * t as f64 / f64::from(sr)).sin()).sum::<f64>() as f32)
            .collect();
        let levels = harmonic_levels(&tone, sr, f0, 200);
        assert_eq!(levels.len(), 28, "harmonics up to 7200 Hz, 0.45 of 16 kHz");
        for h in 1..=10 {
            let ratio = levels[h - 1] / levels[0];
            assert!((ratio / amp(h) - 1.0).abs() < 0.01, "h{h}: {ratio} against {}", amp(h));
        }
        assert!(levels[11] / levels[0] < 1e-3, "no harmonic 12 in the tone: {}", levels[11]);
    }

    /// A recheck's window starts the table's own start after the key and is the largest power of
    /// two of samples under 0.68 s, 32768 at 48 kHz as cal_filter.py and cal_c4cut.py cut theirs,
    /// whether or not the key is still held.
    #[test]
    fn the_recheck_window_is_the_scripts_window() {
        let take: Vec<f32> = (0..96_000).map(|i| i as f32).collect();
        let w = |sr: u32, settle: f32| recheck_window(&take[..(sr * 2) as usize], sr, 0.1, settle).map(<[f32]>::len);
        assert_eq!(w(48_000, 0.3), Some(32_768));
        assert_eq!(w(48_000, 0.35), Some(32_768));
        assert_eq!(w(16_000, 0.3), Some(8192), "0.68 s at 16 kHz holds 10922 samples");
        let first = |settle: f32| recheck_window(&take, 48_000, 0.0, settle).map(|s| s[0] as i64);
        assert!(first(0.3).is_some_and(|i| (i - 14_400).abs() <= 1), "{:?}", first(0.3));
        assert!(first(0.35).is_some_and(|i| (i - 16_800).abs() <= 1), "C4's table started 0.35 s in: {:?}", first(0.35));
        assert_eq!(recheck_window(&take[..40_000], 48_000, 0.1, 0.3), None, "the take ends before the window does");
    }

    /// A recheck plays an open take then three of the key's own table points, at the table's
    /// footage, held as the tables' keys were, and refuses a key no table was measured on, knobs to
    /// move and a hold of its own. Each key is read with its table's start and harmonic count,
    /// and B5, whose method was not written down, says so. A dry run plays nothing.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cutoff_recheck_plans_the_tables_own_points_and_refuses_what_it_cannot_read() {
        let r = rig("recheck-plan", 0.3, None);
        let s = &r.server;
        let v = json_of(&s.explore_region(params(json!({"recheck": "cutoff", "key": 83, "dry_run": true}))).await.unwrap());
        let points = v["points"].as_array().unwrap();
        let knobs: Vec<f64> = points.iter().map(|p| p["knobs"]["panel_1.cutoff"].as_f64().unwrap()).collect();
        assert_eq!(knobs, [1.0, 0.18, 0.3, 0.45], "{v:#}");
        let table: Vec<Option<f64>> = points.iter().skip(1).map(|p| p["physical"]["table_cutoff_hz"].as_f64()).collect();
        assert_eq!(table, [Some(1945.0), Some(3890.0), Some(7294.0)], "B5's own table, not A3's: {v:#}");
        assert_eq!((v["key"].as_u64(), v["hold_ms"].as_u64(), v["recheck"]["footage"].as_str()), (Some(83), Some(900), Some("8'")), "{v:#}");
        let method = |m: &Value| (m["same_method_as_table"].as_bool(), m["start_after_key_s"].as_f64().map(|s| round_to(s, 2)), m["harmonics_read"].as_u64());
        assert_eq!(method(&v["recheck"]["method"]), (Some(false), Some(0.3), Some(200)), "{v:#}");
        assert!(v["recheck"]["method"]["against_table"].as_str().is_some_and(|w| w.contains("not written down")), "{v:#}");
        let c4 = json_of(&s.explore_region(params(json!({"recheck": "cutoff", "key": 60, "dry_run": true}))).await.unwrap());
        assert_eq!(method(&c4["recheck"]["method"]), (Some(true), Some(0.35), Some(80)), "cal_c4cut.py's start and harmonics: {c4:#}");
        assert_eq!(v["recheck"]["patch"]["all_panels"]["scale"], "ft8");
        assert_eq!((v["recheck"]["patch"]["mixer"]["ch2_on"].as_bool(), v["recheck"]["patch"]["all_panels"]["kbd_filter_balance"].as_f64()), (Some(false), Some(0.0)));
        assert!(v["atlas"].is_null() && v["radius"].is_null(), "a recheck stores nothing: {v:#}");
        let a3 = json_of(&s.explore_region(params(json!({"recheck": "cutoff", "dry_run": true, "minutes_since_power_on": 50}))).await.unwrap());
        let hz: Vec<Option<f64>> = a3["points"].as_array().unwrap().iter().skip(1).map(|p| p["physical"]["table_cutoff_hz"].as_f64()).collect();
        assert_eq!((a3["key"].as_u64(), a3["recheck"]["footage"].as_str(), hz), (Some(57), Some("16'"), vec![Some(488.0), Some(2058.0), Some(5578.0)]));
        assert_eq!(method(&a3["recheck"]["method"]), (Some(true), Some(0.3), Some(200)), "cal_filter.py's: {a3:#}");
        assert_eq!(a3["minutes_since_power_on"], 50.0);
        let one = json!([{"field": "panel_1.cutoff"}]);
        for (call, why) in [
            (json!({"recheck": "cutoff", "key": 70}), "57, 60 or 83"),
            (json!({"recheck": "cutoff", "params": one}), "leave params"),
            (json!({"recheck": "cutoff", "takes": 5}), "leave params"),
            (json!({"recheck": "reso"}), "not one this tool runs"),
            (json!({"recheck": "cutoff", "hold_ms": 1200}), "hold_ms out"),
            (json!({"params": one, "minutes_since_power_on": -1.0}), "minutes_since_power_on"),
        ] {
            let res = s.explore_region(params(call.clone())).await.unwrap();
            assert_eq!(res.is_error, Some(true), "{call}");
            assert!(text(&res).contains(why) && text(&res).contains("Nothing was played"), "{why}: {}", text(&res));
        }
        assert_eq!(s.budget().takes_used, 0);
    }

    /// A recheck reads the unit's cutoff on the table's own key and footage and sets it against
    /// that key's table, as cal_filter.py read it: on a unit whose filter sits 150 cents over the
    /// B5 table, every point reads +150 cents within one harmonic, each take carries the minutes
    /// since power-on, nothing is stored, and the patch is put back. The A3 table
    /// alone puts 0.3 at 1083 Hz, over two octaves under what B5 sounds.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cutoff_recheck_reads_the_unit_against_the_table_on_its_key() {
        let drift = 150.0;
        let r = rig_rich("recheck", 2f64.powf(drift / 1200.0));
        let s = &r.server;
        let before = s.engine().read(|st| st.semantic());
        let v = json_of(&s.explore_region(params(json!({"recheck": "cutoff", "key": 83, "minutes_since_power_on": 50.0}))).await.unwrap());
        let job = ended(s, v["job_id"].as_str().unwrap()).await;
        let res = content(&job);
        assert_eq!(job["state"], "done", "{job:#}");
        assert!(res["stopped"].is_null() && res["not_read"].as_array().is_some_and(Vec::is_empty), "{res:#}");
        assert!(res["open_take"]["harmonics_read"].as_u64().is_some_and(|n| n >= 40), "{res:#}");
        let points = res["points"].as_array().unwrap();
        assert_eq!(points.len(), 3, "{res:#}");
        for (p, (knob, hz)) in points.iter().zip([(0.18, 1945.0), (0.3, 3890.0), (0.45, 7294.0)]) {
            assert_eq!((p["knob"].as_f64(), p["table_hz"].as_f64()), (Some(knob), Some(hz)), "{p:#}");
            let (cents, resolution) = (p["cents"].as_f64().unwrap(), p["resolution_cents"].as_f64().unwrap());
            assert!((cents - drift).abs() <= resolution + 10.0, "{cents} cents off the table, {resolution} a harmonic: {p:#}");
            assert!(p["minutes_since_power_on"].as_f64().is_some_and(|m| (50.0..51.0).contains(&m)), "{p:#}");
        }
        assert!(res["rms_cents"].as_f64().is_some_and(|c| c > 0.0), "{res:#}");
        assert_eq!((res["footage"].as_str(), res["table"]["provenance"][0]["keys"].clone()), (Some("8'"), json!([83])));
        assert!(s.atlas().read(None).unwrap().entries.is_empty(), "a recheck stores nothing");
        assert_eq!(s.budget().takes_used, 4, "the open take and three points, each through admit");
        assert_eq!(s.engine().read(|st| st.semantic()), before, "the patch is put back: {}", res["live_patch"]);
    }

    /// Every point is read against the open take, so an open take that reads nothing stops the
    /// recheck before any point plays, and the patch is put back.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_open_take_that_reads_nothing_stops_the_recheck_before_any_point() {
        let r = rig("recheck-silent", 0.0, None);
        let s = &r.server;
        let before = s.engine().read(|st| st.semantic());
        let v = json_of(&s.explore_region(params(json!({"recheck": "cutoff"}))).await.unwrap());
        let res = content(&ended(s, v["job_id"].as_str().unwrap()).await);
        assert!(res["stopped"].as_str().is_some_and(|w| w.contains("the open take did not read")), "{res:#}");
        assert_eq!(s.budget().takes_used, 1, "no point played after the open take: {res:#}");
        assert!(res["points"].as_array().is_some_and(Vec::is_empty), "{res:#}");
        assert_eq!(s.engine().read(|st| st.semantic()), before, "{}", res["live_patch"]);
    }

    /// A recheck on a unit under the 45 minute warm-up says so in its plan and in its report, and
    /// logs it: a cold unit's reading carries its drift. Past the warm-up, or with no minutes
    /// given, the plan says nothing of it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_recheck_on_a_cold_unit_is_warned_in_its_plan_and_its_report() {
        let r = rig("recheck-cold", 0.0, None);
        let s = &r.server;
        let (lines, _guard) = crate::test_log::capture();
        let plan = json_of(&s.explore_region(params(json!({"recheck": "cutoff", "dry_run": true, "minutes_since_power_on": 20}))).await.unwrap());
        let warned = |w: &Value| w.as_str().is_some_and(|w| w.contains("on 20 minutes") && w.contains("45 minute warm-up"));
        assert!(warned(&plan["recheck"]["warm_up_warning"]), "{plan:#}");
        assert_eq!(lines.with(&["WARN", "cutoff recheck on key 57", "45 minute warm-up"]).len(), 1, "{:?}", lines.all());
        for warm in [json!({"recheck": "cutoff", "dry_run": true, "minutes_since_power_on": 50}), json!({"recheck": "cutoff", "dry_run": true})] {
            let v = json_of(&s.explore_region(params(warm.clone())).await.unwrap());
            assert!(v["recheck"].get("warm_up_warning").is_none(), "{warm}: {v:#}");
        }
        let v = json_of(&s.explore_region(params(json!({"recheck": "cutoff", "minutes_since_power_on": 20}))).await.unwrap());
        let res = content(&ended(s, v["job_id"].as_str().unwrap()).await);
        assert!(warned(&res["warm_up_warning"]), "{res:#}");
    }

    /// Each explored point keeps the minutes since power-on its call gave, advanced by the run's
    /// own time, on its atlas line and in the report.
    #[tokio::test(flavor = "multi_thread")]
    async fn explored_points_keep_the_minutes_since_power_on() {
        let r = rig("minutes", 0.3, None);
        let s = &r.server;
        let call = json!({"params": [{"field": "panel_1.cutoff"}], "takes": 2, "hold_ms": 400, "minutes_since_power_on": 45.0});
        let v = json_of(&s.explore_region(params(call)).await.unwrap());
        let res = content(&ended(s, v["job_id"].as_str().unwrap()).await);
        assert_eq!(res["stored"], 2, "{res:#}");
        let minutes: Vec<f64> = s.atlas().read(None).unwrap().entries.iter().filter_map(|e| e.minutes_since_power_on).collect();
        assert_eq!(minutes.len(), 2, "each line keeps its minutes");
        assert!(minutes.iter().all(|m| (45.0..46.0).contains(m)) && minutes[1] > minutes[0], "{minutes:?}");
        assert!(res["points"].as_array().unwrap().iter().all(|p| p["minutes_since_power_on"].as_f64().is_some()), "{res:#}");
    }

    /// A point's report and its atlas line read the cutoff alike: on the key the takes play (B5,
    /// 83, where knob 0.4 is 6321 Hz and the A3 table says 2058), and flagged extrapolated where
    /// LEFT's KBD FILTER BALANCE is off 0. The dry run's points read on the same key. The
    /// case here is a key other than 57 and a balance other than 0.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_points_report_and_its_atlas_line_read_the_cutoff_on_the_key_played() {
        let r = rig("keyed", 0.3, None);
        let s = &r.server;
        s.engine().write(|st| {
            let mut k = st.semantic();
            k.panels[0].kbd_filter_balance = 0.5;
            st.set_sound_live(&k);
        });
        // Inside B5's measured knobs (0.18 to 0.5), so only the balance makes a reading extrapolated.
        let call = json!({"params": [{"field": "panel_1.cutoff", "range": [0.3, 0.45]}], "takes": 2, "hold_ms": 400, "key": 83});
        let mut dry = call.clone();
        dry["dry_run"] = json!(true);
        let planned = json_of(&s.explore_region(params(dry)).await.unwrap());
        for p in planned["points"].as_array().unwrap() {
            let (knob, read) = (p["knobs"]["panel_1.cutoff"].as_f64().unwrap(), &p["physical"]["panel_1.cutoff"]);
            // The knob is shown to four places; half a step of that moves the cutoff under 5e-4.
            let hz = curves::cutoff_on_key(83).forward(knob).value;
            assert!(read["value"].as_f64().is_some_and(|v| (v / hz - 1.0).abs() < 5e-4) && read["key"] == 83, "{hz} Hz on 83: {p:#}");
        }
        let v = json_of(&s.explore_region(params(call)).await.unwrap());
        let res = content(&ended(s, v["job_id"].as_str().unwrap()).await);
        assert_eq!(res["stored"], 2, "{res:#}");
        let atlas = s.atlas().read(None).unwrap().entries;
        for p in res["points"].as_array().unwrap() {
            let line = atlas.iter().find(|e| p["id"].as_str() == Some(e.id.as_str())).expect("the point's atlas line");
            let (knob, read) = (p["knobs"]["panel_1.cutoff"].as_f64().unwrap(), &p["physical"]["panel_1.cutoff"]);
            let (hz, a3) = (read["value"].as_f64().unwrap(), CUTOFF.forward(knob).value);
            assert!((hz / a3).log2() > 1.0, "B5 reads over an octave above the A3 table: {hz} against {a3}");
            let stored = line.panels[0].physical.cutoff_hz.unwrap();
            assert!((stored / hz - 1.0).abs() < 5e-4, "the report says {hz} Hz, the atlas line {stored} Hz: {p:#}");
            assert_eq!((line.panels[0].cutoff_key, read["key"].as_u64()), (83, Some(83)), "{p:#}");
            assert_eq!(read["range"], "extrapolated", "LEFT's balance is 0.5: {p:#}");
            assert!(line.panels[0].extrapolated.iter().any(|f| f == "cutoff_hz"), "{:?}", line.panels[0].extrapolated);
        }
    }
}
