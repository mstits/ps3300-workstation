//! explore_modulation: set one panel's pitch modulation from MG1 at a rate in Hz and a depth,
//! play a key or a chord on that panel while recording, and read the FM sidebands of the take.
//! It sits on its own router (`modulation_router`), joined to the main one in `server.rs`.
//!
//! MG1 reaches 1922 Hz at 1.0 on this unit (`reference/measured-response.md`, Phase 0 spike e),
//! so its pitch modulation is FM at audio rate from about 0.72. The rate goes through the measured
//! MG1 FREQUENCY curve (`ps3300_core::curves::MG1_RATE`) and the depth through the panel's own SG
//! MG1 INTENSITY curve (`SG_MG1_DEPTH`, measured at 4.4 Hz; its law at audio rate is not
//! measured). Both go out as 7-bit steps, and the result gives what each step stands for. The
//! patch change is one undo step, left in place after the take.
//!
//! The take is a recording like compare_gesture's: admitted as one (lease and governor), the
//! recorder confirmed writing before anything plays, the level guard (default on) watching the
//! hub's synth input from the moment the keys start. Each key's carrier is read with
//! `ps3300_audio::fm::read_sidebands_among`, which searches spacings from a quarter to four times
//! the rate set, so the 6 Hz line every spike take carried (MG2) is outside the search at audio
//! rate. In a chord each key is read with the other keys' carriers and the lines about them at the
//! rate set left out: on the synth two carriers of a chord once paired about their midpoint. Lines
//! on the key's own carrier or comb are kept, so a consonant chord at a harmonic rate still reads.

use std::time::{Duration, Instant};

use ps3300_audio::analysis::midi_to_hz;
use ps3300_audio::fm::{self, SidebandSearch};
use ps3300_core::codec::Mg1Waveform;
use ps3300_core::curves::{MG1_RATE, Range, SG_MG1_DEPTH};
use ps3300_core::semantic::{PartialPanelParams, PartialSemanticPatch, SemanticPatch};
use ps3300_core::trajectory::fold_note;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock::unix_ms;
use crate::jobs::JobFuture;
use crate::measure::{self, GestureOptions, GesturePlay, OnStart};
use crate::server::{LevelGuardParams, Ps3300McpServer, SwoopPause, Use, fail, jailed_wav, ok};

const TOOL: &str = "explore_modulation";
const PANEL_NAMES: [&str; 3] = ["LEFT", "CENTER", "RIGHT"];
pub const MIN_RATE_HZ: f64 = 10.0;
pub const MAX_RATE_HZ: f64 = 2000.0;
const MIN_HOLD_MS: u64 = 1500;
const MAX_HOLD_MS: u64 = 10_000;
const DEFAULT_HOLD_MS: u64 = 2500;
/// Recording kept after the keys end.
const TAIL_MS: u64 = 300;
/// The level guard keeps watching this long after the keys end, for their release.
const GUARD_TAIL_MS: u64 = 1000;
/// Audio skipped after the keys start: the attack and the CCs landing.
const SETTLE_S: f32 = 0.4;
/// Audio skipped before the keys end.
const END_TRIM_S: f32 = 0.05;
const MAX_KEYS: usize = 4;
/// The rate set must stay under this fraction of the lowest carrier, so a table error of 12% still
/// leaves it inside the reader's 0.9.
const MAX_RATE_OF_CARRIER: f64 = 0.8;
/// The highest depth knob read on this unit (+/-1200 cents, all panels together).
const MAX_DEPTH_KNOB: f64 = 0.25;
const DEFAULT_INDEX: f64 = 1.0;
/// Default keys: the lowest C from C3 up whose pitch is at least twice the rate, else the lowest
/// the rate fits under at all. At twice the rate, index 1 needs at most +/-833 cents
/// (1200 asinh(0.5) / ln 2), inside the depth measured.
const DEFAULT_KEYS: [u8; 5] = [48, 60, 72, 84, 96];
const DEFAULT_RATE_OF_CARRIER: f64 = 0.5;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExploreModulationParams {
    /// Panel whose pitch MG1 modulates, and which plays the keys alone: 1 LEFT, 2 CENTER, 3 RIGHT. Needs
    /// multi-channel MIDI mode.
    pub panel: u8,
    /// MG1 rate, Hz, 10 to 2000. Set through the measured MG1 FREQUENCY curve (0.6 = 32.5 Hz, 0.8 = 261.5,
    /// 1.0 = 1922) as the nearest 7-bit step; the result gives the rate that step stands for. It must stay under
    /// 0.8 of the lowest key's pitch.
    pub rate_hz: f64,
    /// FM index on the lowest key: half the peak-to-peak deviation in Hz over the rate. Turned into cents on that
    /// key and set through the panel's depth curve. Give at most one of index, depth_cents and depth; default
    /// index 1.
    #[serde(default)]
    pub index: Option<f64>,
    /// Pitch depth, +/- cents, through the panel's measured SG MG1 INTENSITY curve (each panel has its own dead
    /// zone; the curve was measured at 4.4 Hz).
    #[serde(default)]
    pub depth_cents: Option<f64>,
    /// sg_mod_mg1 as a knob, 0 to 0.25 (the highest setting measured), sent as the nearest 7-bit step.
    #[serde(default)]
    pub depth: Option<f64>,
    /// MIDI keys held together on the panel, 1 to 4, folded into 48 to 96. Default: the lowest C from C3 up whose
    /// pitch on the panel's footage is at least twice the rate (else the lowest above 1.25 times it).
    #[serde(default)]
    pub keys: Option<Vec<u8>>,
    /// MG1 waveform: triangle (default), saw_1, saw_2 or rectangle. The noise waveforms have no sidebands to read.
    #[serde(default)]
    pub mg1_waveform: Option<Mg1Waveform>,
    /// How long the keys sound, ms, 1500 to 10000. Default 2500. The sidebands are read from 0.4 s after the keys
    /// start to just before they end.
    #[serde(default)]
    pub hold_ms: Option<u64>,
    /// The measured level guard, as for play_trajectory: always on, it watches the audio hub's synth input
    /// from the keys' start to 1 s after they end and sends PANIC when the peak stays over ceiling_dbfs for
    /// hold_ms or the input stops delivering.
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
    /// Where to write the take as a WAV: a relative .wav path lands under recordings/ in the app data directory.
    #[serde(default)]
    pub save_wav: Option<String>,
    /// true returns the settings, the carriers and the CCs it would send, and plays and changes nothing.
    #[serde(default)]
    pub dry_run: Option<bool>,
}

impl ExploreModulationParams {
    fn hold(&self) -> u64 {
        self.hold_ms.unwrap_or(DEFAULT_HOLD_MS)
    }

    /// How long the take sounds, for the governor and start_job.
    pub(crate) fn sound(&self) -> Duration {
        Duration::from_millis(self.hold().clamp(MIN_HOLD_MS, MAX_HOLD_MS) + TAIL_MS)
    }
}

/// A checked call: what is set and what plays.
#[derive(Debug, Clone)]
struct ModPlan {
    panel: usize,
    keys: Vec<u8>,
    /// Each key's expected pitch on the panel, Hz.
    carriers: Vec<f64>,
    rate_asked: f64,
    rate_cc: u8,
    rate_knob: f64,
    rate_at_cc: f64,
    rate_range: Range,
    depth_from: &'static str,
    depth_cc: u8,
    depth_knob: f64,
    depth_cents_at_cc: f64,
    depth_range: Range,
    waveform: Mg1Waveform,
    hold_ms: u64,
    partial: PartialSemanticPatch,
    warnings: Vec<String>,
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// The pitch `key` sounds on panel `i`: footage, COARSE, the key's pot and FINE.
fn carrier_hz(sem: &SemanticPatch, i: usize, key: u8) -> f64 {
    let p = &sem.panels[i];
    let cents = p.temperament_cents[usize::from(key % 12)] + p.fine_cents;
    f64::from(midi_to_hz(f32::from(key) + measure::sounding_offset(sem, Some(i)) + cents / 100.0))
}

/// +/- cents of pitch whose deviation, half the peak to peak in Hz, is `index` times `rate` on
/// a carrier at `carrier`: the bend is exponential, so the cents give fc * (2^(c/1200) -
/// 2^(-c/1200)) / 2 Hz, and c = 1200 asinh(dev / fc) / ln 2.
fn cents_for_index(index: f64, rate: f64, carrier: f64) -> f64 {
    1200.0 * (index * rate / carrier).asinh() / std::f64::consts::LN_2
}

/// The index `cents` give at `rate` on `carrier`.
fn index_for_cents(cents: f64, rate: f64, carrier: f64) -> f64 {
    carrier * (cents * std::f64::consts::LN_2 / 1200.0).sinh() / rate
}

fn range_name(r: Range) -> Value {
    json!(r)
}

/// Check a call against the live patch and plan it. Plays and changes nothing.
fn plan_modulation(p: &ExploreModulationParams, sem: &SemanticPatch) -> Result<ModPlan, String> {
    if !(1..=3).contains(&p.panel) {
        return Err(format!("panel {} is not 1, 2 or 3", p.panel));
    }
    let panel = usize::from(p.panel - 1);
    if !sem.mixer.channel_on(panel) || sem.mixer.channel_volume(panel) <= 0.0 {
        return Err(format!("panel {} ({}) is off in the mixer, so nothing would sound; turn its channel on first", p.panel, PANEL_NAMES[panel]));
    }
    let rate_asked = p.rate_hz;
    if !(rate_asked.is_finite() && (MIN_RATE_HZ..=MAX_RATE_HZ).contains(&rate_asked)) {
        return Err(format!("rate_hz {rate_asked}: {MIN_RATE_HZ} to {MAX_RATE_HZ}"));
    }
    let hold_ms = p.hold();
    if !(MIN_HOLD_MS..=MAX_HOLD_MS).contains(&hold_ms) {
        return Err(format!("hold_ms {hold_ms}: {MIN_HOLD_MS} to {MAX_HOLD_MS}"));
    }
    let waveform = p.mg1_waveform.unwrap_or(Mg1Waveform::Triangle);
    if matches!(waveform, Mg1Waveform::PinkNoise | Mg1Waveform::WhiteNoise) {
        return Err("mg1_waveform noise has no rate and puts no sidebands to read; use triangle, saw_1, saw_2 or rectangle".into());
    }
    let setting = MG1_RATE.inverse_on_grid(rate_asked);
    let (rate_cc, rate_knob) = MG1_RATE.quantize(setting.knob);
    let at = MG1_RATE.forward(rate_knob);
    let (rate_at_cc, rate_range) = (at.value, if setting.range == Range::Measured { at.range } else { setting.range });

    let keys: Vec<u8> = match &p.keys {
        Some(k) if k.is_empty() || k.len() > MAX_KEYS => return Err(format!("{} keys: give 1 to {MAX_KEYS}", k.len())),
        Some(k) => {
            let mut v: Vec<u8> = Vec::new();
            for key in k.iter().map(|&k| fold_note(k)) {
                if !v.contains(&key) {
                    v.push(key);
                }
            }
            v
        }
        None => {
            let fits = |share: f64| DEFAULT_KEYS.iter().copied().find(|&k| carrier_hz(sem, panel, k) * share >= rate_at_cc);
            vec![fits(DEFAULT_RATE_OF_CARRIER).or_else(|| fits(MAX_RATE_OF_CARRIER)).unwrap_or(96)]
        }
    };
    let carriers: Vec<f64> = keys.iter().map(|&k| carrier_hz(sem, panel, k)).collect();
    let lowest = carriers.iter().copied().fold(f64::INFINITY, f64::min);
    if rate_at_cc > MAX_RATE_OF_CARRIER * lowest {
        let needed = rate_at_cc / MAX_RATE_OF_CARRIER;
        return Err(format!(
            "MG1 at {rate_at_cc:.1} Hz is above {MAX_RATE_OF_CARRIER} of the lowest key's pitch ({lowest:.1} Hz): its lower sidebands \
             fold through 0 Hz and the sideband reader cannot separate them. Play keys that sound above {needed:.0} Hz on panel {} \
             (a higher key, or scale ft2 for an octave up), or a lower rate",
            p.panel
        ));
    }

    let curve = &SG_MG1_DEPTH[panel];
    let (depth_from, knob, depth_range) = match (p.index, p.depth_cents, p.depth) {
        (_, Some(_), Some(_)) | (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
            return Err("give at most one of index, depth_cents and depth".into());
        }
        (_, _, Some(d)) => {
            if !(d.is_finite() && (0.0..=MAX_DEPTH_KNOB).contains(&d)) {
                return Err(format!("depth {d}: 0 to {MAX_DEPTH_KNOB}, the highest setting measured"));
            }
            ("depth", d, curve.forward(d).range)
        }
        (_, Some(c), _) => {
            if !(c.is_finite() && c >= 0.0) {
                return Err(format!("depth_cents {c} must be 0 or more"));
            }
            let s = curve.inverse_on_grid(c);
            ("depth_cents", s.knob, s.range)
        }
        (i, None, None) => {
            let i = i.unwrap_or(DEFAULT_INDEX);
            if !(i.is_finite() && i > 0.0 && i <= 20.0) {
                return Err(format!("index {i}: above 0 and at most 20"));
            }
            let s = curve.inverse_on_grid(cents_for_index(i, rate_at_cc, lowest));
            ("index", s.knob, s.range)
        }
    };
    if knob > MAX_DEPTH_KNOB + 1e-9 {
        return Err(format!(
            "that depth needs sg_mod_mg1 {knob:.3}, past {MAX_DEPTH_KNOB}, the highest setting measured (about +/-1200 cents); \
             ask for less depth or a higher rate"
        ));
    }
    let (depth_cc, depth_knob) = curve.quantize(knob);
    let depth_cents_at_cc = curve.forward(depth_knob).value;

    let mut warnings = Vec::new();
    let pp = &sem.panels[panel];
    if pp.cutoff_mod_on && pp.cutoff_mod_mg1 > 0.0 {
        warnings.push(format!(
            "MG1 also moves this panel's cutoff (cutoff_mod_mg1 {:.3}): that adds sidebands at the same spacing, so the levels are \
             not FM alone",
            pp.cutoff_mod_mg1
        ));
    }
    if pp.amp_mod_on && pp.amp_mod > 0.0 {
        warnings.push(format!("amp_mod is on ({:.3}): amplitude modulation adds sidebands of its own", pp.amp_mod));
    }
    if rate_range != Range::Measured {
        warnings.push(format!("the rate is {} on the MG1 FREQUENCY curve", json!(rate_range).as_str().unwrap_or("off")));
    }
    if depth_range != Range::Measured {
        warnings.push(format!("the depth is {} on panel {}'s depth curve", json!(depth_range).as_str().unwrap_or("off"), p.panel));
    }
    if keys.len() > 1 {
        warnings.push(
            "In a chord each key is read with the other keys' carriers and the lines about them at the rate set left out; a side \
             that falls on another key's line reads as missing. Play the keys one at a time to confirm."
                .into(),
        );
    }
    let mut partial = PartialSemanticPatch::default();
    *partial.panel_mut(panel) = PartialPanelParams {
        sg_mod_on: Some(true),
        sg_mod_mg1: Some(depth_knob as f32),
        mg1_freq: Some(rate_knob as f32),
        mg1_waveform: Some(waveform),
        ..Default::default()
    };
    Ok(ModPlan {
        panel,
        keys,
        carriers,
        rate_asked,
        rate_cc,
        rate_knob,
        rate_at_cc,
        rate_range,
        depth_from,
        depth_cc,
        depth_knob,
        depth_cents_at_cc,
        depth_range,
        waveform,
        hold_ms,
        partial,
        warnings,
    })
}

impl ModPlan {
    fn lowest_carrier(&self) -> f64 {
        self.carriers.iter().copied().fold(f64::INFINITY, f64::min)
    }

    /// The undo step this exploration makes, named for the session `by` that asks for it.
    fn undo_label(&self, by: &Ps3300McpServer) -> String {
        by.undo_label(&format!("explore MG1 FM {:.1} Hz on {}", self.rate_at_cc, PANEL_NAMES[self.panel]))
    }

    fn json(&self) -> Value {
        json!({
            "panel": self.panel + 1,
            "panel_name": PANEL_NAMES[self.panel],
            "keys": self.keys,
            "expected_carriers_hz": self.carriers.iter().map(|&c| r3(c)).collect::<Vec<_>>(),
            "set": {
                "sg_mod_on": true,
                "mg1_waveform": self.waveform,
                "rate_hz_asked": self.rate_asked,
                "mg1_freq": r3(self.rate_knob),
                "mg1_freq_cc": self.rate_cc,
                "rate_hz_at_cc": r3(self.rate_at_cc),
                "rate_range": range_name(self.rate_range),
                "depth_from": self.depth_from,
                "sg_mod_mg1": r3(self.depth_knob),
                "sg_mod_mg1_cc": self.depth_cc,
                "depth_cents_at_cc": r3(self.depth_cents_at_cc),
                "depth_range": range_name(self.depth_range),
                "index_on_lowest_key": r3(index_for_cents(self.depth_cents_at_cc, self.rate_at_cc, self.lowest_carrier())),
            },
            "hold_ms": self.hold_ms,
            "warnings": self.warnings,
        })
    }

    /// Where the reader looks for the spacing: a quarter to four times the rate set, so a table
    /// error shows as a reading far from it rather than being searched past.
    fn search(&self) -> SidebandSearch {
        SidebandSearch { min_hz: self.rate_at_cc / 4.0, max_hz: self.rate_at_cc * 4.0 }
    }
}

/// explore_modulation as start_job runs it.
pub(crate) fn explore_job(this: Ps3300McpServer, p: ExploreModulationParams) -> JobFuture {
    Box::pin(async move { this.explore_modulation(Parameters(p)).await })
}

/// Each key's reading, with the other keys' expected carriers and the lines about them at the rate
/// set left out, so two carriers cannot pair and no side is read off another key's line.
fn read_chord(held: &[f32], sr: u32, keys: &[u8], carriers: &[f64], rate_set: f64, search: SidebandSearch) -> Vec<Value> {
    keys.iter()
        .zip(carriers)
        .enumerate()
        .map(|(i, (&k, &c))| {
            let others: Vec<f64> = carriers.iter().enumerate().filter(|&(j, _)| j != i).map(|(_, &o)| o).collect();
            let read = fm::read_sidebands_among(held, sr, c, search, fm::OtherKeys { carriers_hz: &others, rate_hz: rate_set });
            note_json(k, c, rate_set, read)
        })
        .collect()
}

/// One key's reading as the result gives it.
fn note_json(key: u8, expected: f64, rate_set: f64, read: Result<fm::SidebandReading, String>) -> Value {
    match read {
        Ok(r) => {
            // One CC step moves MG1 7.6 to 9.4% between 0.6 and 1.0 (the measured table), so a harmonic
            // ratio is reached by moving the carrier: where the nearest p/q puts it, and how far that is.
            let to_harmonic = match (r.ratio.kind, r.ratio.nearest) {
                (fm::RatioKind::Inharmonic, Some([p, q])) => {
                    let target = r.spacing_hz * f64::from(q) / f64::from(p);
                    json!({ "ratio": [p, q], "carrier_hz": r3(target), "move_cents": r3(1200.0 * (target / r.carrier_hz).log2()) })
                }
                _ => Value::Null,
            };
            note_reading_json(key, expected, rate_set, &r, to_harmonic)
        }
        Err(e) => json!({ "key": key, "expected_carrier_hz": r3(expected), "error": e }),
    }
}

fn note_reading_json(key: u8, expected: f64, rate_set: f64, r: &fm::SidebandReading, to_harmonic: Value) -> Value {
    json!({
            "key": key,
            "expected_carrier_hz": r3(expected),
            "carrier_hz": r3(r.carrier_hz),
            "carrier_cents_from_expected": r3(1200.0 * (r.carrier_hz / expected).log2()),
            "carrier_dbfs": r3(r.carrier_dbfs),
            "strongest_line_hz": r3(r.strongest_line_hz),
            "strongest_line_db_re_carrier": r3(r.strongest_line_db),
            "other_keys_lines_hz": r.other_keys_lines_hz.iter().map(|&h| r3(h)).collect::<Vec<_>>(),
            "sideband_spacing_hz": r3(r.spacing_hz),
            "spacing_vs_rate_set_pct": r3(100.0 * (r.spacing_hz - rate_set) / rate_set),
            "sideband_levels_db_re_carrier": r.sidebands.iter().map(|o| json!({
                "order": o.order,
                "lower_hz": o.lower_hz.map(r3),
                "upper_hz": r3(o.upper_hz),
                "lower_db": o.lower_db.map(r3),
                "upper_db": o.upper_db.map(r3),
            })).collect::<Vec<_>>(),
            "ratio": {
                "kind": r.ratio.kind,
                "rate_over_carrier": r3(r.ratio.ratio),
                "nearest": r.ratio.nearest,
                "off_cents": r.ratio.off_cents.map(r3),
                "common_fundamental_hz": r.ratio.common_fundamental_hz.map(r3),
                "to_harmonic": to_harmonic,
            },
            "floor_db_re_carrier": r3(r.floor_db),
            "margin_db": r3(r.margin_db),
            "pairs": r.pairs,
            "unexplained_spacings_hz": r.unexplained_hz.iter().map(|&h| r3(h)).collect::<Vec<_>>(),
            "trusted": r.trusted,
            "why_untrusted": r.why_untrusted,
    })
}

#[tool_router(router = modulation_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// explore_modulation's description in full, served under the guide's Tool details.
    pub(crate) const EXPLORE_MODULATION_DETAILS: &str = "Explore audio-rate FM from MG1 (measured to 1922 Hz at 1.0; audio rate from about 0.72): set one \
            panel's pitch modulation from MG1 at rate_hz (through the measured MG1 FREQUENCY curve, sent as the nearest \
            7-bit step) and a depth (index on the lowest key, depth_cents through the panel's own depth curve, or the \
            sg_mod_mg1 knob), play a key or a chord (1 to 4 keys) on that panel alone (multi-channel mode) while recording, \
            and read each key's FM sidebands from the take: the carrier, the sideband spacing (the rate MG1 actually ran \
            at), the level of each order's lower and upper sideband in dB re the carrier, and whether the rate over the \
            carrier is harmonic (within 5 cents of p/q with q up to 6, every line on the series of carrier/q), \
            inharmonic, or sub-audio (under 20 Hz). The carrier is a line within 20 dB of the strongest line within 2 \
            semitones of the key's pitch; a reading is trusted only when that line stands 20 dB over the floor and no more \
            than 30 dB under the strongest line read. In a chord each key is read with the other keys' carriers and the \
            lines about them left out, except lines on the key's own carrier or comb. The rate must stay under 0.8 of the lowest key's pitch, so the \
            lower sidebands do not fold through 0 Hz. The patch change (sg_mod_on, sg_mod_mg1, mg1_freq, mg1_waveform \
            on that panel) is one undo step and stays after the take. The level guard is always on. Needs control \
            of the synth and counts against the governor; dry_run returns the settings and plays nothing; start_job \
            runs it in the background.";

    #[tool(
        description = "Explore audio-rate FM from MG1 (measured to 1922 Hz at 1.0; audio rate from about 0.72): set one panel's \
            pitch modulation from MG1 at rate_hz and a depth, play 1 to 4 keys on that panel alone (multi-channel mode) while \
            recording, and read each key's FM sidebands: the carrier, the spacing, each order's levels in dB re the carrier, \
            and whether the rate over the carrier is harmonic, inharmonic or sub-audio. The patch change is one undo step and \
            stays. Needs control of the synth; dry_run plays nothing; start_job runs it in the background. Full rules: the \
            guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn explore_modulation(&self, params: Parameters<ExploreModulationParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("explore_modulation");
        let p = params.0;
        let plan = match self.engine().read(|s| plan_modulation(&p, &s.semantic())) {
            Ok(v) => v,
            Err(e) => return fail(format!("{e}. Nothing was played or changed.")),
        };
        let policy = match p.level_guard.as_ref().map_or_else(|| LevelGuardParams::default().policy(), LevelGuardParams::policy) {
            Ok(v) => v,
            Err(e) => return fail(format!("{e}. Nothing was played or changed.")),
        };
        let panel = match self.resolve_panel(Some(p.panel)) {
            Ok(v) => v,
            Err(e) => return fail(format!("{e} Nothing was played or changed.")),
        };
        let save_wav = match jailed_wav(self, p.save_wav.as_deref()) {
            Ok(v) => v,
            Err(e) => return fail(e),
        };
        if p.dry_run.unwrap_or(false) {
            let (ccs, warnings) = self.engine().read(|s| {
                let mut trial = s.clone();
                let outcome = trial.apply_semantic("dry run", &plan.partial);
                (crate::server::cc_changes(&s.live_patch, &trial.live_patch), outcome.warnings)
            });
            let mut v = plan.json();
            v["dry_run"] = json!(true);
            v["would_send"] = json!(ccs);
            v["safety_warnings"] = json!(warnings);
            v["fits_governor"] = match self.fits_sound(p.sound()) {
                Ok(()) => json!(true),
                Err(why) => json!(why),
            };
            v["note"] = json!("Nothing was sent or played, and no undo step was made.");
            return ok(v);
        }
        if let Err(e) = self.require_connected() {
            return fail(e);
        }
        let (device, channel) = match self.meant_input(p.input_device.as_deref(), p.input_channel) {
            Ok(meant) => meant,
            Err(e) => return fail(e),
        };
        if let Err(e) = self.patches_free(TOOL, [&plan.partial]) {
            return fail(e);
        }
        let _recording = match self.admit(Use::Record(p.sound())) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let pause = SwoopPause::new(self.engine().clone());
        let label = plan.undo_label(self);
        let (outcome, _) = self.write_pitch(&crate::beat_tools::pitch_fields(&plan.partial), |s| s.apply_semantic(label.clone(), &plan.partial));
        let job = format!("{TOOL} on {}", PANEL_NAMES[plan.panel]);
        let (watcher, watched, hold) = (self.clone(), job.clone(), plan.hold_ms);
        let on_start: OnStart = Box::new(move || {
            let until = Instant::now() + Duration::from_millis(hold + GUARD_TAIL_MS);
            watcher.guard_sound(policy, &watched, move || Instant::now() < until)
        });
        let opts = GestureOptions { tail_ms: TAIL_MS, device, channel, save_wav, on_start: Some(on_start) };
        let play = GesturePlay::Chord { keys: plan.keys.clone(), hold_ms: plan.hold_ms, panel };
        let started_ms = unix_ms();
        let taken = measure::run_gesture(self.engine().clone(), self.hub().clone(), play, opts);
        let (taken, own) = self.guarding_its_input(policy, &job, taken).await;
        drop(pause);
        let take = match taken {
            Ok(t) => t,
            Err(e) => {
                // Once its PANIC's outcome is in, so the message says sent only when it was.
                let tripped = self.guard_stop(&job, started_ms).await;
                let why = tripped.map_or(e, |t| format!("the level guard tripped: {}", t.message()));
                return fail(format!(
                    "{TOOL} stopped: {}. The modulation stays set as one undo step ({label}); undo_or_redo undo takes it back.",
                    measure::clause(&why)
                ));
            }
        };
        let from = take.start_s + SETTLE_S;
        let to = take.start_s + plan.hold_ms as f32 / 1000.0 - END_TRIM_S;
        let (sr, search, rate_set) = (take.sample_rate, plan.search(), plan.rate_at_cc);
        let (keys, carriers) = (plan.keys.clone(), plan.carriers.clone());
        let samples = take.samples;
        let notes = crate::jobs::blocking(move || {
            let a = ((from * sr as f32) as usize).min(samples.len());
            let b = ((to * sr as f32) as usize).clamp(a, samples.len());
            let held = &samples[a..b];
            read_chord(held, sr, &keys, &carriers, rate_set, search)
        })
        .await
        .map_err(|e| format!("sideband analysis failed: {e}"));
        let notes = match notes {
            Ok(n) => n,
            Err(e) => return fail(e),
        };
        let mut v = plan.json();
        v["notes"] = json!(notes);
        v["played"] = json!(take.played);
        v["analysed_s"] = json!([r3(f64::from(from)), r3(f64::from(to))]);
        v["input"] = json!({ "device": take.device, "sample_rate": take.sample_rate });
        v["saved_wav"] = json!(take.saved_wav);
        v["level_guard"] = crate::server::with_own_input(take.on_start.unwrap_or(Value::Null), own);
        v["safety_warnings"] = json!(outcome.warnings);
        v["undo_label"] = json!(label);
        v["reading"] = json!(
            "sideband_spacing_hz is the rate MG1 ran at, read from the take; spacing_vs_rate_set_pct compares it with the \
             curve's rate for the CC sent. Levels are dB re the carrier line, each from a local peak within half a bin of its \
             place; a missing side has no peak over the floor there, or sits on another key's line. On a pitch \
             CV the bend is exponential, so the carrier reads sharp of the key at large depth and the two sides of an order \
             differ. The depth curve was measured at 4.4 Hz; at audio rate the index it gives is not measured."
        );
        ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::governor::Limits;
    use ps3300_audio::fm::synthetic::bessel_j;
    use ps3300_audio::{AudioHub, HubInput, Role};
    use ps3300_core::cc::panel::{MG1_FREQ, SG_MOD_MG1, SG_MOD_ON};
    use ps3300_core::codec::cc_to_unit;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    const SR: u32 = 48_000;

    /// A server on a fake PS-3300, and a synthetic synth input that sounds what the panel would:
    /// each held key a sine at its pitch, bent exponentially by a sine LFO at the rate and depth
    /// the curves give for the CCs the fake synth last received (rate at MG1 FREQUENCY, depth at
    /// SG MG1 INTENSITY while SG MOD is on).
    struct Rig {
        server: Ps3300McpServer,
        fake: FakeSynth,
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

    fn rig(tag: &str, amp: f32, limits: Option<Limits>) -> Rig {
        let dir = ps3300_core::test_dir::fresh(&format!("mod-{tag}"));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = FakeSynth::new();
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        let until = Instant::now() + Duration::from_secs(5);
        while !engine.status().connection.is_connected() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let hub = Arc::new(AudioHub::new());
        let (input, mut w) = HubInput::synthetic("synthetic synth", 0, SR);
        w.push(&[0.0; 64]);
        hub.insert(Role::Synth, input);
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicU32::new(amp.to_bits()));
        let (e, f, flag) = (engine.clone(), fake.clone(), stop.clone());
        std::thread::spawn(move || {
            let sem = e.read(|s| s.semantic());
            let mut cc: [[u8; 3]; 3] = std::array::from_fn(|i| {
                let p = &sem.panels[i];
                [ps3300_core::codec::unit_to_cc(p.mg1_freq), ps3300_core::codec::unit_to_cc(p.sg_mod_mg1), u8::from(p.sg_mod_on) * 127]
            });
            let (start, mut pushed, mut seen) = (Instant::now(), 0u64, 0usize);
            let (mut lfo, mut phase) = (0.0f64, [0.0f64; 4]);
            let sr = f64::from(SR);
            while !flag.load(Ordering::SeqCst) {
                let received = f.received_since(seen);
                for m in &received {
                    let ch = usize::from(m[0] & 0x0F);
                    if m.len() == 3 && m[0] & 0xF0 == 0xB0 && ch < 3 {
                        match m[1] {
                            MG1_FREQ => cc[ch][0] = m[2],
                            SG_MOD_MG1 => cc[ch][1] = m[2],
                            SG_MOD_ON => cc[ch][2] = m[2],
                            _ => {}
                        }
                    }
                }
                seen += received.len();
                let audition = e.status().audition.filter(|a| a.until_ms >= unix_ms());
                let amp = f64::from(f32::from_bits(level.load(Ordering::SeqCst)));
                let due = (start.elapsed().as_secs_f64() * sr) as u64;
                while pushed < due {
                    let mut block = [0.0f32; 64];
                    if let Some(a) = &audition {
                        let p = usize::from(a.panel.unwrap_or(0));
                        let rate = MG1_RATE.forward(f64::from(cc_to_unit(cc[p][0]))).value;
                        let cents = if cc[p][2] >= 64 { SG_MG1_DEPTH[p].forward(f64::from(cc_to_unit(cc[p][1]))).value } else { 0.0 };
                        for s in block.iter_mut() {
                            lfo = (lfo + std::f64::consts::TAU * rate / sr) % std::f64::consts::TAU;
                            let bend = (cents * lfo.sin() / 1200.0).exp2();
                            for (i, &k) in a.notes.iter().take(4).enumerate() {
                                let fc = carrier_hz(&sem, p, k) * bend;
                                phase[i] = (phase[i] + std::f64::consts::TAU * fc / sr) % std::f64::consts::TAU;
                                *s += (amp * phase[i].sin()) as f32;
                            }
                        }
                    }
                    w.push(&block);
                    pushed += 64;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let mut server = Ps3300McpServer::with_hub(None, engine, PresetLibrary::new(dir.join("presets")), hub);
        if let Some(l) = limits {
            server = server.with_governor(l);
        }
        Rig { server, fake, dir, stop }
    }

    fn params(v: Value) -> Parameters<ExploreModulationParams> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn text(r: &CallToolResult) -> String {
        r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default()
    }

    fn json_of(r: &CallToolResult) -> Value {
        assert_ne!(r.is_error, Some(true), "{}", text(r));
        serde_json::from_str(&text(r)).unwrap()
    }

    fn undo_steps(s: &Ps3300McpServer) -> usize {
        s.engine().read(|st| st.history.len().0)
    }

    /// The take reads back the rate the CC stands for, the index asked for (as the Bessel levels
    /// of order 1 and 2), and the ratio; the patch change is one undo step that undo takes back.
    #[tokio::test(flavor = "multi_thread")]
    async fn reads_the_sidebands_of_the_rate_it_set() {
        let r = rig("take", 0.2, None);
        let s = &r.server;
        let before = undo_steps(s);
        let from = r.fake.received().len();
        let call = json!({"panel": 1, "rate_hz": 400.0, "index": 1.0, "keys": [96], "hold_ms": 2000});
        let v = json_of(&s.explore_modulation(params(call)).await.unwrap());
        let rate = v["set"]["rate_hz_at_cc"].as_f64().unwrap();
        let note = &v["notes"][0];
        let spacing = note["sideband_spacing_hz"].as_f64().unwrap_or(0.0);
        assert!((spacing - rate).abs() / rate < 0.005, "spacing {spacing} for {rate}: {v:#}");
        assert_eq!(note["trusted"], true, "{v:#}");
        // An exponential bend raises the mean pitch by I0(cents ln 2 / 1200).
        let a = v["set"]["depth_cents_at_cc"].as_f64().unwrap() * std::f64::consts::LN_2 / 1200.0;
        let raised = 1200.0 * ps3300_audio::fm::synthetic::bessel_i0(a).log2();
        let shift = note["carrier_cents_from_expected"].as_f64().unwrap();
        assert!((shift - raised).abs() < 3.0, "carrier {shift} cents from the key, I0 gives {raised}: {v:#}");
        let beta = v["set"]["index_on_lowest_key"].as_f64().unwrap();
        assert!((beta - 1.0).abs() < 0.25, "the depth step lands near index 1: {beta}");
        for n in [1usize, 2] {
            let want = 20.0 * (bessel_j(n as u32, beta) / bessel_j(0, beta)).abs().log10();
            let o = &note["sideband_levels_db_re_carrier"][n - 1];
            let mean = (o["lower_db"].as_f64().unwrap() + o["upper_db"].as_f64().unwrap()) / 2.0;
            assert!((mean - want).abs() < 1.5, "order {n}: {mean:.2} dB against Bessel {want:.2} at index {beta:.3}: {v:#}");
        }
        assert_eq!(v["level_guard"]["watching"], true, "{v:#}");
        let sent: Vec<Vec<u8>> = r.fake.received_since(from);
        let cc = v["set"]["mg1_freq_cc"].as_u64().unwrap() as u8;
        assert!(sent.iter().any(|m| m.as_slice() == [0xB0, MG1_FREQ, cc]), "MG1 FREQUENCY went to LEFT by CC");
        assert_eq!(undo_steps(s), before + 1, "one undo step");
        assert_eq!(s.engine().read(|st| st.history.recent_labels(1)), vec![v["undo_label"].as_str().unwrap().to_string()]);
        s.engine().write(|st| st.undo());
        assert!(!s.engine().read(|st| st.semantic().panels[0].sg_mod_on), "undo takes the modulation back");
        // Here the rate is more than 5 cents from any p/q of the carrier: inharmonic, and the carrier the
        // nearest p/q needs is the spacing times q/p.
        let ratio = &note["ratio"];
        assert_eq!(ratio["kind"], "inharmonic", "{v:#}");
        assert!(ratio["off_cents"].as_f64().unwrap().abs() > fm::HARMONIC_CENTS, "{v:#}");
        let (p, q) = (ratio["nearest"][0].as_f64().unwrap(), ratio["nearest"][1].as_f64().unwrap());
        let target = ratio["to_harmonic"]["carrier_hz"].as_f64().unwrap();
        assert!((target - spacing * q / p).abs() < 0.01, "{v:#}");
        let moved = note["carrier_hz"].as_f64().unwrap() * (ratio["to_harmonic"]["move_cents"].as_f64().unwrap() / 1200.0).exp2();
        assert!((moved - target).abs() < 0.05, "{v:#}");
    }

    /// Two keys a semitone apart on one MG1: the bend raises both carriers by the same ratio, so the
    /// lower one sounds nearer the upper key's pitch than its own, and each carrier stands in the
    /// other's window. Each key still reads its own carrier, with the other's lines left out.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_chord_reads_each_key_on_its_own_carrier() {
        let r = rig("chord", 0.1, None);
        let call = json!({"panel": 1, "rate_hz": 110.0, "index": 1.0, "keys": [72, 73], "hold_ms": 2000});
        let v = json_of(&r.server.explore_modulation(params(call)).await.unwrap());
        let rate = v["set"]["rate_hz_at_cc"].as_f64().unwrap();
        let a = v["set"]["depth_cents_at_cc"].as_f64().unwrap() * std::f64::consts::LN_2 / 1200.0;
        let raised = 1200.0 * ps3300_audio::fm::synthetic::bessel_i0(a).log2();
        assert!(raised > 50.0, "the bend raises the carriers past half a semitone: {raised} cents");
        for note in v["notes"].as_array().unwrap() {
            let shift = note["carrier_cents_from_expected"].as_f64().unwrap_or(f64::NAN);
            assert!((shift - raised).abs() < 3.0, "carrier {shift} cents from the key, I0 gives {raised}: {note:#}");
            let spacing = note["sideband_spacing_hz"].as_f64().unwrap_or(0.0);
            assert!((spacing - rate).abs() / rate < 0.005, "spacing {spacing} for {rate}: {note:#}");
            assert_eq!(note["trusted"], true, "{note:#}");
            assert!(note["other_keys_lines_hz"].as_array().is_some_and(|l| !l.is_empty()), "{note:#}");
        }
    }

    /// Every refusal comes before anything is sent, played, charged or made undoable.
    #[tokio::test(flavor = "multi_thread")]
    async fn refuses_before_anything_plays() {
        let r = rig("refuse", 0.2, None);
        let s = &r.server;
        let (before, from, budget) = (undo_steps(s), r.fake.received().len(), s.budget());
        for (bad, why) in [
            (json!({"panel": 4, "rate_hz": 100.0}), "not 1, 2 or 3"),
            (json!({"panel": 1, "rate_hz": 5.0}), "rate_hz 5"),
            (json!({"panel": 1, "rate_hz": 1900.0, "keys": [60], "depth": 0.05}), "fold through 0 Hz"),
            (json!({"panel": 1, "rate_hz": 100.0, "mg1_waveform": "white_noise"}), "noise"),
            (json!({"panel": 1, "rate_hz": 100.0, "index": 1.0, "depth": 0.05}), "at most one"),
            (json!({"panel": 1, "rate_hz": 100.0, "depth": 0.5}), "highest setting measured"),
            (json!({"panel": 1, "rate_hz": 100.0, "keys": []}), "give 1 to 4"),
            (json!({"panel": 1, "rate_hz": 100.0, "hold_ms": 500}), "hold_ms 500"),
            (json!({"panel": 1, "rate_hz": 100.0, "level_guard": {"ceiling_dbfs": 3.0}}), "level_guard"),
        ] {
            let res = s.explore_modulation(params(bad.clone())).await.unwrap();
            assert_eq!(res.is_error, Some(true), "{bad}");
            assert!(text(&res).contains(why), "{bad}: {}", text(&res));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(undo_steps(s), before);
        assert!(r.fake.received_since(from).iter().all(|m| m[0] & 0xF0 != 0x90), "no note played");
        assert_eq!(s.budget().takes_used, budget.takes_used, "nothing charged");
        // The default key is the lowest C whose pitch is twice the rate: at the default 8', key 72 sounds
        // C4 (261.6 Hz) and key 84 C5 (523.3 Hz), so 200 Hz takes key 84. No C fits 1900 Hz at 8'.
        let v = json_of(&s.explore_modulation(params(json!({"panel": 2, "rate_hz": 200.0, "dry_run": true}))).await.unwrap());
        assert_eq!(v["keys"], json!([84]), "{v:#}");
        let high = s.explore_modulation(params(json!({"panel": 2, "rate_hz": 1900.0, "dry_run": true}))).await.unwrap();
        assert!(text(&high).contains("fold through 0 Hz") && text(&high).contains("scale ft2"), "{}", text(&high));
        assert_eq!(v["dry_run"], true);
        assert!(v["would_send"].as_array().is_some_and(|c| !c.is_empty()), "{v:#}");
        assert_eq!(undo_steps(s), before, "a dry run makes no undo step");
    }

    /// A loud take trips the level guard, which the tool arms on the input it records from.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_level_guard_stops_a_loud_take() {
        let r = rig("loud", 0.95, None);
        let s = &r.server;
        let res = s
            .explore_modulation(params(json!({"panel": 1, "rate_hz": 200.0, "hold_ms": 3000, "level_guard": {"hold_ms": 100}})))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(true), "{}", text(&res));
        assert!(text(&res).contains("the level guard tripped"), "{}", text(&res));
        assert!(s.engine().panic_count() > 0, "the guard sent PANIC");
        assert!(text(&res).contains("undo_or_redo undo takes it back"), "{}", text(&res));
    }

    /// A first key too quiet for the preflight (about -86 dBFS) stops the take with the
    /// preflight's own sentence, which ends "Nothing was measured.", and the stop message reads on
    /// without a doubled full stop. It read "Nothing was measured.. The modulation stays set".
    #[tokio::test(flavor = "multi_thread")]
    async fn a_preflight_stop_reads_with_one_full_stop() {
        let r = rig("preflight", 0.00005, None);
        let res = r.server.explore_modulation(params(json!({"panel": 1, "rate_hz": 200.0, "hold_ms": 1500}))).await.unwrap();
        assert_eq!(res.is_error, Some(true), "{}", text(&res));
        let t = text(&res);
        assert!(t.contains("preflight") && t.contains("Nothing was measured. The modulation stays set"), "{t}");
        assert!(!t.contains(".."), "{t}");
    }

    /// The governor counts the take: a budget of one take refuses the second.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_governor_counts_each_take() {
        let limits = Limits { takes: 1, ..Limits::default() };
        let r = rig("governor", 0.2, Some(limits));
        let s = &r.server;
        let call = json!({"panel": 1, "rate_hz": 300.0, "keys": [96], "hold_ms": 1500});
        json_of(&s.explore_modulation(params(call.clone())).await.unwrap());
        let res = s.explore_modulation(params(call)).await.unwrap();
        assert_eq!(res.is_error, Some(true), "{}", text(&res));
        assert!(text(&res).contains("takes"), "the governor names its limit: {}", text(&res));
    }

    #[test]
    fn index_and_cents_are_inverse() {
        for (i, rate, fc) in [(1.0, 400.0, 2093.0), (0.3, 1922.0, 4186.0), (3.0, 100.0, 523.0)] {
            let c = cents_for_index(i, rate, fc);
            assert!((index_for_cents(c, rate, fc) - i).abs() < 1e-9);
        }
    }
}
