//! From a voice take to synth settings, through the laws measured on this unit.
//!
//! Cutoff, resonators, attack, release and MG1 rate go through the curves in
//! `ps3300_core::curves`, the same ones apply_semantic_patch's physical units use. Sustain and
//! mixer volume have no curve there yet, so their tables from `reference/measured-response.md`
//! sit here as curves of the same type. Each knob reports its range flag: measured (between
//! measured points), extrapolated (past them, read from the end segment extended) or clamped
//! (past the knob's end).
//!
//! Three things a voice cannot hand over, stated in every tool that uses this module: the synth
//! ignores velocity, MG1 is one oscillator per panel, and the resonators are one filter bank per
//! panel.

use std::collections::BTreeMap;

use ps3300_audio::voice::{FRAME_HOP_S, GATE_DB, VoiceAnalysis, fold_key};
use ps3300_core::codec::{Codec, bipolar_to_cc, cc_to_bipolar, cc_to_unit, unit_to_cc};
use ps3300_core::curves::{self, Below, Curve, Interp, Provenance, Range, Shape, Span};
use ps3300_core::semantic::{PartialPanelParams, PartialSemanticPatch, SemanticPatch};
use ps3300_core::trajectory::{EasingCurve, NoteAction, TrajectoryKeyframe, TrajectoryNoteEvent, TrajectorySpec, MAX_DURATION_MS};
use ps3300_core::{Mg1Waveform, OctaveFootage, SgWaveform, VoiceTrail};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// What every voice tool says it cannot do.
pub const CEILINGS: [&str; 3] = [
    "Velocity is ignored by the synth: per-note loudness reaches it only as mixer volume automation (voice_to_gesture).",
    "MG1 is shared per panel: every key on a panel vibrates at one rate and depth, in sync.",
    "Formants are per panel: each panel has one resonator bank, so every key on a panel shares one vowel.",
];

/// A knob position from one of this unit's measured curves.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Knob {
    pub value: f32,
    /// measured, extrapolated or clamped, as `ps3300_core::curves` reports it.
    pub range: Range,
}

impl Knob {
    /// The knob `curve` gives for `value`, flagged for its 7-bit step as apply_semantic_patch's
    /// physical units flag it.
    fn on(curve: &Curve, value: f64) -> Self {
        let s = curve.inverse_on_grid(value);
        Self { value: s.knob as f32, range: s.range }
    }

    /// True when the answer lies between measured points.
    pub fn in_measured_range(&self) -> bool {
        self.range == Range::Measured
    }
}

/// A unipolar knob on its 7-bit grid, as the synth will receive it.
pub fn on_grid(x: f32) -> f32 {
    cc_to_unit(unit_to_cc(x))
}

/// RESONANCE INT for a vowel: measured +8.8 dB at 0.75 and +13.4 dB at 0.9.
pub const VOWEL_RESO_INTENSITY: f32 = 0.85;

/// Knob for resonator `band` (0 to 2) to peak at `hz`.
pub fn reso_knob(band: usize, hz: f32) -> Knob {
    Knob::on(&curves::RESO[band.min(2)], f64::from(hz))
}

/// Where resonator `band` peaks at knob `x`, Hz.
pub fn reso_hz(band: usize, x: f32) -> f32 {
    curves::RESO[band.min(2)].forward(f64::from(x)).value as f32
}

/// Cents of band frequency one 7-bit step of resonator `band` moves, from its law.
pub fn reso_step_cents(band: usize) -> f32 {
    let c = &curves::RESO[band.min(2)];
    let (low, step) = (c.forward(0.0).value, c.forward(f64::from(cc_to_unit(1))).value);
    (1200.0 * (step / low).log2()) as f32
}

/// Most points a voice trail keeps: 15 s of 10 ms frames. Longer takes are thinned evenly.
pub const MAX_TRAIL_POINTS: usize = 1500;

/// The F1/F2 path of a take for the GUI's vowel chart. A take with no formants (a closed-mouth
/// hum, too few voiced frames) gives no points and says why in `note`.
pub fn voice_trail(v: &VoiceAnalysis, source: &str) -> VoiceTrail {
    let mut points: Vec<(f32, f32, f32)> = if v.has_formants() {
        v.frames.iter().filter_map(|f| Some((f.t_s, f.f1_hz?, f.f2_hz?))).collect()
    } else {
        Vec::new()
    };
    if points.len() > MAX_TRAIL_POINTS {
        let step = points.len().div_ceil(MAX_TRAIL_POINTS);
        points = points.into_iter().step_by(step).collect();
    }
    VoiceTrail {
        source: source.to_string(),
        duration_s: v.duration_s,
        points,
        formants: v.timbre.formants.as_ref().map(|f| (f.f1_hz, f.f2_hz, f.confidence)),
        note: v.timbre.note.clone(),
    }
}

/// The low-pass is set with its -6 dB point this many times the voice's spectral centroid. A
/// sawtooth's centroid sits well under its filter's corner; this factor is a starting point, not
/// a measurement, and the result says so.
pub const CUTOFF_OVER_CENTROID: f32 = 2.0;

/// CUTOFF for a -6 dB point at `hz` on `key`, through the cutoff measured on that key
/// (`curves::cutoff_on_key`), the same law apply_semantic_patch's cutoff_hz reads. Past what the
/// key gives at the A3 table's highest point (0.7) the filter is open: 0.8 and up was measured
/// open on A3, and a higher key opens it further.
pub fn cutoff_knob(hz: f32, key: u8) -> Knob {
    let curve = curves::cutoff_on_key(key);
    if f64::from(hz) > curve.forward(curves::CUTOFF.measured_knobs().1).value {
        return Knob { value: 0.8, range: Range::Measured };
    }
    Knob::on(curve, f64::from(hz))
}

pub fn mg1_knob(rate_hz: f32) -> Knob {
    Knob::on(&curves::MG1_RATE, f64::from(rate_hz))
}

/// Vibrato depth, +/- cents, at sg_mod_mg1 MIDI steps 1, 2 and 3, per panel alone (multi-channel
/// mode, MG1 triangle at 0.4, F5 and B4, 2026-12-08). 50 stands for "over 50": a lower bound.
pub const MG1_DEPTH_STEPS: [[f32; 3]; 3] = [[4.0, 28.0, 50.0], [0.0, 3.0, 21.0], [1.0, 12.0, 50.0]];

/// The sg_mod_mg1 step (1 to 3) on `panel` (0 to 2) closest to `depth_cents`, the depth it gave,
/// and whether the voice was deeper than the deepest measured step.
pub fn vibrato_step(panel: usize, depth_cents: f32) -> (u8, f32, bool) {
    let steps = MG1_DEPTH_STEPS[panel.min(2)];
    let (i, &got) = steps
        .iter()
        .enumerate()
        .min_by(|a, b| (a.1 - depth_cents).abs().total_cmp(&(b.1 - depth_cents).abs()))
        .unwrap_or((0, &steps[0]));
    (i as u8 + 1, got, depth_cents > steps[2])
}

/// EM SUSTAIN: level the held note settles at, dB under its peak, 2026-12-08.
pub static SUSTAIN: Curve = Curve {
    field: "em_sustain",
    unit: "dB",
    what: "held level under the note's peak",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Linear,
    below: Below::Extend,
    shape: Shape::Table(&[(0.3, -13.2), (0.5, -5.9), (0.6, -4.0), (0.7, -2.3), (0.8, -0.8), (0.9, 0.0)]),
    span: Span::Points,
    provenance: &[Provenance {
        knobs: (0.3, 0.9),
        date: "2026-12-08",
        keys: &[60],
        footage: Some("4'"),
        panel: Some("LEFT alone"),
        minutes_on: None,
        n: Some(1),
        residual: None,
        how: "cal_sus.py: attack 0, decay 0.3, RMS from 0.7 to 0.9 s after the key against sustain 1.0; \
              reference/measured-response.md, Envelope",
    }],
};

/// Mixer channel volume: dB re 0.55, multi-channel mode, 2026-12-08.
pub static MIXER: Curve = Curve {
    field: "ch_volume",
    unit: "dB",
    what: "channel level re volume 0.55, multi-channel mode",
    travel: (0.0, 1.0),
    codec: Codec::Unit,
    interp: Interp::Linear,
    below: Below::Extend,
    shape: Shape::Table(&[(0.35, -8.9), (0.45, -3.4), (0.55, 0.0), (0.65, 2.1), (0.75, 3.3), (0.85, 4.0), (0.95, 4.5)]),
    span: Span::Points,
    provenance: &[Provenance {
        knobs: (0.35, 0.95),
        date: "2026-12-08",
        keys: &[],
        footage: None,
        panel: None,
        minutes_on: None,
        n: None,
        residual: None,
        how: "multi-channel mode, level re volume 0.55; no script is named for these points; \
              reference/measured-response.md, Multi-channel mode measurements (2026-12-08)",
    }],
};

pub fn attack_knob(rise_ms: f32) -> Knob {
    Knob::on(&curves::EM_ATTACK, f64::from(rise_ms))
}

pub fn release_knob(ms_to_minus_40: f32) -> Knob {
    Knob::on(&curves::EM_RELEASE, f64::from(ms_to_minus_40))
}

pub fn sustain_knob(db_under_peak: f32) -> Knob {
    Knob::on(&SUSTAIN, f64::from(db_under_peak))
}

/// Mixer volume for `db` re 0.55. Under the lowest measured point (0.35, -8.9 dB) the value falls
/// linearly to 0 at `floor_db`: an extrapolation, and flagged as one.
pub fn mixer_knob(db: f32, floor_db: f32) -> Knob {
    let (x0, _) = MIXER.measured_knobs();
    let y0 = MIXER.forward(x0).value as f32;
    if db < y0 {
        let t = ((db - floor_db) / (y0 - floor_db)).clamp(0.0, 1.0);
        return Knob { value: x0 as f32 * t, range: Range::Extrapolated };
    }
    Knob::on(&MIXER, f64::from(db))
}

pub fn mixer_db(volume: f32) -> f32 {
    MIXER.forward(f64::from(volume)).value as f32
}

/// Footage that puts a line whose median is `midi` nearest the middle of the keyboard (key 72),
/// and the octaves added to a sung note to get its key: 4' sounds at the key, 8' an octave under.
pub fn footage_for(midi: f32) -> (OctaveFootage, i32) {
    let d = [-1i32, 0, 1, 2].into_iter().min_by(|&a, &b| ((midi + 12.0 * a as f32 - 72.0).abs()).total_cmp(&(midi + 12.0 * b as f32 - 72.0).abs())).unwrap_or(0);
    let f = match d {
        -1 => OctaveFootage::Ft2,
        0 => OctaveFootage::Ft4,
        1 => OctaveFootage::Ft8,
        _ => OctaveFootage::Ft16,
    };
    (f, d)
}

fn footage_name(f: OctaveFootage) -> &'static str {
    match f {
        OctaveFootage::Ft16 => "16'",
        OctaveFootage::Ft8 => "8'",
        OctaveFootage::Ft4 => "4'",
        OctaveFootage::Ft2 => "2'",
    }
}

pub fn note_name(midi: i32) -> String {
    const N: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", N[midi.rem_euclid(12) as usize], midi.div_euclid(12) - 1)
}

fn r2(x: f32) -> f32 {
    (x * 100.0).round() / 100.0
}

fn r3(x: f32) -> f32 {
    (x * 1000.0).round() / 1000.0
}

fn median(v: &mut [f32]) -> Option<f32> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f32::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { 0.5 * (v[n / 2 - 1] + v[n / 2]) })
}

fn range_note(k: Knob) -> &'static str {
    match k.range {
        Range::Measured => "",
        Range::Extrapolated => " (past the measured points: read from the end segment extended)",
        Range::Clamped => " (past the knob's end: clamped)",
    }
}

/// voice_to_patch: the whole sound, or only the articulation carried as note_automation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    /// Waveform, footage, tuning, cutoff, resonators, envelope and vibrato.
    #[default]
    Full,
    /// Only what the voice does to each note: vibrato (rate as a patch, depth delayed per note) and
    /// swell (attack per note), as play_midi_file note_automation. The panel's sound is left alone.
    ArticulationOnly,
}

/// A sparse patch with a reason for every field it sets.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Proposal {
    pub patch: PartialSemanticPatch,
    /// "panel_N.field" to why, one entry per field set in `patch`.
    pub rationale: BTreeMap<String, String>,
    /// play_midi_file note_automation entries (articulation_only).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub note_automation: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Proposal {
    fn set(&mut self, panel: usize, field: &str, why: impl Into<String>, f: impl FnOnce(&mut PartialPanelParams)) {
        f(self.patch.panel_mut(panel));
        self.rationale.insert(format!("panel_{}.{field}", panel + 1), why.into());
    }
}

/// What the take's notes say about articulation, over all notes.
struct Articulation {
    /// Median 10 to 90% rise, ms.
    rise_ms: Option<f32>,
    /// Median release to -20 dB, ms.
    release20_ms: Option<f32>,
    /// Median held level under the note's peak, dB, over notes of 0.3 s or more.
    sustain_db: Option<f32>,
    /// (rate Hz, depth cents, onset ms, shortest vibrato note ms, notes with vibrato, long notes).
    vibrato: Option<(f32, f32, Option<f32>, f32, usize, usize)>,
    tuning_cents: Option<f32>,
}

fn articulation(v: &VoiceAnalysis) -> Articulation {
    let mut rise: Vec<f32> = v.notes.iter().filter_map(|n| n.onset_rise_ms).collect();
    let mut rel: Vec<f32> = v.notes.iter().filter_map(|n| n.release_ms).collect();
    let long: Vec<_> = v.notes.iter().filter(|n| n.end_s - n.start_s >= 0.3).collect();
    let mut sus: Vec<f32> = long.iter().map(|n| n.level_dbfs - n.peak_dbfs).collect();
    let vib: Vec<_> = long.iter().filter_map(|n| n.vibrato.as_ref().map(|vb| (vb, n.end_s - n.start_s))).collect();
    let vibrato = (!vib.is_empty() && vib.len() * 3 >= long.len()).then(|| {
        let mut rates: Vec<f32> = vib.iter().map(|(vb, _)| vb.rate_hz).collect();
        let mut depths: Vec<f32> = vib.iter().map(|(vb, _)| vb.depth_cents).collect();
        let mut onsets: Vec<f32> = vib.iter().filter_map(|(vb, _)| vb.onset_ms).collect();
        let shortest = vib.iter().map(|(_, d)| d * 1000.0).fold(f32::MAX, f32::min);
        (median(&mut rates).unwrap_or(5.5), median(&mut depths).unwrap_or(0.0), median(&mut onsets), shortest, vib.len(), long.len())
    });
    let mut cents: Vec<f32> = v.notes.iter().map(|n| n.cents_off).collect();
    Articulation {
        rise_ms: median(&mut rise),
        release20_ms: median(&mut rel),
        sustain_db: median(&mut sus),
        vibrato,
        tuning_cents: median(&mut cents),
    }
}

/// voice_to_patch: a sparse patch for `panels` (0-based) from the take, with a reason per field.
/// `live` is the patch now (FINE is set relative to it). `track` is the MIDI track index the
/// note_automation entries name.
pub fn voice_to_patch(v: &VoiceAnalysis, panels: &[usize], mode: VoiceMode, live: &SemanticPatch, track: usize) -> Proposal {
    let mut p = Proposal::default();
    let art = articulation(v);
    if v.notes.is_empty() {
        p.warnings.push("the take has no notes, so nothing was proposed".into());
        return p;
    }
    let vib = art.vibrato.map(|(rate, depth, onset, shortest, with, long)| {
        let k = mg1_knob(rate);
        (rate, depth, onset, shortest, with, long, Knob { value: on_grid(k.value), ..k })
    });
    let attack = art.rise_ms.map(|ms| (ms, attack_knob(ms)));

    if mode == VoiceMode::ArticulationOnly {
        for &panel in panels {
            let mut at_onset = serde_json::Map::new();
            let mut entry = json!({ "track": track, "panel": panel + 1 });
            let mut why = Vec::new();
            if let Some((rate, depth, onset, shortest, with, long, k)) = vib {
                p.set(panel, "sg_mod_on", "MG1 reaches pitch only with SG FREQ MOD on", |q| q.sg_mod_on = Some(true));
                p.set(panel, "mg1_waveform", "a sung vibrato is close to a sine; the triangle is the nearest MG1 wave", |q| {
                    q.mg1_waveform = Some(Mg1Waveform::Triangle)
                });
                p.set(
                    panel,
                    "mg1_freq",
                    format!(
                        "vibrato at {rate:.1} Hz (median of {with} of {long} long notes); MG1 law 0.3 = 1.6 Hz, 0.45 = 7.1 Hz{}",
                        range_note(k)
                    ),
                    |q| q.mg1_freq = Some(k.value),
                );
                let (step, got, capped) = vibrato_step(panel, depth);
                at_onset.insert("sg_mod_mg1".into(), json!(0.0));
                let after = onset.unwrap_or(0.0).round();
                entry["after_ms"] = json!(after as u64);
                entry["min_hold_ms"] = json!((shortest * 0.9).round() as u64);
                entry["delayed"] = json!({ "sg_mod_mg1": r3(f32::from(step) / 127.0) });
                why.push(format!(
                    "vibrato starts {after:.0} ms into a note at +/-{depth:.0} cents; {} step {step} gave +/-{got:.0} cents \
                     alone on this unit{}; notes shorter than {:.0} ms get none, as in the take",
                    ["LEFT", "CENTER", "RIGHT"][panel.min(2)],
                    if capped { " (the voice is deeper than the deepest measured step)" } else { "" },
                    (shortest * 0.9).round()
                ));
            }
            if let Some((ms, k)) = attack {
                at_onset.insert("em_attack".into(), json!(r3(on_grid(k.value))));
                why.push(format!("each note swells in over {ms:.0} ms (10 to 90%); ATTACK law 0.2 = 10 ms, 0.4 = 35, 0.6 = 250{}", range_note(k)));
            }
            if at_onset.is_empty() {
                continue;
            }
            entry["at_onset"] = Value::Object(at_onset);
            entry["rationale"] = json!(why.join("; "));
            p.note_automation.push(entry);
        }
        if p.note_automation.is_empty() {
            p.warnings.push("no vibrato and no measurable swell in the take, so there is no articulation to carry".into());
        }
        return p;
    }

    let median_midi = v.median_midi().unwrap_or(60.0);
    let (footage, d) = footage_for(median_midi);
    let key = fold_key(median_midi.round() as i32 + 12 * d).0;
    let hum = v.timbre.closed_mouth_hum;
    for &panel in panels {
        if hum {
            p.set(panel, "sg_waveform", "closed-mouth hum: few harmonics, and the triangle is the waveform with fewest", |q| {
                q.sg_waveform = Some(SgWaveform::Triangle)
            });
        } else {
            p.set(panel, "sg_waveform", "a sung vowel carries every harmonic; the sawtooth gives the resonators all of them to shape", |q| {
                q.sg_waveform = Some(SgWaveform::Sawtooth)
            });
        }
        p.set(
            panel,
            "scale",
            format!(
                "the line's median is {} (MIDI {median_midi:.1}); at {} the keys near the middle of the keyboard play it in the sung octave (4' sounds at the key, measured)",
                note_name(median_midi.round() as i32),
                footage_name(footage)
            ),
            |q| q.scale = Some(footage),
        );
        if let Some(c) = art.tuning_cents.filter(|c| c.abs() >= 3.0) {
            let base = live.panels[panel].fine_cents;
            let fine = (base + c).clamp(-100.0, 100.0);
            p.set(panel, "fine_cents", format!("the take sits {c:+.0} cents off equal temperament (median over notes); FINE {base:+.1} moves by that"), |q| {
                q.fine_cents = Some(r2(fine))
            });
        }
        if let Some(c) = v.timbre.centroid_hz {
            let target = c * CUTOFF_OVER_CENTROID;
            let k = cutoff_knob(target, key);
            p.set(
                panel,
                "cutoff",
                format!(
                    "voice centroid {c:.0} Hz; the -6 dB point goes at {CUTOFF_OVER_CENTROID} x that, {target:.0} Hz on key {key} \
                     (the cutoff tables measured on keys 57, 60 and 83, read on this key; the factor is a starting point, not a \
                     measurement){}",
                    range_note(k)
                ),
                |q| q.cutoff = Some(on_grid(k.value)),
            );
        }
        match &v.timbre.formants {
            Some(f) => {
                p.set(
                    panel,
                    "reso_intensity",
                    format!("{VOWEL_RESO_INTENSITY}: about +11 dB at each band (measured +8.8 dB at 0.75, +13.4 at 0.9), enough to read as formants"),
                    |q| q.reso_intensity = Some(VOWEL_RESO_INTENSITY),
                );
                let bands = [Some(f.f1_hz), Some(f.f2_hz), f.f3_hz];
                for (band, hz) in bands.into_iter().enumerate() {
                    let Some(hz) = hz else { continue };
                    let k = reso_knob(band, hz);
                    let x = on_grid(k.value);
                    let why = format!(
                        "F{} {hz:.0} Hz (confidence {:.2}); band law ({}) puts the 7-bit step at {:.0} Hz{}",
                        band + 1,
                        f.confidence,
                        curves::RESO[band].what,
                        reso_hz(band, x),
                        range_note(k)
                    );
                    match band {
                        0 => p.set(panel, "reso_1", why, |q| q.reso_1 = Some(x)),
                        1 => p.set(panel, "reso_2", why, |q| q.reso_2 = Some(x)),
                        _ => p.set(panel, "reso_3", why, |q| q.reso_3 = Some(x)),
                    }
                }
                if live.panels[panel].peak > 0.75 {
                    p.warnings.push(format!(
                        "panel {} has peak {:.2}: with reso_intensity above 0.75 the speaker saver clamps its mixer volume",
                        panel + 1,
                        live.panels[panel].peak
                    ));
                }
            }
            None => p.set(panel, "reso_intensity", v.timbre.note.clone(), |q| q.reso_intensity = Some(0.0)),
        }
        if let Some((ms, k)) = attack {
            p.set(panel, "em_attack", format!("notes rise 10 to 90% in {ms:.0} ms (median); ATTACK law 0.2 = 10 ms, 0.4 = 35, 0.6 = 250{}", range_note(k)), |q| {
                q.em_attack = Some(on_grid(k.value))
            });
        }
        if let Some(db) = art.sustain_db {
            let k = sustain_knob(db);
            p.set(panel, "em_sustain", format!("held notes settle {db:.1} dB under their peak; SUSTAIN law 0.7 = -2.3 dB, 0.5 = -5.9{}", range_note(k)), |q| {
                q.em_sustain = Some(on_grid(k.value))
            });
        }
        if let Some(ms) = art.release20_ms {
            let k = release_knob(ms * 2.0);
            p.set(
                panel,
                "em_release",
                format!(
                    "notes fall 20 dB in {ms:.0} ms (median), about {:.0} ms to -40 dB if the fall stays even; RELEASE law 0.5 = 150 ms, 0.7 = 650{}",
                    ms * 2.0,
                    range_note(k)
                ),
                |q| q.em_release = Some(on_grid(k.value)),
            );
        }
        if let Some((rate, depth, _, _, with, long, k)) = vib {
            let (step, got, capped) = vibrato_step(panel, depth);
            p.set(panel, "sg_mod_on", "MG1 reaches pitch only with SG FREQ MOD on", |q| q.sg_mod_on = Some(true));
            p.set(panel, "mg1_waveform", "a sung vibrato is close to a sine; the triangle is the nearest MG1 wave", |q| {
                q.mg1_waveform = Some(Mg1Waveform::Triangle)
            });
            p.set(panel, "mg1_freq", format!("vibrato at {rate:.1} Hz in {with} of {long} long notes; MG1 law 0.3 = 1.6 Hz, 0.45 = 7.1{}", range_note(k)), |q| {
                q.mg1_freq = Some(k.value)
            });
            p.set(
                panel,
                "sg_mod_mg1",
                format!(
                    "+/-{depth:.0} cents; step {step} gave +/-{got:.0} cents on this panel alone{} (each panel's depth pot has its own dead zone). The vibrato here is on from the attack; articulation_only delays it per note",
                    if capped { ", the deepest measured step, still shallower than the voice" } else { "" }
                ),
                |q| q.sg_mod_mg1 = Some(r3(f32::from(step) / 127.0)),
            );
        }
    }
    if let Some(f) = &v.timbre.formants
        && f.confidence < 0.5
    {
        p.warnings.push(format!(
            "formant confidence {:.2} is low: the vowel moved, the take is noisy, or the pitch is high for F1 (see the take's \
             warnings), so the resonators are a rough guess",
            f.confidence
        ));
    }
    p
}

/// Indices kept by Ramer-Douglas-Peucker on `y` over `t`, measuring the vertical distance to the
/// chord. The first and last are always kept.
pub fn rdp(t: &[f32], y: &[f32], eps: f32) -> Vec<usize> {
    let n = t.len().min(y.len());
    if n <= 2 {
        return (0..n).collect();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (mut worst, mut at) = (0.0f32, a);
        for i in a + 1..b {
            let u = if t[b] > t[a] { (t[i] - t[a]) / (t[b] - t[a]) } else { 0.0 };
            let d = (y[i] - (y[a] + u * (y[b] - y[a]))).abs();
            if d > worst {
                worst = d;
                at = i;
            }
        }
        if worst > eps {
            keep[at] = true;
            stack.push((a, at));
            stack.push((at, b));
        }
    }
    (0..n).filter(|&i| keep[i]).collect()
}

/// One automated control.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Coarse(usize),
    Fine(usize),
    Reso(usize, usize),
    Cutoff(usize),
    Volume(usize),
}

impl Target {
    pub fn name(self) -> String {
        match self {
            Target::Coarse(p) => format!("panel_{}.coarse_semitones", p + 1),
            Target::Fine(p) => format!("panel_{}.fine_cents", p + 1),
            Target::Reso(p, b) => format!("panel_{}.reso_{}", p + 1, b + 1),
            Target::Cutoff(p) => format!("panel_{}.cutoff", p + 1),
            Target::Volume(p) => format!("mixer.ch{}_volume", p + 1),
        }
    }

    fn set(self, patch: &mut PartialSemanticPatch, v: f32) {
        match self {
            Target::Coarse(p) => patch.panel_mut(p).coarse_semitones = Some(v),
            Target::Fine(p) => patch.panel_mut(p).fine_cents = Some(v),
            Target::Reso(p, 0) => patch.panel_mut(p).reso_1 = Some(v),
            Target::Reso(p, 1) => patch.panel_mut(p).reso_2 = Some(v),
            Target::Reso(p, _) => patch.panel_mut(p).reso_3 = Some(v),
            Target::Cutoff(p) => patch.panel_mut(p).cutoff = Some(v),
            Target::Volume(p) => patch.mixer_mut().set_volume(p, v),
        }
    }
}

/// A control's value at every frame, and how far thinning may stray from it.
pub struct Lane {
    pub target: Target,
    pub values: Vec<f32>,
    pub eps: f32,
}

/// Most keyframes a voice trajectory carries; thinning loosens until it fits.
pub const MAX_KEYFRAMES: usize = 2500;

/// Keyframes for `lanes` sampled at `times_ms` (one per frame), thinned per lane and joined: every
/// keyframe sets every lane, so each ramp has both of its ends in every lane. `forced` frames are
/// kept whatever the thinning says. `first` is applied at time 0 with the lanes' first values.
/// Returns the keyframes and the eps scale thinning ended at.
pub fn keyframes(times_ms: &[f32], lanes: &[Lane], forced: &[usize], duration_ms: u64, first: &PartialSemanticPatch) -> (Vec<TrajectoryKeyframe>, f32) {
    let n = times_ms.len();
    let dur = duration_ms.max(1) as f32;
    let mut scale = 1.0f32;
    loop {
        let mut keep = vec![false; n];
        for &i in forced {
            if i < n {
                keep[i] = true;
            }
        }
        for lane in lanes {
            for i in rdp(times_ms, &lane.values, lane.eps * scale) {
                keep[i] = true;
            }
        }
        let kept: Vec<usize> = (0..n).filter(|&i| keep[i]).collect();
        if kept.len() + 2 > MAX_KEYFRAMES && scale < 64.0 {
            scale *= 2.0;
            continue;
        }
        let at = |i: usize| -> PartialSemanticPatch {
            let mut p = PartialSemanticPatch::default();
            for lane in lanes {
                lane.target.set(&mut p, lane.values[i]);
            }
            p
        };
        let mut out = Vec::with_capacity(kept.len() + 2);
        let mut start = first.clone();
        if n > 0 {
            start.merge(&at(0));
        }
        out.push(TrajectoryKeyframe { time_norm: 0.0, easing: EasingCurve::Linear, patch_target: start, note_events: Vec::new(), physical: None });
        for &i in &kept {
            let t = (times_ms[i] / dur).clamp(0.0, 1.0);
            if t <= 0.0 {
                continue;
            }
            out.push(TrajectoryKeyframe { time_norm: t, easing: EasingCurve::Linear, patch_target: at(i), note_events: Vec::new(), physical: None });
        }
        if n > 0 && out.last().is_some_and(|k| k.time_norm < 1.0) {
            out.push(TrajectoryKeyframe { time_norm: 1.0, easing: EasingCurve::Linear, patch_target: at(n - 1), note_events: Vec::new(), physical: None });
        }
        return (out, scale);
    }
}

/// A harmony part: `semitones` from the melody's keys, played on `panel` (0-based).
#[derive(Debug, Clone, Copy)]
pub struct Harmony {
    pub panel: usize,
    pub semitones: i32,
}

/// Largest pitch move FINE takes on its own; past it the move goes to COARSE.
pub const FINE_LIMIT_SEMITONES: f32 = 1.0;

/// Split a pitch residual into (COARSE semitones on its 7-bit grid, FINE cents for the rest).
pub fn split_residual(r: f32) -> (f32, f32) {
    if r.abs() <= FINE_LIMIT_SEMITONES {
        return (0.0, r * 100.0);
    }
    let coarse = cc_to_bipolar(bipolar_to_cc(r, 7.0), 7.0);
    (coarse, (r - coarse) * 100.0)
}

fn note_event(t: f32, key: u8, action: NoteAction, panel: Option<usize>) -> TrajectoryNoteEvent {
    TrajectoryNoteEvent { time_norm: t, notes: vec![key], velocity: 96, action, panel: panel.map(|p| p as u8 + 1) }
}

/// voice_to_trajectory: the sung notes as keys on `melody` (0-based), the pitch between and
/// inside them as lanes: sub-semitone moves on FINE, larger ones on COARSE. Harmony parts play
/// the same rhythm on their own panels and, with `bend_harmony`, follow the same lanes, since
/// COARSE and FINE move a whole panel.
pub fn voice_to_trajectory(
    v: &VoiceAnalysis,
    melody: usize,
    harmony: &[Harmony],
    bend_harmony: bool,
    live: &SemanticPatch,
    name: &str,
) -> Result<(TrajectorySpec, Value), String> {
    if v.notes.is_empty() {
        return Err("the take has no notes: nothing voiced held 60 ms above the gate".into());
    }
    let median_midi = v.median_midi().unwrap_or(60.0);
    let (footage, d) = footage_for(median_midi);
    let t0 = (v.notes[0].start_s - 0.05).max(0.0);
    let last = &v.notes[v.notes.len() - 1];
    let end_s = last.end_s + 0.25;
    let duration_ms = ((end_s - t0) * 1000.0).ceil() as u64;
    if duration_ms > MAX_DURATION_MS {
        return Err(format!("the line lasts {:.1} s from its first note; a trajectory holds at most {} s. Pass from_s and to_s to take part of it", duration_ms as f32 / 1000.0, MAX_DURATION_MS / 1000));
    }
    let dur = duration_ms as f32;
    let tn = |s: f32| ((s - t0) * 1000.0 / dur).clamp(0.0, 1.0);

    // Frames from t0 to the end, every 10 ms, with the residual of the note they fall in.
    let frames: Vec<_> = v.frames.iter().filter(|f| f.t_s >= t0 && f.t_s <= end_s).collect();
    let times: Vec<f32> = frames.iter().map(|f| (f.t_s - t0) * 1000.0).collect();
    let mut residual = vec![0.0f32; frames.len()];
    let mut forced = Vec::new();
    let mut held = None;
    let mut note_i = 0usize;
    for (i, f) in frames.iter().enumerate() {
        while note_i + 1 < v.notes.len() && f.t_s >= v.notes[note_i + 1].start_s {
            note_i += 1;
            // The frame before a new note keeps the old value, so the step lands on the onset.
            if i > 0 {
                forced.push(i - 1);
            }
            forced.push(i);
            held = None;
        }
        let n = &v.notes[note_i];
        let inside = f.t_s >= n.start_s && f.t_s <= n.end_s;
        if inside && let Some(m) = f.midi {
            held = Some(m - f32::from(n.nearest));
        }
        // Before a note's first voiced frame: its median offset from the key.
        residual[i] = held.unwrap_or(n.midi - f32::from(n.nearest));
    }
    let split: Vec<(f32, f32)> = residual.iter().map(|&r| split_residual(r.clamp(-7.0, 7.0))).collect();
    let big = residual.iter().any(|r| r.abs() > 7.0);

    let mut panels: Vec<usize> = vec![melody];
    if bend_harmony {
        panels.extend(harmony.iter().map(|h| h.panel));
    }
    panels.dedup();
    let mut lanes = Vec::new();
    let mut warnings = Vec::new();
    // The take's tuning, as voice_to_patch moves FINE by it.
    let tuning = articulation(v).tuning_cents.filter(|c| c.abs() >= 3.0);
    for &p in &panels {
        let base = live.panels[p].fine_cents;
        let wanted: Vec<f32> = split.iter().map(|s| base + s.1).collect();
        let clipped = wanted.iter().filter(|w| w.abs() > 100.0).count();
        if clipped > 0 {
            warnings.push(format!(
                "panel {}: {clipped} of {} frames asked FINE past +/-100 cents (live FINE {base:+.0} plus the sung offset) and \
                 were clamped there, so those pitch moves play short",
                p + 1,
                wanted.len()
            ));
        }
        if let Some(c) = tuning.filter(|c| (base - c).abs() <= 1.0) {
            warnings.push(format!(
                "panel {}: FINE already sits at the take's tuning ({c:+.0} cents, as voice_to_patch sets it), and the FINE \
                 lane adds each note's offset from its key on top, so the tuning plays twice. Set fine_cents back to the \
                 panel's own tuning before playing",
                p + 1
            ));
        }
        lanes.push(Lane { target: Target::Coarse(p), values: split.iter().map(|s| s.0).collect(), eps: 0.05 });
        lanes.push(Lane { target: Target::Fine(p), values: wanted.iter().map(|w| w.clamp(-100.0, 100.0)).collect(), eps: 2.0 });
    }
    let mut first = PartialSemanticPatch::default();
    for p in std::iter::once(melody).chain(harmony.iter().map(|h| h.panel)) {
        first.panel_mut(p).scale = Some(footage);
    }
    let (keyframes, scale) = keyframes(&times, &lanes, &forced, duration_ms, &first);

    // Note events: hold at each onset, release at each end, at least 20 ms before the next hold.
    let mut events = Vec::new();
    let mut parts: Vec<(usize, i32)> = vec![(melody, 0)];
    parts.extend(harmony.iter().map(|h| (h.panel, h.semitones)));
    let mut folded = 0usize;
    for (i, n) in v.notes.iter().enumerate() {
        let next = v.notes.get(i + 1).map(|m| m.start_s);
        let off = next.map_or(n.end_s, |s| n.end_s.min(s - 0.02)).max(n.start_s + 0.01);
        for &(p, semis) in &parts {
            let (key, fold) = fold_key(i32::from(n.nearest) + 12 * d + semis);
            if fold != 0 {
                folded += 1;
            }
            events.push(note_event(tn(n.start_s), key, NoteAction::Hold, Some(p)));
            events.push(note_event(tn(off), key, NoteAction::Release, Some(p)));
        }
    }
    let spec = TrajectorySpec {
        name: name.to_string(),
        duration_ms,
        keyframes,
        audition_notes: events,
        release_notes_at_end: true,
    };
    if folded > 0 {
        warnings.push(format!("{folded} note events fell outside keys 48 to 96 and were folded by octaves"));
    }
    if big {
        warnings.push("the pitch moved more than 7 semitones off its note inside a note; COARSE stops at +/-7".into());
    }
    if scale > 1.0 {
        warnings.push(format!("thinning was loosened {scale}x to keep under {MAX_KEYFRAMES} keyframes"));
    }
    let summary = json!({
        "notes": v.notes.iter().map(|n| json!({
            "start_s": r3(n.start_s - t0), "key": fold_key(i32::from(n.nearest) + 12 * d).0, "sung": note_name(i32::from(n.nearest)),
            "cents_off": n.cents_off,
        })).collect::<Vec<_>>(),
        "footage": footage_name(footage),
        "octaves_added_to_keys": d,
        "lanes": lanes.iter().map(|l| l.target.name()).collect::<Vec<_>>(),
        "keyframes": spec.keyframes.len(),
        "fine_limit_semitones": FINE_LIMIT_SEMITONES,
        "take_offset_s": r3(t0),
        "warnings": warnings,
    });
    Ok((spec, summary))
}

/// voice_to_gesture: loudness to the mixer volume of `panels` (0-based), F1 to F3 to their
/// resonators, the centroid to their cutoff, holding `key` throughout. `live` is the patch now:
/// its DLPF peak decides whether the resonators the gesture turns up wake the speaker saver.
pub fn voice_to_gesture(
    v: &VoiceAnalysis,
    panels: &[usize],
    key: Option<u8>,
    max_volume: f32,
    live: &SemanticPatch,
    name: &str,
) -> Result<(TrajectorySpec, Value), String> {
    let active: Vec<usize> = (0..v.frames.len()).filter(|&i| v.frames[i].level_dbfs >= v.gate_dbfs).collect();
    let (Some(&a), Some(&b)) = (active.first(), active.last()) else {
        return Err("the take is silent: nothing above the gate to follow".into());
    };
    let t0 = (v.frames[a].t_s - 0.05).max(0.0);
    let t1 = v.frames[b].t_s + 0.1;
    let duration_ms = ((t1 - t0) * 1000.0).ceil() as u64;
    if duration_ms > MAX_DURATION_MS {
        return Err(format!("the gesture lasts {:.1} s; a trajectory holds at most {} s. Pass from_s and to_s to take part of it", duration_ms as f32 / 1000.0, MAX_DURATION_MS / 1000));
    }
    let frames: Vec<_> = v.frames.iter().filter(|f| f.t_s >= t0 && f.t_s <= t1).collect();
    let times: Vec<f32> = frames.iter().map(|f| (f.t_s - t0) * 1000.0).collect();
    let key = key.unwrap_or_else(|| v.median_midi().map_or(60, |m| fold_key(m.round() as i32).0));

    // A 50 ms median, then each gap held from the last value (the first value backwards).
    let smooth_hold = |get: &dyn Fn(usize) -> Option<f32>| -> Option<Vec<f32>> {
        let raw: Vec<Option<f32>> = (0..frames.len())
            .map(|i| {
                let mut w: Vec<f32> = (i.saturating_sub(2)..(i + 3).min(frames.len())).filter_map(get).collect();
                get(i).and(median(&mut w))
            })
            .collect();
        let first = raw.iter().flatten().next().copied()?;
        let mut last = first;
        Some(raw.iter().map(|r| {
            if let Some(v) = r {
                last = *v;
            }
            last
        }).collect())
    };
    let top_db = mixer_db(max_volume.clamp(0.35, 0.95));
    let floor_db = top_db + GATE_DB;
    let mut extrapolated = 0usize;
    let volume: Vec<f32> = frames
        .iter()
        .map(|f| {
            if f.level_dbfs < v.gate_dbfs {
                return 0.0;
            }
            let k = mixer_knob(top_db + (f.level_dbfs - v.peak_dbfs), floor_db);
            if !k.in_measured_range() {
                extrapolated += 1;
            }
            r3(k.value)
        })
        .collect();
    let mut lanes = Vec::new();
    for &p in panels {
        lanes.push(Lane { target: Target::Volume(p), values: volume.clone(), eps: 0.01 });
    }
    let mut first = PartialSemanticPatch::default();
    let mut warnings = Vec::new();
    let mut out_of_range = Vec::new();
    if v.has_formants() {
        for band in 0..3 {
            let get = |i: usize| match band {
                0 => frames[i].f1_hz,
                1 => frames[i].f2_hz,
                _ => frames[i].f3_hz,
            };
            let Some(series) = smooth_hold(&get) else { continue };
            let knobs: Vec<f32> = series
                .iter()
                .map(|&hz| {
                    let k = reso_knob(band, hz);
                    if !k.in_measured_range() {
                        out_of_range.push(format!("F{} {hz:.0} Hz", band + 1));
                    }
                    r3(k.value)
                })
                .collect();
            for &p in panels {
                lanes.push(Lane { target: Target::Reso(p, band), values: knobs.clone(), eps: 0.008 });
            }
        }
        for &p in panels {
            first.panel_mut(p).reso_intensity = Some(VOWEL_RESO_INTENSITY);
        }
        // The speaker saver caps a panel's mixer volume when its peak and reso_intensity are both
        // over 0.75: at CC 100, or 88 when all three panels are.
        let hot = |p: usize| live.panels[p].peak > 0.75 && (panels.contains(&p) || live.panels[p].reso_intensity > 0.75);
        let cap = if (0..3).all(hot) { 88.0 / 127.0 } else { 100.0 / 127.0 };
        for &p in panels.iter().filter(|&&p| hot(p)) {
            if max_volume > cap {
                warnings.push(format!(
                    "panel {} has peak {:.2}: with the gesture's reso_intensity {VOWEL_RESO_INTENSITY} the speaker saver caps \
                     its mixer volume at {cap:.2}, under the top volume {max_volume:.2}, so the loudest part of the volume lane \
                     plays flat there. Lower that panel's peak to 0.75 or max_volume to {cap:.2}",
                    p + 1,
                    live.panels[p].peak
                ));
            }
        }
    } else {
        warnings.push(format!("no formants in the take ({}), so the resonators are not automated", v.timbre.note));
    }
    if let Some(series) = smooth_hold(&|i: usize| frames[i].centroid_hz) {
        let knobs: Vec<f32> = series.iter().map(|&c| r3(cutoff_knob(c * CUTOFF_OVER_CENTROID, key).value)).collect();
        for &p in panels {
            lanes.push(Lane { target: Target::Cutoff(p), values: knobs.clone(), eps: 0.01 });
        }
    }
    out_of_range.sort();
    out_of_range.dedup();
    if !out_of_range.is_empty() {
        warnings.push(format!(
            "{} formant readings fell outside the measured resonator range (knob 0.3 to 1.0): read on from the band law below 0.3, \
             clamped at the knob's end past it",
            out_of_range.len()
        ));
    }
    if extrapolated > 0 {
        warnings.push(format!(
            "{extrapolated} frames sit more than {:.1} dB under the top volume: the mixer law is measured from 0.35 up, so those use a straight line to 0 at the gate (an extrapolation)",
            top_db - MIXER.forward(MIXER.measured_knobs().0).value as f32
        ));
    }
    let (keyframes, scale) = keyframes(&times, &lanes, &[], duration_ms, &first);
    if scale > 1.0 {
        warnings.push(format!("thinning was loosened {scale}x to keep under {MAX_KEYFRAMES} keyframes"));
    }
    let all = panels.len() == 3;
    let events: Vec<TrajectoryNoteEvent> = if all {
        vec![note_event(0.0, key, NoteAction::Hold, None)]
    } else {
        panels.iter().map(|&p| note_event(0.0, key, NoteAction::Hold, Some(p))).collect()
    };
    let spec = TrajectorySpec { name: name.to_string(), duration_ms, keyframes, audition_notes: events, release_notes_at_end: true };
    let summary = json!({
        "key": key,
        "lanes": lanes.iter().map(|l| l.target.name()).collect::<Vec<_>>(),
        "keyframes": spec.keyframes.len(),
        "frame_step_ms": FRAME_HOP_S * 1000.0,
        "take_offset_s": r3(t0),
        "max_volume": max_volume,
        "cutoff_rule": format!("-6 dB point at {CUTOFF_OVER_CENTROID} x the frame's centroid on key {key}: a starting point, not a measurement"),
        "warnings": warnings,
    });
    Ok((spec, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_laws_land_on_the_measured_points() {
        assert!((reso_knob(0, 809.0).value - 0.5).abs() < 0.01, "{:?}", reso_knob(0, 809.0));
        assert!((reso_hz(1, 0.5) - 821.0).abs() < 25.0);
        assert_eq!(reso_knob(0, 200.0).range, Range::Extrapolated, "200 Hz needs a knob under 0.3");
        assert!((mg1_knob(7.1).value - 0.45).abs() < 1e-3);
        assert!((mg1_knob(32.5).value - 0.6).abs() < 1e-3, "MG1 0.6 is 32.5 Hz, not the old 11.4");
        let five = mg1_knob(5.5).value;
        assert!(five > 0.4 && five < 0.45, "{five}");
        assert!((attack_knob(35.0).value - 0.4).abs() < 1e-3);
        assert!((release_knob(650.0).value - 0.7).abs() < 1e-3);
        assert!((sustain_knob(-5.9).value - 0.5).abs() < 1e-3);
        assert!((cutoff_knob(1083.0, 57).value - 0.3).abs() < 1e-3);
        // C4 at 4' measured 1.3 kHz at 0.3, and B5 at 8' 3890 Hz: each key reads its own table.
        assert!((cutoff_knob(1300.0, 60).value - 0.3).abs() < 1e-3, "{:?}", cutoff_knob(1300.0, 60));
        assert!((cutoff_knob(3890.0, 83).value - 0.3).abs() < 1e-3, "{:?}", cutoff_knob(3890.0, 83));
        assert_eq!(cutoff_knob(30_000.0, 57), Knob { value: 0.8, range: Range::Measured });
        assert!(!attack_knob(3.0).in_measured_range());
        assert!((mixer_knob(0.0, -40.0).value - 0.55).abs() < 1e-3);
        let low = mixer_knob(-20.0, -40.0);
        assert!(low.range == Range::Extrapolated && low.value < 0.35 && low.value > 0.0, "{low:?}");
    }

    /// The voice maps read the same curves as apply_semantic_patch's physical units, so the knob
    /// a voice tool proposes for a value is the knob a physical setting of that value sends,
    /// range flag included. A short or past-the-end value is extrapolated or clamped as the
    /// curve says, not held at the table's last point.
    #[test]
    fn the_voice_maps_and_the_physical_units_share_one_set_of_curves() {
        let physical_on = |field: &str, value: f64, key: u8| {
            let p: curves::PhysicalPatch = serde_json::from_value(json!({ "panel_1": { field: value }, "key": key })).unwrap();
            let (_, conv) = curves::resolve_physical(&PartialSemanticPatch::default(), &p).unwrap();
            (conv[0].knob, conv[0].range)
        };
        let physical = |field: &str, value: f64| physical_on(field, value, curves::CUTOFF_KEY);
        let ours = |k: Knob| (on_grid(k.value), k.range);
        for hz in [150.0, 700.0, 1200.0, 2600.0, 9000.0] {
            assert_eq!(ours(reso_knob(0, hz)), physical("reso_1_hz", f64::from(hz)), "reso 1 at {hz} Hz");
            assert_eq!(ours(reso_knob(2, hz)), physical("reso_3_hz", f64::from(hz)), "reso 3 at {hz} Hz");
        }
        for rate in [0.2, 0.34, 4.4, 7.1, 300.0, 2500.0] {
            assert_eq!(ours(mg1_knob(rate)), physical("mg1_rate_hz", f64::from(rate)), "MG1 at {rate} Hz");
        }
        for ms in [3.0, 10.0, 120.0, 1260.0, 3000.0] {
            assert_eq!(ours(attack_knob(ms)), physical("em_attack_ms", f64::from(ms)), "attack {ms} ms");
        }
        for ms in [20.0, 30.0, 400.0, 1850.0, 4000.0] {
            assert_eq!(ours(release_knob(ms)), physical("em_release_ms", f64::from(ms)), "release {ms} ms");
        }
        for hz in [100.0, 1083.0, 5000.0] {
            assert_eq!(ours(cutoff_knob(hz, 57)), physical("cutoff_hz", f64::from(hz)), "cutoff {hz} Hz on key 57");
        }
        for (hz, key) in [(1300.0, 60u8), (3890.0, 83), (2500.0, 72), (900.0, 40), (9000.0, 96)] {
            assert_eq!(ours(cutoff_knob(hz, key)), physical_on("cutoff_hz", f64::from(hz), key), "cutoff {hz} Hz on key {key}");
        }
        // 3 ms is shorter than the 10 ms measured at 0.2: read on down the first segment, not held at 0.2.
        let short = attack_knob(3.0);
        assert!(short.range == Range::Extrapolated && short.value < 0.15, "{short:?}");
        // RELEASE 0.0 to 0.2 measured 20 to 40 ms; 30 ms is inside the measurements.
        assert!(release_knob(30.0).in_measured_range(), "{:?}", release_knob(30.0));
    }

    /// The vibrato steps the voice maps pick from are the steps `curves::SG_MG1_DEPTH` holds for
    /// each panel alone, where those were measured (LEFT and RIGHT step 3 are only "over 50").
    #[test]
    fn vibrato_steps_match_the_measured_depth_curves() {
        for (panel, steps) in [(0usize, 1..=2u8), (1, 1..=3), (2, 1..=2)] {
            for step in steps {
                let curve = curves::SG_MG1_DEPTH[panel].forward(f64::from(step) / 127.0).value as f32;
                assert!((MG1_DEPTH_STEPS[panel][usize::from(step) - 1] - curve).abs() < 0.01, "panel {panel} step {step}: {curve}");
            }
        }
    }

    #[test]
    fn a_resonator_step_is_about_seventy_cents() {
        // Spike (b) expected 70.6 cents per CC on resonator 1; the law gives 69.4.
        for band in 0..3 {
            let c = reso_step_cents(band);
            assert!((68.0..71.0).contains(&c), "band {band}: {c}");
        }
        let one_step = 1200.0 * (reso_hz(0, cc_to_unit(65)) / reso_hz(0, cc_to_unit(64))).log2();
        assert!((one_step - reso_step_cents(0)).abs() < 0.05, "{one_step}");
    }

    #[test]
    fn a_long_trail_is_thinned_evenly_and_keeps_time_order() {
        use ps3300_audio::voice::synthetic::{AH, hum, vowel};
        let sr = 16_000;
        let mut v = ps3300_audio::voice::analyze(&vowel(sr, 1.0, 50.0, &AH), sr);
        assert!(v.has_formants(), "{:?}", v.timbre);
        let frame = v.frames.iter().find(|f| f.f1_hz.is_some() && f.f2_hz.is_some()).copied().unwrap();
        v.frames = (0..4000).map(|i| ps3300_audio::voice::VoiceFrame { t_s: i as f32 * 0.01, ..frame }).collect();
        let t = voice_trail(&v, "long.wav");
        assert!(t.points.len() <= MAX_TRAIL_POINTS && t.points.len() > MAX_TRAIL_POINTS / 2, "{}", t.points.len());
        assert!(t.points.windows(2).all(|w| w[1].0 > w[0].0));
        assert_eq!(t.source, "long.wav");
        assert!(t.formants.is_some());
        let h = ps3300_audio::voice::analyze(&hum(sr, 1.5, 50.0), sr);
        let t = voice_trail(&h, "hum.wav");
        assert!(t.points.is_empty() && t.formants.is_none(), "a hum draws no vowel");
        assert!(!t.note.is_empty());
    }

    #[test]
    fn a_fine_lane_past_its_range_or_on_top_of_the_take_tuning_says_so() {
        use ps3300_audio::voice::synthetic::{AH, vowel};
        let sr = 16_000;
        // D3 sung 40 cents sharp.
        let v = ps3300_audio::voice::analyze(&vowel(sr, 1.2, 50.4, &AH), sr);
        let c = v.notes[0].cents_off;
        assert!((35.0..=45.0).contains(&c), "{c}");
        let at = |fine: f32| {
            let mut live = SemanticPatch::default();
            live.panels[0].fine_cents = fine;
            let (spec, summary) = voice_to_trajectory(&v, 0, &[], true, &live, "t").unwrap();
            let fine_max = spec
                .keyframes
                .iter()
                .filter_map(|k| k.patch_target.panel(0).and_then(|p| p.fine_cents))
                .fold(f32::MIN, f32::max);
            (summary["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect::<Vec<_>>(), fine_max)
        };
        let (w, _) = at(0.0);
        assert!(w.is_empty(), "FINE at 0 plays the sharpness once: {w:?}");
        let (w, _) = at(c);
        assert!(w.iter().any(|w| w.contains("plays twice")), "FINE moved by voice_to_patch: {w:?}");
        let (w, top) = at(80.0);
        assert_eq!(top, 100.0);
        assert!(w.iter().any(|w| w.contains("past +/-100 cents") && w.contains("+80")), "{w:?}");
    }

    #[test]
    fn a_gesture_on_a_panel_with_a_high_peak_says_the_speaker_saver_caps_it() {
        use ps3300_audio::voice::synthetic::{AH, vowel};
        let sr = 16_000;
        let v = ps3300_audio::voice::analyze(&vowel(sr, 1.0, 50.0, &AH), sr);
        let mut live = SemanticPatch::default();
        let warned = |live: &SemanticPatch, max: f32| -> Vec<String> {
            let (_, s) = voice_to_gesture(&v, &[0, 1, 2], None, max, live, "g").unwrap();
            s["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).filter(|w| w.contains("speaker saver")).collect()
        };
        live.panels[0].peak = 0.5;
        assert!(warned(&live, 0.8).is_empty());
        live.panels[1].peak = 0.9;
        let w = warned(&live, 0.8);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("panel 2") && w[0].contains("0.79"), "{w:?}");
        assert!(warned(&live, 0.7).is_empty(), "under the cap nothing is clamped");
        for p in 0..3 {
            live.panels[p].peak = 0.9;
        }
        let w = warned(&live, 0.7);
        assert_eq!(w.len(), 3, "all three hot cap at 0.69: {w:?}");
    }

    #[test]
    fn vibrato_steps_follow_each_panels_dead_zone() {
        assert_eq!(vibrato_step(0, 30.0), (2, 28.0, false));
        assert_eq!(vibrato_step(1, 30.0), (3, 21.0, true), "CENTER's deepest step is shallower than the voice");
        assert_eq!(vibrato_step(2, 10.0), (2, 12.0, false));
    }

    #[test]
    fn footage_puts_the_line_near_the_middle_of_the_keyboard() {
        assert_eq!(footage_for(45.0), (OctaveFootage::Ft16, 2));
        assert_eq!(footage_for(57.0), (OctaveFootage::Ft8, 1));
        assert_eq!(footage_for(70.0), (OctaveFootage::Ft4, 0));
        assert_eq!(footage_for(86.0), (OctaveFootage::Ft2, -1));
    }

    #[test]
    fn small_moves_go_to_fine_and_large_ones_to_coarse() {
        assert_eq!(split_residual(0.3), (0.0, 30.000002));
        let (c, f) = split_residual(2.0);
        assert!((c - 2.0).abs() < 0.06 && f.abs() < 6.0, "{c} {f}");
        assert!(((c + f / 100.0) - 2.0).abs() < 1e-4, "the two add back to the move");
        let (c, f) = split_residual(-3.33);
        assert!(c < -3.2 && ((c + f / 100.0) + 3.33).abs() < 1e-4);
    }

    #[test]
    fn rdp_keeps_corners_and_ends() {
        let t: Vec<f32> = (0..11).map(|i| i as f32).collect();
        let y = [0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0];
        let k = rdp(&t, &y, 0.1);
        assert!(k.contains(&0) && k.contains(&10) && k.contains(&4) && k.contains(&5), "{k:?}");
        let flat = rdp(&t, &[1.0; 11], 0.1);
        assert_eq!(flat, [0, 10]);
    }

    #[test]
    fn every_keyframe_sets_every_lane() {
        let times: Vec<f32> = (0..50).map(|i| i as f32 * 10.0).collect();
        let lanes = [
            Lane { target: Target::Fine(0), values: (0..50).map(|i| if i < 25 { 0.0 } else { 20.0 }).collect(), eps: 1.0 },
            Lane { target: Target::Volume(1), values: (0..50).map(|i| i as f32 / 49.0).collect(), eps: 0.01 },
        ];
        let (kfs, _) = keyframes(&times, &lanes, &[], 500, &PartialSemanticPatch::default());
        assert!(kfs.len() >= 4, "{}", kfs.len());
        for k in &kfs {
            assert!(k.patch_target.panel(0).and_then(|p| p.fine_cents).is_some(), "fine missing at {}", k.time_norm);
            assert!(k.patch_target.mixer.as_ref().and_then(|m| m.ch2_volume).is_some(), "volume missing at {}", k.time_norm);
        }
        assert_eq!(kfs[0].time_norm, 0.0);
        assert_eq!(kfs[kfs.len() - 1].time_norm, 1.0);
    }
}
