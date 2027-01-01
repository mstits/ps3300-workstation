//! The MCP resources besides the acoustic guide: what this unit is and can
//! do, its latest tuning calibration, the live patch (subscribable), the
//! measured control curves, the governor, the taste atlas, the program slots
//! read so far, and the saved takes, three resource templates over the
//! recordings jail. Each is built when it is read.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine as _;
use ps3300_core::atlas::{AtlasStore, DEFAULT_ATLAS, Query};
use ps3300_core::curves::{self, Below, Curve, Interp, Shape};
use ps3300_core::hardware::ProgramSlot;
use ps3300_core::profile::{ProfileStore, UnitIdentity, UnitProfile};
use ps3300_core::save_jail::SaveJail;
use ps3300_core::semantic::SemanticPatch;
use ps3300_midi::Engine;
use rmcp::ErrorData;
use rmcp::model::{ReadResourceResult, Resource, ResourceContents, ResourceTemplate};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub const CAPABILITIES_URI: &str = "ps3300://unit/capabilities";
pub const CALIBRATION_URI: &str = "ps3300://calibration/current";
pub const LIVE_PATCH_URI: &str = "ps3300://live/patch";
pub const CONTROL_CURVES_URI: &str = "ps3300://knowledge/control-curves";
pub const GOVERNOR_URI: &str = "ps3300://governor/state";
pub const TASTE_URI: &str = "ps3300://memory/taste";
pub const PROGRAMS_URI: &str = "ps3300://synth/programs";
pub const TAKES_URI: &str = "ps3300://takes";
/// A take resource is `ps3300://takes/{id}/<file>`, `id` the WAV's path under recordings/
/// without `.wav`, percent-encoded (`/` as `%2F`).
const TAKE_PREFIX: &str = "ps3300://takes/";
/// The three files of a take, with their MIME types.
pub const TAKE_FILES: [(&str, &str); 3] = [("audio.wav", "audio/wav"), ("spectrogram.png", "image/png"), ("analysis.json", JSON)];
/// Largest take audio.wav returns whole (base64 adds a third). Larger ones are refused by size.
pub const MAX_TAKE_AUDIO_BYTES: u64 = 64 * 1024 * 1024;
/// Takes the index lists, newest first.
const MAX_LISTED_TAKES: usize = 200;
/// How deep below recordings/ the index looks.
const MAX_TAKE_DEPTH: usize = 4;
/// Ratings the taste resource lists, best first.
const MAX_LISTED_RATINGS: usize = 100;
/// How often a subscription reads the live patch to see whether it changed.
pub const WATCH_PERIOD: Duration = Duration::from_millis(200);

const JSON: &str = "application/json";

/// The resources listed after the guide.
pub fn listed() -> Vec<Resource> {
    vec![
        Resource::new(CAPABILITIES_URI, "PS-3300 unit capabilities")
            .with_description(
                "What this unit says about itself (Device Inquiry, MIDI mode), whether the MIDI worker that reaches it runs, \
                 which process holds the synth when another keeps this one offline (midi_refusal), and what was measured \
                 on it: MIDI-to-sound latency, MG1 rate up to 1.9 kHz, the resonator laws with Q near 4, which \
                 high-resolution paths work.",
            )
            .with_mime_type(JSON),
        Resource::new(CALIBRATION_URI, "Latest tuning calibration")
            .with_description(
                "The latest calibrate_tuning result since the workstation started, with its age in seconds, and the \
                 connected unit's saved profile: per panel when it was measured and the correction presets get at load. \
                 The pots drift over hours, so an old one is a reason to calibrate again.",
            )
            .with_mime_type(JSON),
        Resource::new(LIVE_PATCH_URI, "Live patch")
            .with_description(
                "The live patch in musical units, its name, cables and note swoop, as get_synth_status_and_patch shows them. \
                 Subscribable: resources/subscribe (or subscriptions/listen on protocol 2026-07-28) sends \
                 notifications/resources/updated when it changes, checked every 200 ms, so a trajectory gives at most five a second.",
            )
            .with_mime_type(JSON),
        Resource::new(CONTROL_CURVES_URI, "Measured control curves")
            .with_description(
                "Every knob law the physical units go through (cutoff, resonator bands, envelope times, MG1 and MG2 rate, the \
                 temperament pot, vibrato depth per panel): the measured points or fitted law, the range measured, how values \
                 between and beyond the points are read, and where in reference/measured-response.md each was measured.",
            )
            .with_mime_type(JSON),
        Resource::new(GOVERNOR_URI, "Governor and control")
            .with_description(
                "The budget every session shares (takes used of the limit in its window, sound seconds used of the limit in \
                 its window, when the next take is allowed), who has control of the synth, and the jobs kept.",
            )
            .with_mime_type(JSON),
        Resource::new(TASTE_URI, "Taste memory")
            .with_description(
                "The ratings rate_sound kept in atlas.jsonl, best first, with tags, notes and per-panel physical summaries, \
                 a count per tag and the other atlases in the folder. The points explore_region measured are counted \
                 (explored_points), not listed. Read only; query_atlas filters and returns the knobs.",
            )
            .with_mime_type(JSON),
        Resource::new(PROGRAMS_URI, "Program slots read")
            .with_description(
                "The synth's stored programs read so far since the workstation started (read_program_slot), with their \
                 names, and the slots not read yet. Nothing is requested from the synth to build it.",
            )
            .with_mime_type(JSON),
        Resource::new(TAKES_URI, "Saved takes")
            .with_description(
                "The WAV takes under recordings/ (capture_last, capture_voice, save_wav, session stems), newest first, \
                 each with the URIs of its audio.wav, spectrogram.png and analysis.json.",
            )
            .with_mime_type(JSON),
    ]
}

/// The take templates: one saved WAV read three ways, through the recordings jail.
pub fn templates() -> Vec<ResourceTemplate> {
    let describe = |file: &str| match file {
        "audio.wav" => format!("The take's WAV file as saved, whole, up to {} MiB.", MAX_TAKE_AUDIO_BYTES / (1024 * 1024)),
        "spectrogram.png" => format!(
            "A spectrogram of the take's first {} s with f0 (white), F1 (cyan) and F2 (green) drawn over it, as capture_voice draws one.",
            crate::voice_tools::MAX_READ_S
        ),
        _ => format!(
            "capture_voice's analysis of the take's first {} s: notes with onset and release, vibrato, keys folded into 48 to \
             96, formants, centroid and tilt, and the peak level.",
            crate::voice_tools::MAX_READ_S
        ),
    };
    TAKE_FILES
        .iter()
        .map(|(file, mime)| {
            ResourceTemplate::new(format!("{TAKE_PREFIX}{{id}}/{file}"), format!("Take {file}"))
                .with_description(format!(
                    "{} id is the WAV's path under recordings/ without .wav, percent-encoded (voice/voice-1 is voice%2Fvoice-1); \
                     ps3300://takes lists them. Only files inside the recordings jail are read.",
                    describe(file)
                ))
                .with_mime_type(*mime)
        })
        .collect()
}

pub fn contents(uri: &str, v: &Value) -> ResourceContents {
    ResourceContents::text(serde_json::to_string_pretty(v).unwrap_or_default(), uri).with_mime_type(JSON)
}

/// Facts read from this unit on 2026-12-09, from `reference/measured-response.md`.
fn measured() -> Value {
    json!({
        "source": "reference/measured-response.md, Phase 0 hardware spikes and tuning calibration, 2026-12-09",
        "firmware_bytes_seen": [3, 0, 1, 0],
        "latency_ms": {
            "mean": 8.2, "min": 7.8, "max": 8.9,
            "note": "MIDI note-on to audio onset, including the audio input's own delay, so an upper bound",
        },
        "mg1_rate_hz": {
            "knob": [0.60, 0.65, 0.70, 0.75, 0.80, 0.85, 0.90, 0.95, 1.00],
            "hz": [32.5, 57.0, 92.8, 147.5, 261.5, 425.0, 687.0, 1201.0, 1922.0],
            "note": "log10(rate) rises about 4.3 per unit of knob from 0.3; audio rate from about 0.72",
        },
        "resonator_bands": {
            "law": "f = 10^(a + b x) Hz for knob x",
            "resonator_1": { "a": 1.797, "b": 2.212 },
            "resonator_2": { "a": 1.812, "b": 2.192 },
            "resonator_3": { "a": 1.820, "b": 2.175 },
            "q": "about 4 across the range (3.7 to 4.7), not narrowing with frequency",
            "boost_db": "10 to 14, falling to about 10 at knob 0.9",
        },
        "program_round_trip": "an edit-buffer dump sent back unchanged reads back identical in all 640 bytes",
        "high_resolution": {
            "cc38_lsb_in_multi_channel_mode": false,
            "nrpn_in_single_channel_mode": "untested",
            "edit_buffer_dump_streaming": "no clicks or level dips at 1, 5, 10 and 20 dumps per second; whether changed values move smoothly is not yet shown",
        },
        "tuning_before_calibration_cents": { "left": -12, "center": -10, "right": -11, "note": "mean error per panel, keys 60 to 71" },
    })
}

/// ps3300://unit/capabilities: the live Device Inquiry reply and MIDI mode,
/// beside the measured facts.
pub fn capabilities(engine: &Engine) -> Value {
    let st = engine.status();
    json!({
        "connection": st.connection,
        // Whether anything sent reaches the synth: a port can read connected under a worker that
        // has stalled or stopped.
        "worker": engine.worker_status(),
        // Why the engine runs offline though MIDI was asked for, naming the process that holds
        // the synth: its worker reads running and reaches nothing. The same value /health and
        // get_synth_status_and_patch give.
        "midi_refusal": crate::http::midi_refusal_json(engine),
        "device_inquiry": st.capabilities,
        "midi_mode": crate::server::MidiMode::of(&st).name(),
        "midi_mode_detected": st.mode_detected,
        "global_channel": st.layout.global_channel + 1,
        "panels": { "LEFT": 1, "CENTER": 2, "RIGHT": 3 },
        "measured": measured(),
    })
}

/// ps3300://live/patch.
pub fn live_patch(engine: &Engine) -> Value {
    engine.read(|s| {
        json!({
            "patch_name": s.live_patch.metadata.name,
            "rationale": s.live_patch.metadata.rationale,
            "program_slot": s.live_patch.metadata.program_slot.map(|p| p.label()),
            "edited_since_load": s.edited_since_load(),
            "note_swoop": s.note_swoop,
            "virtual_cables": s.live_patch.virtual_cables,
            "patch": SemanticPatch::from_hardware(&s.live_patch),
        })
    })
}

/// ps3300://calibration/current from the stored result and when it was made.
pub fn calibration(stored: Option<(Instant, &Value)>) -> Value {
    match stored {
        Some((at, result)) => json!({
            "age_s": at.elapsed().as_secs(),
            "calibration": result,
        }),
        None => json!({
            "age_s": null,
            "calibration": null,
            "note": "No calibrate_tuning has run since the workstation started; the unit profile below holds the latest \
                saved one, if any. The 2026-12-09 run is in reference/measured-response.md; the pots drift over hours, so \
                run calibrate_tuning before relying on pitch.",
        }),
    }
}

/// The connected unit's saved profile: per panel when its tuning was measured, its age, and the
/// correction presets get at load.
pub fn profile(unit: Option<&UnitIdentity>, saved: Option<&UnitProfile>, store: Option<&ProfileStore>, now_unix_s: u64) -> Value {
    let Some(unit) = unit else {
        return json!({ "unit": null, "note": "The synth has not answered the Device Inquiry, so no unit profile is read." });
    };
    let path = store.map(|s| s.path_for(&unit.key).display().to_string());
    let Some(p) = saved else {
        return json!({
            "unit": unit.key,
            "identity": unit.description,
            "path": path,
            "tuning": [],
            "note": "No profile saved for this unit yet; calibrate_tuning saves one.",
        });
    };
    let r1 = |x: f32| (f64::from(x) * 10.0).round() / 10.0;
    let tuning: Vec<Value> = p
        .tuning
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            t.as_ref().map(|t| {
                json!({
                    "panel": i + 1,
                    "measured_at_unix_s": t.measured_at_unix_s,
                    "age_s": now_unix_s.saturating_sub(t.measured_at_unix_s),
                    "minutes_since_power_on": t.minutes_since_power_on,
                    "error_cents": t.error_cents.map(|e| e.map(r1)),
                    "fine_cents": r1(t.fine_cents),
                    "pot_cents": t.pot_cents.map(r1),
                    "pot_gain": t.pot_gain,
                    "pot_gain_measured_at_unix_s": t.pot_gain_measured_at_unix_s,
                })
            })
        })
        .collect();
    let curves: Vec<Value> = p.curves.iter().flatten().map(|c| json!({ "panel": c.panel, "field": c.field, "measured_at_unix_s": c.measured_at_unix_s })).collect();
    json!({
        "unit": p.unit.key,
        "identity": p.unit.description,
        "path": path,
        "tuning": tuning,
        "curves": curves,
        "note": "Saved by calibrate_tuning. A preset that stores its intended pitch gets each panel's fine_cents and pot_cents \
            added at load. pot_gain is each pot's own gain (cents sounded per cent sent) from calibrate_tuning with pot_gains, \
            null where never measured; set_microtuning, the harmonic series and the JI planner plan with it.",
    })
}

// ----- control curves -------------------------------------------------------

/// Where in `reference/measured-response.md` a curve's points come from.
fn source_of(field: &str) -> &'static str {
    match field {
        "cutoff" => "reference/measured-response.md, section Filter (cal_filter.py)",
        "reso_1" | "reso_2" | "reso_3" => "reference/measured-response.md, Phase 0 hardware spikes (2026-12-09), (d) Resonator bands",
        "em_attack" | "em_decay" => "reference/measured-response.md, section Envelope (cal_reso_env.py, cal_sus.py, cal_decay.py)",
        "em_release" => "reference/measured-response.md, section Envelope: 0.0 to 0.3 from cal_rel.py, 0.5 and up from the 2026-12-08 release readings",
        "mg1_freq" => {
            "reference/measured-response.md, section Modulation for 0.1 to 0.45 (0.6 corrected 2026-12-09), and Phase 0 hardware \
             spikes (2026-12-09), (e) MG1 rate above 0.6"
        }
        "mg2_freq" => "reference/measured-response.md, section Modulation",
        "temperament_cents" => {
            "reference/measured-response.md, section Pitch (TEMPERAMENT A +50 and -100, and the small moves of the rotating JI \
             check of 2026-12-09 for the two inner points)"
        }
        "sg_mod_mg1" => {
            "reference/measured-response.md, Multi-channel mode measurements (2026-12-08) for the first steps per panel, and \
             section Modulation (half the peak to peak) for 0.06 and up"
        }
        _ => "crates/ps3300-core/src/curves.rs",
    }
}

/// Where a cutoff table's points come from, by the key it was measured on.
fn cutoff_source(key: u8) -> &'static str {
    match key {
        60 => "reference/measured-response.md, section Filter (cal_c4cut.py)",
        83 => "reference/measured-response.md, section Trance Lead (2026-12-08), read with harm.py",
        _ => source_of("cutoff"),
    }
}

fn curve_json(c: &Curve, panel: Option<usize>) -> Value {
    let (lo, hi) = c.measured_knobs();
    let points = match c.shape {
        Shape::Table(t) => json!({ "table": t.iter().map(|&(k, v)| json!([k, v])).collect::<Vec<_>>() }),
        Shape::Exp10 { a, b, measured } => json!({ "law": format!("{} = 10^({a} + {b} x)", c.unit), "a": a, "b": b, "fitted_over": [measured.0, measured.1] }),
    };
    let below = match c.below {
        Below::Extend => "the first segment extended (extrapolated)".to_string(),
        Below::Hold { measured_from } => format!("the first point's value held, measured down to knob {measured_from}; below that read on"),
    };
    let mut v = json!({
        "field": c.field,
        "unit": c.unit,
        "what": c.what,
        "knob_travel": [c.travel.0, c.travel.1],
        "measured_knobs": [lo, hi],
        "points": points,
        "between_points": match c.interp { Interp::Log => "straight lines in log10 of the value", Interp::Linear => "straight lines in the value" },
        "below_first_point": below,
        "above_last_point": "the last segment extended (extrapolated)",
        "step_7bit": c.step(),
        "source": source_of(c.field),
        "provenance": c.provenance,
    });
    if let Some(p) = panel {
        v["panel"] = json!(["LEFT", "CENTER", "RIGHT"][p]);
    }
    v
}

/// ps3300://knowledge/control-curves: every law in `ps3300_core::curves`, the cutoff tables of
/// every measured key among them, each with its provenance.
pub fn control_curves(pot_law: ps3300_core::pot_law::InUse) -> Value {
    let mut list: Vec<Value> = curves::CUTOFF_TABLES
        .iter()
        .map(|c| {
            let key = curves::table_key(c);
            let mut v = curve_json(c, None);
            v["key"] = json!(key);
            v["source"] = json!(cutoff_source(key));
            v
        })
        .collect();
    list.extend(curves::RESO.iter().map(|c| curve_json(c, None)));
    for c in [&curves::EM_ATTACK, &curves::EM_DECAY, &curves::EM_RELEASE, &curves::MG1_RATE, &curves::MG2_RATE, &curves::TEMPERAMENT_POT] {
        list.push(curve_json(c, None));
    }
    list.extend(curves::SG_MG1_DEPTH.iter().enumerate().map(|(p, c)| curve_json(c, Some(p))));
    json!({
        "curves": list,
        "how_read": "Each curve passes through its measured points. Between them it interpolates as between_points says. Past the \
            last point at either end the answer is marked extrapolated; an inverse that needs a knob past its travel stops there \
            and is marked clamped. apply_semantic_patch physical settings, play_trajectory keyframes, search_patch \
            start_physical, voice_to_patch and rate_sound all read through these curves. Each curve's provenance lists \
            its batches of points: the day, the keys played, the footage, the panels, the minutes since power-on, the \
            takes behind each point and the residual, null where that was not written down at the time.",
        "cutoff_on_key": "The cutoff follows the key, so there is one cutoff table per key measured (57, 60 and 83, each \
            with its key). A cutoff in Hz on any other key is read from them: between two measured keys the two tables \
            in log Hz in proportion to the key, past them the nearest table moved by 85% key tracking (extrapolated), \
            and outside a table's knobs with the A3 table's shape. Every table was measured at KBD FILTER BALANCE 0, so \
            at any other balance a reading is extrapolated. apply_semantic_patch and play_trajectory read it on \
            physical.key (default 57), search_patch and explore_region on the key they play, voice_to_patch on the \
            voice's key, rate_sound on 57. A policy's physical map onto cutoff reads the 57 table whatever key \
            sounds.",
        "not_used": "No tool fits this unit's own knob curves yet: ps3300_core::curve_fit is kept for a live sweep that would feed it.",
        "temperament_pot_law_in_use": pot_law.describe_all(),
        "temperament_pot_note": "Pot plans (set_microtuning, the harmonic series, adaptive_ji, replay's keep_calibration, \
            calibrate_tuning's proposal and gain take) read each panel's pot law, not the temperament_cents curve listed \
            above: that curve until reference/calibration/pot_law.json ships, then the measured staircase of levels per pot \
            (about 0.9555 cents a level). Under a table every pot goes by 41h dump at the middle of a level, never by CC, \
            since a CC's 10-bit value is measured on FINE and one pot (CC 64 on 516), not on each pot: calibrate_tuning \
            measures each key at a known level and stores its \
            offset over the table (no pot gains), and set_microtuning, the harmonic series, play_spectrum and a replay plan \
            through the table and those offsets. A calibration made by CC under the curve is refused under a table; run \
            calibrate_tuning again.",
        "source": "crates/ps3300-core/src/curves.rs, from reference/measured-response.md",
    })
}

// ----- taste, programs ------------------------------------------------------

/// ps3300://memory/taste: the default atlas, read only. It lists the person's ratings; the points
/// explore_region measured (rating 0) are counted, not listed.
pub fn taste(store: &AtlasStore) -> Value {
    let read = match store.read(None) {
        Ok(r) => r,
        Err(e) => return json!({ "atlas": DEFAULT_ATLAS, "error": e }),
    };
    let mut q = Query { limit: MAX_LISTED_RATINGS, min_rating: Some(1), ..Query::default() };
    let _ = q.check();
    let (kept, matched) = q.run(&read.entries);
    let (ratings, explored) = crate::atlas_tools::line_counts(&read.entries);
    let mut tags: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &read.entries {
        for t in &e.tags {
            *tags.entry(t.as_str()).or_default() += 1;
        }
    }
    let others: Vec<String> = store
        .dir()
        .and_then(|d| std::fs::read_dir(d).ok())
        .map(|it| {
            let mut v: Vec<String> = it
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".jsonl") && n != DEFAULT_ATLAS && !n.starts_with('.'))
                .collect();
            v.sort();
            v
        })
        .unwrap_or_default();
    let mut v = json!({
        "atlas": DEFAULT_ATLAS,
        "path": read.path.display().to_string(),
        "ratings_in_atlas": ratings,
        "explored_points": explored,
        "returned": kept.len(),
        "tags": tags,
        "ratings": kept.iter().map(|e| crate::atlas_tools::entry_json(e, false)).collect::<Vec<_>>(),
        "other_atlases": others,
        "note": "Read only. Best rated first, newest first among equals. The points explore_region measured (rating 0, tag \
            explored) are counted in explored_points and tags, not listed; query_atlas {\"tags\": [\"explored\"]} reads them. \
            query_atlas filters by tags, rating and physical ranges and returns each sound's knobs for apply_semantic_patch.",
    });
    if matched > kept.len() {
        v["more"] = json!(format!("{} more ratings not listed; query_atlas reads them", matched - kept.len()));
    }
    if read.unreadable_lines > 0 {
        v["unreadable_lines"] = json!(read.unreadable_lines);
    }
    v
}

/// Labels as runs: "A-01", "C-01 to P-16".
fn slot_runs(slots: &[u8]) -> Vec<String> {
    let label = |a: u8| ProgramSlot::new(a / 16, a % 16).label();
    let mut out = Vec::new();
    let mut i = 0;
    while i < slots.len() {
        let mut j = i;
        while j + 1 < slots.len() && slots[j + 1] == slots[j] + 1 {
            j += 1;
        }
        out.push(if i == j { label(slots[i]) } else { format!("{} to {}", label(slots[i]), label(slots[j])) });
        i = j + 1;
    }
    out
}

/// ps3300://synth/programs: what the engine holds from read_program_slot (and write_program_slot's
/// backups and read-backs), by slot.
pub fn programs(engine: &Engine) -> Value {
    let route = engine.route_generation();
    let mut read = Vec::new();
    let mut unread = Vec::new();
    for a in 0..=255u8 {
        let slot = ProgramSlot::new(a / 16, a % 16);
        match engine.received_program(slot) {
            Some(r) => read.push(json!({
                "slot": slot.label(),
                "name": r.patch.metadata.name,
                "image_complete": r.image.is_some(),
                "received_ms": r.received_ms,
            })),
            None => unread.push(a),
        }
    }
    if engine.route_generation() != route {
        return json!({"error": "Connection changed while reading program memory. Refresh."});
    }
    json!({
        "recent_writes": engine.recent_writes(),
        "route_generation": route,
        "read": read,
        "read_count": read.len(),
        "unread_count": unread.len(),
        "unread": slot_runs(&unread),
        "note": "Slots read on this connection; read_program_slot reads one (A-01 to P-16) and changes nothing. On \
            2026-12-09 only A-02 to B-16 answered, 31 of 256; A-01 and C-01 to P-16 got status 29h and no dump \
            (reference/measured-response.md, Phase 1 hardware checks).",
    })
}

// ----- takes ----------------------------------------------------------------

fn encode_id(id: &str) -> String {
    let mut out = String::new();
    for b in id.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_id(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or("a % is not followed by two hex digits")?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| format!("%{hex} is not a hex byte"))?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "the id is not UTF-8".to_string())
}

/// The URI of one file of the take at `id`.
pub fn take_uri(id: &str, file: &str) -> String {
    format!("{TAKE_PREFIX}{}/{file}", encode_id(id))
}

/// ps3300://takes: the WAVs under the jail's default root, newest first.
#[cfg(test)]
pub fn takes(jail: &SaveJail) -> Value {
    visible_takes(jail, true)
}

pub fn visible_takes(jail: &SaveJail, include_private: bool) -> Value {
    let Some(root) = jail.default_root() else {
        return json!({ "takes": [], "note": "there is no data directory on this system, so no recordings folder" });
    };
    let mut found: Vec<(String, u64, u64)> = Vec::new();
    fn walk(dir: &Path, rel: &Path, depth: usize, include_private: bool, found: &mut Vec<(String, u64, u64)>) {
        let Ok(it) = std::fs::read_dir(dir) else { return };
        for e in it.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(t) = e.file_type() else { continue };
            if name.starts_with('.') || t.is_symlink() {
                continue;
            }
            if t.is_dir() && depth < MAX_TAKE_DEPTH {
                walk(&e.path(), &rel.join(&name), depth + 1, include_private, found);
            } else if t.is_file() && Path::new(&name).extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
                if !include_private && ps3300_audio::wav::file_source(&e.path()).private() {
                    continue;
                }
                let meta = e.metadata().ok();
                let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(crate::clock::unix_s_of);
                let stem = &name[..name.len() - 4];
                let id = rel.join(stem).to_string_lossy().replace('\\', "/");
                found.push((id, meta.map_or(0, |m| m.len()), modified.unwrap_or(0)));
            }
        }
    }
    walk(root, Path::new(""), 0, include_private, &mut found);
    let total = found.len();
    found.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    found.truncate(MAX_LISTED_TAKES);
    let list: Vec<Value> = found
        .iter()
        .map(|(id, bytes, modified)| {
            json!({
                "id": id,
                "bytes": bytes,
                "modified_unix_s": modified,
                "audio_wav": take_uri(id, "audio.wav"),
                "spectrogram_png": take_uri(id, "spectrogram.png"),
                "analysis_json": take_uri(id, "analysis.json"),
            })
        })
        .collect();
    json!({
        "root": root.display().to_string(),
        "takes": list,
        "total": total,
        "note": format!("At most {MAX_LISTED_TAKES} listed, newest first, {MAX_TAKE_DEPTH} folders deep; symlinks and dot files are skipped."),
    })
}

/// The id and file a take URI names, or `None` when `uri` is not a take URI.
fn parse_take(uri: &str) -> Option<(&str, &'static str, &'static str)> {
    let rest = uri.strip_prefix(TAKE_PREFIX)?;
    let (id, file) = rest.rsplit_once('/')?;
    let (f, mime) = TAKE_FILES.iter().find(|(f, _)| *f == file)?;
    Some((id, f, mime))
}

/// True when `uri` is one of the take templates' URIs, so it is read with [`read_take`].
pub fn is_take(uri: &str) -> bool {
    uri.starts_with(TAKE_PREFIX)
}

/// The WAV a take id names, through the jail's read side: it must exist and lie inside a root
/// with every link and `..` resolved.
pub fn take_path(jail: &SaveJail, encoded_id: &str) -> Result<PathBuf, String> {
    let id = decode_id(encoded_id)?;
    if id.is_empty() || id.contains('\0') || id.ends_with('/') {
        return Err(format!("take id {encoded_id:?} names no file"));
    }
    take_file(jail, &id)
}

/// The WAV the take id `id` names: `<id>.wav` with the extension in any case, the way
/// [`takes`] matches it, so an id it lists for x.WAV reaches that file on a case-sensitive file
/// system too. Each name tried goes through the jail's read side.
pub(crate) fn take_file(jail: &SaveJail, id: &str) -> Result<PathBuf, String> {
    let exact = jail.resolve_existing(&format!("{id}.wav")).map_err(|e| e.0);
    if exact.is_ok() {
        return exact;
    }
    let other_case = (1..8u8).find_map(|mask| {
        let ext: String = "wav".chars().enumerate().map(|(i, c)| if mask & (1 << i) != 0 { c.to_ascii_uppercase() } else { c }).collect();
        jail.resolve_existing(&format!("{id}.{ext}")).ok()
    });
    other_case.map_or(exact, Ok)
}

/// Read one file of a saved take. Blocking: it reads and may analyse the WAV.
pub fn read_take(uri: &str, jail: &SaveJail, permission: &ps3300_audio::consent::Permission) -> Result<ReadResourceResult, ErrorData> {
    let Some((id, file, mime)) = parse_take(uri) else {
        let files: Vec<&str> = TAKE_FILES.iter().map(|(f, _)| *f).collect();
        return Err(ErrorData::resource_not_found(format!("{uri} is not ps3300://takes/{{id}}/ with one of {}", files.join(", ")), None));
    };
    let path = take_path(jail, id).map_err(|e| ErrorData::invalid_params(e, None))?;
    let authorize = |source: ps3300_audio::consent::Source| {
        source.private().then(|| permission.require("reading a saved take")).transpose()
            .map_err(|e| ErrorData::invalid_params(e, None))
    };
    let approved = authorize(ps3300_audio::wav::file_source(&path))?;
    let size = std::fs::metadata(&path).map(|m| m.len()).map_err(|e| ErrorData::internal_error(format!("{}: {e}", path.display()), None))?;
    let out = match file {
        "audio.wav" => {
            if size > MAX_TAKE_AUDIO_BYTES {
                return Err(ErrorData::invalid_params(
                    format!("{} is {size} bytes; audio.wav returns at most {MAX_TAKE_AUDIO_BYTES}. capture_last keeps a shorter span.", path.display()),
                    None,
                ));
            }
            let bytes = std::fs::read(&path).map_err(|e| ErrorData::internal_error(format!("{}: {e}", path.display()), None))?;
            // The path can be replaced by a concurrent capture. Check the bytes going out.
            authorize(ps3300_audio::wav::source(std::io::Cursor::new(&bytes)))?;
            ResourceContents::blob(base64::engine::general_purpose::STANDARD.encode(bytes), uri).with_mime_type(mime)
        }
        _ => {
            let (x, sr, v) = crate::voice_tools::analyse_saved(&path).map_err(|e| ErrorData::invalid_params(e, None))?;
            if file == "spectrogram.png" {
                let png = crate::voice_tools::picture_png(&x, sr, Some(&v), &[]).map_err(|e| ErrorData::internal_error(e, None))?;
                ResourceContents::blob(base64::engine::general_purpose::STANDARD.encode(png), uri).with_mime_type(mime)
            } else {
                contents(uri, &take_analysis(&decode_id(id).unwrap_or_default(), &path, size, &x, sr, &v))
            }
        }
    };
    if let Some(grant) = approved {
        grant.check().map_err(|e| ErrorData::invalid_params(e, None))?;
    }
    Ok(ReadResourceResult::new(vec![out]))
}

/// What a take's analysis.json holds, and render_take writes: capture_voice's analysis of the
/// take `id` at `path` (`bytes` long), read as `x` at `sr`.
pub(crate) fn take_analysis(id: &str, path: &Path, bytes: u64, x: &[f32], sr: u32, v: &ps3300_audio::voice::VoiceAnalysis) -> Value {
    let analysed_s = x.len() as f64 / f64::from(sr.max(1));
    json!({
        "take": id,
        "path": path.display().to_string(),
        "bytes": bytes,
        "sample_rate": sr,
        "analysed_s": (analysed_s * 1000.0).round() / 1000.0,
        "voice": crate::voice_tools::saved_summary(v),
        "analysis": format!("capture_voice's (ps3300_audio::voice) over the first {} s, channels averaged", crate::voice_tools::MAX_READ_S),
    })
}

// ----- subscriptions --------------------------------------------------------

/// Read `read` every [`WATCH_PERIOD`] and call `notify` each time its value differs from the last
/// one read, until `stop` is cancelled or `notify` returns false (the client has gone), which
/// cancels `stop` too. A read that returns `None` (the source did not answer) is skipped.
pub async fn watch<R, RF, N, NF>(mut read: R, mut notify: N, stop: CancellationToken)
where
    R: FnMut() -> RF,
    RF: Future<Output = Option<String>>,
    N: FnMut() -> NF,
    NF: Future<Output = bool>,
{
    let mut last = read().await;
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(WATCH_PERIOD) => {}
        }
        let now = read().await;
        if now.is_some() && now != last {
            if last.is_some() && !notify().await {
                // A watch that has ended says so on its token, so whoever checks the token
                // starts a new one.
                stop.cancel();
                return;
            }
            last = now;
        }
    }
}

/// The live patch as the subscription compares it.
pub fn live_patch_text(engine: &Engine) -> String {
    live_patch(engine).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A watch that ends because its client has gone says so on its token, so a later subscribe
    /// that finds the token starts a new watch instead of trusting a dead one.
    #[tokio::test]
    async fn a_watch_whose_client_has_gone_cancels_its_token() {
        let stop = CancellationToken::new();
        let mut n = 0u32;
        let ran = tokio::time::timeout(
            Duration::from_secs(3),
            watch(
                move || {
                    n += 1;
                    std::future::ready(Some(n.to_string()))
                },
                || std::future::ready(false),
                stop.clone(),
            ),
        )
        .await;
        assert!(ran.is_ok(), "the watch ended when notify failed");
        assert!(stop.is_cancelled(), "the ended watch cancelled its token");
    }

    /// The control-curves resource shows the cutoff table of every key it was measured on, each
    /// naming its key and source, and every curve's provenance: the day, keys, footage, panel,
    /// minutes on, takes and residual, null where not written down.
    #[test]
    fn the_control_curves_show_every_cutoff_table_and_every_curves_provenance() {
        let v = control_curves(ps3300_core::pot_law::InUse::CURVE);
        let list = v["curves"].as_array().unwrap();
        let cutoff: Vec<(Option<u64>, Option<f64>)> =
            list.iter().filter(|c| c["field"] == "cutoff").map(|c| (c["key"].as_u64(), c["points"]["table"][0][1].as_f64())).collect();
        assert_eq!(cutoff, [(Some(57), Some(54.0)), (Some(60), Some(1300.0)), (Some(83), Some(1945.0))], "{v:#}");
        let b5 = list.iter().find(|c| c["key"] == 83).unwrap();
        assert!(b5["source"].as_str().is_some_and(|s| s.contains("Trance Lead") && s.contains("harm.py")), "{b5:#}");
        for c in list {
            let batches = c["provenance"].as_array().unwrap_or_else(|| panic!("{} has no provenance: {c:#}", c["field"]));
            assert!(!batches.is_empty(), "{c:#}");
            for b in batches {
                for f in ["date", "keys", "footage", "panel", "minutes_on", "n", "residual", "how"] {
                    assert!(b.get(f).is_some(), "{} provenance has no {f}: {b:#}", c["field"]);
                }
            }
        }
        assert!(v["cutoff_on_key"].as_str().is_some_and(|s| s.contains("57, 60 and 83")), "{v:#}");
    }

    /// The capabilities resource says whether the MIDI worker runs beside the connection, so a
    /// client that reads it does not take a port for a synth that hears it. Seen failing with the
    /// worker left out: the stopped engine's capabilities had no worker field.
    #[test]
    fn the_capabilities_say_whether_the_midi_worker_runs() {
        let engine = Engine::start(ps3300_midi::EngineConfig { midi_enabled: false, ..Default::default() });
        let until = Instant::now() + Duration::from_secs(2);
        while engine.worker_status().last_tick_ms_ago.is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let running = capabilities(&engine);
        assert!(engine.shutdown(), "the worker ended");
        let stopped = capabilities(&engine);
        assert_eq!((&running["worker"]["alive"], &running["worker"]["state"]), (&json!(true), &json!("running")), "{running:#}");
        assert_eq!((&stopped["worker"]["alive"], &stopped["worker"]["state"]), (&json!(false), &json!("stopped")), "{stopped:#}");
        assert!(stopped["worker"]["reason"].as_str().is_some_and(|r| r.contains("shut down")), "{stopped:#}");
        assert!(stopped.get("connection").is_some(), "beside the connection: {stopped:#}");
    }
}
